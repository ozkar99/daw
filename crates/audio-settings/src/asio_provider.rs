#![cfg(target_os = "windows")]

use std::collections::BTreeSet;
use std::f32::consts::TAU;
use std::ffi::{c_long, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use azo::driver::{Driver, Metadata};
use azo::dto::ChannelId;
use azo::sys::{Bool, Callbacks, MessageSelector, SampleType, Time};
use azo::Host;

use crate::meter::{InputMeterLevels, InputMonitorHandle};
use crate::types::{
    default_channel_labels, AudioBackendKind, AudioChannelInfo, AudioConfig, AudioSettingsError,
    BufferSize, BufferSizeRange, DeviceDirection, DeviceId, DeviceInfo, SampleRate,
    STANDARD_SAMPLE_RATES,
};

struct ActiveTone {
    buffers: Vec<[*mut c_void; 2]>,
    sample_types: Vec<SampleType>,
    buffer_size: usize,
    sample_rate: f32,
    frequency_hz: f32,
    frame_idx: u64,
    total_frames: u64,
}

struct ActiveMonitor {
    buffers: Vec<[*mut c_void; 2]>,
    sample_types: Vec<SampleType>,
    buffer_size: usize,
    levels: Arc<InputMeterLevels>,
}

// SAFETY: The raw ASIO buffer pointers are exclusively accessed inside the ASIO driver's
// `buffer_switch` callback while the stream is active and cleared before `dispose_buffers()`.
unsafe impl Send for ActiveTone {}
unsafe impl Send for ActiveMonitor {}

static ACTIVE_TONE: Mutex<Option<ActiveTone>> = Mutex::new(None);
static ACTIVE_MONITOR: Mutex<Option<ActiveMonitor>> = Mutex::new(None);
static ASIO_LOCK: Mutex<()> = Mutex::new(());

struct ActiveToneWorker {
    cancel: Arc<(Mutex<bool>, Condvar)>,
    worker: JoinHandle<()>,
}

static ACTIVE_TONE_WORKER: Mutex<Option<ActiveToneWorker>> = Mutex::new(None);

pub fn stop_test_tone() {
    let prev = ACTIVE_TONE_WORKER.lock().ok().and_then(|mut g| g.take());
    if let Some(active) = prev {
        let (lock, cvar) = &*active.cancel;
        if let Ok(mut cancelled) = lock.lock() {
            *cancelled = true;
            cvar.notify_all();
        }
        let _ = active.worker.join();
    }
}

pub fn list_devices() -> Result<Vec<DeviceInfo>, AudioSettingsError> {
    let _guard = ASIO_LOCK
        .try_lock()
        .map_err(|_| AudioSettingsError::QueryFailed("ASIO driver is currently busy".into()))?;

    let drivers = match Metadata::enumerate() {
        Ok(list) => list,
        Err(_) => return Ok(Vec::new()),
    };

    let host = Host::new();
    let mut out = Vec::new();
    for (idx, meta) in drivers.into_iter().enumerate() {
        let name = meta.description.to_string_lossy();
        let mut max_in = 0u16;
        let mut max_out = 2u16;
        let mut input_channels = Vec::new();
        let mut output_channels = Vec::new();
        let mut direction = DeviceDirection::Duplex;
        let mut rates = BTreeSet::new();
        let mut buf_range = BufferSizeRange::Unknown;

        if let Ok(handle) = host.create_driver(&meta.clsid) {
            if handle.init(None) {
                if let Ok(counts) = handle.channel_counts() {
                    max_in = counts.in_.max(0) as u16;
                    max_out = counts.out.max(0) as u16;
                    direction = match (max_in > 0, max_out > 0) {
                        (true, true) => DeviceDirection::Duplex,
                        (true, false) => DeviceDirection::Input,
                        _ => DeviceDirection::Output,
                    };

                    for i in 0..max_in {
                        let ch_name = handle
                            .channel_info(ChannelId {
                                input: true,
                                index: i as c_long,
                            })
                            .ok()
                            .map(|info| info.name.to_string_lossy().trim().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| fallback_channel_name("Input", max_in, i));
                        input_channels.push(AudioChannelInfo {
                            index: i,
                            name: ch_name,
                        });
                    }

                    for i in 0..max_out {
                        let ch_name = handle
                            .channel_info(ChannelId {
                                input: false,
                                index: i as c_long,
                            })
                            .ok()
                            .map(|info| info.name.to_string_lossy().trim().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| fallback_channel_name("Output", max_out, i));
                        output_channels.push(AudioChannelInfo {
                            index: i,
                            name: ch_name,
                        });
                    }
                }

                if let Ok(cur_sr) = handle.get_sample_rate() {
                    if cur_sr >= 8000.0 && cur_sr <= 384_000.0 {
                        rates.insert(SampleRate(cur_sr.round() as u32));
                    }
                }
                for &sr in STANDARD_SAMPLE_RATES {
                    if handle.can_sample_rate(sr as f64).is_ok() {
                        rates.insert(SampleRate(sr));
                    }
                }

                if let Ok(bs) = handle.buffer_size() {
                    let min = bs.min.max(1) as u32;
                    let max = bs.max.max(bs.min).max(1) as u32;
                    buf_range = if min == max {
                        BufferSizeRange::Fixed(min)
                    } else {
                        BufferSizeRange::Range { min, max }
                    };
                }
            }
        }

        if input_channels.is_empty() && max_in > 0 {
            input_channels = default_channel_labels("Input", max_in);
        }
        if output_channels.is_empty() && max_out > 0 {
            output_channels = default_channel_labels("Output", max_out);
        }

        out.push(DeviceInfo {
            id: DeviceId(name.clone()),
            name,
            backend: AudioBackendKind::Asio,
            direction,
            is_default: idx == 0,
            max_input_channels: max_in,
            max_output_channels: max_out,
            input_channels,
            output_channels,
            supported_sample_rates: rates.into_iter().collect(),
            buffer_size_range: buf_range,
        });
    }

    Ok(out)
}

pub fn default_config() -> Result<AudioConfig, AudioSettingsError> {
    let devices = list_devices()?;
    let first_out = devices.iter().find(|d| d.supports_output());
    let sample_rate = first_out
        .and_then(|d| {
            if d.supported_sample_rates.contains(&SampleRate(48_000)) {
                Some(SampleRate(48_000))
            } else {
                d.supported_sample_rates.first().copied()
            }
        })
        .unwrap_or(SampleRate(48_000));

    let buffer_size = first_out
        .map(|d| {
            let candidates = d.buffer_size_range.candidate_sizes();
            if candidates.contains(&BufferSize(256)) {
                BufferSize(256)
            } else {
                candidates.first().copied().unwrap_or(BufferSize(256))
            }
        })
        .unwrap_or(BufferSize(256));

    let enabled_input_channels: Vec<u16> = first_out
        .map(|d| d.input_channels.iter().take(2).map(|c| c.index).collect())
        .unwrap_or_default();
    let enabled_output_channels: Vec<u16> = first_out
        .map(|d| d.output_channels.iter().take(2).map(|c| c.index).collect())
        .unwrap_or_default();

    Ok(AudioConfig {
        backend: AudioBackendKind::Asio,
        output_device: first_out.map(|d| d.id.clone()),
        input_device: first_out
            .filter(|d| d.supports_input())
            .map(|d| d.id.clone()),
        enabled_input_channels,
        enabled_output_channels,
        sample_rate,
        buffer_size,
    })
}

pub fn play_test_tone(
    config: &AudioConfig,
    frequency_hz: f32,
    duration_ms: u64,
) -> Result<(), AudioSettingsError> {
    stop_test_tone();

    let config = config.clone();
    let cancel = Arc::new((Mutex::new(false), Condvar::new()));
    let cancel_worker = Arc::clone(&cancel);
    let (tx, rx) = mpsc::sync_channel::<Result<(), AudioSettingsError>>(1);

    let worker = thread::spawn(move || {
        let res = run_asio_test_tone(&config, frequency_hz, duration_ms, &cancel_worker, &tx);
        if let Err(err) = res {
            let _ = tx.send(Err(err));
        }
    });

    match rx.recv() {
        Ok(Ok(())) => {
            if let Ok(mut guard) = ACTIVE_TONE_WORKER.lock() {
                *guard = Some(ActiveToneWorker { cancel, worker });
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
                "ASIO test tone thread exited".into(),
            ))
        }
    }
}

