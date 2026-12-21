use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use midir::{Ignore, MidiInput, MidiOutput};

use crate::monitor::{MidiEventDirection, MidiEventLog, MidiEventRecord, MidiMonitorHandle};
use crate::provider::MidiDeviceProvider;
use crate::types::{MidiConfig, MidiPortDirection, MidiPortId, MidiPortInfo, MidiSettingsError};

struct ActiveMidiTest {
    cancel: Arc<(Mutex<bool>, Condvar)>,
    worker: JoinHandle<()>,
}

static ACTIVE_MIDI_TEST: Mutex<Option<ActiveMidiTest>> = Mutex::new(None);

fn cancel_active_midi_test() {
    let prev = ACTIVE_MIDI_TEST.lock().ok().and_then(|mut g| g.take());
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
pub struct MidirDeviceProvider;

impl MidirDeviceProvider {
    pub fn new() -> Self {
        Self
    }
}

impl MidiDeviceProvider for MidirDeviceProvider {
    fn list_inputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError> {
        let midi_in = MidiInput::new("daw-midi-scan")
            .map_err(|e| MidiSettingsError::InitFailed(e.to_string()))?;

        let mut ports = Vec::new();
        for port in midi_in.ports() {
            let name = midi_in
                .port_name(&port)
                .map_err(|e| MidiSettingsError::QueryFailed(e.to_string()))?;
            ports.push(MidiPortInfo {
                id: MidiPortId(name.clone()),
                name,
                direction: MidiPortDirection::Input,
            });
        }
        Ok(ports)
    }

    fn list_outputs(&self) -> Result<Vec<MidiPortInfo>, MidiSettingsError> {
        let midi_out = MidiOutput::new("daw-midi-scan")
            .map_err(|e| MidiSettingsError::InitFailed(e.to_string()))?;

        let mut ports = Vec::new();
        for port in midi_out.ports() {
            let name = midi_out
                .port_name(&port)
                .map_err(|e| MidiSettingsError::QueryFailed(e.to_string()))?;
            ports.push(MidiPortInfo {
                id: MidiPortId(name.clone()),
                name,
                direction: MidiPortDirection::Output,
            });
        }
        Ok(ports)
    }

    fn validate_config(&self, config: &MidiConfig) -> Result<(), MidiSettingsError> {
        let inputs = self.list_inputs()?;
        for id in &config.enabled_inputs {
            if !inputs.iter().any(|p| &p.id == id) {
                return Err(MidiSettingsError::PortNotFound(id.clone()));
            }
        }

        let outputs = self.list_outputs()?;
        for id in &config.enabled_outputs {
            if !outputs.iter().any(|p| &p.id == id) {
                return Err(MidiSettingsError::PortNotFound(id.clone()));
            }
        }

        Ok(())
    }

    fn start_input_monitor(
        &self,
        port_id: &MidiPortId,
    ) -> Result<MidiMonitorHandle, MidiSettingsError> {
        // Retry briefly in case Windows WinMM hasn't finished releasing a just-closed handle.
        let mut last_err = None;
        for attempt in 0..5 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(20));
            }
            match open_input_monitor(port_id) {
                Ok(handle) => return Ok(handle),
                Err(MidiSettingsError::PortNotFound(id)) => {
                    return Err(MidiSettingsError::PortNotFound(id));
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            MidiSettingsError::QueryFailed("failed to open MIDI input monitor".into())
        }))
    }

    fn send_test_note(
        &self,
        port_id: &MidiPortId,
    ) -> Result<Vec<MidiEventRecord>, MidiSettingsError> {
        // Immediately cancel and release any in-flight test note so rapid clicks never collide
        // on single-client Windows WinMM MIDI ports.
        cancel_active_midi_test();

        let port_id = port_id.clone();
        let cancel = Arc::new((Mutex::new(false), Condvar::new()));
        let cancel_worker = Arc::clone(&cancel);
        let (tx, rx) = mpsc::sync_channel::<Result<Vec<MidiEventRecord>, MidiSettingsError>>(1);

        let worker = thread::spawn(move || {
            let res = run_test_note(&port_id, &cancel_worker, &tx);
            if let Err(err) = res {
                let _ = tx.send(Err(err));
            }
        });

        match rx.recv() {
            Ok(Ok(records)) => {
                if let Ok(mut guard) = ACTIVE_MIDI_TEST.lock() {
                    *guard = Some(ActiveMidiTest { cancel, worker });
                } else {
                    let _ = worker.join();
                }
                Ok(records)
            }
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(MidiSettingsError::QueryFailed(
                    "MIDI test thread exited".into(),
                ))
            }
        }
    }
}

