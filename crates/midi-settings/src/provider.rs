use crate::types::{MidiConfig, MidiPortInfo, MidiSettingsError};

/// Abstraction for enumerating MIDI ports and validating multi-select MIDI configs.
pub trait MidiDeviceProvider: Send + Sync {
    fn list_inputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError>;
    fn list_outputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError>;
    fn validate_config(&self, config: &MidiConfig) -> Result<(), MidiSettingsError>;
}
