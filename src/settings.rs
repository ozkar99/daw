use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use audio_settings::{
    validate_config_against_devices, AudioBackendKind, AudioConfig, AudioDeviceProvider,
    BufferSize, CpalAudioProvider, DeviceId, DeviceInfo, InputMonitorHandle, SampleRate,
    STANDARD_BUFFER_SIZES, STANDARD_SAMPLE_RATES,
};
use daw_control::{Action, ActionSpec, ComponentDescription, ControlError, Controllable};
use iced::widget::{
    button, checkbox, column, container, pick_list, progress_bar, row, rule, scrollable, space,
    text,
};
use iced::{Alignment, Border, Color, Element, Length, Padding, Task};
use midi_settings::{
    MidiConfig, MidiDeviceProvider, MidiEventRecord, MidiMonitorHandle, MidiPortId, MidiPortInfo,
    MidirDeviceProvider,
};
use serde_json::{json, Value};

use crate::settings_store::{AppSettings, JsonFileStore, SettingsStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Audio,
    Midi,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChoice {
    None,
    Device { id: DeviceId, label: String },
}

impl fmt::Display for DeviceChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceChoice::None => write!(f, "None"),
            DeviceChoice::Device { label, .. } => write!(f, "{}", label),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiPortChoice {
    None,
    Port { id: MidiPortId, label: String },
}

impl fmt::Display for MidiPortChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiPortChoice::None => write!(f, "None"),
            MidiPortChoice::Port { label, .. } => write!(f, "{}", label),
        }
    }
}

#[derive(Debug, Clone)]
pub enum SettingsMessage {
    // Audio
    SelectBackend(AudioBackendKind),
    SelectAsioDriver(DeviceChoice),
    SelectOutputDevice(DeviceChoice),
    SelectInputDevice(DeviceChoice),
    ToggleInputChannel(u16, bool),
    ToggleOutputChannel(u16, bool),
    SelectSampleRate(SampleRate),
    SelectBufferSize(BufferSize),
    TestAudio,
    TestToneFinished(u64),
    RefreshAudio,
    MeterTick,
    // MIDI
    SelectMidiInput(MidiPortChoice),
    SelectMidiOutput(MidiPortChoice),
    TestMidi,
    ClearMidiMonitor,
    RefreshMidi,
    Save,
    Cancel,
    Close,
}

pub struct SettingsState {
    pub active_tab: SettingsTab,
    store: Box<dyn SettingsStore>,

    audio_provider: Box<dyn AudioDeviceProvider>,
    pub backends: Vec<AudioBackendKind>,
    pub audio_devices: Vec<DeviceInfo>,
    pub audio_config: AudioConfig,
    saved_audio_config: AudioConfig,
    pub audio_status: Option<String>,
    test_tone_gen: u64,
    monitor: Option<InputMonitorHandle>,
    input_peaks: Vec<f32>,
    modal_open: bool,

    midi_provider: Box<dyn MidiDeviceProvider>,
    pub midi_inputs: Vec<MidiPortInfo>,
    pub midi_outputs: Vec<MidiPortInfo>,
    pub midi_config: MidiConfig,
    saved_midi_config: MidiConfig,
    pub midi_status: Option<String>,
    midi_monitor: Option<MidiMonitorHandle>,
    midi_in_events: Vec<MidiEventRecord>,
    midi_out_events: Vec<MidiEventRecord>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self::new(
            Box::new(CpalAudioProvider::new()),
            Box::new(MidirDeviceProvider::new()),
            Box::new(JsonFileStore::default_location()),
        )
    }
}

impl SettingsState {
    pub fn new(
        audio_provider: Box<dyn AudioDeviceProvider>,
        midi_provider: Box<dyn MidiDeviceProvider>,
        store: Box<dyn SettingsStore>,
    ) -> Self {
        let backends = audio_provider.available_backends();
        let initial_backend = backends
            .first()
            .copied()
            .unwrap_or(AudioBackendKind::Wasapi);

        let loaded = store.load().ok().flatten();
        let had_saved_settings = loaded.is_some();

        let (audio_config, midi_config) = match loaded {
            Some(saved) => (saved.audio, saved.midi),
            None => {
                let audio = audio_provider
                    .default_config(initial_backend)
                    .unwrap_or(AudioConfig {
                        backend: initial_backend,
                        output_device: None,
                        input_device: None,
                        enabled_input_channels: vec![0, 1],
                        enabled_output_channels: vec![0, 1],
                        sample_rate: SampleRate(48_000),
                        buffer_size: BufferSize(256),
                    });
                (audio, MidiConfig::default())
            }
        };

        let mut state = Self {
            active_tab: SettingsTab::Audio,
            store,
            audio_provider,
            backends,
            audio_devices: Vec::new(),
            saved_audio_config: audio_config.clone(),
            audio_config,
            audio_status: None,
            test_tone_gen: 0,
            monitor: None,
            input_peaks: Vec::new(),
            modal_open: false,
            midi_provider,
            midi_inputs: Vec::new(),
            midi_outputs: Vec::new(),
            saved_midi_config: midi_config.clone(),
            midi_config,
            midi_status: None,
            midi_monitor: None,
            midi_in_events: Vec::new(),
            midi_out_events: Vec::new(),
        };
        state.refresh_audio();
        state.refresh_midi_inner(!had_saved_settings);
        state.saved_audio_config = state.audio_config.clone();
        state.saved_midi_config = state.midi_config.clone();
        state.persist();
        state
    }

    pub fn has_unsaved_changes(&self, tab: SettingsTab) -> bool {
        match tab {
            SettingsTab::Audio => self.audio_config != self.saved_audio_config,
            SettingsTab::Midi => self.midi_config != self.saved_midi_config,
        }
    }

    pub fn save_current(&mut self) {
        self.saved_audio_config = self.audio_config.clone();
        self.saved_midi_config = self.midi_config.clone();
        self.persist();
    }

