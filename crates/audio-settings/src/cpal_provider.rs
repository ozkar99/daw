use std::collections::{BTreeSet, HashMap};
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, HostId, Sample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};

use crate::meter::{InputMeterLevels, InputMonitorHandle};
use crate::provider::AudioDeviceProvider;
use crate::types::{
    default_channel_labels, AudioBackendKind, AudioConfig, AudioSettingsError, BufferSize,
    BufferSizeRange, DeviceDirection, DeviceId, DeviceInfo, SampleRate, STANDARD_SAMPLE_RATES,
};

struct ActiveCpalTone {
    cancel: Arc<(Mutex<bool>, Condvar)>,
    worker: JoinHandle<()>,
}

static ACTIVE_CPAL_TONE: Mutex<Option<ActiveCpalTone>> = Mutex::new(None);

fn stop_cpal_test_tone() {
    let prev = ACTIVE_CPAL_TONE.lock().ok().and_then(|mut g| g.take());
    if let Some(active) = prev {
        let (lock, cvar) = &*active.cancel;
        if let Ok(mut cancelled) = lock.lock() {
            *cancelled = true;
            cvar.notify_all();
        }
        let _ = active.worker.join();
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CpalAudioProvider;

impl CpalAudioProvider {
    pub fn new() -> Self {
        Self
    }
}

impl AudioDeviceProvider for CpalAudioProvider {
    fn available_backends(&self) -> Vec<AudioBackendKind> {
        let mut backends: Vec<AudioBackendKind> = cpal::available_hosts()
            .into_iter()
            .filter_map(host_id_to_backend)
            .collect();
        #[cfg(target_os = "windows")]
        if !backends.contains(&AudioBackendKind::Asio) {
            backends.push(AudioBackendKind::Asio);
        }
        backends
    }

    fn list_devices(&self, backend: AudioBackendKind) -> Result<Vec<DeviceInfo>, AudioSettingsError> {
        #[cfg(target_os = "windows")]
        if backend == AudioBackendKind::Asio {
            return crate::asio_provider::list_devices();
        }

        let host_id = backend_to_host_id(backend)
            .ok_or(AudioSettingsError::BackendUnavailable(backend))?;
        let host = cpal::host_from_id(host_id)
            .map_err(|_| AudioSettingsError::BackendUnavailable(backend))?;

        let default_out_name = host
            .default_output_device()
            .and_then(|d| d.name().ok());
        let default_in_name = host
            .default_input_device()
            .and_then(|d| d.name().ok());

        let mut by_name: HashMap<String, DeviceInfo> = HashMap::new();
        let mut order: Vec<String> = Vec::new();

        if let Ok(outputs) = host.output_devices() {
            for dev in outputs {
                let Ok(name) = dev.name() else { continue };
                let (channels, rates, buf_range) = inspect_output_device(&dev);
                let is_default = default_out_name.as_deref() == Some(name.as_str());

                if !by_name.contains_key(&name) {
                    order.push(name.clone());
                }
                by_name.insert(
                    name.clone(),
                    DeviceInfo {
                        id: DeviceId(name.clone()),
                        name,
                        backend,
                        direction: DeviceDirection::Output,
                        is_default,
                        max_input_channels: 0,
                        max_output_channels: channels,
                        input_channels: Vec::new(),
                        output_channels: default_channel_labels("Output", channels),
                        supported_sample_rates: rates,
                        buffer_size_range: buf_range,
                    },
                );
            }
        }

        if let Ok(inputs) = host.input_devices() {
            for dev in inputs {
                let Ok(name) = dev.name() else { continue };
                let (channels, rates, buf_range) = inspect_input_device(&dev);
                let is_default = default_in_name.as_deref() == Some(name.as_str());

                if let Some(existing) = by_name.get_mut(&name) {
                    existing.direction = DeviceDirection::Duplex;
                    existing.max_input_channels = channels;
                    existing.input_channels = default_channel_labels("Input", channels);
                    existing.is_default |= is_default;
                    merge_sample_rates(&mut existing.supported_sample_rates, &rates);
                    if existing.buffer_size_range == BufferSizeRange::Unknown {
                        existing.buffer_size_range = buf_range;
                    }
                } else {
                    order.push(name.clone());
                    by_name.insert(
                        name.clone(),
                        DeviceInfo {
                            id: DeviceId(name.clone()),
                            name,
                            backend,
                            direction: DeviceDirection::Input,
                            is_default,
                            max_input_channels: channels,
                            max_output_channels: 0,
                            input_channels: default_channel_labels("Input", channels),
                            output_channels: Vec::new(),
                            supported_sample_rates: rates,
                            buffer_size_range: buf_range,
                        },
                    );
                }
            }
        }

        let devices = order
            .into_iter()
            .filter_map(|name| by_name.remove(&name))
            .collect();
        Ok(devices)
    }

    fn default_config(&self, backend: AudioBackendKind) -> Result<AudioConfig, AudioSettingsError> {
        #[cfg(target_os = "windows")]
        if backend == AudioBackendKind::Asio {
            return crate::asio_provider::default_config();
        }

        let host_id = backend_to_host_id(backend)
            .ok_or(AudioSettingsError::BackendUnavailable(backend))?;
        let host = cpal::host_from_id(host_id)
            .map_err(|_| AudioSettingsError::BackendUnavailable(backend))?;

        let default_out = host.default_output_device();
        let default_in = host.default_input_device();

        let output_device = default_out
            .as_ref()
            .and_then(|d| d.name().ok())
            .map(DeviceId);
        let input_device = default_in
            .as_ref()
            .and_then(|d| d.name().ok())
            .map(DeviceId);

        let sample_rate = default_out
            .as_ref()
            .and_then(|d| d.default_output_config().ok())
            .map(|cfg| SampleRate(cfg.sample_rate().0))
            .unwrap_or(SampleRate(48_000));

        let buffer_size = default_out
            .as_ref()
            .and_then(|d| d.default_output_config().ok())
            .map(|cfg| match *cfg.buffer_size() {
                SupportedBufferSize::Range { min, max } => {
                    if 256 >= min && 256 <= max {
                        BufferSize(256)
                    } else {
                        BufferSize(min)
                    }
                }
                SupportedBufferSize::Unknown => BufferSize(256),
            })
            .unwrap_or(BufferSize(256));

        let out_ch = default_out
            .as_ref()
            .and_then(|d| d.default_output_config().ok())
            .map(|cfg| cfg.channels())
            .unwrap_or(2);
        let in_ch = default_in
            .as_ref()
            .and_then(|d| d.default_input_config().ok())
            .map(|cfg| cfg.channels())
            .unwrap_or(0);

        Ok(AudioConfig {
            backend,
            output_device,
            input_device,
            enabled_input_channels: (0..in_ch.min(2)).collect(),
            enabled_output_channels: (0..out_ch.min(2)).collect(),
            sample_rate,
            buffer_size,
        })
    }

    fn validate_config(&self, config: &AudioConfig) -> Result<(), AudioSettingsError> {
        let devices = self.list_devices(config.backend)?;
        crate::types::validate_config_against_devices(config, &devices)
    }

    fn play_test_tone(
        &self,
        config: &AudioConfig,
        frequency_hz: f32,
        duration_ms: u64,
    ) -> Result<(), AudioSettingsError> {
        #[cfg(target_os = "windows")]
        if config.backend == AudioBackendKind::Asio {
            stop_cpal_test_tone();
            return crate::asio_provider::play_test_tone(config, frequency_hz, duration_ms);
        }

        self.stop_test_tone();

        let config = config.clone();
        let cancel = Arc::new((Mutex::new(false), Condvar::new()));
        let cancel_worker = Arc::clone(&cancel);
        let (tx, rx) = mpsc::sync_channel::<Result<(), AudioSettingsError>>(1);

        let worker = thread::spawn(move || {
            let res = run_test_tone_stream(&config, frequency_hz, duration_ms, &cancel_worker, &tx);
            if let Err(err) = res {
                let _ = tx.send(Err(err));
            }
        });

        match rx.recv() {
            Ok(Ok(())) => {
                if let Ok(mut guard) = ACTIVE_CPAL_TONE.lock() {
                    *guard = Some(ActiveCpalTone { cancel, worker });
                } else {
                    let _ = worker.join();
                }
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(AudioSettingsError::QueryFailed(
                    "test tone thread exited unexpectedly".into(),
                ))
            }
        }
    }

    fn stop_test_tone(&self) {
        stop_cpal_test_tone();
        #[cfg(target_os = "windows")]
        crate::asio_provider::stop_test_tone();
    }

    fn start_input_monitor(
        &self,
        config: &AudioConfig,
    ) -> Result<InputMonitorHandle, AudioSettingsError> {
        #[cfg(target_os = "windows")]
        if config.backend == AudioBackendKind::Asio {
            return crate::asio_provider::start_input_monitor(config);
        }

        let Some(ref target_id) = config.input_device else {
            return Err(AudioSettingsError::QueryFailed(
                "No input device selected".into(),
            ));
        };

        let config = config.clone();
        let target_id = target_id.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (tx, rx) = mpsc::sync_channel::<Result<Arc<InputMeterLevels>, AudioSettingsError>>(1);

        let worker = thread::spawn(move || {
            if let Err(err) = run_cpal_input_monitor(&config, &target_id, &stop_worker, &tx) {
                let _ = tx.send(Err(err));
            }
        });

        match rx.recv() {
            Ok(Ok(levels)) => Ok(InputMonitorHandle::new(levels, stop, worker)),
            Ok(Err(err)) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                Err(AudioSettingsError::QueryFailed(
                    "input monitor thread exited unexpectedly".into(),
                ))
            }
        }
    }
}

fn run_cpal_input_monitor(
    config: &AudioConfig,
    target_id: &DeviceId,
    stop: &AtomicBool,
    ready_tx: &mpsc::SyncSender<Result<Arc<InputMeterLevels>, AudioSettingsError>>,
) -> Result<(), AudioSettingsError> {
    let host_id = backend_to_host_id(config.backend)
        .ok_or(AudioSettingsError::BackendUnavailable(config.backend))?;
    let host = cpal::host_from_id(host_id)
        .map_err(|_| AudioSettingsError::BackendUnavailable(config.backend))?;

    let device = host
        .input_devices()
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))?
        .find(|d| d.name().ok().as_deref() == Some(target_id.0.as_str()))
        .ok_or_else(|| AudioSettingsError::DeviceNotFound(target_id.clone()))?;

    let default_cfg = device
        .default_input_config()
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))?;

    let sample_format = default_cfg.sample_format();
    let stream_cfg: StreamConfig = default_cfg.into();
    let channels = stream_cfg.channels as usize;
    let levels = Arc::new(InputMeterLevels::new(channels));

    let stream = match sample_format {
        SampleFormat::F32 => build_input_meter_stream::<f32>(&device, &stream_cfg, channels, Arc::clone(&levels))?,
        SampleFormat::I16 => build_input_meter_stream::<i16>(&device, &stream_cfg, channels, Arc::clone(&levels))?,
        SampleFormat::I32 => build_input_meter_stream::<i32>(&device, &stream_cfg, channels, Arc::clone(&levels))?,
        SampleFormat::U16 => build_input_meter_stream::<u16>(&device, &stream_cfg, channels, Arc::clone(&levels))?,
        SampleFormat::F64 => build_input_meter_stream::<f64>(&device, &stream_cfg, channels, Arc::clone(&levels))?,
        other => {
            return Err(AudioSettingsError::QueryFailed(format!(
                "unsupported input sample format: {:?}",
                other
            )));
        }
    };

    stream
        .play()
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))?;

    let _ = ready_tx.send(Ok(levels));
    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(20));
    }
    drop(stream);
    Ok(())
}

