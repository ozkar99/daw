use midir::{MidiInput, MidiOutput};

use crate::provider::MidiDeviceProvider;
use crate::types::{MidiConfig, MidiPortDirection, MidiPortId, MidiPortInfo, MidiSettingsError};

#[derive(Debug, Default, Clone, Copy)]
pub struct MidirDeviceProvider;

impl MidirDeviceProvider {
    pub fn new() -> Self {
        Self
    }
}

impl MidiDeviceProvider for MidirDeviceProvider {
    fn list_inputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError> {
        let midi_in = MidiInput::new("daw-midi-scan")
            .map_err(|e| MidiSettingsError::InitFailed(e.to_string()))?;

        let mut ports = Vec::new();
        for port in midi_in.ports() {
            let name = midi_in
                .port_name(&port)
                .map_err(|e| MidiSettingsError::QueryFailed(e.to_string()))?;
            ports.push(MidiPortInfo {
                id: MidiPortId(name.clone()),
                name,
                direction: MidiPortDirection::Input,
            });
        }
        Ok(ports)
    }

    fn list_outputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError> {
        let midi_out = MidiOutput::new("daw-midi-scan")
            .map_err(|e| MidiSettingsError::InitFailed(e.to_string()))?;

        let mut ports = Vec::new();
        for port in midi_out.ports() {
            let name = midi_out
                .port_name(&port)
                .map_err(|e| MidiSettingsError::QueryFailed(e.to_string()))?;
            ports.push(MidiPortInfo {
                id: MidiPortId(name.clone()),
                name,
                direction: MidiPortDirection::Output,
            });
        }
        Ok(ports)
    }

    fn validate_config(&self, config: &MidiConfig) -> Result<(), MidiSettingsError> {
        let inputs = self.list_inputs()?;
        for id in &config.enabled_inputs {
            if !inputs.iter().any(|p| &p.id == id) {
                return Err(MidiSettingsError::PortNotFound(id.clone()));
            }
        }

        let outputs = self.list_outputs()?;
        for id in &config.enabled_outputs {
            if !outputs.iter().any(|p| &p.id == id) {
                return Err(MidiSettingsError::PortNotFound(id.clone()));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_midi_ports_and_validates_empty_config() {
        let provider = MidirDeviceProvider::new();
        let _inputs = provider.list_inputs().expect("list_inputs failed");
        let _outputs = provider.list_outputs().expect("list_outputs failed");

        let cfg = MidiConfig::default();
        assert!(provider.validate_config(&cfg).is_ok());
    }
}
