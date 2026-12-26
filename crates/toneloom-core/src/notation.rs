//! Pure-Rust symbolic music notation engine & sheet music engraver.
//!
//! Converts Standard MIDI Files (`.mid`/`.midi`) and decomposed Ableton Live tracks/clips
//! into structured musical scores (key-aware enharmonic spelling, grid quantization,
//! chord grouping, barline tie splitting, rests, and automatic clef selection) and exports:
//! - **MusicXML 4.0** (`.musicxml`) — opens in MuseScore, Dorico, Sibelius, Finale, Verovio
//! - **LilyPond** (`.ly`) — compiles via LilyPond for publication engraving
//! - **ABC Notation** (`.abc`) — compact human- and LLM-readable sheet music text
//! - **Vector SVG** (`.svg`) — built-in pure-Rust multi-system staff renderer (zero external deps)
//! - **PDF / PNG** (`.pdf` / `.png`) — via installed `rsvg-convert`, `lilypond`, or `musescore`

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as FmtWrite;
use std::path::{Path, PathBuf};
use std::process::Command;

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use serde::{Deserialize, Serialize};

use crate::error::{Result, ToneloomError};
use crate::formats::midi::SimpleMidiNote;
use crate::profiles::sanitize_filename;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetFormat {
    MusicXml,
    LilyPond,
    Abc,
    Svg,
    Pdf,
    Png,
}

