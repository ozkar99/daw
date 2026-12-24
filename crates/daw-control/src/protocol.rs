use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{Action, ActionId, ActionSpec, ControlError, DiscoveredNode, NodeId};

/// Wire-level proxy meta-tool requests shared by MCP and CLI adapters.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlRequest {
    Discover {
        start: NodeId,
        #[serde(default = "default_depth")]
        max_depth: usize,
    },
    Describe {
        node: NodeId,
    },
    Search {
        query: String,
    },
    GetState {
        node: NodeId,
    },
    Execute(Action),
}

fn default_depth() -> usize {
    1
}

/// Wire-level responses returned to MCP / CLI callers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ControlResponse {
    Nodes { nodes: Vec<DiscoveredNode> },
    Node { node: DiscoveredNode },
    Actions { actions: Vec<ActionSpec> },
    State { node: NodeId, state: Value },
    Executed { id: ActionId, state: Value },
    Error { error: ControlError },
}