fn run_asio_test_tone(
    config: &AudioConfig,
    frequency_hz: f32,
    duration_ms: u64,
    cancel: &(Mutex<bool>, Condvar),
    ready_tx: &mpsc::SyncSender<Result<(), AudioSettingsError>>,
) -> Result<(), AudioSettingsError> {
    let _guard = ASIO_LOCK
        .try_lock()
        .map_err(|_| AudioSettingsError::QueryFailed("ASIO driver is busy".into()))?;

    let drivers = Metadata::enumerate()
        .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO registry query failed: {}", e)))?;

    let meta = match &config.output_device {
        Some(target) => drivers
            .into_iter()
            .find(|m| m.description.to_string_lossy() == target.0)
            .ok_or_else(|| AudioSettingsError::DeviceNotFound(target.clone()))?,
        None => drivers
            .into_iter()
            .next()
            .ok_or_else(|| AudioSettingsError::QueryFailed("No ASIO drivers installed".into()))?,
    };

    let host = Host::new();
    let handle = host
        .create_driver(&meta.clsid)
        .map_err(|e| AudioSettingsError::QueryFailed(format!("Failed to load ASIO driver: {}", e)))?;

    if !handle.init(None) {
        let err = handle.last_error().to_string_lossy().into_owned();
        return Err(AudioSettingsError::QueryFailed(if err.is_empty() {
            "ASIO driver init failed (is the audio interface connected?)".into()
        } else {
            format!("ASIO init failed: {}", err)
        }));
    }

    // Apply sample rate if supported
    let target_sr = config.sample_rate.0 as f64;
    if handle.can_sample_rate(target_sr).is_ok() {
        let _ = handle.set_sample_rate(target_sr);
    }
    let active_sr = handle
        .get_sample_rate()
        .ok()
        .filter(|&sr| sr >= 8000.0)
        .unwrap_or(target_sr) as f32;

    let counts = handle
        .channel_counts()
        .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO channel_counts failed: {}", e)))?;
    let total_out = counts.out.max(0) as u16;
    if total_out == 0 {
        return Err(AudioSettingsError::QueryFailed(
            "ASIO driver has no output channels".into(),
        ));
    }

    let selected_out: Vec<u16> = if config.enabled_output_channels.is_empty() {
        return Err(AudioSettingsError::QueryFailed(
            "No output channels enabled".into(),
        ));
    } else {
        config
            .enabled_output_channels
            .iter()
            .copied()
            .filter(|&ch| ch < total_out)
            .collect()
    };
    if selected_out.is_empty() {
        return Err(AudioSettingsError::QueryFailed(
            "Selected output channels are out of range for this ASIO driver".into(),
        ));
    }

    let bs_info = handle
        .buffer_size()
        .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO buffer_size failed: {}", e)))?;
    let req_bs = config.buffer_size.0 as i32;
    let buf_size = if req_bs >= bs_info.min && req_bs <= bs_info.max {
        req_bs
    } else {
        bs_info.preferred.clamp(bs_info.min, bs_info.max).max(32)
    };

    let mut channel_ids = Vec::with_capacity(selected_out.len());
    let mut sample_types = Vec::with_capacity(selected_out.len());
    for ch in selected_out {
        let cid = ChannelId {
            input: false,
            index: ch as c_long,
        };
        let info = handle
            .channel_info(cid)
            .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO channel_info failed: {}", e)))?;
        channel_ids.push(cid);
        sample_types.push(info.sample_type);
    }

    let callbacks = Callbacks {
        buffer_switch: asio_buffer_switch,
        sample_rate_did_change: noop_sample_rate_did_change,
        asio_message: asio_message_cb,
        buffer_switch_time_info: asio_buffer_switch_time_info,
    };

    // SAFETY: `callbacks` lives on this stack frame until after `stop()` + `dispose_buffers()`.
    let buffers: Vec<[*mut c_void; 2]> = unsafe {
        handle
            .create_buffers(channel_ids, buf_size as c_long, &callbacks)
            .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO create_buffers failed: {}", e)))?
            .collect()
    };

    let total_frames = ((active_sr * (duration_ms as f32 / 1000.0)).round() as u64).max(1);
    {
        let mut slot = ACTIVE_TONE
            .lock()
            .map_err(|_| AudioSettingsError::QueryFailed("ASIO tone state poisoned".into()))?;
        *slot = Some(ActiveTone {
            buffers,
            sample_types,
            buffer_size: buf_size as usize,
            sample_rate: active_sr,
            frequency_hz,
            frame_idx: 0,
            total_frames,
        });
    }

    if let Err(e) = handle.start() {
        if let Ok(mut slot) = ACTIVE_TONE.lock() {
            *slot = None;
        }
        let _ = handle.dispose_buffers();
        return Err(AudioSettingsError::QueryFailed(format!(
            "ASIO start failed: {}",
            e
        )));
    }

    let _ = ready_tx.send(Ok(()));
    let (lock, cvar) = cancel;
    if let Ok(guard) = lock.lock() {
        if !*guard {
            let _ = cvar.wait_timeout(guard, Duration::from_millis(duration_ms + 80));
        }
    }

    let _ = handle.stop();
    if let Ok(mut slot) = ACTIVE_TONE.lock() {
        *slot = None;
    }
    let _ = handle.dispose_buffers();
    Ok(())
}