impl SheetFormat {
    pub fn parse_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "musicxml" | "xml" | "mxl" => Ok(Self::MusicXml),
            "lilypond" | "ly" => Ok(Self::LilyPond),
            "abc" => Ok(Self::Abc),
            "svg" => Ok(Self::Svg),
            "pdf" => Ok(Self::Pdf),
            "png" => Ok(Self::Png),
            other => Err(ToneloomError::InvalidInput(format!(
                "Unknown sheet music format '{other}' (expected: musicxml, ly, abc, svg, pdf, png)"
            ))),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::MusicXml => "musicxml",
            Self::LilyPond => "ly",
            Self::Abc => "abc",
            Self::Svg => "svg",
            Self::Pdf => "pdf",
            Self::Png => "png",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clef {
    Treble,
    Bass,
    Percussion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSignature {
    pub numerator: u8,
    pub denominator: u8,
}

impl Default for TimeSignature {
    fn default() -> Self {
        Self {
            numerator: 4,
            denominator: 4,
        }
    }
}

impl TimeSignature {
    /// Measure length in quarter-note beats.
    pub fn beats_per_measure(self) -> f64 {
        f64::from(self.numerator) * (4.0 / f64::from(self.denominator.max(1)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeySignature {
    /// Circle-of-fifths count: negative = flats (`-6..=-1`), positive = sharps (`1..=6`), `0` = C maj / A min.
    pub fifths: i8,
    pub is_minor: bool,
}

impl KeySignature {
    pub fn from_label(label: &str) -> Self {
        let lower = label.trim().to_ascii_lowercase();
        let is_minor = lower.contains("minor");
        let root = lower.split_whitespace().next().unwrap_or("c");
        let fifths = if is_minor {
            match root {
                "a" => 0,
                "e" => 1,
                "b" => 2,
                "f#" | "gb" => 3,
                "c#" | "db" => 4,
                "g#" | "ab" => 5,
                "d#" | "eb" => -6,
                "d" => -1,
                "g" => -2,
                "c" => -3,
                "f" => -4,
                "bb" | "a#" => -5,
                _ => 0,
            }
        } else {
            match root {
                "c" => 0,
                "g" => 1,
                "d" => 2,
                "a" => 3,
                "e" => 4,
                "b" => 5,
                "f#" | "gb" => 6,
                "f" => -1,
                "bb" | "a#" => -2,
                "eb" | "d#" => -3,
                "ab" | "g#" => -4,
                "db" | "c#" => -5,
                _ => 0,
            }
        };
        Self { fifths, is_minor }
    }

    pub fn prefer_flats(self) -> bool {
        self.fifths < 0
    }

    pub fn display_name(self) -> &'static str {
        match (self.fifths, self.is_minor) {
            (0, false) => "C major",
            (1, false) => "G major",
            (2, false) => "D major",
            (3, false) => "A major",
            (4, false) => "E major",
            (5, false) => "B major",
            (6, false) => "F# major",
            (-1, false) => "F major",
            (-2, false) => "Bb major",
            (-3, false) => "Eb major",
            (-4, false) => "Ab major",
            (-5, false) => "Db major",
            (-6, false) => "Gb major",
            (0, true) => "A minor",
            (1, true) => "E minor",
            (2, true) => "B minor",
            (3, true) => "F# minor",
            (4, true) => "C# minor",
            (5, true) => "G# minor",
            (-1, true) => "D minor",
            (-2, true) => "G minor",
            (-3, true) => "C minor",
            (-4, true) => "F minor",
            (-5, true) => "Bb minor",
            (-6, true) => "Eb minor",
            _ => "C major",
        }
    }

    pub fn abc_key(self) -> &'static str {
        match (self.fifths, self.is_minor) {
            (0, false) => "C",
            (1, false) => "G",
            (2, false) => "D",
            (3, false) => "A",
            (4, false) => "E",
            (5, false) => "B",
            (6, false) => "F#",
            (-1, false) => "F",
            (-2, false) => "Bb",
            (-3, false) => "Eb",
            (-4, false) => "Ab",
            (-5, false) => "Db",
            (-6, false) => "Gb",
            (0, true) => "Am",
            (1, true) => "Em",
            (2, true) => "Bm",
            (3, true) => "F#m",
            (4, true) => "C#m",
            (5, true) => "G#m",
            (-1, true) => "Dm",
            (-2, true) => "Gm",
            (-3, true) => "Cm",
            (-4, true) => "Fm",
            (-5, true) => "Bbm",
            (-6, true) => "Ebm",
            _ => "C",
        }
    }

    pub fn lilypond_key(self) -> &'static str {
        match (self.fifths, self.is_minor) {
            (0, false) => "c \\major",
            (1, false) => "g \\major",
            (2, false) => "d \\major",
            (3, false) => "a \\major",
            (4, false) => "e \\major",
            (5, false) => "b \\major",
            (6, false) => "fis \\major",
            (-1, false) => "f \\major",
            (-2, false) => "bes \\major",
            (-3, false) => "ees \\major",
            (-4, false) => "aes \\major",
            (-5, false) => "des \\major",
            (-6, false) => "ges \\major",
            (0, true) => "a \\minor",
            (1, true) => "e \\minor",
            (2, true) => "b \\minor",
            (3, true) => "fis \\minor",
            (4, true) => "cis \\minor",
            (5, true) => "gis \\minor",
            (-1, true) => "d \\minor",
            (-2, true) => "g \\minor",
            (-3, true) => "c \\minor",
            (-4, true) => "f \\minor",
            (-5, true) => "bes \\minor",
            (-6, true) => "ees \\minor",
            _ => "c \\major",
        }
    }

    /// Returns the default alteration (-1, 0, +1) implied by the key signature for diatonic step 0..6 (C..B).
    pub fn key_alter_for_step(self, step_idx: usize) -> i8 {
        // Order of sharps: F(3), C(0), G(4), D(1), A(5), E(2), B(6)
        const SHARP_ORDER: [usize; 7] = [3, 0, 4, 1, 5, 2, 6];
        // Order of flats: B(6), E(2), A(5), D(1), G(4), C(0), F(3)
        const FLAT_ORDER: [usize; 7] = [6, 2, 5, 1, 4, 0, 3];

        if self.fifths > 0 {
            let count = (self.fifths as usize).min(7);
            if SHARP_ORDER[..count].contains(&step_idx) {
                return 1;
            }
        } else if self.fifths < 0 {
            let count = ((-self.fifths) as usize).min(7);
            if FLAT_ORDER[..count].contains(&step_idx) {
                return -1;
            }
        }
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotatedPitch {
    pub midi: u8,
    /// Diatonic step: `'C'`, `'D'`, `'E'`, `'F'`, `'G'`, `'A'`, `'B'`.
    pub step: char,
    /// `-1` flat, `0` natural, `+1` sharp.
    pub alter: i8,
    pub octave: i8,
}

impl NotatedPitch {
    pub fn from_midi(midi: u8, key: KeySignature) -> Self {
        let pc = (midi % 12) as usize;
        let octave = (midi as i8 / 12) - 1;
        const SHARP_SPELL: [(char, i8); 12] = [
            ('C', 0),
            ('C', 1),
            ('D', 0),
            ('D', 1),
            ('E', 0),
            ('F', 0),
            ('F', 1),
            ('G', 0),
            ('G', 1),
            ('A', 0),
            ('A', 1),
            ('B', 0),
        ];
        const FLAT_SPELL: [(char, i8); 12] = [
            ('C', 0),
            ('D', -1),
            ('D', 0),
            ('E', -1),
            ('E', 0),
            ('F', 0),
            ('G', -1),
            ('G', 0),
            ('A', -1),
            ('A', 0),
            ('B', -1),
            ('B', 0),
        ];
        let (step, alter) = if key.prefer_flats() {
            FLAT_SPELL[pc]
        } else {
            SHARP_SPELL[pc]
        };
        Self {
            midi,
            step,
            alter,
            octave,
        }
    }

    pub fn step_index(self) -> usize {
        match self.step {
            'C' => 0,
            'D' => 1,
            'E' => 2,
            'F' => 3,
            'G' => 4,
            'A' => 5,
            'B' => 6,
            _ => 0,
        }
    }

    /// Diatonic staff steps from C0 (`C4 = 28`, `E4 = 30`, `G2 = 18`).
    pub fn diatonic_number(self) -> i32 {
        i32::from(self.octave) * 7 + self.step_index() as i32
    }

    pub fn to_lilypond(self) -> String {
        let base = self.step.to_ascii_lowercase();
        let acc = match self.alter {
            1 => "is",
            -1 => "es",
            _ => "",
        };
        let oct_marks = if self.octave >= 3 {
            "'".repeat((self.octave - 3) as usize)
        } else {
            ",".repeat((3 - self.octave) as usize)
        };
        format!("{base}{acc}{oct_marks}")
    }

    pub fn to_abc(self, key: KeySignature) -> String {
        let implied = key.key_alter_for_step(self.step_index());
        let acc = if self.alter == implied {
            ""
        } else {
            match self.alter {
                1 => "^",
                -1 => "_",
                _ => "=",
            }
        };
        let note = if self.octave >= 5 {
            let lower = self.step.to_ascii_lowercase();
            let quotes = "'".repeat((self.octave - 5) as usize);
            format!("{lower}{quotes}")
        } else if self.octave == 4 {
            self.step.to_string()
        } else {
            let commas = ",".repeat((4 - self.octave) as usize);
            format!("{}{commas}", self.step)
        };
        format!("{acc}{note}")
    }
}

/// Rhythmic duration expressed in 16th-note grid ticks (`1 = 16th`, `4 = quarter`, `16 = whole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RhythmValue {
    pub ticks_16th: u32,
    pub dotted: bool,
}

impl RhythmValue {
    pub fn xml_type(self) -> &'static str {
        match self.ticks_16th {
            16 => "whole",
            8 | 12 => "half",
            4 | 6 => "quarter",
            2 | 3 => "eighth",
            _ => "16th",
        }
    }

    pub fn lily_dur(self) -> &'static str {
        match self.ticks_16th {
            16 => "1",
            12 => "2.",
            8 => "2",
            6 => "4.",
            4 => "4",
            3 => "8.",
            2 => "8",
            _ => "16",
        }
    }

    /// Decomposes an arbitrary positive count of 16th-note ticks into standard musical note values.
    pub fn decompose(mut ticks: u32) -> Vec<Self> {
        const TABLE: [(u32, bool); 8] = [
            (16, false),
            (12, true),
            (8, false),
            (6, true),
            (4, false),
            (3, true),
            (2, false),
            (1, false),
        ];
        let mut out = Vec::new();
        while ticks > 0 {
            for &(len, dotted) in &TABLE {
                if len <= ticks {
                    out.push(Self {
                        ticks_16th: len,
                        dotted,
                    });
                    ticks -= len;
                    break;
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreEvent {
    /// Empty `pitches` means a rest; 1 = single note; 2+ = chord.
    pub pitches: Vec<NotatedPitch>,
    pub rhythm: RhythmValue,
    pub tie_start: bool,
    pub tie_stop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Measure {
    pub number: usize,
    pub events: Vec<ScoreEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScorePart {
    pub id: String,
    pub name: String,
    pub clef: Clef,
    pub is_drums: bool,
    pub measures: Vec<Measure>,
    pub note_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Score {
    pub title: String,
    pub subtitle: Option<String>,
    pub bpm: f64,
    pub time_signature: TimeSignature,
    pub key_signature: KeySignature,
    pub parts: Vec<ScorePart>,
}

#[derive(Debug, Clone)]
pub struct QuantizeOptions {
    /// Grid resolution per whole note (16 = 16th-note grid, 8 = 8th-note grid).
    pub grid_subdivision: u8,
    /// Optional cap on maximum measures rendered (helps keep giant scores tidy in SVG previews).
    pub max_measures: Option<usize>,
}

impl Default for QuantizeOptions {
    fn default() -> Self {
        Self {
            grid_subdivision: 16,
            max_measures: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetExportReport {
    pub title: String,
    pub bpm: f64,
    pub key: String,
    pub time_signature: String,
    pub part_count: usize,
    pub measure_count: usize,
    pub files: BTreeMap<String, PathBuf>,
    pub abc_preview: Option<String>,
    pub warnings: Vec<String>,
}

/// Estimates key signature directly from raw note pitches.
fn estimate_key_from_notes(notes: &[SimpleMidiNote]) -> KeySignature {
    let melodic: Vec<&SimpleMidiNote> = notes.iter().filter(|n| n.channel != 9).collect();
    if melodic.len() < 3 {
        return KeySignature::default();
    }
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
    ];
    const MAJOR: [f64; 12] = [
        6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
    ];
    const MINOR: [f64; 12] = [
        6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
    ];

    let mut pc = [0.0f64; 12];
    for n in melodic {
        pc[(n.pitch % 12) as usize] += n.duration_beats.max(0.25);
    }
    let mean_x = pc.iter().sum::<f64>() / 12.0;
    let corr = |profile: &[f64; 12], shift: usize| -> f64 {
        let mean_y = profile.iter().sum::<f64>() / 12.0;
        let mut num = 0.0;
        let mut dx2 = 0.0;
        let mut dy2 = 0.0;
        for i in 0..12 {
            let x = pc[(i + shift) % 12] - mean_x;
            let y = profile[i] - mean_y;
            num += x * y;
            dx2 += x * x;
            dy2 += y * y;
        }
        let d = (dx2 * dy2).sqrt();
        if d <= 1e-12 { 0.0 } else { num / d }
    };

    let mut best = f64::NEG_INFINITY;
    let mut best_label = "C major".to_string();
    for (r, name) in NAMES.iter().enumerate() {
        let maj = corr(&MAJOR, r);
        if maj > best {
            best = maj;
            best_label = format!("{name} major");
        }
        let min = corr(&MINOR, r);
        if min > best {
            best = min;
            best_label = format!("{name} minor");
        }
    }
    if best > 0.25 {
        KeySignature::from_label(&best_label)
    } else {
        KeySignature::default()
    }
}

fn choose_clef(notes: &[SimpleMidiNote], is_drums: bool) -> Clef {
    if is_drums {
        return Clef::Percussion;
    }
    if notes.is_empty() {
        return Clef::Treble;
    }
    let avg = notes.iter().map(|n| f64::from(n.pitch)).sum::<f64>() / notes.len() as f64;
    if avg < 57.0 { Clef::Bass } else { Clef::Treble }
}

/// Quantizes a flat list of `SimpleMidiNote`s into a structured monophonic/chordal `ScorePart`
/// with barline splitting, ties, and exact rests.
pub fn quantize_part(
    id: &str,
    name: &str,
    notes: &[SimpleMidiNote],
    time_sig: TimeSignature,
    key: KeySignature,
    opts: &QuantizeOptions,
) -> ScorePart {
    let is_drums = !notes.is_empty()
        && notes.iter().filter(|n| n.channel == 9).count() * 2 >= notes.len();
    let clef = choose_clef(notes, is_drums);

    let ticks_per_beat = 4u32; // 16th-note internal grid
    let step_snap = if opts.grid_subdivision <= 8 { 2u32 } else { 1u32 };
    let ticks_per_measure = ((time_sig.beats_per_measure() * f64::from(ticks_per_beat)).round()
        as u32)
        .max(4);

    // Group notes by quantized onset tick into chords.
    let mut by_onset: BTreeMap<u32, (Vec<u8>, u32)> = BTreeMap::new();
    for n in notes {
        let raw_start = (n.start_beats.max(0.0) * f64::from(ticks_per_beat)).round() as u32;
        let start = (raw_start / step_snap) * step_snap;
        let raw_dur = (n.duration_beats.max(0.1) * f64::from(ticks_per_beat))
            .round()
            .max(f64::from(step_snap)) as u32;
        let dur = raw_dur.div_ceil(step_snap) * step_snap;
        let entry = by_onset.entry(start).or_insert_with(|| (Vec::new(), dur));
        if !entry.0.contains(&n.pitch) {
            entry.0.push(n.pitch);
        }
        entry.1 = entry.1.max(dur);
    }

    // Flatten into non-overlapping chord spans (truncate sustaining chord when next onset begins).
    let onsets: Vec<(u32, Vec<u8>, u32)> = by_onset
        .into_iter()
        .map(|(t, (mut ps, dur))| {
            ps.sort_unstable();
            (t, ps, dur)
        })
        .collect();

    let mut spans: Vec<(u32, u32, Vec<NotatedPitch>)> = Vec::new();
    for (idx, (start, pitches, dur)) in onsets.iter().enumerate() {
        let mut end = start.saturating_add(*dur);
        if let Some((next_start, _, _)) = onsets.get(idx + 1)
            && *next_start > *start
            && end > *next_start
        {
            end = *next_start;
        }
        if end > *start {
            let spelled = pitches
                .iter()
                .map(|&m| NotatedPitch::from_midi(m, key))
                .collect();
            spans.push((*start, end, spelled));
        }
    }

    let max_tick = spans.last().map_or(ticks_per_measure, |(_, e, _)| *e);
    let mut total_measures = max_tick.div_ceil(ticks_per_measure).max(1) as usize;
    if let Some(cap) = opts.max_measures {
        total_measures = total_measures.min(cap.max(1));
    }

    let mut measures: Vec<Measure> = (0..total_measures)
        .map(|i| Measure {
            number: i + 1,
            events: Vec::new(),
        })
        .collect();

    let mut push_segment = |m_idx: usize,
                            pitches: Vec<NotatedPitch>,
                            dur: u32,
                            tie_in: bool,
                            tie_out: bool| {
        if m_idx >= measures.len() || dur == 0 {
            return;
        }
        let atoms = RhythmValue::decompose(dur);
        let atom_count = atoms.len();
        for (a_idx, rhythm) in atoms.into_iter().enumerate() {
            let is_rest = pitches.is_empty();
            measures[m_idx].events.push(ScoreEvent {
                pitches: pitches.clone(),
                rhythm,
                tie_stop: !is_rest && (if a_idx == 0 { tie_in } else { true }),
                tie_start: !is_rest && (if a_idx + 1 == atom_count { tie_out } else { true }),
            });
        }
    };

    let limit_tick = (total_measures as u32) * ticks_per_measure;
    let mut cursor = 0u32;

    for (start, end, pitches) in spans {
        if start >= limit_tick {
            break;
        }
        let clamped_end = end.min(limit_tick);

        // Fill any rest gap before `start` split cleanly across measure boundaries.
        while cursor < start {
            let m_idx = (cursor / ticks_per_measure) as usize;
            let bar_end = ((m_idx as u32) + 1) * ticks_per_measure;
            let seg_end = start.min(bar_end);
            push_segment(m_idx, Vec::new(), seg_end - cursor, false, false);
            cursor = seg_end;
        }

        // Emit note/chord across measure boundaries with ties.
        let mut first = true;
        while cursor < clamped_end {
            let m_idx = (cursor / ticks_per_measure) as usize;
            let bar_end = ((m_idx as u32) + 1) * ticks_per_measure;
            let seg_end = clamped_end.min(bar_end);
            let continues = seg_end < clamped_end;
            push_segment(m_idx, pitches.clone(), seg_end - cursor, !first, continues);
            cursor = seg_end;
            first = false;
        }
    }

    // Pad trailing rests to complete the final bar(s).
    while cursor < limit_tick {
        let m_idx = (cursor / ticks_per_measure) as usize;
        let bar_end = ((m_idx as u32) + 1) * ticks_per_measure;
        push_segment(m_idx, Vec::new(), bar_end - cursor, false, false);
        cursor = bar_end;
    }

    ScorePart {
        id: id.to_string(),
        name: name.to_string(),
        clef,
        is_drums,
        measures,
        note_count: notes.len(),
    }
}

/// Builds a multi-part `Score` from any Standard MIDI File (`.mid`/`.midi`).
pub fn score_from_midi_file(
    path: &Path,
    title_override: Option<&str>,
    opts: &QuantizeOptions,
) -> Result<Score> {
    let bytes = std::fs::read(path)?;
    let title = title_override
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Untitled")
                .to_string()
        });
    score_from_midi_bytes(&bytes, &title, opts)
}

pub fn score_from_midi_bytes(
    bytes: &[u8],
    title: &str,
    opts: &QuantizeOptions,
) -> Result<Score> {
    let smf = Smf::parse(bytes).map_err(|e| ToneloomError::FormatParse {
        format: "MIDI",
        message: e.to_string(),
    })?;

    let tpb = match smf.header.timing {
        Timing::Metrical(t) => f64::from(t.as_int().max(1)),
        Timing::Timecode(_, _) => 480.0,
    };

    let mut bpm = 120.0f64;
    let mut time_sig = TimeSignature::default();
    let mut midi_key_sig: Option<KeySignature> = None;
    let mut raw_tracks: Vec<(String, Vec<SimpleMidiNote>)> = Vec::new();
    let mut all_notes: Vec<SimpleMidiNote> = Vec::new();

    for (t_idx, track) in smf.tracks.iter().enumerate() {
        let mut cur_ticks = 0u64;
        let mut track_name: Option<String> = None;
        let mut active: HashMap<(u8, u8), (u64, u8)> = HashMap::new();
        let mut notes: Vec<SimpleMidiNote> = Vec::new();

        for ev in track {
            cur_ticks += u64::from(ev.delta.as_int());
            match ev.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(raw)) => {
                    let s = String::from_utf8_lossy(raw).trim().to_string();
                    if !s.is_empty() {
                        track_name = Some(s);
                    }
                }
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                    let v = us.as_int();
                    if v > 0 && (bpm - 120.0).abs() < 0.01 {
                        bpm = 60_000_000.0 / f64::from(v);
                    }
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den_pow, _, _)) => {
                    let den = 1u8.checked_shl(u32::from(den_pow)).unwrap_or(4);
                    if num > 0 && den > 0 {
                        time_sig = TimeSignature {
                            numerator: num,
                            denominator: den,
                        };
                    }
                }
                TrackEventKind::Meta(MetaMessage::KeySignature(sf, mi)) => {
                    midi_key_sig = Some(KeySignature {
                        fifths: sf.clamp(-6, 6),
                        is_minor: mi,
                    });
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            active.insert((ch, key.as_int()), (cur_ticks, vel.as_int()));
                        }
                        MidiMessage::NoteOff { key, .. } | MidiMessage::NoteOn { key, .. } => {
                            if let Some((start_t, vel)) = active.remove(&(ch, key.as_int())) {
                                let dur_beats = (cur_ticks.saturating_sub(start_t) as f64 / tpb)
                                    .max(0.125);
                                notes.push(SimpleMidiNote {
                                    start_beats: start_t as f64 / tpb,
                                    duration_beats: dur_beats,
                                    pitch: key.as_int(),
                                    velocity: vel,
                                    channel: ch,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for ((ch, pitch), (start_t, vel)) in active {
            notes.push(SimpleMidiNote {
                start_beats: start_t as f64 / tpb,
                duration_beats: 0.5,
                pitch,
                velocity: vel,
                channel: ch,
            });
        }

        if !notes.is_empty() {
            all_notes.extend(notes.iter().cloned());
            let label = track_name.unwrap_or_else(|| format!("Track {}", t_idx + 1));
            raw_tracks.push((label, notes));
        }
    }

    if raw_tracks.is_empty() {
        return Err(ToneloomError::InvalidInput(
            "MIDI file contains zero note events".into(),
        ));
    }

    let key_signature = midi_key_sig.unwrap_or_else(|| estimate_key_from_notes(&all_notes));
    let mut parts: Vec<ScorePart> = raw_tracks
        .into_iter()
        .enumerate()
        .map(|(i, (name, notes))| {
            quantize_part(
                &format!("P{}", i + 1),
                &name,
                &notes,
                time_sig,
                key_signature,
                opts,
            )
        })
        .collect();

    // Harmonize measure count across all parts so MusicXML/LilyPond/SVG bars line up cleanly.
    let max_bars = parts.iter().map(|p| p.measures.len()).max().unwrap_or(1);
    let ticks_per_measure = ((time_sig.beats_per_measure() * 4.0).round() as u32).max(4);
    for part in &mut parts {
        while part.measures.len() < max_bars {
            let num = part.measures.len() + 1;
            let rests = RhythmValue::decompose(ticks_per_measure)
                .into_iter()
                .map(|rhythm| ScoreEvent {
                    pitches: Vec::new(),
                    rhythm,
                    tie_start: false,
                    tie_stop: false,
                })
                .collect();
            part.measures.push(Measure {
                number: num,
                events: rests,
            });
        }
    }

    Ok(Score {
        title: title.to_string(),
        subtitle: Some("Transcribed by Toneloom".into()),
        bpm,
        time_signature: time_sig,
        key_signature,
        parts,
    })
}

/// Builds a `Score` from named `(track_name, notes)` pairs (used by Ableton `.als`/`.alc` decomposition).
pub fn score_from_named_tracks(
    title: &str,
    subtitle: Option<&str>,
    bpm: f64,
    time_signature: TimeSignature,
    tracks: &[(String, Vec<SimpleMidiNote>)],
    opts: &QuantizeOptions,
) -> Result<Score> {
    let all_notes: Vec<SimpleMidiNote> = tracks
        .iter()
        .flat_map(|(_, ns)| ns.iter().cloned())
        .collect();
    if all_notes.is_empty() {
        return Err(ToneloomError::InvalidInput(
            "Cannot create sheet music score with zero notes".into(),
        ));
    }
    let key_signature = estimate_key_from_notes(&all_notes);
    let mut parts: Vec<ScorePart> = tracks
        .iter()
        .filter(|(_, ns)| !ns.is_empty())
        .enumerate()
        .map(|(i, (name, ns))| {
            quantize_part(
                &format!("P{}", i + 1),
                name,
                ns,
                time_signature,
                key_signature,
                opts,
            )
        })
        .collect();

    let max_bars = parts.iter().map(|p| p.measures.len()).max().unwrap_or(1);
    let ticks_per_measure = ((time_signature.beats_per_measure() * 4.0).round() as u32).max(4);
    for part in &mut parts {
        while part.measures.len() < max_bars {
            let num = part.measures.len() + 1;
            let rests = RhythmValue::decompose(ticks_per_measure)
                .into_iter()
                .map(|rhythm| ScoreEvent {
                    pitches: Vec::new(),
                    rhythm,
                    tie_start: false,
                    tie_stop: false,
                })
                .collect();
            part.measures.push(Measure {
                number: num,
                events: rests,
            });
        }
    }

    Ok(Score {
        title: title.to_string(),
        subtitle: subtitle.map(ToString::to_string),
        bpm,
        time_signature,
        key_signature,
        parts,
    })
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Renders a `Score` to standard **MusicXML 4.0** (`.musicxml`).
pub fn render_musicxml(score: &Score) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">\n");
    xml.push_str("<score-partwise version=\"4.0\">\n");
    let _ = writeln!(
        xml,
        "  <work><work-title>{}</work-title></work>",
        xml_escape(&score.title)
    );
    xml.push_str("  <identification><encoding><software>Toneloom</software></encoding></identification>\n");
    xml.push_str("  <part-list>\n");
    for p in &score.parts {
        let _ = writeln!(xml, "    <score-part id=\"{}\">", xml_escape(&p.id));
        let _ = writeln!(xml, "      <part-name>{}</part-name>", xml_escape(&p.name));
        xml.push_str("    </score-part>\n");
    }
    xml.push_str("  </part-list>\n");

    for part in &score.parts {
        let _ = writeln!(xml, "  <part id=\"{}\">", xml_escape(&part.id));
        for measure in &part.measures {
            let _ = writeln!(xml, "    <measure number=\"{}\">", measure.number);
            if measure.number == 1 {
                xml.push_str("      <attributes>\n");
                xml.push_str("        <divisions>4</divisions>\n");
                let _ = writeln!(
                    xml,
                    "        <key><fifths>{}</fifths><mode>{}</mode></key>",
                    score.key_signature.fifths,
                    if score.key_signature.is_minor {
                        "minor"
                    } else {
                        "major"
                    }
                );
                let _ = writeln!(
                    xml,
                    "        <time><beats>{}</beats><beat-type>{}</beat-type></time>",
                    score.time_signature.numerator, score.time_signature.denominator
                );
                let (sign, line) = match part.clef {
                    Clef::Treble => ("G", 2),
                    Clef::Bass => ("F", 4),
                    Clef::Percussion => ("percussion", 2),
                };
                let _ = writeln!(
                    xml,
                    "        <clef><sign>{sign}</sign><line>{line}</line></clef>"
                );
                xml.push_str("      </attributes>\n");
                let _ = writeln!(
                    xml,
                    "      <direction placement=\"above\"><direction-type><metronome><beat-unit>quarter</beat-unit><per-minute>{:.0}</per-minute></metronome></direction-type><sound tempo=\"{:.1}\"/></direction>",
                    score.bpm, score.bpm
                );
            }

            for ev in &measure.events {
                if ev.pitches.is_empty() {
                    xml.push_str("      <note>\n");
                    xml.push_str("        <rest/>\n");
                    let _ = writeln!(xml, "        <duration>{}</duration>", ev.rhythm.ticks_16th);
                    let _ = writeln!(xml, "        <type>{}</type>", ev.rhythm.xml_type());
                    if ev.rhythm.dotted {
                        xml.push_str("        <dot/>\n");
                    }
                    xml.push_str("      </note>\n");
                } else {
                    for (p_idx, pitch) in ev.pitches.iter().enumerate() {
                        xml.push_str("      <note>\n");
                        if p_idx > 0 {
                            xml.push_str("        <chord/>\n");
                        }
                        xml.push_str("        <pitch>\n");
                        let _ = writeln!(xml, "          <step>{}</step>", pitch.step);
                        if pitch.alter != 0 {
                            let _ = writeln!(xml, "          <alter>{}</alter>", pitch.alter);
                        }
                        let _ = writeln!(xml, "          <octave>{}</octave>", pitch.octave);
                        xml.push_str("        </pitch>\n");
                        let _ =
                            writeln!(xml, "        <duration>{}</duration>", ev.rhythm.ticks_16th);
                        if ev.tie_stop {
                            xml.push_str("        <tie type=\"stop\"/>\n");
                        }
                        if ev.tie_start {
                            xml.push_str("        <tie type=\"start\"/>\n");
                        }
                        let _ = writeln!(xml, "        <type>{}</type>", ev.rhythm.xml_type());
                        if ev.rhythm.dotted {
                            xml.push_str("        <dot/>\n");
                        }
                        if ev.tie_start || ev.tie_stop {
                            xml.push_str("        <notations>");
                            if ev.tie_stop {
                                xml.push_str("<tied type=\"stop\"/>");
                            }
                            if ev.tie_start {
                                xml.push_str("<tied type=\"start\"/>");
                            }
                            xml.push_str("</notations>\n");
                        }
                        xml.push_str("      </note>\n");
                    }
                }
            }
            xml.push_str("    </measure>\n");
        }
        xml.push_str("  </part>\n");
    }
    xml.push_str("</score-partwise>\n");
    xml
}

/// Renders a `Score` to **LilyPond** (`.ly`) notation.
pub fn render_lilypond(score: &Score) -> String {
    let mut ly = String::new();
    ly.push_str("\\version \"2.24.0\"\n\n");
    ly.push_str("\\header {\n");
    let _ = writeln!(ly, "  title = \"{}\"", score.title.replace('"', "\\\""));
    if let Some(ref sub) = score.subtitle {
        let _ = writeln!(ly, "  subtitle = \"{}\"", sub.replace('"', "\\\""));
    }
    ly.push_str("  tagline = \"Engraved via Toneloom\"\n");
    ly.push_str("}\n\n\\score {\n  <<\n");

    for part in &score.parts {
        let clef_cmd = match part.clef {
            Clef::Treble => "treble",
            Clef::Bass => "bass",
            Clef::Percussion => "percussion",
        };
        let _ = writeln!(
            ly,
            "    \\new Staff \\with {{ instrumentName = \"{}\" }} {{",
            part.name.replace('"', "\\\"")
        );
        let _ = writeln!(ly, "      \\clef {clef_cmd}");
        let _ = writeln!(ly, "      \\key {}", score.key_signature.lilypond_key());
        let _ = writeln!(
            ly,
            "      \\time {}/{}",
            score.time_signature.numerator, score.time_signature.denominator
        );
        let _ = writeln!(ly, "      \\tempo 4 = {:.0}", score.bpm.round());

        for measure in &part.measures {
            ly.push_str("      ");
            for ev in &measure.events {
                if ev.pitches.is_empty() {
                    let _ = write!(ly, "r{} ", ev.rhythm.lily_dur());
                } else if ev.pitches.len() == 1 {
                    let tie = if ev.tie_start { "~" } else { "" };
                    let _ = write!(
                        ly,
                        "{}{}{} ",
                        ev.pitches[0].to_lilypond(),
                        ev.rhythm.lily_dur(),
                        tie
                    );
                } else {
                    let tie = if ev.tie_start { "~" } else { "" };
                    let chord: Vec<String> = ev.pitches.iter().map(|p| p.to_lilypond()).collect();
                    let _ = write!(ly, "<{}>{}{} ", chord.join(" "), ev.rhythm.lily_dur(), tie);
                }
            }
            let _ = writeln!(ly, "| % m.{}", measure.number);
        }
        ly.push_str("    }\n");
    }

    ly.push_str("  >>\n  \\layout {}\n  \\midi {}\n}\n");
    ly
}

/// Renders a `Score` to **ABC Notation** (`.abc`) — compact, human- and LLM-readable.
pub fn render_abc(score: &Score) -> String {
    let mut abc = String::new();
    abc.push_str("X:1\n");
    let _ = writeln!(abc, "T:{}", score.title);
    let _ = writeln!(
        abc,
        "M:{}/{}",
        score.time_signature.numerator, score.time_signature.denominator
    );
    abc.push_str("L:1/16\n");
    let _ = writeln!(abc, "Q:1/4={:.0}", score.bpm.round());
    let _ = writeln!(abc, "K:{}", score.key_signature.abc_key());

    for (idx, part) in score.parts.iter().enumerate() {
        let clef = match part.clef {
            Clef::Treble => "treble",
            Clef::Bass => "bass",
            Clef::Percussion => "perc",
        };
        let _ = writeln!(
            abc,
            "V:{} name=\"{}\" clef={clef}",
            idx + 1,
            part.name.replace('"', "'")
        );
        for (m_i, measure) in part.measures.iter().enumerate() {
            for ev in &measure.events {
                let len_suffix = if ev.rhythm.ticks_16th == 1 {
                    String::new()
                } else {
                    ev.rhythm.ticks_16th.to_string()
                };
                if ev.pitches.is_empty() {
                    let _ = write!(abc, "z{len_suffix} ");
                } else if ev.pitches.len() == 1 {
                    let tie = if ev.tie_start { "-" } else { "" };
                    let _ = write!(
                        abc,
                        "{}{len_suffix}{tie} ",
                        ev.pitches[0].to_abc(score.key_signature)
                    );
                } else {
                    let tie = if ev.tie_start { "-" } else { "" };
                    let inner: String = ev
                        .pitches
                        .iter()
                        .map(|p| p.to_abc(score.key_signature))
                        .collect();
                    let _ = write!(abc, "[{inner}]{len_suffix}{tie} ");
                }
            }
            abc.push_str("| ");
            if (m_i + 1) % 4 == 0 {
                abc.push('\n');
            }
        }
        if !part.measures.len().is_multiple_of(4) {
            abc.push('\n');
        }
    }
    abc
}

/// Pure-Rust vector **SVG sheet music renderer** (multi-system, multi-part, key/time/clef,
/// ledger lines, stems, flags, dots, accidentals, ties, rests, zero external dependencies).
pub fn render_svg(score: &Score) -> String {
    let page_w = 1120.0f64;
    let margin_x = 56.0f64;
    let header_h = 92.0f64;
    let line_sp = 9.0f64; // distance between staff lines
    let half_sp = line_sp / 2.0;
    let staff_h = line_sp * 4.0;
    let part_gap = 72.0f64;
    let system_gap = 46.0f64;
    let measures_per_system = 4usize;

    let total_measures = score
        .parts
        .iter()
        .map(|p| p.measures.len())
        .max()
        .unwrap_or(1);
    let num_systems = total_measures.div_ceil(measures_per_system).max(1);
    let parts_count = score.parts.len().max(1);
    let system_h = (parts_count as f64) * (staff_h + part_gap);
    let page_h = header_h + (num_systems as f64) * (system_h + system_gap) + 48.0;

    let mut svg = String::new();
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{page_w:.0}\" height=\"{page_h:.0}\" viewBox=\"0 0 {page_w:.0} {page_h:.0}\">"
    );
    svg.push_str("<style>\n");
    svg.push_str("  .title { font: 700 24px Georgia, 'Times New Roman', serif; fill: #18181b; }\n");
    svg.push_str("  .sub { font: 400 12px system-ui, sans-serif; fill: #52525b; }\n");
    svg.push_str("  .part { font: 600 11px system-ui, sans-serif; fill: #27272a; }\n");
    svg.push_str("  .mnum { font: 400 9.5px monospace; fill: #71717a; }\n");
    svg.push_str("  .sig { font: 700 16px Georgia, serif; fill: #18181b; }\n");
    svg.push_str("  .glyph { font: 400 16px Georgia, serif; fill: #18181b; }\n");
    svg.push_str("  .clef { font: 400 34px Georgia, serif; fill: #18181b; }\n");
    svg.push_str("</style>\n");
    // Warm archival ivory paper background
    let _ = writeln!(
        svg,
        "<rect width=\"{page_w:.0}\" height=\"{page_h:.0}\" fill=\"#fcfbf7\"/>"
    );

    // Header
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"38\" text-anchor=\"middle\" class=\"title\">{}</text>",
        page_w / 2.0,
        xml_escape(&score.title)
    );
    let _ = writeln!(
        svg,
        "<text x=\"{:.1}\" y=\"58\" text-anchor=\"middle\" class=\"sub\">♩ = {:.0} BPM  •  {}  •  {}/{}  •  {} part(s), {} measure(s)</text>",
        page_w / 2.0,
        score.bpm.round(),
        score.key_signature.display_name(),
        score.time_signature.numerator,
        score.time_signature.denominator,
        score.parts.len(),
        total_measures
    );

    let ticks_per_measure = (score.time_signature.beats_per_measure() * 4.0).round().max(4.0);
    let usable_w = page_w - margin_x * 2.0;

    for sys in 0..num_systems {
        let sys_y = header_h + (sys as f64) * (system_h + system_gap);
        let m_start = sys * measures_per_system;
        let m_end = (m_start + measures_per_system).min(total_measures);
        let bars_in_sys = (m_end - m_start).max(1);

        let clef_area_w = if sys == 0 {
            88.0 + f64::from(score.key_signature.fifths.abs()) * 9.0
        } else {
            54.0 + f64::from(score.key_signature.fifths.abs()) * 9.0
        };
        let bar_w = (usable_w - clef_area_w) / (bars_in_sys as f64);

        // System left bracket line connecting multiple parts
        if score.parts.len() > 1 {
            let top_y = sys_y;
            let bot_y = sys_y + ((score.parts.len() - 1) as f64) * (staff_h + part_gap) + staff_h;
            let _ = writeln!(
                svg,
                "<line x1=\"{margin_x:.1}\" y1=\"{top_y:.1}\" x2=\"{margin_x:.1}\" y2=\"{bot_y:.1}\" stroke=\"#18181b\" stroke-width=\"2.2\"/>"
            );
        }

        for (p_idx, part) in score.parts.iter().enumerate() {
            let staff_top = sys_y + (p_idx as f64) * (staff_h + part_gap);
            let staff_bot = staff_top + staff_h;

            // Part name label above left edge of staff
            let _ = writeln!(
                svg,
                "<text x=\"{:.1}\" y=\"{:.1}\" class=\"part\">{}</text>",
                margin_x,
                staff_top - 10.0,
                xml_escape(&part.name)
            );

            // 5 staff lines
            for l in 0..5 {
                let y = staff_top + (l as f64) * line_sp;
                let _ = writeln!(
                    svg,
                    "<line x1=\"{margin_x:.1}\" y1=\"{y:.1}\" x2=\"{:.1}\" y2=\"{y:.1}\" stroke=\"#3f3f46\" stroke-width=\"1.0\"/>",
                    page_w - margin_x
                );
            }

            // Clef glyph
            let (clef_str, clef_y) = match part.clef {
                Clef::Treble => ("𝄞", staff_bot - 4.0),
                Clef::Bass => ("𝄢", staff_top + 25.0),
                Clef::Percussion => ("‖", staff_top + 26.0),
            };
            let _ = writeln!(
                svg,
                "<text x=\"{:.1}\" y=\"{clef_y:.1}\" class=\"clef\">{clef_str}</text>",
                margin_x + 6.0
            );

            // Key signature accidentals
            let key_x0 = margin_x + 34.0;
            let fifths = score.key_signature.fifths;
            if part.clef != Clef::Percussion && fifths != 0 {
                // Diatonic offsets from bottom line (E4 for treble, G2 for bass)
                let (sym, offsets): (&str, &[i32]) = if fifths > 0 {
                    if part.clef == Clef::Bass {
                        ("♯", &[6, 3, 7, 4, 1, 5, 2])
                    } else {
                        ("♯", &[8, 5, 9, 6, 3, 7, 4])
                    }
                } else if part.clef == Clef::Bass {
                    ("♭", &[2, 5, 1, 4, 0, 3, -1])
                } else {
                    ("♭", &[4, 7, 3, 6, 2, 5, 1])
                };
                let count = (fifths.unsigned_abs() as usize).min(7);
                for (k, &step_off) in offsets[..count].iter().enumerate() {
                    let y = staff_bot - (step_off as f64) * half_sp + 5.0;
                    let x = key_x0 + (k as f64) * 8.5;
                    let _ = writeln!(
                        svg,
                        "<text x=\"{x:.1}\" y=\"{y:.1}\" class=\"glyph\">{sym}</text>"
                    );
                }
            }

            // Time signature on first system
            if sys == 0 {
                let tx = key_x0 + f64::from(fifths.abs()) * 9.0 + 10.0;
                let _ = writeln!(
                    svg,
                    "<text x=\"{tx:.1}\" y=\"{:.1}\" class=\"sig\">{}</text>",
                    staff_top + 15.0,
                    score.time_signature.numerator
                );
                let _ = writeln!(
                    svg,
                    "<text x=\"{tx:.1}\" y=\"{:.1}\" class=\"sig\">{}</text>",
                    staff_top + 32.0,
                    score.time_signature.denominator
                );
            }

            // Diatonic reference for the bottom line of the staff:
            // Treble bottom line = E4 (30); Bass bottom line = G2 (18); Percussion = C4 (28).
            let bottom_diatonic: i32 = match part.clef {
                Clef::Treble => 30,
                Clef::Bass => 18,
                Clef::Percussion => 28,
            };

            // Render each measure in this system
            for b in 0..bars_in_sys {
                let m_idx = m_start + b;
                let bar_x = margin_x + clef_area_w + (b as f64) * bar_w;
                let bar_end_x = bar_x + bar_w;

                // Measure number on top part only
                if p_idx == 0 {
                    let _ = writeln!(
                        svg,
                        "<text x=\"{:.1}\" y=\"{:.1}\" class=\"mnum\">{}</text>",
                        bar_x + 3.0,
                        staff_top - 4.0,
                        m_idx + 1
                    );
                }

                // Barline at end of measure (double bar on very last measure)
                let is_final = m_idx + 1 == total_measures;
                if is_final {
                    let _ = writeln!(
                        svg,
                        "<line x1=\"{:.1}\" y1=\"{staff_top:.1}\" x2=\"{:.1}\" y2=\"{staff_bot:.1}\" stroke=\"#18181b\" stroke-width=\"1.0\"/>",
                        bar_end_x - 4.5,
                        bar_end_x - 4.5
                    );
                    let _ = writeln!(
                        svg,
                        "<line x1=\"{bar_end_x:.1}\" y1=\"{staff_top:.1}\" x2=\"{bar_end_x:.1}\" y2=\"{staff_bot:.1}\" stroke=\"#18181b\" stroke-width=\"3.0\"/>"
                    );
                } else {
                    let _ = writeln!(
                        svg,
                        "<line x1=\"{bar_end_x:.1}\" y1=\"{staff_top:.1}\" x2=\"{bar_end_x:.1}\" y2=\"{staff_bot:.1}\" stroke=\"#27272a\" stroke-width=\"1.1\"/>"
                    );
                }

                let Some(measure) = part.measures.get(m_idx) else {
                    continue;
                };

                let inner_pad = 14.0;
                let usable_bar_w = (bar_w - inner_pad * 2.0).max(20.0);
                let mut tick_cursor = 0.0f64;

                for ev in &measure.events {
                    let x = bar_x + inner_pad + (tick_cursor / ticks_per_measure) * usable_bar_w;
                    let next_x = bar_x
                        + inner_pad
                        + ((tick_cursor + f64::from(ev.rhythm.ticks_16th)) / ticks_per_measure)
                            * usable_bar_w;

                    if ev.pitches.is_empty() {
                        let rest_glyph = match ev.rhythm.xml_type() {
                            "whole" => "𝄻",
                            "half" => "𝄼",
                            "quarter" => "𝄽",
                            "eighth" => "𝄾",
                            _ => "𝄿",
                        };
                        let _ = writeln!(
                            svg,
                            "<text x=\"{x:.1}\" y=\"{:.1}\" class=\"glyph\">{rest_glyph}</text>",
                            staff_top + 23.0
                        );
                    } else {
                        let is_hollow =
                            ev.rhythm.xml_type() == "whole" || ev.rhythm.xml_type() == "half";
                        let has_stem = ev.rhythm.xml_type() != "whole";

                        let mut min_y = f64::MAX;
                        let mut max_y = f64::MIN;
                        let mut avg_step = 0.0f64;

                        for pitch in &ev.pitches {
                            let staff_step = if part.clef == Clef::Percussion {
                                // Map GM drum pitches cleanly inside the 5-line percussion staff
                                match pitch.midi {
                                    35 | 36 => 1, // Kick
                                    38 | 40 => 5, // Snare
                                    42 | 44 | 46 => 9, // Hi-hat
                                    49 | 51 => 10, // Cymbal
                                    _ => 3 + ((pitch.midi as i32) % 5),
                                }
                            } else {
                                (pitch.diatonic_number() - bottom_diatonic).clamp(-6, 14)
                            };
                            let y = staff_bot - (staff_step as f64) * half_sp;
                            min_y = min_y.min(y);
                            max_y = max_y.max(y);
                            avg_step += staff_step as f64;

                            // Ledger lines below (step <= -2) or above (step >= 10)
                            if staff_step <= -2 {
                                let mut s = -2;
                                while s >= staff_step {
                                    let ly = staff_bot - (s as f64) * half_sp;
                                    let _ = writeln!(
                                        svg,
                                        "<line x1=\"{:.1}\" y1=\"{ly:.1}\" x2=\"{:.1}\" y2=\"{ly:.1}\" stroke=\"#27272a\" stroke-width=\"1.0\"/>",
                                        x - 8.0,
                                        x + 8.0
                                    );
                                    s -= 2;
                                }
                            } else if staff_step >= 10 {
                                let mut s = 10;
                                while s <= staff_step {
                                    let ly = staff_bot - (s as f64) * half_sp;
                                    let _ = writeln!(
                                        svg,
                                        "<line x1=\"{:.1}\" y1=\"{ly:.1}\" x2=\"{:.1}\" y2=\"{ly:.1}\" stroke=\"#27272a\" stroke-width=\"1.0\"/>",
                                        x - 8.0,
                                        x + 8.0
                                    );
                                    s += 2;
                                }
                            }

                            // Accidental if outside key signature
                            if part.clef != Clef::Percussion {
                                let implied =
                                    score.key_signature.key_alter_for_step(pitch.step_index());
                                if pitch.alter != implied {
                                    let acc = match pitch.alter {
                                        1 => "♯",
                                        -1 => "♭",
                                        _ => "♮",
                                    };
                                    let _ = writeln!(
                                        svg,
                                        "<text x=\"{:.1}\" y=\"{:.1}\" class=\"glyph\">{acc}</text>",
                                        x - 14.5,
                                        y + 5.0
                                    );
                                }
                            }

                            // Notehead (tilted ellipse; X-head for hi-hats/cymbals on percussion clef)
                            if part.clef == Clef::Percussion && matches!(pitch.midi, 42 | 44 | 46 | 49 | 51) {
                                let _ = writeln!(
                                    svg,
                                    "<text x=\"{:.1}\" y=\"{:.1}\" class=\"part\">×</text>",
                                    x - 3.5,
                                    y + 3.5
                                );
                            } else if is_hollow {
                                let _ = writeln!(
                                    svg,
                                    "<ellipse cx=\"{x:.1}\" cy=\"{y:.1}\" rx=\"5.0\" ry=\"3.6\" fill=\"#fcfbf7\" stroke=\"#18181b\" stroke-width=\"1.6\" transform=\"rotate(-18 {x:.1} {y:.1})\"/>"
                                );
                            } else {
                                let _ = writeln!(
                                    svg,
                                    "<ellipse cx=\"{x:.1}\" cy=\"{y:.1}\" rx=\"5.0\" ry=\"3.6\" fill=\"#18181b\" transform=\"rotate(-18 {x:.1} {y:.1})\"/>"
                                );
                            }

                            // Augmentation dot
                            if ev.rhythm.dotted {
                                let _ = writeln!(
                                    svg,
                                    "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"1.8\" fill=\"#18181b\"/>",
                                    x + 8.5,
                                    y - 1.0
                                );
                            }

                            // Tie arc to next note
                            if ev.tie_start {
                                let tie_end_x = (next_x - 4.0).min(bar_end_x + 8.0);
                                let mid_x = (x + tie_end_x) / 2.0;
                                let _ = writeln!(
                                    svg,
                                    "<path d=\"M {:.1} {:.1} Q {:.1} {:.1} {:.1} {:.1}\" fill=\"none\" stroke=\"#18181b\" stroke-width=\"1.2\"/>",
                                    x + 5.0,
                                    y + 4.5,
                                    mid_x,
                                    y + 11.5,
                                    tie_end_x,
                                    y + 4.5
                                );
                            }
                        }

                        // Stem & eighth/sixteenth flags
                        if has_stem {
                            avg_step /= ev.pitches.len() as f64;
                            let stem_up = avg_step < 4.0;
                            let stem_len = 26.0;
                            let (sx, y_start, y_tip) = if stem_up {
                                (x + 4.6, max_y, min_y - stem_len)
                            } else {
                                (x - 4.6, min_y, max_y + stem_len)
                            };
                            let _ = writeln!(
                                svg,
                                "<line x1=\"{sx:.1}\" y1=\"{y_start:.1}\" x2=\"{sx:.1}\" y2=\"{y_tip:.1}\" stroke=\"#18181b\" stroke-width=\"1.25\"/>"
                            );
                            let flag_count = match ev.rhythm.xml_type() {
                                "eighth" => 1,
                                "16th" => 2,
                                _ => 0,
                            };
                            for f in 0..flag_count {
                                let fy = if stem_up {
                                    y_tip + (f as f64) * 6.0
                                } else {
                                    y_tip - (f as f64) * 6.0
                                };
                                let dy = if stem_up { 10.0 } else { -10.0 };
                                let _ = writeln!(
                                    svg,
                                    "<path d=\"M {sx:.1} {fy:.1} Q {:.1} {:.1} {:.1} {:.1}\" fill=\"none\" stroke=\"#18181b\" stroke-width=\"1.6\"/>",
                                    sx + 8.0,
                                    fy + dy * 0.4,
                                    sx + 5.0,
                                    fy + dy
                                );
                            }
                        }
                    }

                    tick_cursor += f64::from(ev.rhythm.ticks_16th);
                }
            }
        }
    }

    svg.push_str("</svg>\n");
    svg
}

/// Exports a `Score` into all requested sheet-music formats under `out_dir`.
/// For `Pdf` / `Png`, uses `rsvg-convert` (or `lilypond` for PDF if available).
pub fn export_score(
    score: &Score,
    out_dir: &Path,
    file_stem_override: Option<&str>,
    formats: &[SheetFormat],
    include_abc_preview: bool,
) -> Result<SheetExportReport> {
    std::fs::create_dir_all(out_dir)?;
    let stem = sanitize_filename(
        file_stem_override.unwrap_or(&score.title),
        true,
        72,
    );

    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut cached_svg_path: Option<PathBuf> = None;
    let mut cached_abc: Option<String> = None;

    let want = |f: SheetFormat| formats.contains(&f);

    if want(SheetFormat::MusicXml) {
        let p = out_dir.join(format!("{stem}.musicxml"));
        std::fs::write(&p, render_musicxml(score))?;
        files.insert("musicxml".into(), p);
    }

    if want(SheetFormat::LilyPond) {
        let p = out_dir.join(format!("{stem}.ly"));
        std::fs::write(&p, render_lilypond(score))?;
        files.insert("lilypond".into(), p);
    }

    if want(SheetFormat::Abc) || include_abc_preview {
        let abc = render_abc(score);
        if want(SheetFormat::Abc) {
            let p = out_dir.join(format!("{stem}.abc"));
            std::fs::write(&p, &abc)?;
            files.insert("abc".into(), p);
        }
        if include_abc_preview {
            cached_abc = Some(abc);
        }
    }

    let need_svg_for_raster = want(SheetFormat::Pdf) || want(SheetFormat::Png);
    if want(SheetFormat::Svg) || need_svg_for_raster {
        let svg_text = render_svg(score);
        let p = out_dir.join(format!("{stem}.svg"));
        std::fs::write(&p, svg_text)?;
        cached_svg_path = Some(p.clone());
        if want(SheetFormat::Svg) {
            files.insert("svg".into(), p);
        }
    }

    if want(SheetFormat::Pdf)
        && let Some(ref svg_p) = cached_svg_path
    {
        let pdf_p = out_dir.join(format!("{stem}.pdf"));
        match Command::new("rsvg-convert")
            .args(["-f", "pdf", "-o"])
            .arg(&pdf_p)
            .arg(svg_p)
            .status()
        {
            Ok(st) if st.success() => {
                files.insert("pdf".into(), pdf_p);
            }
            _ => warnings.push(
                "Could not render PDF (install `rsvg-convert` or `lilypond` on PATH).".into(),
            ),
        }
    }

    if want(SheetFormat::Png)
        && let Some(ref svg_p) = cached_svg_path
    {
        let png_p = out_dir.join(format!("{stem}.png"));
        match Command::new("rsvg-convert")
            .args(["-f", "png", "-d", "150", "-p", "150", "-o"])
            .arg(&png_p)
            .arg(svg_p)
            .status()
        {
            Ok(st) if st.success() => {
                files.insert("png".into(), png_p);
            }
            _ => warnings.push("Could not render PNG (install `rsvg-convert` on PATH).".into()),
        }
    }

    // Clean up temporary SVG if user asked only for PDF/PNG and not SVG.
    if !want(SheetFormat::Svg)
        && let Some(ref svg_p) = cached_svg_path
    {
        let _ = std::fs::remove_file(svg_p);
    }

    let measure_count = score
        .parts
        .iter()
        .map(|p| p.measures.len())
        .max()
        .unwrap_or(0);

    Ok(SheetExportReport {
        title: score.title.clone(),
        bpm: score.bpm,
        key: score.key_signature.display_name().to_string(),
        time_signature: format!(
            "{}/{}",
            score.time_signature.numerator, score.time_signature.denominator
        ),
        part_count: score.parts.len(),
        measure_count,
        files,
        abc_preview: cached_abc,
        warnings,
    })
}
