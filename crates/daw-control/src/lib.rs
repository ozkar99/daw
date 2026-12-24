//! # `daw-control`
//!
//! Pure-Rust, UI-agnostic control layer for event-based DAW components:
//! - [`Controllable`] trait implemented by every exposable UI or domain component
//! - [`ControlGraph`] component discovery graph with O(1) action lookup
//! - [`ControlRequest`] / [`ControlResponse`] wire types for MCP & CLI adapters

pub mod controllable;
pub mod graph;
pub mod protocol;
pub mod types;

pub use controllable::Controllable;
pub use graph::ControlGraph;
pub use protocol::{ControlRequest, ControlResponse};
pub use types::{
    Action, ActionId, ActionSpec, ComponentDescription, ControlError, DiscoveredNode, NodeId,
};