pub fn start_input_monitor(config: &AudioConfig) -> Result<InputMonitorHandle, AudioSettingsError> {
    let config = config.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let (tx, rx) = mpsc::sync_channel::<Result<Arc<InputMeterLevels>, AudioSettingsError>>(1);

    let worker = thread::spawn(move || {
        if let Err(err) = run_asio_input_monitor(&config, &stop_worker, &tx) {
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
                "ASIO input monitor thread exited".into(),
            ))
        }
    }
}

fn run_asio_input_monitor(
    config: &AudioConfig,
    stop: &AtomicBool,
    ready_tx: &mpsc::SyncSender<Result<Arc<InputMeterLevels>, AudioSettingsError>>,
) -> Result<(), AudioSettingsError> {
    let _guard = ASIO_LOCK
        .try_lock()
        .map_err(|_| AudioSettingsError::QueryFailed("ASIO driver is busy".into()))?;

    let drivers = Metadata::enumerate()
        .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO registry query failed: {}", e)))?;

    let target = config
        .input_device
        .as_ref()
        .or(config.output_device.as_ref());

    let meta = match target {
        Some(target_id) => drivers
            .into_iter()
            .find(|m| m.description.to_string_lossy() == target_id.0)
            .ok_or_else(|| AudioSettingsError::DeviceNotFound(target_id.clone()))?,
        None => {
            return Err(AudioSettingsError::QueryFailed(
                "No ASIO driver selected".into(),
            ))
        }
    };

    let host = Host::new();
    let handle = host
        .create_driver(&meta.clsid)
        .map_err(|e| AudioSettingsError::QueryFailed(format!("Failed to load ASIO driver: {}", e)))?;

    if !handle.init(None) {
        let err = handle.last_error().to_string_lossy().into_owned();
        return Err(AudioSettingsError::QueryFailed(if err.is_empty() {
            "ASIO driver init failed".into()
        } else {
            format!("ASIO init failed: {}", err)
        }));
    }

    let counts = handle
        .channel_counts()
        .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO channel_counts failed: {}", e)))?;
    let in_count = (counts.in_.max(0) as usize).min(32);
    if in_count == 0 {
        return Err(AudioSettingsError::QueryFailed(
            "ASIO driver has no input channels".into(),
        ));
    }

    let bs_info = handle
        .buffer_size()
        .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO buffer_size failed: {}", e)))?;
    let req_bs = config.buffer_size.0 as i32;
    let buf_size = if req_bs >= bs_info.min && req_bs <= bs_info.max {
        req_bs
    } else {
        bs_info.preferred.clamp(bs_info.min, bs_info.max).max(32)
    };

    let mut channel_ids = Vec::with_capacity(in_count);
    let mut sample_types = Vec::with_capacity(in_count);
    for ch in 0..in_count {
        let cid = ChannelId {
            input: true,
            index: ch as c_long,
        };
        let info = handle
            .channel_info(cid)
            .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO channel_info failed: {}", e)))?;
        channel_ids.push(cid);
        sample_types.push(info.sample_type);
    }

    let callbacks = Callbacks {
        buffer_switch: asio_buffer_switch,
        sample_rate_did_change: noop_sample_rate_did_change,
        asio_message: asio_message_cb,
        buffer_switch_time_info: asio_buffer_switch_time_info,
    };

    // SAFETY: `callbacks` lives on this stack frame until after `stop()` + `dispose_buffers()`.
    let buffers: Vec<[*mut c_void; 2]> = unsafe {
        handle
            .create_buffers(channel_ids, buf_size as c_long, &callbacks)
            .map_err(|e| AudioSettingsError::QueryFailed(format!("ASIO create_buffers failed: {}", e)))?
            .collect()
    };

    let levels = Arc::new(InputMeterLevels::new(in_count));
    {
        let mut slot = ACTIVE_MONITOR
            .lock()
            .map_err(|_| AudioSettingsError::QueryFailed("ASIO monitor state poisoned".into()))?;
        *slot = Some(ActiveMonitor {
            buffers,
            sample_types,
            buffer_size: buf_size as usize,
            levels: Arc::clone(&levels),
        });
    }

    if let Err(e) = handle.start() {
        if let Ok(mut slot) = ACTIVE_MONITOR.lock() {
            *slot = None;
        }
        let _ = handle.dispose_buffers();
        return Err(AudioSettingsError::QueryFailed(format!(
            "ASIO monitor start failed: {}",
            e
        )));
    }

    let _ = ready_tx.send(Ok(levels));

    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(20));
    }

    let _ = handle.stop();
    if let Ok(mut slot) = ACTIVE_MONITOR.lock() {
        *slot = None;
    }
    let _ = handle.dispose_buffers();
    Ok(())
}