    pub fn discard_unsaved(&mut self) {
        self.audio_config = self.saved_audio_config.clone();
        self.midi_config = self.saved_midi_config.clone();
    }

    fn persist(&mut self) {
        let snapshot = AppSettings {
            audio: self.audio_config.clone(),
            midi: self.midi_config.clone(),
        };
        if let Err(err) = self.store.save(&snapshot) {
            eprintln!("settings save error: {}", err);
        }
    }

    pub fn on_open(&mut self, tab: SettingsTab) {
        self.modal_open = true;
        self.active_tab = tab;
        self.audio_provider.stop_test_tone();
        self.discard_unsaved();
        match tab {
            SettingsTab::Audio => {
                self.stop_midi_monitoring();
                self.refresh_audio();
                self.saved_audio_config = self.audio_config.clone();
            }
            SettingsTab::Midi => {
                self.stop_monitoring();
                self.refresh_midi();
                self.saved_midi_config = self.midi_config.clone();
            }
        }
    }

    pub fn on_close(&mut self) {
        self.modal_open = false;
        self.audio_provider.stop_test_tone();
        self.stop_monitoring();
        self.stop_midi_monitoring();
        self.discard_unsaved();
    }

    fn stop_monitoring(&mut self) {
        self.monitor = None;
        self.input_peaks.clear();
    }

    fn stop_midi_monitoring(&mut self) {
        self.midi_monitor = None;
    }

    fn restart_monitoring(&mut self) {
        self.stop_monitoring();
        if !self.modal_open || self.active_tab != SettingsTab::Audio {
            return;
        }
        let has_input = if self.audio_config.backend == AudioBackendKind::Asio {
            self.audio_config.output_device.is_some()
        } else {
            self.audio_config.input_device.is_some()
        };
        if !has_input {
            return;
        }
        if let Ok(handle) = self.audio_provider.start_input_monitor(&self.audio_config) {
            self.input_peaks = vec![0.0; handle.levels().channel_count()];
            self.monitor = Some(handle);
        }
    }

    fn restart_midi_monitoring(&mut self) {
        self.stop_midi_monitoring();
        if !self.modal_open || self.active_tab != SettingsTab::Midi {
            return;
        }
        let Some(port_id) = self.midi_config.enabled_inputs.first().cloned() else {
            return;
        };
        match self.midi_provider.start_input_monitor(&port_id) {
            Ok(handle) => {
                self.midi_monitor = Some(handle);
            }
            Err(err) => {
                self.midi_status = Some(format!("MIDI monitor error: {}", err));
            }
        }
    }

    pub fn refresh_audio(&mut self) {
        // Release active test tone & ASIO/WASAPI monitor before enumerating devices.
        self.audio_provider.stop_test_tone();
        self.stop_monitoring();
        self.backends = self.audio_provider.available_backends();
        match self.audio_provider.list_devices(self.audio_config.backend) {
            Ok(devices) => {
                self.audio_devices = devices;
                self.reconcile_audio_config();
                self.audio_status = None;
            }
            Err(err) => {
                self.audio_devices.clear();
                self.audio_status = Some(err.to_string());
            }
        }
        self.restart_monitoring();
    }

    pub fn refresh_midi(&mut self) {
        self.refresh_midi_inner(false);
    }

    fn refresh_midi_inner(&mut self, auto_select_defaults: bool) {
        self.stop_midi_monitoring();
        let mut errors = Vec::new();
        match self.midi_provider.list_inputs() {
            Ok(inputs) => {
                self.midi_inputs = inputs;
                self.midi_config
                    .enabled_inputs
                    .retain(|id| self.midi_inputs.iter().any(|p| &p.id == id));
                if auto_select_defaults && self.midi_config.enabled_inputs.is_empty() {
                    if let Some(first) = self.midi_inputs.first() {
                        self.midi_config.enabled_inputs = vec![first.id.clone()];
                    }
                }
            }
            Err(err) => {
                self.midi_inputs.clear();
                errors.push(err.to_string());
            }
        }

        match self.midi_provider.list_outputs() {
            Ok(outputs) => {
                self.midi_outputs = outputs;
                self.midi_config
                    .enabled_outputs
                    .retain(|id| self.midi_outputs.iter().any(|p| &p.id == id));
                if auto_select_defaults && self.midi_config.enabled_outputs.is_empty() {
                    if let Some(first) = self.midi_outputs.first() {
                        self.midi_config.enabled_outputs = vec![first.id.clone()];
                    }
                }
            }
            Err(err) => {
                self.midi_outputs.clear();
                errors.push(err.to_string());
            }
        }

        self.midi_status = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        self.restart_midi_monitoring();
    }

    fn reconcile_audio_config(&mut self) {
        let is_asio = self.audio_config.backend == AudioBackendKind::Asio;

        let out_valid = self.audio_config.output_device.as_ref().is_some_and(|id| {
            self.audio_devices
                .iter()
                .any(|d| &d.id == id && (is_asio || d.supports_output()))
        });
        if !out_valid {
            self.audio_config.output_device = self
                .audio_devices
                .iter()
                .find(|d| (is_asio || d.supports_output()) && d.is_default)
                .or_else(|| {
                    self.audio_devices
                        .iter()
                        .find(|d| is_asio || d.supports_output())
                })
                .map(|d| d.id.clone());
        }

        if is_asio {
            self.audio_config.input_device = self.audio_config.output_device.clone();
            if let Some(dev) = self.selected_output_info().cloned() {
                self.audio_config
                    .enabled_input_channels
                    .retain(|&ch| dev.input_channels.iter().any(|c| c.index == ch));
                if self.audio_config.enabled_input_channels.is_empty()
                    && !dev.input_channels.is_empty()
                {
                    self.audio_config.enabled_input_channels = dev
                        .input_channels
                        .iter()
                        .take(2)
                        .map(|c| c.index)
                        .collect();
                }

                self.audio_config
                    .enabled_output_channels
                    .retain(|&ch| dev.output_channels.iter().any(|c| c.index == ch));
                if self.audio_config.enabled_output_channels.is_empty()
                    && !dev.output_channels.is_empty()
                {
                    self.audio_config.enabled_output_channels = dev
                        .output_channels
                        .iter()
                        .take(2)
                        .map(|c| c.index)
                        .collect();
                }
            }
        } else {
            let in_valid = self.audio_config.input_device.as_ref().is_some_and(|id| {
                self.audio_devices
                    .iter()
                    .any(|d| &d.id == id && d.supports_input())
            });
            if !in_valid {
                self.audio_config.input_device = None;
            }
        }

        let rates = self.available_sample_rates();
        if !rates.contains(&self.audio_config.sample_rate) {
            if let Some(&first) = rates.first() {
                self.audio_config.sample_rate = first;
            }
        }

        let sizes = self.available_buffer_sizes();
        if !sizes.contains(&self.audio_config.buffer_size) {
            if let Some(&first) = sizes.first() {
                self.audio_config.buffer_size = first;
            }
        }
    }

