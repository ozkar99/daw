use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Lock-free per-channel peak meter levels (`0.0..=1.0`) updated from the audio callback.
#[derive(Debug)]
pub struct InputMeterLevels {
    peaks: Vec<AtomicU32>,
}

impl InputMeterLevels {
    pub fn new(channel_count: usize) -> Self {
        let mut peaks = Vec::with_capacity(channel_count);
        for _ in 0..channel_count {
            peaks.push(AtomicU32::new(0.0_f32.to_bits()));
        }
        Self { peaks }
    }

    pub fn channel_count(&self) -> usize {
        self.peaks.len()
    }

    /// Reads the latest peak (`0.0..=1.0`) for `channel`.
    pub fn channel_peak(&self, channel: usize) -> f32 {
        self.peaks
            .get(channel)
            .map(|a| f32::from_bits(a.load(Ordering::Relaxed)))
            .unwrap_or(0.0)
    }

    /// Updates a channel's peak using atomic max-hold so fast audio blocks aren't missed
    /// between UI frames.
    pub fn push_peak(&self, channel: usize, peak: f32) {
        let Some(slot) = self.peaks.get(channel) else {
            return;
        };
        let clamped = peak.clamp(0.0, 1.0);
        let mut cur_bits = slot.load(Ordering::Relaxed);
        loop {
            let cur = f32::from_bits(cur_bits);
            if clamped <= cur {
                break;
            }
            match slot.compare_exchange_weak(
                cur_bits,
                clamped.to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur_bits = actual,
            }
        }
    }

    /// Reads and decays all channel peaks in one pass (ideal for UI polling at ~60 fps).
    pub fn read_and_decay(&self, decay: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.peaks.len());
        for slot in &self.peaks {
            let cur = f32::from_bits(slot.load(Ordering::Relaxed));
            out.push(cur);
            let next = if cur < 0.0005 { 0.0 } else { cur * decay };
            slot.store(next.to_bits(), Ordering::Relaxed);
        }
        out
    }
}

/// RAII handle for an active background input monitor stream.
/// Dropping this handle cleanly stops the stream and releases the audio device.
pub struct InputMonitorHandle {
    levels: Arc<InputMeterLevels>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl InputMonitorHandle {
    pub fn new(
        levels: Arc<InputMeterLevels>,
        stop: Arc<AtomicBool>,
        worker: JoinHandle<()>,
    ) -> Self {
        Self {
            levels,
            stop,
            worker: Some(worker),
        }
    }

    pub fn levels(&self) -> &Arc<InputMeterLevels> {
        &self.levels
    }
}

impl Drop for InputMonitorHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