fn build_input_meter_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    levels: Arc<InputMeterLevels>,
) -> Result<cpal::Stream, AudioSettingsError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                if channels == 0 {
                    return;
                }
                let mut block_peaks = [0.0_f32; 32];
                let ch_limit = channels.min(block_peaks.len());
                for frame in data.chunks(channels) {
                    for ch in 0..ch_limit {
                        let s = f32::from_sample(frame[ch]).abs();
                        if s > block_peaks[ch] {
                            block_peaks[ch] = s;
                        }
                    }
                }
                for (ch, &peak) in block_peaks.iter().enumerate().take(ch_limit) {
                    levels.push_peak(ch, peak);
                }
            },
            |err| eprintln!("input monitor stream error: {}", err),
            None,
        )
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))
}

fn run_test_tone_stream(
    config: &AudioConfig,
    frequency_hz: f32,
    duration_ms: u64,
    cancel: &(Mutex<bool>, Condvar),
    ready_tx: &mpsc::SyncSender<Result<(), AudioSettingsError>>,
) -> Result<(), AudioSettingsError> {
    let host_id = backend_to_host_id(config.backend)
        .ok_or(AudioSettingsError::BackendUnavailable(config.backend))?;
    let host = cpal::host_from_id(host_id)
        .map_err(|_| AudioSettingsError::BackendUnavailable(config.backend))?;

    let device = match &config.output_device {
        Some(target_id) => host
            .output_devices()
            .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))?
            .find(|d| d.name().ok().as_deref() == Some(target_id.0.as_str()))
            .ok_or_else(|| AudioSettingsError::DeviceNotFound(target_id.clone()))?,
        None => host
            .default_output_device()
            .ok_or_else(|| AudioSettingsError::QueryFailed("no default output device".into()))?,
    };

    let default_cfg = device
        .default_output_config()
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))?;

    let sample_format = default_cfg.sample_format();
    let mut stream_cfg: StreamConfig = default_cfg.clone().into();

    // Honor requested sample rate if supported by the device.
    let target_sr = config.sample_rate.0;
    let sr_supported = device
        .supported_output_configs()
        .ok()
        .map(|mut cfgs| {
            cfgs.any(|c| {
                c.sample_format() == sample_format
                    && c.channels() == stream_cfg.channels
                    && target_sr >= c.min_sample_rate().0
                    && target_sr <= c.max_sample_rate().0
            })
        })
        .unwrap_or(false);
    if sr_supported {
        stream_cfg.sample_rate = cpal::SampleRate(target_sr);
    }

    // Honor requested buffer size if within the device's reported range.
    if let SupportedBufferSize::Range { min, max } = *default_cfg.buffer_size() {
        let req = config.buffer_size.0;
        if req >= min && req <= max {
            stream_cfg.buffer_size = cpal::BufferSize::Fixed(req);
        }
    }

    let sample_rate = stream_cfg.sample_rate.0 as f32;
    let channels = stream_cfg.channels as usize;
    let total_frames = ((sample_rate * (duration_ms as f32 / 1000.0)).round() as u64).max(1);

    let stream = match sample_format {
        SampleFormat::F32 => build_sine_stream::<f32>(
            &device,
            &stream_cfg,
            channels,
            sample_rate,
            frequency_hz,
            total_frames,
        )?,
        SampleFormat::I16 => build_sine_stream::<i16>(
            &device,
            &stream_cfg,
            channels,
            sample_rate,
            frequency_hz,
            total_frames,
        )?,
        SampleFormat::I32 => build_sine_stream::<i32>(
            &device,
            &stream_cfg,
            channels,
            sample_rate,
            frequency_hz,
            total_frames,
        )?,
        SampleFormat::U16 => build_sine_stream::<u16>(
            &device,
            &stream_cfg,
            channels,
            sample_rate,
            frequency_hz,
            total_frames,
        )?,
        SampleFormat::F64 => build_sine_stream::<f64>(
            &device,
            &stream_cfg,
            channels,
            sample_rate,
            frequency_hz,
            total_frames,
        )?,
        other => {
            return Err(AudioSettingsError::QueryFailed(format!(
                "unsupported sample format: {:?}",
                other
            )));
        }
    };

    stream
        .play()
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))?;

    let _ = ready_tx.send(Ok(()));
    let (lock, cvar) = cancel;
    if let Ok(guard) = lock.lock() {
        if !*guard {
            let _ = cvar.wait_timeout(guard, Duration::from_millis(duration_ms + 80));
        }
    }
    drop(stream);
    Ok(())
}

