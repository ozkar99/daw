use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MidiPortId(pub String);

impl fmt::Display for MidiPortId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MidiPortDirection {
    Input,
    Output,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiPortInfo {
    pub id: MidiPortId,
    pub name: String,
    pub direction: MidiPortDirection,
}

impl fmt::Display for MidiPortInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// Active MIDI port selection supporting multiple simultaneous inputs and outputs.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiConfig {
    pub enabled_inputs: Vec<MidiPortId>,
    pub enabled_outputs: Vec<MidiPortId>,
}

impl MidiConfig {
    pub fn is_input_enabled(&self, id: &MidiPortId) -> bool {
        self.enabled_inputs.contains(id)
    }

    pub fn is_output_enabled(&self, id: &MidiPortId) -> bool {
        self.enabled_outputs.contains(id)
    }

    pub fn set_input_enabled(&mut self, id: MidiPortId, enabled: bool) {
        if enabled {
            if !self.enabled_inputs.contains(&id) {
                self.enabled_inputs.push(id);
            }
        } else {
            self.enabled_inputs.retain(|p| p != &id);
        }
    }

    pub fn set_output_enabled(&mut self, id: MidiPortId, enabled: bool) {
        if enabled {
            if !self.enabled_outputs.contains(&id) {
                self.enabled_outputs.push(id);
            }
        } else {
            self.enabled_outputs.retain(|p| p != &id);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiSettingsError {
    InitFailed(String),
    PortNotFound(MidiPortId),
    QueryFailed(String),
}

impl fmt::Display for MidiSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiSettingsError::InitFailed(msg) => write!(f, "MIDI init failed: {}", msg),
            MidiSettingsError::PortNotFound(id) => write!(f, "MIDI port not found: {}", id),
            MidiSettingsError::QueryFailed(msg) => write!(f, "MIDI query failed: {}", msg),
        }
    }
}

impl std::error::Error for MidiSettingsError {}