    pub fn update(&mut self, msg: SettingsMessage) -> Task<SettingsMessage> {
        match msg {
            SettingsMessage::Save => {
                self.save_current();
                self.modal_open = false;
                self.audio_provider.stop_test_tone();
                self.stop_monitoring();
                self.stop_midi_monitoring();
                Task::none()
            }
            SettingsMessage::Cancel | SettingsMessage::Close => {
                self.on_close();
                Task::none()
            }
            SettingsMessage::MeterTick => {
                if let Some(ref mon) = self.monitor {
                    self.input_peaks = mon.levels().read_and_decay(0.84);
                }
                if let Some(ref midi_mon) = self.midi_monitor {
                    self.midi_in_events = midi_mon.log().snapshot();
                }
                Task::none()
            }
            SettingsMessage::SelectBackend(backend) => {
                self.audio_provider.stop_test_tone();
                self.stop_monitoring();
                self.audio_config.backend = backend;
                if let Ok(def) = self.audio_provider.default_config(backend) {
                    self.audio_config = def;
                }
                self.refresh_audio();
                Task::none()
            }
            SettingsMessage::SelectAsioDriver(choice) => {
                self.audio_provider.stop_test_tone();
                self.stop_monitoring();
                let id = match choice {
                    DeviceChoice::None => None,
                    DeviceChoice::Device { id, .. } => Some(id),
                };
                self.audio_config.output_device = id.clone();
                self.audio_config.input_device = id;
                self.audio_config.enabled_input_channels.clear();
                self.audio_config.enabled_output_channels.clear();
                self.reconcile_audio_config();
                self.validate_audio_status();
                self.restart_monitoring();
                Task::none()
            }
            SettingsMessage::SelectOutputDevice(choice) => {
                self.audio_config.output_device = match choice {
                    DeviceChoice::None => None,
                    DeviceChoice::Device { id, .. } => Some(id),
                };
                self.reconcile_audio_config();
                self.validate_audio_status();
                Task::none()
            }
            SettingsMessage::SelectInputDevice(choice) => {
                self.audio_config.input_device = match choice {
                    DeviceChoice::None => None,
                    DeviceChoice::Device { id, .. } => Some(id),
                };
                self.validate_audio_status();
                self.restart_monitoring();
                Task::none()
            }
            SettingsMessage::ToggleInputChannel(index, enabled) => {
                self.audio_config.set_input_channel_enabled(index, enabled);
                self.validate_audio_status();
                Task::none()
            }
            SettingsMessage::ToggleOutputChannel(index, enabled) => {
                self.audio_config.set_output_channel_enabled(index, enabled);
                self.validate_audio_status();
                Task::none()
            }
            SettingsMessage::SelectSampleRate(sr) => {
                self.audio_config.sample_rate = sr;
                self.validate_audio_status();
                Task::none()
            }
            SettingsMessage::SelectBufferSize(bs) => {
                self.audio_config.buffer_size = bs;
                self.validate_audio_status();
                Task::none()
            }
            SettingsMessage::TestAudio => {
                const DURATION_MS: u64 = 700;
                // Release single-client ASIO driver before playing the test tone.
                if self.audio_config.backend == AudioBackendKind::Asio {
                    self.stop_monitoring();
                }
                match self
                    .audio_provider
                    .play_test_tone(&self.audio_config, 440.0, DURATION_MS)
                {
                    Ok(()) => {
                        self.test_tone_gen = self.test_tone_gen.wrapping_add(1);
                        let gen = self.test_tone_gen;
                        self.audio_status = Some("Playing 440 Hz (A4) test tone...".to_string());
                        Task::perform(sleep_ms(DURATION_MS + 250), move |_| {
                            SettingsMessage::TestToneFinished(gen)
                        })
                    }
                    Err(err) => {
                        self.audio_status = Some(format!("Test tone failed: {}", err));
                        if self.audio_config.backend == AudioBackendKind::Asio {
                            self.restart_monitoring();
                        }
                        Task::none()
                    }
                }
            }
            SettingsMessage::TestToneFinished(gen) => {
                if self.test_tone_gen == gen {
                    self.audio_status = None;
                    if self.audio_config.backend == AudioBackendKind::Asio {
                        self.audio_provider.stop_test_tone();
                        self.restart_monitoring();
                    }
                }
                Task::none()
            }
            SettingsMessage::RefreshAudio => {
                self.refresh_audio();
                Task::none()
            }
            SettingsMessage::SelectMidiInput(choice) => {
                self.midi_config.enabled_inputs = match choice {
                    MidiPortChoice::None => Vec::new(),
                    MidiPortChoice::Port { id, .. } => vec![id],
                };
                self.midi_in_events.clear();
                self.midi_status = None;
                self.restart_midi_monitoring();
                Task::none()
            }
            SettingsMessage::SelectMidiOutput(choice) => {
                self.midi_config.enabled_outputs = match choice {
                    MidiPortChoice::None => Vec::new(),
                    MidiPortChoice::Port { id, .. } => vec![id],
                };
                self.midi_status = None;
                Task::none()
            }
            SettingsMessage::TestMidi => {
                let Some(port_id) = self.midi_config.enabled_outputs.first().cloned() else {
                    self.midi_status = Some("Select a MIDI output device first".to_string());
                    return Task::none();
                };
                match self.midi_provider.send_test_note(&port_id) {
                    Ok(records) => {
                        self.midi_status = None;
                        self.midi_out_events.extend(records);
                        if self.midi_out_events.len() > 64 {
                            let excess = self.midi_out_events.len() - 64;
                            self.midi_out_events.drain(0..excess);
                        }
                    }
                    Err(err) => {
                        self.midi_status = Some(format!("MIDI test failed: {}", err));
                    }
                }
                Task::none()
            }
            SettingsMessage::ClearMidiMonitor => {
                if let Some(ref mon) = self.midi_monitor {
                    mon.log().clear();
                }
                self.midi_in_events.clear();
                self.midi_out_events.clear();
                Task::none()
            }
            SettingsMessage::RefreshMidi => {
                self.refresh_midi();
                Task::none()
            }
        }
    }