fn build_sine_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    sample_rate: f32,
    frequency_hz: f32,
    total_frames: u64,
) -> Result<cpal::Stream, AudioSettingsError>
where
    T: SizedSample + FromSample<f32>,
{
    let mut frame_idx: u64 = 0;
    let fade_in_frames = (sample_rate * 0.02).max(1.0);
    let fade_out_frames = (sample_rate * 0.04).max(1.0);
    let amplitude = 0.22_f32;

    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                for frame in data.chunks_mut(channels.max(1)) {
                    let val = if frame_idx < total_frames {
                        let t = frame_idx as f32 / sample_rate;
                        let env_in = (frame_idx as f32 / fade_in_frames).min(1.0);
                        let rem = total_frames.saturating_sub(frame_idx) as f32;
                        let env_out = (rem / fade_out_frames).min(1.0);
                        (t * frequency_hz * TAU).sin() * amplitude * env_in * env_out
                    } else {
                        0.0
                    };
                    frame_idx = frame_idx.saturating_add(1);
                    let sample = T::from_sample(val);
                    for ch in frame.iter_mut() {
                        *ch = sample;
                    }
                }
            },
            |err| eprintln!("test tone stream error: {}", err),
            None,
        )
        .map_err(|e| AudioSettingsError::QueryFailed(e.to_string()))
}

