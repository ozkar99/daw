//! # `midi-settings`
//!
//! UI-agnostic MIDI port discovery and configuration abstractions.

pub mod midir_provider;
pub mod provider;
pub mod types;

pub use midir_provider::MidirDeviceProvider;
pub use provider::MidiDeviceProvider;
pub use types::{MidiConfig, MidiPortDirection, MidiPortId, MidiPortInfo, MidiSettingsError};
