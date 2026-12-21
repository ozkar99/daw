use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use midir::MidiInputConnection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEventDirection {
    In,
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiEventRecord {
    pub direction: MidiEventDirection,
    pub raw: Vec<u8>,
    pub summary: String,
}

impl MidiEventRecord {
    pub fn from_bytes(direction: MidiEventDirection, bytes: &[u8]) -> Self {
        Self {
            direction,
            raw: bytes.to_vec(),
            summary: format_midi_message(bytes),
        }
    }
}

/// Thread-safe bounded ring buffer of recent MIDI events for live monitoring.
#[derive(Debug)]
pub struct MidiEventLog {
    events: Mutex<VecDeque<MidiEventRecord>>,
    capacity: usize,
}

impl MidiEventLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: Mutex::new(VecDeque::with_capacity(capacity)),
            capacity: capacity.max(1),
        }
    }

    pub fn push(&self, record: MidiEventRecord) {
        if let Ok(mut guard) = self.events.lock() {
            if guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(record);
        }
    }

    pub fn snapshot(&self) -> Vec<MidiEventRecord> {
        self.events
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.events.lock() {
            guard.clear();
        }
    }
}

/// RAII handle keeping a live MIDI input monitoring connection open until dropped.
pub struct MidiMonitorHandle {
    log: Arc<MidiEventLog>,
    _connection: MidiInputConnection<()>,
}

impl MidiMonitorHandle {
    pub fn new(log: Arc<MidiEventLog>, connection: MidiInputConnection<()>) -> Self {
        Self {
            log,
            _connection: connection,
        }
    }

    pub fn log(&self) -> &Arc<MidiEventLog> {
        &self.log
    }
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub fn midi_note_name(note: u8) -> String {
    let octave = (note as i32 / 12) - 1;
    let name = NOTE_NAMES[(note % 12) as usize];
    format!("{}{}", name, octave)
}

pub fn format_midi_message(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "Empty".to_string();
    }
    let status = bytes[0];
    let msg_type = status & 0xF0;
    let ch = (status & 0x0F) + 1;

    match msg_type {
        0x80 if bytes.len() >= 3 => format!(
            "Ch {:>2}  Note Off   {:>3} ({:>3})  vel {:>3}",
            ch,
            midi_note_name(bytes[1]),
            bytes[1],
            bytes[2]
        ),
        0x90 if bytes.len() >= 3 => {
            if bytes[2] == 0 {
                format!(
                    "Ch {:>2}  Note Off   {:>3} ({:>3})  vel   0",
                    ch,
                    midi_note_name(bytes[1]),
                    bytes[1]
                )
            } else {
                format!(
                    "Ch {:>2}  Note On    {:>3} ({:>3})  vel {:>3}",
                    ch,
                    midi_note_name(bytes[1]),
                    bytes[1],
                    bytes[2]
                )
            }
        }
        0xA0 if bytes.len() >= 3 => format!(
            "Ch {:>2}  Aftertouch {:>3} ({:>3})  val {:>3}",
            ch,
            midi_note_name(bytes[1]),
            bytes[1],
            bytes[2]
        ),
        0xB0 if bytes.len() >= 3 => format!(
            "Ch {:>2}  CC #{:<3}             val {:>3}",
            ch, bytes[1], bytes[2]
        ),
        0xC0 if bytes.len() >= 2 => format!("Ch {:>2}  Program    {}", ch, bytes[1]),
        0xD0 if bytes.len() >= 2 => format!("Ch {:>2}  Ch Press   {}", ch, bytes[1]),
        0xE0 if bytes.len() >= 3 => {
            let val = ((bytes[2] as i16) << 7) | (bytes[1] as i16);
            format!("Ch {:>2}  Pitch Bend {:+}", ch, val - 8192)
        }
        _ => match status {
            0xF0 => format!("SysEx ({} bytes)", bytes.len()),
            0xF8 => "Clock".to_string(),
            0xFA => "Start".to_string(),
            0xFB => "Continue".to_string(),
            0xFC => "Stop".to_string(),
            0xFE => "Active Sensing".to_string(),
            _ => format!("Raw {:02X?}", bytes),
        },
    }
}
