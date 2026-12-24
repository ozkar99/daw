use serde_json::Value;

use crate::types::{Action, ComponentDescription, ControlError};

/// Top-level trait implemented by every exposable UI or domain component so it can be
/// discovered and driven uniformly by the UI, MCP server, and CLI.
pub trait Controllable {
    /// The native event / UI message type this component speaks (e.g. `SettingsMessage`).
    type Event;

    /// Describe what this component does and the actions it exposes.
    fn describe(&self) -> ComponentDescription;

    /// Current readable JSON state snapshot (including computed flags like `can_save`).
    fn state(&self) -> Value;

    /// Pure (`&self`) conversion from an external [`Action`] into a native [`Self::Event`].
    fn parse_action(&self, action: Action) -> Result<Self::Event, ControlError>;
}