fn inspect_output_device(dev: &cpal::Device) -> (u16, Vec<SampleRate>, BufferSizeRange) {
    let mut max_ch = 0u16;
    let mut rates = BTreeSet::new();
    let mut buf_range = BufferSizeRange::Unknown;

    if let Ok(default_cfg) = dev.default_output_config() {
        max_ch = max_ch.max(default_cfg.channels());
        rates.insert(SampleRate(default_cfg.sample_rate().0));
        buf_range = merge_buffer_range(buf_range, *default_cfg.buffer_size());
    }

    if let Ok(configs) = dev.supported_output_configs() {
        for cfg in configs {
            max_ch = max_ch.max(cfg.channels());
            let min_sr = cfg.min_sample_rate().0;
            let max_sr = cfg.max_sample_rate().0;
            for &std_sr in STANDARD_SAMPLE_RATES {
                if std_sr >= min_sr && std_sr <= max_sr {
                    rates.insert(SampleRate(std_sr));
                }
            }
            buf_range = merge_buffer_range(buf_range, *cfg.buffer_size());
        }
    }

    (max_ch, rates.into_iter().collect(), buf_range)
}

fn inspect_input_device(dev: &cpal::Device) -> (u16, Vec<SampleRate>, BufferSizeRange) {
    let mut max_ch = 0u16;
    let mut rates = BTreeSet::new();
    let mut buf_range = BufferSizeRange::Unknown;

    if let Ok(default_cfg) = dev.default_input_config() {
        max_ch = max_ch.max(default_cfg.channels());
        rates.insert(SampleRate(default_cfg.sample_rate().0));
        buf_range = merge_buffer_range(buf_range, *default_cfg.buffer_size());
    }

    if let Ok(configs) = dev.supported_input_configs() {
        for cfg in configs {
            max_ch = max_ch.max(cfg.channels());
            let min_sr = cfg.min_sample_rate().0;
            let max_sr = cfg.max_sample_rate().0;
            for &std_sr in STANDARD_SAMPLE_RATES {
                if std_sr >= min_sr && std_sr <= max_sr {
                    rates.insert(SampleRate(std_sr));
                }
            }
            buf_range = merge_buffer_range(buf_range, *cfg.buffer_size());
        }
    }

    (max_ch, rates.into_iter().collect(), buf_range)
}

