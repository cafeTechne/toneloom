//! Standard MIDI File (.mid/.midi) inspection, musical-content fingerprinting,
//! key/role classification, and pure-Rust SMF Type-0 writing (for Ableton MIDI export).

use std::collections::HashMap;
use std::path::Path;

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use serde::{Deserialize, Serialize};

use crate::error::{Result, ToneloomError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiRole {
    Drums,
    Bass,
    Chords,
    Melody,
    MultiTrack,
}

impl MidiRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drums => "drums",
            Self::Bass => "bass",
            Self::Chords => "chords",
            Self::Melody => "melody",
            Self::MultiTrack => "multi_track",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "drums" => Some(Self::Drums),
            "bass" => Some(Self::Bass),
            "chords" => Some(Self::Chords),
            "melody" => Some(Self::Melody),
            "multi_track" => Some(Self::MultiTrack),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiInfo {
    pub format: u16,
    pub track_count: usize,
    pub note_track_count: usize,
    pub ticks_per_beat: Option<u16>,
    pub bpm: Option<f64>,
    pub duration_secs: Option<f64>,
    pub note_count: usize,
    pub min_note: Option<u8>,
    pub max_note: Option<u8>,
    pub max_polyphony: usize,
    pub has_drums: bool,
    pub role: MidiRole,
    pub estimated_key: Option<String>,
    pub estimated_bars: Option<f64>,
    /// Musical-content BLAKE3 fingerprint invariant to track names, meta-events, and PPQN.
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimpleMidiNote {
    /// Start position in beats (quarter notes).
    pub start_beats: f64,
    /// Duration in beats (quarter notes).
    pub duration_beats: f64,
    /// MIDI note number `0..=127`.
    pub pitch: u8,
    /// Note-on velocity `1..=127`.
    pub velocity: u8,
    /// 0-indexed MIDI channel `0..=15` (9 = GM drums).
    pub channel: u8,
}

pub fn inspect_midi(path: &Path) -> Result<MidiInfo> {
    let bytes = std::fs::read(path)?;
    inspect_midi_bytes(&bytes)
}

/// Krumhansl-Schmuckler pitch-class profile key estimation (major & minor).
fn estimate_key_from_histogram(pc_weights: &[f64; 12]) -> Option<String> {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    const MAJOR: [f64; 12] = [
        6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
    ];
    const MINOR: [f64; 12] = [
        6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
    ];

    let total: f64 = pc_weights.iter().sum();
    if total < 3.0 {
        return None;
    }

    let mean_x = total / 12.0;
    let corr = |profile: &[f64; 12], shift: usize| -> f64 {
        let mean_y: f64 = profile.iter().sum::<f64>() / 12.0;
        let mut num = 0.0;
        let mut dx2 = 0.0;
        let mut dy2 = 0.0;
        for i in 0..12 {
            let x = pc_weights[(i + shift) % 12] - mean_x;
            let y = profile[i] - mean_y;
            num += x * y;
            dx2 += x * x;
            dy2 += y * y;
        }
        let denom = (dx2 * dy2).sqrt();
        if denom <= 1e-12 { 0.0 } else { num / denom }
    };

    let mut best_score = f64::NEG_INFINITY;
    let mut best_label = None;
    for (root, name) in NAMES.iter().enumerate() {
        let maj = corr(&MAJOR, root);
        if maj > best_score {
            best_score = maj;
            best_label = Some(format!("{name} major"));
        }
        let min = corr(&MINOR, root);
        if min > best_score {
            best_score = min;
            best_label = Some(format!("{name} minor"));
        }
    }

    if best_score > 0.25 {
        best_label
    } else {
        None
    }
}

pub fn inspect_midi_bytes(bytes: &[u8]) -> Result<MidiInfo> {
    let smf = Smf::parse(bytes).map_err(|e| ToneloomError::FormatParse {
        format: "MIDI",
        message: e.to_string(),
    })?;

    let format = match smf.header.format {
        midly::Format::SingleTrack => 0,
        midly::Format::Parallel => 1,
        midly::Format::Sequential => 2,
    };

    let ticks_per_beat = match smf.header.timing {
        Timing::Metrical(tpb) => Some(tpb.as_int()),
        Timing::Timecode(_, _) => None,
    };
    let tpb_f = f64::from(ticks_per_beat.unwrap_or(480).max(1));

    let mut tempo_us_per_beat: Option<u32> = None;
    let mut note_count = 0usize;
    let mut drum_note_count = 0usize;
    let mut note_track_count = 0usize;
    let mut min_note: Option<u8> = None;
    let mut max_note: Option<u8> = None;
    let mut has_drums = false;
    let mut max_ticks = 0u64;
    let mut max_polyphony = 0usize;
    let mut pc_weights = [0.0f64; 12];

    // Normalized musical events: (is_drum, pitch, start_48th_beat, dur_bucket)
    let mut normalized_notes: Vec<(u8, u8, u32, u16)> = Vec::new();

    for track in &smf.tracks {
        let mut cur_ticks = 0u64;
        let mut track_has_notes = false;
        let mut active: HashMap<(u8, u8), u64> = HashMap::new();

        for event in track {
            cur_ticks += u64::from(event.delta.as_int());
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                    if tempo_us_per_beat.is_none() {
                        tempo_us_per_beat = Some(us.as_int());
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    let is_drum = ch == 9;
                    if is_drum {
                        has_drums = true;
                    }
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            track_has_notes = true;
                            note_count += 1;
                            let k = key.as_int();
                            if is_drum {
                                drum_note_count += 1;
                            } else {
                                min_note = Some(min_note.map_or(k, |m| m.min(k)));
                                max_note = Some(max_note.map_or(k, |m| m.max(k)));
                                pc_weights[(k % 12) as usize] += 1.0;
                            }
                            active.insert((ch, k), cur_ticks);
                            max_polyphony = max_polyphony.max(active.len());
                        }
                        MidiMessage::NoteOff { key, .. } | MidiMessage::NoteOn { key, .. } => {
                            let k = key.as_int();
                            if let Some(start_t) = active.remove(&(ch, k)) {
                                let dur_ticks = cur_ticks.saturating_sub(start_t);
                                let start_q = ((start_t as f64 / tpb_f) * 48.0).round() as u32;
                                let dur_q =
                                    ((dur_ticks as f64 / tpb_f) * 16.0).round().clamp(1.0, 65535.0)
                                        as u16;
                                normalized_notes.push((u8::from(is_drum), k, start_q, dur_q));
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        // Flush any unclosed NoteOn events at end-of-track
        for ((ch, k), start_t) in active {
            let start_q = ((start_t as f64 / tpb_f) * 48.0).round() as u32;
            normalized_notes.push((u8::from(ch == 9), k, start_q, 4));
        }
        if track_has_notes {
            note_track_count += 1;
        }
        max_ticks = max_ticks.max(cur_ticks);
    }

    // Canonical musical fingerprint (independent of PPQN, track order, names, or meta-events).
    normalized_notes.sort_unstable();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"TONELOOM_MIDI_V1");
    hasher.update(&(normalized_notes.len() as u32).to_le_bytes());
    for (is_drum, k, start_q, dur_q) in &normalized_notes {
        hasher.update(&[*is_drum, *k]);
        hasher.update(&start_q.to_le_bytes());
        hasher.update(&dur_q.to_le_bytes());
    }
    let content_hash = hasher.finalize().to_hex().to_string();

    let tempo = tempo_us_per_beat.unwrap_or(500_000); // default 120 BPM
    let bpm = if tempo > 0 {
        Some(60_000_000.0 / f64::from(tempo))
    } else {
        None
    };

    let (duration_secs, estimated_bars) = if let Some(tpb) = ticks_per_beat {
        if tpb > 0 {
            let beats = max_ticks as f64 / f64::from(tpb);
            let secs = beats * (f64::from(tempo) / 1_000_000.0);
            (Some(secs), Some(beats / 4.0))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let mostly_drums = has_drums && drum_note_count * 2 >= note_count.max(1);
    let role = if note_track_count > 1 && !mostly_drums {
        MidiRole::MultiTrack
    } else if mostly_drums {
        MidiRole::Drums
    } else if max_polyphony >= 3 {
        MidiRole::Chords
    } else if max_note.is_some_and(|mx| mx <= 55) {
        MidiRole::Bass
    } else {
        MidiRole::Melody
    };

    let estimated_key = if mostly_drums {
        None
    } else {
        estimate_key_from_histogram(&pc_weights)
    };

    Ok(MidiInfo {
        format,
        track_count: smf.tracks.len(),
        note_track_count,
        ticks_per_beat,
        bpm,
        duration_secs,
        note_count,
        min_note,
        max_note,
        max_polyphony,
        has_drums,
        role,
        estimated_key,
        estimated_bars,
        content_hash,
    })
}

fn push_vlq(out: &mut Vec<u8>, mut value: u32) {
    let mut buf = [0u8; 5];
    let mut idx = 0usize;
    buf[idx] = (value & 0x7F) as u8;
    value >>= 7;
    while value > 0 {
        idx += 1;
        buf[idx] = ((value & 0x7F) as u8) | 0x80;
        value >>= 7;
    }
    for i in (0..=idx).rev() {
        out.push(buf[i]);
    }
}

/// Encodes a list of beat-based MIDI notes into a canonical Standard MIDI File (Type 0, 480 TPB).
pub fn encode_smf_type0(bpm: f64, track_name: Option<&str>, notes: &[SimpleMidiNote]) -> Vec<u8> {
    let tpb: u16 = 480;
    let bpm_clamped = bpm.clamp(20.0, 400.0);
    let tempo_us = (60_000_000.0 / bpm_clamped).round() as u32;

    // Collect timed events: (tick, sort_order, status, data1, data2)
    // NoteOff (order 0) before NoteOn (order 1) at the same tick prevents stuck notes.
    let mut events: Vec<(u32, u8, u8, u8, u8)> = Vec::with_capacity(notes.len() * 2);
    for n in notes {
        let ch = n.channel.min(15);
        let pitch = n.pitch.min(127);
        let vel = n.velocity.clamp(1, 127);
        let start_tick = (n.start_beats.max(0.0) * f64::from(tpb)).round() as u32;
        let dur_ticks = (n.duration_beats.max(0.01) * f64::from(tpb)).round().max(1.0) as u32;
        events.push((start_tick, 1, 0x90 | ch, pitch, vel));
        events.push((start_tick.saturating_add(dur_ticks), 0, 0x80 | ch, pitch, 0));
    }
    events.sort_by_key(|&(tick, order, _, pitch, _)| (tick, order, pitch));

    let mut track = Vec::new();
    // Optional track name meta-event
    if let Some(name) = track_name
        && !name.is_empty()
    {
        let b = name.as_bytes();
        push_vlq(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x03]);
        push_vlq(&mut track, b.len() as u32);
        track.extend_from_slice(b);
    }
    // Tempo meta-event
    push_vlq(&mut track, 0);
    track.extend_from_slice(&[
        0xFF,
        0x51,
        0x03,
        ((tempo_us >> 16) & 0xFF) as u8,
        ((tempo_us >> 8) & 0xFF) as u8,
        (tempo_us & 0xFF) as u8,
    ]);

    let mut prev_tick = 0u32;
    for (tick, _, status, d1, d2) in events {
        let delta = tick.saturating_sub(prev_tick);
        push_vlq(&mut track, delta);
        track.extend_from_slice(&[status, d1, d2]);
        prev_tick = tick;
    }

    // End of track
    push_vlq(&mut track, 0);
    track.extend_from_slice(&[0xFF, 0x2F, 0x00]);

    let mut smf = Vec::with_capacity(22 + track.len());
    smf.extend_from_slice(b"MThd");
    smf.extend_from_slice(&6u32.to_be_bytes());
    smf.extend_from_slice(&0u16.to_be_bytes()); // Type 0
    smf.extend_from_slice(&1u16.to_be_bytes()); // 1 track
    smf.extend_from_slice(&tpb.to_be_bytes());
    smf.extend_from_slice(b"MTrk");
    smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
    smf.extend_from_slice(&track);
    smf
}

pub fn write_smf_type0(
    path: &Path,
    bpm: f64,
    track_name: Option<&str>,
    notes: &[SimpleMidiNote],
) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = encode_smf_type0(bpm, track_name, notes);
    std::fs::write(path, bytes)?;
    Ok(())
}