    fn validate_audio_status(&mut self) {
        self.audio_status =
            validate_config_against_devices(&self.audio_config, &self.audio_devices)
                .err()
                .map(|e| e.to_string());
    }

    fn selected_output_info(&self) -> Option<&DeviceInfo> {
        let id = self.audio_config.output_device.as_ref()?;
        self.audio_devices.iter().find(|d| &d.id == id)
    }

    fn available_sample_rates(&self) -> Vec<SampleRate> {
        if let Some(dev) = self.selected_output_info() {
            if !dev.supported_sample_rates.is_empty() {
                return dev.supported_sample_rates.clone();
            }
        }
        STANDARD_SAMPLE_RATES.iter().copied().map(SampleRate).collect()
    }

    fn available_buffer_sizes(&self) -> Vec<BufferSize> {
        if let Some(dev) = self.selected_output_info() {
            return dev.buffer_size_range.candidate_sizes();
        }
        STANDARD_BUFFER_SIZES.iter().copied().map(BufferSize).collect()
    }

    pub fn view(&self, tab: SettingsTab) -> Element<'_, SettingsMessage> {
        let title = match tab {
            SettingsTab::Audio => "Audio Settings",
            SettingsTab::Midi => "MIDI Settings",
        };

        let mut header_row = row![text(title).size(18), space::horizontal()]
            .spacing(8)
            .align_y(Alignment::Center);

        if tab == SettingsTab::Audio {
            header_row = header_row.push(
                button(text("Test").size(13))
                    .style(button::primary)
                    .padding([4, 10])
                    .on_press(SettingsMessage::TestAudio),
            );
            header_row = header_row.push(
                button(text("Refresh").size(13))
                    .style(button::subtle)
                    .padding([4, 10])
                    .on_press(SettingsMessage::RefreshAudio),
            );
        } else {
            header_row = header_row.push(
                button(text("Test").size(13))
                    .style(button::primary)
                    .padding([4, 10])
                    .on_press(SettingsMessage::TestMidi),
            );
            header_row = header_row.push(
                button(text("Refresh").size(13))
                    .style(button::subtle)
                    .padding([4, 10])
                    .on_press(SettingsMessage::RefreshMidi),
            );
        }

        header_row = header_row.push(
            button(text("×").size(16))
                .style(button::danger)
                .padding([2, 9])
                .on_press(SettingsMessage::Close),
        );

