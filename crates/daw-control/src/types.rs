use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Unique identifier for a component node in the discovery graph (e.g. `"app"`, `"settings.audio"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub String);

impl NodeId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl From<&str> for NodeId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for NodeId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Unique identifier for an exposed action (e.g. `"settings.audio.set_sample_rate"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActionId(pub String);

impl ActionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl From<&str> for ActionId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for ActionId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Concise specification of a single controllable action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSpec {
    pub id: ActionId,
    pub description: String,
}

impl ActionSpec {
    pub fn new(id: impl Into<ActionId>, description: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            description: description.into(),
        }
    }
}

/// Self-description returned by a [`crate::Controllable`] component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentDescription {
    pub summary: String,
    pub actions: Vec<ActionSpec>,
}

impl ComponentDescription {
    pub fn new(summary: impl Into<String>, actions: Vec<ActionSpec>) -> Self {
        Self {
            summary: summary.into(),
            actions,
        }
    }
}

/// External action invocation targeting a registered [`ActionId`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub id: ActionId,
    #[serde(default)]
    pub args: Value,
}

impl Action {
    pub fn new(id: impl Into<ActionId>, args: Value) -> Self {
        Self {
            id: id.into(),
            args,
        }
    }

    pub fn empty(id: impl Into<ActionId>) -> Self {
        Self {
            id: id.into(),
            args: Value::Null,
        }
    }
}

/// Snapshot of a discovered component node returned by [`crate::ControlGraph::describe`]
/// and [`crate::ControlGraph::discover`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredNode {
    pub id: NodeId,
    pub description: ComponentDescription,
    pub links: Vec<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum ControlError {
    UnknownNode(NodeId),
    UnknownAction(ActionId),
    InvalidArgs(String),
    DuplicateAction(ActionId),
    ComponentUnavailable(NodeId),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::UnknownNode(id) => write!(f, "unknown control node: {}", id),
            ControlError::UnknownAction(id) => write!(f, "unknown action: {}", id),
            ControlError::InvalidArgs(msg) => write!(f, "invalid action arguments: {}", msg),
            ControlError::DuplicateAction(id) => write!(f, "duplicate action id: {}", id),
            ControlError::ComponentUnavailable(id) => {
                write!(f, "control component currently unavailable: {}", id)
            }
        }
    }
}

impl std::error::Error for ControlError {}