unsafe extern "system" fn asio_buffer_switch(double_buffer_index: c_long, _direct_process: Bool) {
    let idx = if double_buffer_index == 0 { 0 } else { 1 };
    if let Ok(mut guard) = ACTIVE_TONE.try_lock() {
        if let Some(tone) = guard.as_mut() {
            let fade_in = (tone.sample_rate * 0.02).max(1.0);
            let fade_out = (tone.sample_rate * 0.04).max(1.0);
            let amp = 0.22_f32;

            for frame in 0..tone.buffer_size {
                let sample = if tone.frame_idx < tone.total_frames {
                    let t = tone.frame_idx as f32 / tone.sample_rate;
                    let env_in = (tone.frame_idx as f32 / fade_in).min(1.0);
                    let rem = tone.total_frames.saturating_sub(tone.frame_idx) as f32;
                    let env_out = (rem / fade_out).min(1.0);
                    (t * tone.frequency_hz * TAU).sin() * amp * env_in * env_out
                } else {
                    0.0
                };
                tone.frame_idx = tone.frame_idx.saturating_add(1);

                for (ch_bufs, &stype) in tone.buffers.iter().zip(tone.sample_types.iter()) {
                    let ptr = ch_bufs[idx];
                    if !ptr.is_null() {
                        write_asio_sample(ptr, frame, sample, stype);
                    }
                }
            }
        }
    }

    if let Ok(guard) = ACTIVE_MONITOR.try_lock() {
        if let Some(mon) = guard.as_ref() {
            for (ch, (ch_bufs, &stype)) in
                mon.buffers.iter().zip(mon.sample_types.iter()).enumerate()
            {
                let ptr = ch_bufs[idx];
                if ptr.is_null() {
                    continue;
                }
                let mut peak = 0.0_f32;
                for frame in 0..mon.buffer_size {
                    let s = read_asio_sample(ptr, frame, stype).abs();
                    if s > peak {
                        peak = s;
                    }
                }
                mon.levels.push_peak(ch, peak);
            }
        }
    }
}