        let body: Element<'_, SettingsMessage> = match tab {
            SettingsTab::Audio => self.audio_settings_view(),
            SettingsTab::Midi => self.midi_settings_view(),
        };

        let dirty = self.has_unsaved_changes(tab);

        let save_btn = button(text("Save").size(14))
            .style(button::primary)
            .padding([6, 16])
            .on_press_maybe(dirty.then_some(SettingsMessage::Save));

        let cancel_btn = button(text("Cancel").size(14))
            .style(button::subtle)
            .padding([6, 14])
            .on_press(SettingsMessage::Cancel);

        let path_footer = text(format!("Config: {}", self.store.location().display()))
            .size(11)
            .color(Color::from_rgb(0.52, 0.54, 0.60));

        let footer_row = row![save_btn, space::horizontal(), cancel_btn]
            .width(Length::Fill)
            .spacing(8)
            .align_y(Alignment::Center);

        container(
            column![
                header_row,
                rule::horizontal(1),
                body,
                rule::horizontal(1),
                footer_row,
                path_footer,
            ]
            .spacing(12)
            .padding(20),
        )
        .width(Length::Fixed(560.0))
        .style(container::bordered_box)
        .into()
    }

    fn audio_settings_view(&self) -> Element<'_, SettingsMessage> {
        let sample_rates = self.available_sample_rates();
        let buffer_sizes = self.available_buffer_sizes();

        let mut body = column![setting_row(
            "Backend",
            pick_list(
                self.backends.clone(),
                Some(self.audio_config.backend),
                SettingsMessage::SelectBackend,
            )
            .width(Length::Fill),
        )]
        .spacing(10);

        if self.audio_config.backend == AudioBackendKind::Asio {
            let driver_choices: Vec<DeviceChoice> = self
                .audio_devices
                .iter()
                .map(|d| DeviceChoice::Device {
                    id: d.id.clone(),
                    label: d.name.clone(),
                })
                .collect();

            let selected_driver = self.audio_config.output_device.as_ref().and_then(|id| {
                driver_choices
                    .iter()
                    .find(|c| matches!(c, DeviceChoice::Device { id: cid, .. } if cid == id))
                    .cloned()
            });

            body = body.push(setting_row(
                "ASIO Driver",
                pick_list(
                    driver_choices,
                    selected_driver,
                    SettingsMessage::SelectAsioDriver,
                )
                .placeholder("No ASIO drivers found")
                .width(Length::Fill),
            ));

            if let Some(dev) = self.selected_output_info() {
                let mut in_col = column![].spacing(6).padding(Padding {
                    top: 0.0,
                    right: 24.0,
                    bottom: 0.0,
                    left: 0.0,
                });
                if dev.input_channels.is_empty() {
                    in_col = in_col.push(text("No input channels").size(13));
                } else {
                    for ch in &dev.input_channels {
                        let idx = ch.index;
                        let checked = self.audio_config.is_input_channel_enabled(idx);
                        let peak = self.input_peaks.get(idx as usize).copied().unwrap_or(0.0);
                        let meter =
                            level_meter_bar(peak_to_meter(peak)).length(Length::Fixed(96.0));
                        let label_box = container(
                            checkbox(checked)
                                .label(ch.name.as_str())
                                .text_size(13)
                                .on_toggle(move |v| SettingsMessage::ToggleInputChannel(idx, v)),
                        )
                        .width(Length::Fill)
                        .clip(true);

                        in_col = in_col.push(
                            row![label_box, meter]
                                .width(Length::Fill)
                                .spacing(10)
                                .align_y(Alignment::Center),
                        );
                    }
                }

                let mut out_col = column![].spacing(6);
                if dev.output_channels.is_empty() {
                    out_col = out_col.push(text("No output channels").size(13));
                } else {
                    for ch in &dev.output_channels {
                        let idx = ch.index;
                        let checked = self.audio_config.is_output_channel_enabled(idx);
                        out_col = out_col.push(
                            checkbox(checked)
                                .label(ch.name.as_str())
                                .text_size(13)
                                .on_toggle(move |v| SettingsMessage::ToggleOutputChannel(idx, v)),
                        );
                    }
                }

                let in_box = container(
                    scrollable(in_col.width(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fixed(96.0)),
                )
                .width(Length::Fill)
                .padding(8)
                .clip(true)
                .style(container::bordered_box);

                let out_box = container(
                    scrollable(out_col.width(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fixed(96.0)),
                )
                .width(Length::Fill)
                .padding(8)
                .style(container::bordered_box);

                body = body.push(setting_row_top("Input Channels", in_box));
                body = body.push(setting_row_top("Output Channels", out_box));
            }
        } else {
            let output_choices: Vec<DeviceChoice> = self
                .audio_devices
                .iter()
                .filter(|d| d.supports_output())
                .map(|d| DeviceChoice::Device {
                    id: d.id.clone(),
                    label: d.to_string(),
                })
                .collect();

            let selected_output = self.audio_config.output_device.as_ref().and_then(|id| {
                output_choices
                    .iter()
                    .find(|c| matches!(c, DeviceChoice::Device { id: cid, .. } if cid == id))
                    .cloned()
            });

            let mut input_choices = vec![DeviceChoice::None];
            input_choices.extend(
                self.audio_devices
                    .iter()
                    .filter(|d| d.supports_input())
                    .map(|d| DeviceChoice::Device {
                        id: d.id.clone(),
                        label: d.to_string(),
                    }),
            );

            let selected_input = self
                .audio_config
                .input_device
                .as_ref()
                .and_then(|id| {
                    input_choices
                        .iter()
                        .find(|c| matches!(c, DeviceChoice::Device { id: cid, .. } if cid == id))
                        .cloned()
                })
                .unwrap_or(DeviceChoice::None);

            body = body.push(setting_row(
                "Output Device",
                pick_list(
                    output_choices,
                    selected_output,
                    SettingsMessage::SelectOutputDevice,
                )
                .placeholder("No output devices found")
                .width(Length::Fill),
            ));
            body = body.push(setting_row(
                "Input Device",
                pick_list(
                    input_choices,
                    Some(selected_input),
                    SettingsMessage::SelectInputDevice,
                )
                .width(Length::Fill),
            ));

            if self.audio_config.input_device.is_some() {
                let mut meters = column![].spacing(4).width(Length::Fill);
                let count = self.input_peaks.len().clamp(1, 2);
                for ch in 0..count {
                    let peak = self.input_peaks.get(ch).copied().unwrap_or(0.0);
                    meters = meters.push(
                        level_meter_bar(peak_to_meter(peak)).length(Length::Fill),
                    );
                }
                body = body.push(setting_row("Input Level", meters));
            }
        }

        body = body.push(setting_row(
            "Sample Rate",
            pick_list(
                sample_rates,
                Some(self.audio_config.sample_rate),
                SettingsMessage::SelectSampleRate,
            )
            .width(Length::Fill),
        ));
        body = body.push(setting_row(
            "Buffer Size",
            pick_list(
                buffer_sizes,
                Some(self.audio_config.buffer_size),
                SettingsMessage::SelectBufferSize,
            )
            .width(Length::Fill),
        ));

        if let Some(status) = &self.audio_status {
            body = body.push(text(status).size(13));
        }

        body.into()
    }

    fn midi_settings_view(&self) -> Element<'_, SettingsMessage> {
        let mut input_choices = vec![MidiPortChoice::None];
        input_choices.extend(self.midi_inputs.iter().map(|p| MidiPortChoice::Port {
            id: p.id.clone(),
            label: p.name.clone(),
        }));

        let selected_input = self
            .midi_config
            .enabled_inputs
            .first()
            .and_then(|id| {
                input_choices
                    .iter()
                    .find(|c| matches!(c, MidiPortChoice::Port { id: cid, .. } if cid == id))
                    .cloned()
            })
            .unwrap_or(MidiPortChoice::None);

        let mut output_choices = vec![MidiPortChoice::None];
        output_choices.extend(self.midi_outputs.iter().map(|p| MidiPortChoice::Port {
            id: p.id.clone(),
            label: p.name.clone(),
        }));

        let selected_output = self
            .midi_config
            .enabled_outputs
            .first()
            .and_then(|id| {
                output_choices
                    .iter()
                    .find(|c| matches!(c, MidiPortChoice::Port { id: cid, .. } if cid == id))
                    .cloned()
            })
            .unwrap_or(MidiPortChoice::None);

        let mut in_log = column![].spacing(4).padding(Padding {
            top: 0.0,
            right: 16.0,
            bottom: 0.0,
            left: 0.0,
        });
        if self.midi_in_events.is_empty() {
            let hint = if self.midi_config.enabled_inputs.is_empty() {
                "No MIDI input selected"
            } else {
                "Waiting for MIDI input (press a key, pad, or knob)..."
            };
            in_log = in_log.push(text(hint).size(12).color(Color::from_rgb(0.6, 0.62, 0.68)));
        } else {
            for ev in self.midi_in_events.iter().rev() {
                in_log = in_log.push(
                    text(&ev.summary)
                        .size(12)
                        .color(Color::from_rgb(0.35, 0.88, 0.56)),
                );
            }
        }

        let mut out_log = column![].spacing(4).padding(Padding {
            top: 0.0,
            right: 16.0,
            bottom: 0.0,
            left: 0.0,
        });
        if self.midi_out_events.is_empty() {
            let hint = if self.midi_config.enabled_outputs.is_empty() {
                "No MIDI output selected"
            } else {
                "Click Test to send an A4 note to this MIDI output..."
            };
            out_log = out_log.push(text(hint).size(12).color(Color::from_rgb(0.6, 0.62, 0.68)));
        } else {
            for ev in self.midi_out_events.iter().rev() {
                out_log = out_log.push(
                    text(&ev.summary)
                        .size(12)
                        .color(Color::from_rgb(0.45, 0.76, 0.98)),
                );
            }
        }

        let in_box = container(
            scrollable(in_log.width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fixed(96.0)),
        )
        .width(Length::Fill)
        .padding(8)
        .clip(true)
        .style(container::bordered_box);

        let out_box = container(
            scrollable(out_log.width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fixed(96.0)),
        )
        .width(Length::Fill)
        .padding(8)
        .clip(true)
        .style(container::bordered_box);

        let clear_row = row![
            space::horizontal(),
            button(text("Clear Monitor").size(12))
                .style(button::subtle)
                .padding([3, 8])
                .on_press(SettingsMessage::ClearMidiMonitor),
        ]
        .width(Length::Fill);

        let mut body = column![
            setting_row(
                "MIDI Input",
                pick_list(
                    input_choices,
                    Some(selected_input),
                    SettingsMessage::SelectMidiInput,
                )
                .width(Length::Fill),
            ),
            setting_row(
                "MIDI Output",
                pick_list(
                    output_choices,
                    Some(selected_output),
                    SettingsMessage::SelectMidiOutput,
                )
                .width(Length::Fill),
            ),
            setting_row_top("Input Monitor", in_box),
            setting_row_top("Output Monitor", out_box),
            clear_row,
        ]
        .spacing(10);

        if let Some(status) = &self.midi_status {
            body = body.push(text(status).size(13));
        }

        body.into()
    }
}

