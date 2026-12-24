use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;

use crate::controllable::Controllable;
use crate::types::{
    Action, ActionId, ActionSpec, ComponentDescription, ControlError, DiscoveredNode, NodeId,
};

type StateFn<Root> = Box<dyn Fn(&Root) -> Result<Value, ControlError> + Send + Sync>;
type ParseFn<Root, RootEvent> =
    Box<dyn Fn(&Root, Action) -> Result<RootEvent, ControlError> + Send + Sync>;

struct NodeEntry<Root, RootEvent> {
    description: ComponentDescription,
    state_fn: StateFn<Root>,
    parse_fn: ParseFn<Root, RootEvent>,
}

/// Directed discovery graph of [`Controllable`] components with O(1) action lookup.
///
/// Edges are plain component-to-component links (`NodeId -> Vec<NodeId>`); each component
/// explains what it does and what actions it exposes through [`Controllable::describe`].
pub struct ControlGraph<Root, RootEvent> {
    nodes: HashMap<NodeId, NodeEntry<Root, RootEvent>>,
    edges: HashMap<NodeId, Vec<NodeId>>,
    action_index: HashMap<ActionId, NodeId>,
}

impl<Root, RootEvent> Default for ControlGraph<Root, RootEvent> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Root, RootEvent> ControlGraph<Root, RootEvent> {
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            edges: HashMap::new(),
            action_index: HashMap::new(),
        }
    }

    /// Mounts a [`Controllable`] component at `id` and indexes all of its actions.
    /// Re-mounting an existing `id` refreshes its description and action bindings while
    /// preserving existing graph edges.
    pub fn add_node<C, G, M>(
        &mut self,
        id: impl Into<NodeId>,
        component: &C,
        getter: G,
        mapper: M,
    ) -> Result<(), ControlError>
    where
        C: Controllable + 'static,
        G: Fn(&Root) -> Option<&C> + Send + Sync + Clone + 'static,
        M: Fn(C::Event) -> RootEvent + Send + Sync + Clone + 'static,
    {
        let node_id = id.into();
        let description = component.describe();

        // Check for duplicate action IDs owned by another node before mutating.
        let mut seen_local = HashSet::new();
        for spec in &description.actions {
            if !seen_local.insert(spec.id.clone()) {
                return Err(ControlError::DuplicateAction(spec.id.clone()));
            }
            if let Some(existing_owner) = self.action_index.get(&spec.id) {
                if existing_owner != &node_id {
                    return Err(ControlError::DuplicateAction(spec.id.clone()));
                }
            }
        }

        // Remove stale actions if re-mounting this node.
        if let Some(prev) = self.nodes.get(&node_id) {
            for spec in &prev.description.actions {
                self.action_index.remove(&spec.id);
            }
        }

        for spec in &description.actions {
            self.action_index.insert(spec.id.clone(), node_id.clone());
        }

        let state_getter = getter.clone();
        let state_id = node_id.clone();
        let state_fn: StateFn<Root> = Box::new(move |root| {
            let comp = state_getter(root)
                .ok_or_else(|| ControlError::ComponentUnavailable(state_id.clone()))?;
            Ok(comp.state())
        });

        let parse_id = node_id.clone();
        let parse_fn: ParseFn<Root, RootEvent> = Box::new(move |root, action| {
            let comp = getter(root)
                .ok_or_else(|| ControlError::ComponentUnavailable(parse_id.clone()))?;
            let event = comp.parse_action(action)?;
            Ok(mapper(event))
        });

        self.nodes.insert(
            node_id.clone(),
            NodeEntry {
                description,
                state_fn,
                parse_fn,
            },
        );
        self.edges.entry(node_id).or_default();
        Ok(())
    }

    /// Removes a component node, all of its indexed actions, and all incident edges.
    pub fn remove_node(&mut self, id: &NodeId) {
        if let Some(removed) = self.nodes.remove(id) {
            for spec in &removed.description.actions {
                self.action_index.remove(&spec.id);
            }
        }
        self.edges.remove(id);
        for neighbors in self.edges.values_mut() {
            neighbors.retain(|target| target != id);
        }
    }

    /// Links component `from` to component `to` (idempotent).
    pub fn connect(
        &mut self,
        from: impl Into<NodeId>,
        to: impl Into<NodeId>,
    ) -> Result<(), ControlError> {
        let from = from.into();
        let to = to.into();
        if !self.nodes.contains_key(&from) {
            return Err(ControlError::UnknownNode(from));
        }
        if !self.nodes.contains_key(&to) {
            return Err(ControlError::UnknownNode(to));
        }
        let neighbors = self.edges.entry(from).or_default();
        if !neighbors.contains(&to) {
            neighbors.push(to);
        }
        Ok(())
    }

    /// Removes a directed link between `from` and `to`.
    pub fn disconnect(&mut self, from: &NodeId, to: &NodeId) {
        if let Some(neighbors) = self.edges.get_mut(from) {
            neighbors.retain(|target| target != to);
        }
    }

    /// Describes a single component node and its direct outgoing links.
    pub fn describe(&self, id: &NodeId) -> Result<DiscoveredNode, ControlError> {
        let entry = self
            .nodes
            .get(id)
            .ok_or_else(|| ControlError::UnknownNode(id.clone()))?;
        let links = self.edges.get(id).cloned().unwrap_or_default();
        Ok(DiscoveredNode {
            id: id.clone(),
            description: entry.description.clone(),
            links,
        })
    }

    /// Cycle-safe breadth-first discovery starting at `start` up to `max_depth` hops.
    pub fn discover(
        &self,
        start: &NodeId,
        max_depth: usize,
    ) -> Result<Vec<DiscoveredNode>, ControlError> {
        if !self.nodes.contains_key(start) {
            return Err(ControlError::UnknownNode(start.clone()));
        }

        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        let mut results = Vec::new();

        visited.insert(start.clone());
        queue.push_back((start.clone(), 0usize));

        while let Some((current, depth)) = queue.pop_front() {
            if let Ok(node) = self.describe(&current) {
                if depth < max_depth {
                    for next in &node.links {
                        if visited.insert(next.clone()) {
                            queue.push_back((next.clone(), depth + 1));
                        }
                    }
                }
                results.push(node);
            }
        }

        Ok(results)
    }

    /// Searches all registered actions by case-insensitive substring on ID or description.
    pub fn search(&self, query: &str) -> Vec<ActionSpec> {
        let q = query.trim().to_ascii_lowercase();
        let mut matches: Vec<ActionSpec> = self
            .nodes
            .values()
            .flat_map(|n| n.description.actions.iter())
            .filter(|spec| {
                q.is_empty()
                    || spec.id.0.to_ascii_lowercase().contains(&q)
                    || spec.description.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        matches.sort_by(|a, b| a.id.cmp(&b.id));
        matches
    }

    /// Reads the live JSON state snapshot for a specific component node.
    pub fn state(&self, root: &Root, id: &NodeId) -> Result<Value, ControlError> {
        let entry = self
            .nodes
            .get(id)
            .ok_or_else(|| ControlError::UnknownNode(id.clone()))?;
        (entry.state_fn)(root)
    }

    /// O(1) action lookup -> parses `action` via the owning component into `RootEvent`.
    pub fn parse_action(&self, root: &Root, action: Action) -> Result<RootEvent, ControlError> {
        let node_id = self
            .action_index
            .get(&action.id)
            .ok_or_else(|| ControlError::UnknownAction(action.id.clone()))?;
        let entry = self
            .nodes
            .get(node_id)
            .ok_or_else(|| ControlError::UnknownNode(node_id.clone()))?;
        (entry.parse_fn)(root, action)
    }

    /// Returns the owning [`NodeId`] for an [`ActionId`] in O(1).
    pub fn owner_of(&self, action_id: &ActionId) -> Option<&NodeId> {
        self.action_index.get(action_id)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Counter {
        value: i32,
    }

    #[derive(Debug, PartialEq)]
    enum CounterEvent {
        Add(i32),
        Reset,
    }

    impl Controllable for Counter {
        type Event = CounterEvent;

        fn describe(&self) -> ComponentDescription {
            ComponentDescription::new(
                "Simple numeric counter",
                vec![
                    ActionSpec::new("counter.add", "Add delta to counter. Args: { delta: i32 }"),
                    ActionSpec::new("counter.reset", "Reset counter to zero"),
                ],
            )
        }

        fn state(&self) -> Value {
            json!({
                "value": self.value,
                "can_reset": self.value != 0,
            })
        }

        fn parse_action(&self, action: Action) -> Result<Self::Event, ControlError> {
            match action.id.0.as_str() {
                "counter.add" => {
                    let delta = action
                        .args
                        .get("delta")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| {
                            ControlError::InvalidArgs("expected integer field 'delta'".into())
                        })?;
                    Ok(CounterEvent::Add(delta as i32))
                }
                "counter.reset" => Ok(CounterEvent::Reset),
                _ => Err(ControlError::UnknownAction(action.id)),
            }
        }
    }

    struct RootNode;

    impl Controllable for RootNode {
        type Event = ();

        fn describe(&self) -> ComponentDescription {
            ComponentDescription::new("Root application", vec![])
        }

        fn state(&self) -> Value {
            json!({ "ready": true })
        }

        fn parse_action(&self, action: Action) -> Result<Self::Event, ControlError> {
            Err(ControlError::UnknownAction(action.id))
        }
    }

    struct DummyApp {
        root: RootNode,
        counter: Counter,
    }

    #[derive(Debug, PartialEq)]
    enum AppEvent {
        Counter(CounterEvent),
        Noop,
    }

    #[test]
    fn discovers_graph_handles_cycles_and_dispatches_in_o1() {
        let app = DummyApp {
            root: RootNode,
            counter: Counter { value: 42 },
        };

        let mut graph = ControlGraph::<DummyApp, AppEvent>::new();
        graph
            .add_node("app", &app.root, |a| Some(&a.root), |_| AppEvent::Noop)
            .unwrap();
        graph
            .add_node(
                "counter",
                &app.counter,
                |a| Some(&a.counter),
                AppEvent::Counter,
            )
            .unwrap();
        graph.connect("app", "counter").unwrap();
        // Add a back-edge to confirm discover() is cycle-safe.
        graph.connect("counter", "app").unwrap();

        let depth0 = graph.discover(&NodeId::from("app"), 0).unwrap();
        assert_eq!(depth0.len(), 1);
        assert_eq!(depth0[0].links, vec![NodeId::from("counter")]);

        let depth2 = graph.discover(&NodeId::from("app"), 2).unwrap();
        assert_eq!(depth2.len(), 2);

        let st = graph.state(&app, &NodeId::from("counter")).unwrap();
        assert_eq!(st["value"], 42);
        assert_eq!(st["can_reset"], true);

        let ev = graph
            .parse_action(&app, Action::new("counter.add", json!({ "delta": 5 })))
            .unwrap();
        assert_eq!(ev, AppEvent::Counter(CounterEvent::Add(5)));

        let found = graph.search("reset");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, ActionId::from("counter.reset"));

        graph.remove_node(&NodeId::from("counter"));
        assert!(graph
            .parse_action(&app, Action::empty("counter.reset"))
            .is_err());
        assert!(graph.describe(&NodeId::from("app")).unwrap().links.is_empty());
    }
}