unsafe extern "system" fn asio_buffer_switch_time_info(
    params: *mut Time,
    double_buffer_index: c_long,
    direct_process: Bool,
) -> *mut Time {
    asio_buffer_switch(double_buffer_index, direct_process);
    params
}

unsafe extern "system" fn noop_sample_rate_did_change(_: f64) {}

unsafe extern "system" fn asio_message_cb(
    selector: MessageSelector,
    value: c_long,
    _message: *const c_void,
    _opt: *const f64,
) -> c_long {
    match selector {
        MessageSelector::SELECTOR_SUPPORTED => {
            if value == MessageSelector::ENGINE_VERSION.0
                || value == MessageSelector::SUPPORTS_TIME_INFO.0
            {
                Bool::TRUE.0
            } else {
                Bool::FALSE.0
            }
        }
        MessageSelector::ENGINE_VERSION => 2,
        MessageSelector::SUPPORTS_TIME_INFO => Bool::TRUE.0,
        _ => Bool::FALSE.0,
    }
}

fn fallback_channel_name(prefix: &str, total: u16, idx: u16) -> String {
    match (total, idx) {
        (2, 0) => format!("{} 1 (L)", prefix),
        (2, 1) => format!("{} 2 (R)", prefix),
        _ => format!("{} {}", prefix, idx + 1),
    }
}

