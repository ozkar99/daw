use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use audio_settings::{
    AudioBackendKind, AudioConfig, AudioDeviceProvider, BufferSize, CpalAudioProvider, DeviceId,
    DeviceInfo, InputMonitorHandle, SampleRate, STANDARD_BUFFER_SIZES, STANDARD_SAMPLE_RATES,
};
use iced::widget::{
    button, checkbox, column, container, pick_list, progress_bar, row, rule, scrollable, space,
    text,
};
use iced::{Alignment, Border, Color, Element, Length, Padding, Task};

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

#[derive(Debug, Clone)]
pub enum SettingsMessage {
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
    Close,
}

pub struct SettingsState {
    audio_provider: Box<dyn AudioDeviceProvider>,
    pub backends: Vec<AudioBackendKind>,
    pub audio_devices: Vec<DeviceInfo>,
    pub audio_config: AudioConfig,
    pub audio_status: Option<String>,
    test_tone_gen: u64,
    monitor: Option<InputMonitorHandle>,
    input_peaks: Vec<f32>,
    modal_open: bool,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self::new(Box::new(CpalAudioProvider::new()))
    }
}

impl SettingsState {
    pub fn new(audio_provider: Box<dyn AudioDeviceProvider>) -> Self {
        let backends = audio_provider.available_backends();
        let initial_backend = backends
            .first()
            .copied()
            .unwrap_or(AudioBackendKind::Wasapi);

        let audio_config = audio_provider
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

        let mut state = Self {
            audio_provider,
            backends,
            audio_devices: Vec::new(),
            audio_config,
            audio_status: None,
            test_tone_gen: 0,
            monitor: None,
            input_peaks: Vec::new(),
            modal_open: false,
        };
        state.refresh_audio();
        state
    }

    pub fn on_open(&mut self) {
        self.modal_open = true;
        self.refresh_audio();
    }

    pub fn on_close(&mut self) {
        self.modal_open = false;
        self.stop_monitoring();
    }

    fn stop_monitoring(&mut self) {
        self.monitor = None;
        self.input_peaks.clear();
    }

    fn restart_monitoring(&mut self) {
        self.stop_monitoring();
        if !self.modal_open {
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

    pub fn refresh_audio(&mut self) {
        // Release active ASIO/WASAPI monitor before enumerating devices.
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
            SettingsMessage::Close => {
                self.on_close();
                Task::none()
            }
            SettingsMessage::MeterTick => {
                if let Some(ref mon) = self.monitor {
                    self.input_peaks = mon.levels().read_and_decay(0.84);
                }
                Task::none()
            }
            SettingsMessage::SelectBackend(backend) => {
                self.stop_monitoring();
                self.audio_config.backend = backend;
                if let Ok(def) = self.audio_provider.default_config(backend) {
                    self.audio_config = def;
                }
                self.refresh_audio();
                Task::none()
            }
            SettingsMessage::SelectAsioDriver(choice) => {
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
                        Task::perform(sleep_ms(DURATION_MS + 120), move |_| {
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
                        self.restart_monitoring();
                    }
                }
                Task::none()
            }
            SettingsMessage::RefreshAudio => {
                self.refresh_audio();
                Task::none()
            }
        }
    }

    fn validate_audio_status(&mut self) {
        self.audio_status = self
            .audio_provider
            .validate_config(&self.audio_config)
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

    pub fn view(&self) -> Element<'_, SettingsMessage> {
        let header = row![
            text("Audio Settings").size(18),
            space::horizontal(),
            button(text("Test").size(13))
                .style(button::primary)
                .padding([4, 10])
                .on_press(SettingsMessage::TestAudio),
            button(text("Refresh").size(13))
                .style(button::subtle)
                .padding([4, 10])
                .on_press(SettingsMessage::RefreshAudio),
            button(text("×").size(16))
                .style(button::danger)
                .padding([2, 9])
                .on_press(SettingsMessage::Close),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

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

        container(
            column![header, rule::horizontal(1), body]
                .spacing(14)
                .padding(20),
        )
        .width(Length::Fixed(560.0))
        .style(container::bordered_box)
        .into()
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
