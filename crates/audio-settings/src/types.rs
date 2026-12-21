use std::fmt;

use serde::{Deserialize, Serialize};

pub const STANDARD_SAMPLE_RATES: &[u32] = &[44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
pub const STANDARD_BUFFER_SIZES: &[u32] = &[32, 64, 128, 256, 512, 1024, 2048];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioBackendKind {
    Wasapi,
    Asio,
    CoreAudio,
    Alsa,
    Jack,
}

impl fmt::Display for AudioBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioBackendKind::Wasapi => write!(f, "WASAPI"),
            AudioBackendKind::Asio => write!(f, "ASIO"),
            AudioBackendKind::CoreAudio => write!(f, "CoreAudio"),
            AudioBackendKind::Alsa => write!(f, "ALSA"),
            AudioBackendKind::Jack => write!(f, "JACK"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceDirection {
    Input,
    Output,
    Duplex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SampleRate(pub u32);

impl fmt::Display for SampleRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} Hz", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BufferSize(pub u32);

impl fmt::Display for BufferSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} samples", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferSizeRange {
    Range { min: u32, max: u32 },
    Fixed(u32),
    Unknown,
}

impl BufferSizeRange {
    pub fn contains(&self, size: BufferSize) -> bool {
        match *self {
            BufferSizeRange::Range { min, max } => size.0 >= min && size.0 <= max,
            BufferSizeRange::Fixed(v) => size.0 == v,
            BufferSizeRange::Unknown => size.0 > 0,
        }
    }

    pub fn candidate_sizes(&self) -> Vec<BufferSize> {
        match *self {
            BufferSizeRange::Fixed(v) => vec![BufferSize(v)],
            BufferSizeRange::Range { min, max } => {
                let mut sizes: Vec<BufferSize> = STANDARD_BUFFER_SIZES
                    .iter()
                    .copied()
                    .filter(|&s| s >= min && s <= max)
                    .map(BufferSize)
                    .collect();
                if sizes.is_empty() {
                    sizes.push(BufferSize(min));
                    if max != min {
                        sizes.push(BufferSize(max));
                    }
                }
                sizes
            }
            BufferSizeRange::Unknown => STANDARD_BUFFER_SIZES
                .iter()
                .copied()
                .map(BufferSize)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChannelInfo {
    pub index: u16,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub backend: AudioBackendKind,
    pub direction: DeviceDirection,
    pub is_default: bool,
    pub max_input_channels: u16,
    pub max_output_channels: u16,
    pub input_channels: Vec<AudioChannelInfo>,
    pub output_channels: Vec<AudioChannelInfo>,
    pub supported_sample_rates: Vec<SampleRate>,
    pub buffer_size_range: BufferSizeRange,
}

impl DeviceInfo {
    pub fn supports_output(&self) -> bool {
        matches!(
            self.direction,
            DeviceDirection::Output | DeviceDirection::Duplex
        )
    }

    pub fn supports_input(&self) -> bool {
        matches!(
            self.direction,
            DeviceDirection::Input | DeviceDirection::Duplex
        )
    }
}

impl fmt::Display for DeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_default {
            write!(f, "{} (Default)", self.name)
        } else {
            write!(f, "{}", self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioConfig {
    pub backend: AudioBackendKind,
    pub output_device: Option<DeviceId>,
    pub input_device: Option<DeviceId>,
    pub enabled_input_channels: Vec<u16>,
    pub enabled_output_channels: Vec<u16>,
    pub sample_rate: SampleRate,
    pub buffer_size: BufferSize,
}

impl AudioConfig {
    pub fn is_input_channel_enabled(&self, index: u16) -> bool {
        self.enabled_input_channels.contains(&index)
    }

    pub fn is_output_channel_enabled(&self, index: u16) -> bool {
        self.enabled_output_channels.contains(&index)
    }

    pub fn set_input_channel_enabled(&mut self, index: u16, enabled: bool) {
        if enabled {
            if !self.enabled_input_channels.contains(&index) {
                self.enabled_input_channels.push(index);
                self.enabled_input_channels.sort_unstable();
            }
        } else {
            self.enabled_input_channels.retain(|&ch| ch != index);
        }
    }

    pub fn set_output_channel_enabled(&mut self, index: u16, enabled: bool) {
        if enabled {
            if !self.enabled_output_channels.contains(&index) {
                self.enabled_output_channels.push(index);
                self.enabled_output_channels.sort_unstable();
            }
        } else {
            self.enabled_output_channels.retain(|&ch| ch != index);
        }
    }
}

pub fn default_channel_labels(prefix: &str, count: u16) -> Vec<AudioChannelInfo> {
    (0..count)
        .map(|i| {
            let name = match (count, i) {
                (2, 0) => format!("{} 1 (L)", prefix),
                (2, 1) => format!("{} 2 (R)", prefix),
                _ => format!("{} {}", prefix, i + 1),
            };
            AudioChannelInfo { index: i, name }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSettingsError {
    BackendUnavailable(AudioBackendKind),
    DeviceNotFound(DeviceId),
    UnsupportedSampleRate(SampleRate),
    UnsupportedBufferSize(BufferSize),
    QueryFailed(String),
}

impl fmt::Display for AudioSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioSettingsError::BackendUnavailable(b) => {
                write!(f, "audio backend unavailable: {}", b)
            }
            AudioSettingsError::DeviceNotFound(id) => write!(f, "audio device not found: {}", id),
            AudioSettingsError::UnsupportedSampleRate(sr) => {
                write!(f, "unsupported sample rate: {}", sr)
            }
            AudioSettingsError::UnsupportedBufferSize(bs) => {
                write!(f, "unsupported buffer size: {}", bs)
            }
            AudioSettingsError::QueryFailed(msg) => write!(f, "audio query failed: {}", msg),
        }
    }
}

impl std::error::Error for AudioSettingsError {}

/// Pure, non-blocking config validation against an already-enumerated list of devices.
/// Safe to call from UI threads while live audio streams or input monitors are running.
pub fn validate_config_against_devices(
    config: &AudioConfig,
    devices: &[DeviceInfo],
) -> Result<(), AudioSettingsError> {
    let is_asio = config.backend == AudioBackendKind::Asio;

    if let Some(ref out_id) = config.output_device {
        let dev = devices
            .iter()
            .find(|d| &d.id == out_id && (is_asio || d.supports_output()))
            .ok_or_else(|| AudioSettingsError::DeviceNotFound(out_id.clone()))?;

        if !dev.supported_sample_rates.is_empty()
            && !dev.supported_sample_rates.contains(&config.sample_rate)
        {
            return Err(AudioSettingsError::UnsupportedSampleRate(
                config.sample_rate,
            ));
        }
        if !dev.buffer_size_range.contains(config.buffer_size) {
            return Err(AudioSettingsError::UnsupportedBufferSize(
                config.buffer_size,
            ));
        }
    }

    if !is_asio {
        if let Some(ref in_id) = config.input_device {
            let exists = devices.iter().any(|d| &d.id == in_id && d.supports_input());
            if !exists {
                return Err(AudioSettingsError::DeviceNotFound(in_id.clone()));
            }
        }
    }

    Ok(())
}