fn peak_to_meter(peak: f32) -> f32 {
    if peak <= 0.000_01 {
        0.0
    } else {
        let db = 20.0 * peak.log10();
        ((db + 60.0) / 60.0).clamp(0.0, 1.0)
    }
}

fn level_meter_bar<'a>(level: f32) -> iced::widget::ProgressBar<'a> {
    let fill_color = if level > 0.90 {
        Color::from_rgb(0.93, 0.27, 0.27)
    } else if level > 0.72 {
        Color::from_rgb(0.96, 0.75, 0.23)
    } else {
        Color::from_rgb(0.21, 0.82, 0.47)
    };

    progress_bar(0.0..=1.0, level)
        .girth(8)
        .style(move |_| progress_bar::Style {
            background: Color::from_rgb(0.14, 0.15, 0.18).into(),
            bar: fill_color.into(),
            border: Border {
                radius: 4.0.into(),
                ..Default::default()
            },
        })
}

fn setting_row<'a>(
    label: &'a str,
    control: impl Into<Element<'a, SettingsMessage>>,
) -> Element<'a, SettingsMessage> {
    row![
        text(label).size(14).width(Length::Fixed(130.0)),
        control.into(),
    ]
    .width(Length::Fill)
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn setting_row_top<'a>(
    label: &'a str,
    control: impl Into<Element<'a, SettingsMessage>>,
) -> Element<'a, SettingsMessage> {
    row![
        text(label).size(14).width(Length::Fixed(130.0)),
        control.into(),
    ]
    .width(Length::Fill)
    .spacing(12)
    .align_y(Alignment::Start)
    .into()
}

fn sleep_ms(ms: u64) -> impl Future<Output = ()> {
    struct Delay {
        done: Arc<AtomicBool>,
        waker: Arc<Mutex<Option<Waker>>>,
        started: bool,
        ms: u64,
    }

    impl Future for Delay {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.done.load(Ordering::Acquire) {
                return Poll::Ready(());
            }
            *self.waker.lock().unwrap() = Some(cx.waker().clone());
            if !self.started {
                self.started = true;
                let done = Arc::clone(&self.done);
                let waker = Arc::clone(&self.waker);
                let ms = self.ms;
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(ms));
                    done.store(true, Ordering::Release);
                    if let Some(w) = waker.lock().unwrap().take() {
                        w.wake();
                    }
                });
            }
            Poll::Pending
        }
    }

    Delay {
        done: Arc::new(AtomicBool::new(false)),
        waker: Arc::new(Mutex::new(None)),
        started: false,
        ms,
    }
}

impl Controllable for SettingsState {
    type Event = SettingsMessage;

