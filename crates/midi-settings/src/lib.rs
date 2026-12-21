//! # `midi-settings`
//!
//! UI-agnostic MIDI port discovery, configuration, live input monitoring, and test output.

pub mod midir_provider;
pub mod monitor;
pub mod provider;
pub mod types;

pub use midir_provider::MidirDeviceProvider;
pub use monitor::{format_midi_message, midi_note_name, MidiEventDirection, MidiEventLog, MidiEventRecord, MidiMonitorHandle};
pub use provider::MidiDeviceProvider;
pub use types::{MidiConfig, MidiPortDirection, MidiPortId, MidiPortInfo, MidiSettingsError};
