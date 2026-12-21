use crate::meter::InputMonitorHandle;
use crate::types::{AudioBackendKind, AudioConfig, AudioSettingsError, DeviceInfo};

/// Abstraction for querying audio backends, enumerating devices, validating configs,
/// monitoring live input levels, and triggering short diagnostic test tones.
pub trait AudioDeviceProvider: Send + Sync {
    fn available_backends(&self) -> Vec<AudioBackendKind>;
    fn list_devices(&self, backend: AudioBackendKind) -> Result<Vec<DeviceInfo>, AudioSettingsError>;
    fn default_config(&self, backend: AudioBackendKind) -> Result<AudioConfig, AudioSettingsError>;
    fn validate_config(&self, config: &AudioConfig) -> Result<(), AudioSettingsError>;

    /// Plays a short sine-wave test tone on the configured output device (non-blocking).
    fn play_test_tone(
        &self,
        config: &AudioConfig,
        frequency_hz: f32,
        duration_ms: u64,
    ) -> Result<(), AudioSettingsError>;

    /// Cancels any currently playing diagnostic test tone and releases its audio device.
    fn stop_test_tone(&self) {}

    /// Starts monitoring live per-channel input peak levels for the configured input device.
    /// Dropping the returned [`InputMonitorHandle`] stops monitoring and releases the device.
    fn start_input_monitor(
        &self,
        config: &AudioConfig,
    ) -> Result<InputMonitorHandle, AudioSettingsError>;
}