    fn describe(&self) -> ComponentDescription {
        ComponentDescription::new(
            "Audio and MIDI interface settings (WASAPI/ASIO drivers, channels, sample rate, buffer size, MIDI ports, test diagnostics, and persistence)",
            vec![
                ActionSpec::new(
                    "settings.audio.select_backend",
                    "Select audio backend. Args: { backend: 'wasapi' | 'asio' | 'core_audio' | 'alsa' | 'jack' }",
                ),
                ActionSpec::new(
                    "settings.audio.select_asio_driver",
                    "Select ASIO driver by name. Args: { driver: string }",
                ),
                ActionSpec::new(
                    "settings.audio.select_output_device",
                    "Select output device by name (or null). Args: { device: string | null }",
                ),
                ActionSpec::new(
                    "settings.audio.select_input_device",
                    "Select input device by name (or null). Args: { device: string | null }",
                ),
                ActionSpec::new(
                    "settings.audio.toggle_input_channel",
                    "Enable or disable an ASIO input channel. Args: { index: u16, enabled: bool }",
                ),
                ActionSpec::new(
                    "settings.audio.toggle_output_channel",
                    "Enable or disable an ASIO output channel. Args: { index: u16, enabled: bool }",
                ),
                ActionSpec::new(
                    "settings.audio.set_sample_rate",
                    "Set audio sample rate in Hz. Args: { rate: u32 }",
                ),
                ActionSpec::new(
                    "settings.audio.set_buffer_size",
                    "Set audio buffer size in samples. Args: { size: u32 }",
                ),
                ActionSpec::new(
                    "settings.audio.test",
                    "Play a 440 Hz (A4) test tone on the active audio output",
                ),
                ActionSpec::new(
                    "settings.audio.refresh",
                    "Re-scan audio backends and devices",
                ),
                ActionSpec::new(
                    "settings.midi.select_input",
                    "Select MIDI input port by name (or null). Args: { port: string | null }",
                ),
                ActionSpec::new(
                    "settings.midi.select_output",
                    "Select MIDI output port by name (or null). Args: { port: string | null }",
                ),
                ActionSpec::new(
                    "settings.midi.test",
                    "Send an A4 MIDI test note to the selected MIDI output",
                ),
                ActionSpec::new(
                    "settings.midi.clear_monitor",
                    "Clear live MIDI input and output monitor logs",
                ),
                ActionSpec::new(
                    "settings.midi.refresh",
                    "Re-scan MIDI input and output ports",
                ),
                ActionSpec::new(
                    "settings.save",
                    "Save Audio and MIDI settings to settings.json",
                ),
                ActionSpec::new(
                    "settings.cancel",
                    "Discard unsaved Audio and MIDI settings changes",
                ),
            ],
        )
    }

    fn state(&self) -> Value {
        let devices: Vec<Value> = self
            .audio_devices
            .iter()
            .map(|d| {
                json!({
                    "id": d.id,
                    "name": d.name,
                    "is_default": d.is_default,
                    "supports_input": d.supports_input(),
                    "supports_output": d.supports_output(),
                    "input_channels": d.input_channels.iter().map(|c| json!({ "index": c.index, "name": c.name })).collect::<Vec<_>>(),
                    "output_channels": d.output_channels.iter().map(|c| json!({ "index": c.index, "name": c.name })).collect::<Vec<_>>(),
                    "supported_sample_rates": d.supported_sample_rates,
                })
            })
            .collect();

        json!({
            "active_tab": match self.active_tab {
                SettingsTab::Audio => "audio",
                SettingsTab::Midi => "midi",
            },
            "can_save_audio": self.has_unsaved_changes(SettingsTab::Audio),
            "can_save_midi": self.has_unsaved_changes(SettingsTab::Midi),
            "config_path": self.store.location().display().to_string(),
            "audio": {
                "config": self.audio_config,
                "backends": self.backends,
                "devices": devices,
                "available_sample_rates": self.available_sample_rates(),
                "available_buffer_sizes": self.available_buffer_sizes(),
                "status": self.audio_status,
            },
            "midi": {
                "config": self.midi_config,
                "inputs": self.midi_inputs.iter().map(|p| &p.name).collect::<Vec<_>>(),
                "outputs": self.midi_outputs.iter().map(|p| &p.name).collect::<Vec<_>>(),
                "recent_in": self.midi_in_events.iter().rev().take(8).map(|e| &e.summary).collect::<Vec<_>>(),
                "recent_out": self.midi_out_events.iter().rev().take(8).map(|e| &e.summary).collect::<Vec<_>>(),
                "status": self.midi_status,
            }
        })
    }

