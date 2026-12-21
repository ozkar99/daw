use std::fs;
use std::path::{Path, PathBuf};

use audio_settings::AudioConfig;
use midi_settings::MidiConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub audio: AudioConfig,
    pub midi: MidiConfig,
}

pub trait SettingsStore: Send + Sync {
    fn load(&self) -> Result<Option<AppSettings>, String>;
    fn save(&self, settings: &AppSettings) -> Result<(), String>;
    fn location(&self) -> &Path;
}

pub struct JsonFileStore {
    path: PathBuf,
}

impl JsonFileStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Resolves the cross-OS default config path:
    /// - Windows: `%APPDATA%\daw\settings.json`
    /// - macOS:   `~/Library/Application Support/daw/settings.json`
    /// - Linux:   `$XDG_CONFIG_HOME/daw/settings.json` or `~/.config/daw/settings.json`
    pub fn default_location() -> Self {
        Self::new(default_settings_path())
    }
}

impl SettingsStore for JsonFileStore {
    fn load(&self) -> Result<Option<AppSettings>, String> {
        if !self.path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&self.path)
            .map_err(|e| format!("failed to read {}: {}", self.path.display(), e))?;
        let parsed: AppSettings = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid settings JSON in {}: {}", self.path.display(), e))?;
        Ok(Some(parsed))
    }

    fn save(&self, settings: &AppSettings) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {}", parent.display(), e))?;
            }
        }
        let json = serde_json::to_string_pretty(settings)
            .map_err(|e| format!("failed to serialize settings: {}", e))?;
        fs::write(&self.path, json)
            .map_err(|e| format!("failed to write {}: {}", self.path.display(), e))
    }

    fn location(&self) -> &Path {
        &self.path
    }
}

pub fn default_settings_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("daw").join("settings.json");
    }

    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("daw")
            .join("settings.json");
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("daw").join("settings.json");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("daw")
                .join("settings.json");
        }
    }

    PathBuf::from("settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_settings::{AudioBackendKind, BufferSize, DeviceId, SampleRate};
    use midi_settings::MidiPortId;

    #[test]
    fn round_trips_settings_json() {
        let dir = std::env::temp_dir().join(format!("daw-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        let store = JsonFileStore::new(path.clone());

        let original = AppSettings {
            audio: AudioConfig {
                backend: AudioBackendKind::Asio,
                output_device: Some(DeviceId("Focusrite USB ASIO".into())),
                input_device: Some(DeviceId("Focusrite USB ASIO".into())),
                enabled_input_channels: vec![0, 1],
                enabled_output_channels: vec![0, 1],
                sample_rate: SampleRate(48_000),
                buffer_size: BufferSize(128),
            },
            midi: MidiConfig {
                enabled_inputs: vec![MidiPortId("Keystation 49".into())],
                enabled_outputs: vec![MidiPortId("Microsoft GS Wavetable Synth".into())],
            },
        };

        store.save(&original).expect("save failed");
        let loaded = store.load().expect("load failed").expect("missing file");
        assert_eq!(loaded, original);

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }
}