fn merge_buffer_range(current: BufferSizeRange, cpal_range: SupportedBufferSize) -> BufferSizeRange {
    let incoming = match cpal_range {
        SupportedBufferSize::Range { min, max } if min == max => BufferSizeRange::Fixed(min),
        SupportedBufferSize::Range { min, max } => BufferSizeRange::Range { min, max },
        SupportedBufferSize::Unknown => BufferSizeRange::Unknown,
    };

    match (current, incoming) {
        (BufferSizeRange::Unknown, other) => other,
        (existing, BufferSizeRange::Unknown) => existing,
        (BufferSizeRange::Range { min: a, max: b }, BufferSizeRange::Range { min: c, max: d }) => {
            BufferSizeRange::Range {
                min: a.min(c),
                max: b.max(d),
            }
        }
        (BufferSizeRange::Fixed(a), BufferSizeRange::Fixed(b)) if a == b => {
            BufferSizeRange::Fixed(a)
        }
        (BufferSizeRange::Fixed(a), BufferSizeRange::Fixed(b)) => BufferSizeRange::Range {
            min: a.min(b),
            max: a.max(b),
        },
        (BufferSizeRange::Range { min, max }, BufferSizeRange::Fixed(v))
        | (BufferSizeRange::Fixed(v), BufferSizeRange::Range { min, max }) => {
            BufferSizeRange::Range {
                min: min.min(v),
                max: max.max(v),
            }
        }
    }
}

