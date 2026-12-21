use crate::monitor::{MidiEventRecord, MidiMonitorHandle};
use crate::types::{MidiConfig, MidiPortId, MidiPortInfo, MidiSettingsError};

/// Abstraction for enumerating MIDI ports, validating configs, monitoring live MIDI input,
/// and sending diagnostic test MIDI output.
pub trait MidiDeviceProvider: Send + Sync {
    fn list_inputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError>;
    fn list_outputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError>;
    fn validate_config(&self, config: &MidiConfig) -> Result<(), MidiSettingsError>;

    /// Opens a live input listener on `port_id`; dropping the returned handle closes the port.
    fn start_input_monitor(
        &self,
        port_id: &MidiPortId,
    ) -> Result<MidiMonitorHandle, MidiSettingsError>;

    /// Sends a short A4 (note 69) Note On / Note Off test pulse to `port_id` (non-blocking)
    /// and returns the outgoing MIDI event record(s).
    fn send_test_note(
        &self,
        port_id: &MidiPortId,
    ) -> Result<Vec<MidiEventRecord>, MidiSettingsError>;
}