    fn parse_action(&self, action: Action) -> Result<Self::Event, ControlError> {
        match action.id.0.as_str() {
            "settings.audio.select_backend" => {
                let raw = action
                    .args
                    .get("backend")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected string field 'backend'".into())
                    })?;
                let backend = match raw.trim().to_ascii_lowercase().as_str() {
                    "wasapi" => AudioBackendKind::Wasapi,
                    "asio" => AudioBackendKind::Asio,
                    "core_audio" | "coreaudio" => AudioBackendKind::CoreAudio,
                    "alsa" => AudioBackendKind::Alsa,
                    "jack" => AudioBackendKind::Jack,
                    other => {
                        return Err(ControlError::InvalidArgs(format!(
                            "unknown backend '{}'",
                            other
                        )))
                    }
                };
                if !self.backends.contains(&backend) {
                    return Err(ControlError::InvalidArgs(format!(
                        "backend '{}' is not available on this host",
                        backend
                    )));
                }
                Ok(SettingsMessage::SelectBackend(backend))
            }
            "settings.audio.select_asio_driver" => {
                let name = action
                    .args
                    .get("driver")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected string field 'driver'".into())
                    })?;
                let dev = self
                    .audio_devices
                    .iter()
                    .find(|d| d.name == name || d.id.0 == name)
                    .ok_or_else(|| {
                        ControlError::InvalidArgs(format!("ASIO driver '{}' not found", name))
                    })?;
                Ok(SettingsMessage::SelectAsioDriver(DeviceChoice::Device {
                    id: dev.id.clone(),
                    label: dev.name.clone(),
                }))
            }
            "settings.audio.select_output_device" => {
                let choice = match action.args.get("device") {
                    None | Some(Value::Null) => DeviceChoice::None,
                    Some(Value::String(name)) => {
                        let dev = self
                            .audio_devices
                            .iter()
                            .find(|d| d.supports_output() && (d.name == *name || d.id.0 == *name))
                            .ok_or_else(|| {
                                ControlError::InvalidArgs(format!(
                                    "output device '{}' not found",
                                    name
                                ))
                            })?;
                        DeviceChoice::Device {
                            id: dev.id.clone(),
                            label: dev.to_string(),
                        }
                    }
                    _ => {
                        return Err(ControlError::InvalidArgs(
                            "expected string or null for 'device'".into(),
                        ))
                    }
                };
                Ok(SettingsMessage::SelectOutputDevice(choice))
            }
            "settings.audio.select_input_device" => {
                let choice = match action.args.get("device") {
                    None | Some(Value::Null) => DeviceChoice::None,
                    Some(Value::String(name)) => {
                        let dev = self
                            .audio_devices
                            .iter()
                            .find(|d| d.supports_input() && (d.name == *name || d.id.0 == *name))
                            .ok_or_else(|| {
                                ControlError::InvalidArgs(format!(
                                    "input device '{}' not found",
                                    name
                                ))
                            })?;
                        DeviceChoice::Device {
                            id: dev.id.clone(),
                            label: dev.to_string(),
                        }
                    }
                    _ => {
                        return Err(ControlError::InvalidArgs(
                            "expected string or null for 'device'".into(),
                        ))
                    }
                };
                Ok(SettingsMessage::SelectInputDevice(choice))
            }
            "settings.audio.toggle_input_channel" => {
                let index = action
                    .args
                    .get("index")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected integer field 'index'".into())
                    })? as u16;
                let enabled = action
                    .args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected boolean field 'enabled'".into())
                    })?;
                Ok(SettingsMessage::ToggleInputChannel(index, enabled))
            }
            "settings.audio.toggle_output_channel" => {
                let index = action
                    .args
                    .get("index")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected integer field 'index'".into())
                    })? as u16;
                let enabled = action
                    .args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected boolean field 'enabled'".into())
                    })?;
                Ok(SettingsMessage::ToggleOutputChannel(index, enabled))
            }
            "settings.audio.set_sample_rate" => {
                let rate = action
                    .args
                    .get("rate")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected integer field 'rate'".into())
                    })? as u32;
                let sr = SampleRate(rate);
                let available = self.available_sample_rates();
                if !available.contains(&sr) {
                    return Err(ControlError::InvalidArgs(format!(
                        "unsupported sample rate {}; available: {:?}",
                        rate,
                        available.iter().map(|r| r.0).collect::<Vec<_>>()
                    )));
                }
                Ok(SettingsMessage::SelectSampleRate(sr))
            }
            "settings.audio.set_buffer_size" => {
                let size = action
                    .args
                    .get("size")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| {
                        ControlError::InvalidArgs("expected integer field 'size'".into())
                    })? as u32;
                let bs = BufferSize(size);
                let available = self.available_buffer_sizes();
                if !available.contains(&bs) {
                    return Err(ControlError::InvalidArgs(format!(
                        "unsupported buffer size {}; available: {:?}",
                        size,
                        available.iter().map(|b| b.0).collect::<Vec<_>>()
                    )));
                }
                Ok(SettingsMessage::SelectBufferSize(bs))
            }
            "settings.audio.test" => Ok(SettingsMessage::TestAudio),
            "settings.audio.refresh" => Ok(SettingsMessage::RefreshAudio),
            "settings.midi.select_input" => {
                let choice = match action.args.get("port") {
                    None | Some(Value::Null) => MidiPortChoice::None,
                    Some(Value::String(name)) => {
                        let port = self
                            .midi_inputs
                            .iter()
                            .find(|p| p.name == *name || p.id.0 == *name)
                            .ok_or_else(|| {
                                ControlError::InvalidArgs(format!(
                                    "MIDI input port '{}' not found",
                                    name
                                ))
                            })?;
                        MidiPortChoice::Port {
                            id: port.id.clone(),
                            label: port.name.clone(),
                        }
                    }
                    _ => {
                        return Err(ControlError::InvalidArgs(
                            "expected string or null for 'port'".into(),
                        ))
                    }
                };
                Ok(SettingsMessage::SelectMidiInput(choice))
            }
            "settings.midi.select_output" => {
                let choice = match action.args.get("port") {
                    None | Some(Value::Null) => MidiPortChoice::None,
                    Some(Value::String(name)) => {
                        let port = self
                            .midi_outputs
                            .iter()
                            .find(|p| p.name == *name || p.id.0 == *name)
                            .ok_or_else(|| {
                                ControlError::InvalidArgs(format!(
                                    "MIDI output port '{}' not found",
                                    name
                                ))
                            })?;
                        MidiPortChoice::Port {
                            id: port.id.clone(),
                            label: port.name.clone(),
                        }
                    }
                    _ => {
                        return Err(ControlError::InvalidArgs(
                            "expected string or null for 'port'".into(),
                        ))
                    }
                };
                Ok(SettingsMessage::SelectMidiOutput(choice))
            }
            "settings.midi.test" => Ok(SettingsMessage::TestMidi),
            "settings.midi.clear_monitor" => Ok(SettingsMessage::ClearMidiMonitor),
            "settings.midi.refresh" => Ok(SettingsMessage::RefreshMidi),
            "settings.save" => Ok(SettingsMessage::Save),
            "settings.cancel" => Ok(SettingsMessage::Cancel),
            _ => Err(ControlError::UnknownAction(action.id)),
        }
    }
}