fn merge_sample_rates(dst: &mut Vec<SampleRate>, extra: &[SampleRate]) {
    let mut set: BTreeSet<SampleRate> = dst.iter().copied().collect();
    set.extend(extra.iter().copied());
    *dst = set.into_iter().collect();
}

#[allow(unreachable_patterns)]
fn host_id_to_backend(id: HostId) -> Option<AudioBackendKind> {
    match id {
        #[cfg(target_os = "windows")]
        HostId::Wasapi => Some(AudioBackendKind::Wasapi),
        #[cfg(target_os = "macos")]
        HostId::CoreAudio => Some(AudioBackendKind::CoreAudio),
        #[cfg(any(
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd"
        ))]
        HostId::Alsa => Some(AudioBackendKind::Alsa),
        #[cfg(all(
            any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd"
            ),
            feature = "jack"
        ))]
        HostId::Jack => Some(AudioBackendKind::Jack),
        _ => None,
    }
}

fn backend_to_host_id(backend: AudioBackendKind) -> Option<HostId> {
    match backend {
        #[cfg(target_os = "windows")]
        AudioBackendKind::Wasapi => Some(HostId::Wasapi),
        #[cfg(target_os = "macos")]
        AudioBackendKind::CoreAudio => Some(HostId::CoreAudio),
        #[cfg(any(
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd"
        ))]
        AudioBackendKind::Alsa => Some(HostId::Alsa),
        #[cfg(all(
            any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd"
            ),
            feature = "jack"
        ))]
        AudioBackendKind::Jack => Some(HostId::Jack),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_host_backends_and_default_config() {
        let provider = CpalAudioProvider::new();
        let backends = provider.available_backends();
        assert!(!backends.is_empty(), "expected at least one audio backend");

        let backend = backends[0];
        let devices = provider.list_devices(backend).expect("list_devices failed");
        let cfg = provider
            .default_config(backend)
            .expect("default_config failed");

        assert_eq!(cfg.backend, backend);
        if !devices.is_empty() {
            assert!(provider.validate_config(&cfg).is_ok());
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn exposes_asio_backend_and_enumerates_drivers() {
        let provider = CpalAudioProvider::new();
        assert!(provider.available_backends().contains(&AudioBackendKind::Asio));
        let _drivers = provider
            .list_devices(AudioBackendKind::Asio)
            .expect("ASIO enumeration failed");
    }
}
