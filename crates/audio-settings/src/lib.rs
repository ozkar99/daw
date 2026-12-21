//! # `audio-settings`
//!
//! UI-agnostic audio backend, device discovery, and configuration abstractions.

#[cfg(target_os = "windows")]
pub mod asio_provider;
pub mod cpal_provider;
pub mod meter;
pub mod provider;
pub mod types;

pub use cpal_provider::CpalAudioProvider;
pub use meter::{InputMeterLevels, InputMonitorHandle};
pub use provider::AudioDeviceProvider;
pub use types::{
    default_channel_labels, validate_config_against_devices, AudioBackendKind, AudioChannelInfo,
    AudioConfig, AudioSettingsError, BufferSize, BufferSizeRange, DeviceDirection, DeviceId,
    DeviceInfo, SampleRate, STANDARD_BUFFER_SIZES, STANDARD_SAMPLE_RATES,
};