unsafe fn read_asio_sample(ptr: *const c_void, frame: usize, sample_type: SampleType) -> f32 {
    match sample_type {
        SampleType::PCM_F32_LSB => *(ptr as *const f32).add(frame),
        SampleType::PCM_F64_LSB => *(ptr as *const f64).add(frame) as f32,
        SampleType::PCM_I16_LSB => *(ptr as *const i16).add(frame) as f32 / 32_768.0,
        SampleType::PCM_I32_LSB => *(ptr as *const i32).add(frame) as f32 / 2_147_483_648.0,
        SampleType::PCM_I32_LSB_24 => *(ptr as *const i32).add(frame) as f32 / 8_388_608.0,
        SampleType::PCM_I32_LSB_16 => *(ptr as *const i32).add(frame) as f32 / 32_768.0,
        SampleType::PCM_I24_LSB => {
            let src = (ptr as *const u8).add(frame * 3);
            let b0 = *src as i32;
            let b1 = (*src.add(1) as i32) << 8;
            let b2 = ((*src.add(2) as i8) as i32) << 16;
            (b0 | b1 | b2) as f32 / 8_388_608.0
        }
        SampleType::PCM_I32_MSB => {
            i32::from_be(*(ptr as *const i32).add(frame)) as f32 / 2_147_483_648.0
        }
        SampleType::PCM_I16_MSB => {
            i16::from_be(*(ptr as *const i16).add(frame)) as f32 / 32_768.0
        }
        SampleType::PCM_F32_MSB => {
            f32::from_bits(u32::from_be(*(ptr as *const u32).add(frame)))
        }
        _ => *(ptr as *const i32).add(frame) as f32 / 2_147_483_648.0,
    }
}

unsafe fn write_asio_sample(ptr: *mut c_void, frame: usize, val: f32, sample_type: SampleType) {
    let clamped = val.clamp(-1.0, 1.0);
    match sample_type {
        SampleType::PCM_F32_LSB => {
            *(ptr as *mut f32).add(frame) = clamped;
        }
        SampleType::PCM_F64_LSB => {
            *(ptr as *mut f64).add(frame) = clamped as f64;
        }
        SampleType::PCM_I16_LSB => {
            *(ptr as *mut i16).add(frame) = (clamped * i16::MAX as f32) as i16;
        }
        SampleType::PCM_I32_LSB => {
            *(ptr as *mut i32).add(frame) = (clamped * i32::MAX as f32) as i32;
        }
        SampleType::PCM_I32_LSB_24 => {
            let v = (clamped * 8_388_607.0) as i32;
            *(ptr as *mut i32).add(frame) = v;
        }
        SampleType::PCM_I32_LSB_16 => {
            let v = (clamped * i16::MAX as f32) as i32;
            *(ptr as *mut i32).add(frame) = v;
        }
        SampleType::PCM_I24_LSB => {
            let v = (clamped * 8_388_607.0) as i32;
            let bytes = v.to_le_bytes();
            let dst = (ptr as *mut u8).add(frame * 3);
            *dst = bytes[0];
            *dst.add(1) = bytes[1];
            *dst.add(2) = bytes[2];
        }
        SampleType::PCM_I32_MSB => {
            *(ptr as *mut i32).add(frame) = ((clamped * i32::MAX as f32) as i32).to_be();
        }
        SampleType::PCM_I16_MSB => {
            *(ptr as *mut i16).add(frame) = ((clamped * i16::MAX as f32) as i16).to_be();
        }
        SampleType::PCM_F32_MSB => {
            *(ptr as *mut u32).add(frame) = clamped.to_bits().to_be();
        }
        _ => {
            *(ptr as *mut i32).add(frame) = (clamped * i32::MAX as f32) as i32;
        }
    }
}