fn open_input_monitor(port_id: &MidiPortId) -> Result<MidiMonitorHandle, MidiSettingsError> {
    let mut midi_in = MidiInput::new("daw-midi-monitor")
        .map_err(|e| MidiSettingsError::InitFailed(e.to_string()))?;
    midi_in.ignore(Ignore::ActiveSense);

    let target_port = midi_in
        .ports()
        .into_iter()
        .find(|p| midi_in.port_name(p).ok().as_deref() == Some(port_id.0.as_str()))
        .ok_or_else(|| MidiSettingsError::PortNotFound(port_id.clone()))?;

    let log = Arc::new(MidiEventLog::new(64));
    let log_cb = Arc::clone(&log);

    let conn = midi_in
        .connect(
            &target_port,
            "daw-midi-in",
            move |_stamp, message, _| {
                // Skip high-frequency clock ticks so real input events remain easy to read.
                if message == [0xF8] {
                    return;
                }
                log_cb.push(MidiEventRecord::from_bytes(MidiEventDirection::In, message));
            },
            (),
        )
        .map_err(|e| MidiSettingsError::QueryFailed(e.to_string()))?;

    Ok(MidiMonitorHandle::new(log, conn))
}

fn run_test_note(
    port_id: &MidiPortId,
    cancel: &(Mutex<bool>, Condvar),
    ready_tx: &mpsc::SyncSender<Result<Vec<MidiEventRecord>, MidiSettingsError>>,
) -> Result<(), MidiSettingsError> {
    let mut conn = None;
    let mut last_err = None;
    for attempt in 0..5 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(20));
        }
        let midi_out = MidiOutput::new("daw-midi-test")
            .map_err(|e| MidiSettingsError::InitFailed(e.to_string()))?;
        let target_port = midi_out
            .ports()
            .into_iter()
            .find(|p| midi_out.port_name(p).ok().as_deref() == Some(port_id.0.as_str()))
            .ok_or_else(|| MidiSettingsError::PortNotFound(port_id.clone()))?;
        match midi_out.connect(&target_port, "daw-midi-out") {
            Ok(c) => {
                conn = Some(c);
                break;
            }
            Err(e) => last_err = Some(e.to_string()),
        }
    }

    let mut conn = conn.ok_or_else(|| {
        MidiSettingsError::QueryFailed(
            last_err.unwrap_or_else(|| "failed to open MIDI output port".into()),
        )
    })?;

    let note_on = [0x90, 69, 100]; // Ch 1, A4, velocity 100
    let note_off = [0x80, 69, 0];

    conn.send(&note_on)
        .map_err(|e| MidiSettingsError::QueryFailed(e.to_string()))?;

    let records = vec![
        MidiEventRecord::from_bytes(MidiEventDirection::Out, &note_on),
        MidiEventRecord::from_bytes(MidiEventDirection::Out, &note_off),
    ];
    let _ = ready_tx.send(Ok(records));

    let (lock, cvar) = cancel;
    if let Ok(guard) = lock.lock() {
        if !*guard {
            let _ = cvar.wait_timeout(guard, Duration::from_millis(450));
        }
    }
    let _ = conn.send(&note_off);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_midi_ports_and_validates_empty_config() {
        let provider = MidirDeviceProvider::new();
        let _inputs = provider.list_inputs().expect("list_inputs failed");
        let _outputs = provider.list_outputs().expect("list_outputs failed");

        let cfg = MidiConfig::default();
        assert!(provider.validate_config(&cfg).is_ok());
    }

    #[test]
    fn rapid_test_notes_do_not_collide() {
        let provider = MidirDeviceProvider::new();
        let outputs = provider.list_outputs().expect("list_outputs failed");
        if let Some(first) = outputs.first() {
            for _ in 0..5 {
                let records = provider
                    .send_test_note(&first.id)
                    .expect("rapid send_test_note should not report device busy");
                assert_eq!(records.len(), 2);
            }
            cancel_active_midi_test();
        }
    }
}
