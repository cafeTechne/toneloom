//! Ableton Live (.als, .adg, .adv, .alc) gzip-XML decoder, sample harvester/exporter,
//! and Ableton Drum Rack (.adg) generator.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{Result, ToneloomError};
use crate::formats::midi::{SimpleMidiNote, write_smf_type0};
use crate::notation::{
    QuantizeOptions, SheetExportReport, SheetFormat, TimeSignature, export_score,
    score_from_named_tracks,
};
use crate::profiles::{
    ConvertOverrides, TargetProfile, collect_audio_files, convert_file, sanitize_filename,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonSampleReference {
    pub pad_or_device_name: Option<String>,
    pub midi_note: Option<u8>,
    pub relative_path: Option<String>,
    pub absolute_path: Option<String>,
    pub resolved_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonInspection {
    pub path: PathBuf,
    pub creator: Option<String>,
    pub document_kind: String,
    pub references: Vec<AbletonSampleReference>,
    pub resolved_count: usize,
    pub missing_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonExportReport {
    pub source: PathBuf,
    pub output_dir: PathBuf,
    pub exported_files: Vec<PathBuf>,
    pub missing_references: Vec<String>,
    pub sfz_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonRackBuildReport {
    pub output_adg: PathBuf,
    pub rack_name: String,
    pub pad_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonMidiClip {
    pub name: String,
    pub track_name: Option<String>,
    pub arrangement_start_beats: Option<f64>,
    pub note_count: usize,
    pub length_beats: f64,
    pub notes: Vec<SimpleMidiNote>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonMidiInspection {
    pub path: PathBuf,
    pub bpm: f64,
    pub time_signature: TimeSignature,
    pub clips: Vec<AbletonMidiClip>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonSheetDecomposeReport {
    pub source: PathBuf,
    pub output_dir: PathBuf,
    pub bpm: f64,
    pub time_signature: String,
    pub full_score: Option<SheetExportReport>,
    pub part_sheets: Vec<SheetExportReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbletonMidiExportReport {
    pub source: PathBuf,
    pub output_dir: PathBuf,
    pub exported_midis: Vec<PathBuf>,
    pub total_notes: usize,
}

/// Decompresses a gzip-encoded Ableton XML file (or reads plain XML directly if uncompressed).
pub fn read_ableton_xml(path: &Path) -> Result<String> {
    let raw = std::fs::read(path)?;
    if raw.len() >= 2 && raw[0] == 0x1F && raw[1] == 0x8B {
        let mut decoder = GzDecoder::new(&raw[..]);
        let mut xml = String::new();
        decoder.read_to_string(&mut xml).map_err(|e| {
            ToneloomError::FormatParse {
                format: "Ableton",
                message: format!("Gzip decompression failed for {}: {e}", path.display()),
            }
        })?;
        Ok(xml)
    } else {
        String::from_utf8(raw).map_err(|e| ToneloomError::FormatParse {
            format: "Ableton",
            message: format!("Invalid UTF-8 XML in {}: {e}", path.display()),
        })
    }
}

fn resolve_sample_path(
    doc_path: &Path,
    abs_path: Option<&str>,
    rel_path: Option<&str>,
    search_roots: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(abs) = abs_path
        && !abs.is_empty()
    {
        let p = PathBuf::from(abs);
        if p.exists() && p.is_file() {
            return Some(p);
        }
    }

    if let Some(rel) = rel_path
        && !rel.is_empty()
    {
        let norm = rel.replace('\\', "/");
        if let Some(parent) = doc_path.parent() {
            let direct = parent.join(&norm);
            if direct.exists() && direct.is_file() {
                return Some(direct);
            }
            if let Some(grand) = parent.parent() {
                let up = grand.join(&norm);
                if up.exists() && up.is_file() {
                    return Some(up);
                }
            }
        }
        for root in search_roots {
            let cand = root.join(&norm);
            if cand.exists() && cand.is_file() {
                return Some(cand);
            }
        }
        // Fallback: filename match in provided Ableton Library search roots.
        if let Some(fname) = Path::new(&norm).file_name() {
            for root in search_roots {
                for entry in WalkDir::new(root)
                    .max_depth(6)
                    .into_iter()
                    .filter_map(|e| e.ok())
                {
                    if entry.file_type().is_file() && entry.file_name() == fname {
                        return Some(entry.into_path());
                    }
                }
            }
        }
    }
    None
}

fn attr_value(e: &quick_xml::events::BytesStart<'_>, name: &[u8]) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == name {
            return attr.unescape_value().ok().map(|v| v.into_owned());
        }
    }
    None
}

pub fn inspect_ableton_file(path: &Path, search_roots: &[PathBuf]) -> Result<AbletonInspection> {
    let xml = read_ableton_xml(path)?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);

    let mut creator: Option<String> = None;
    let mut document_kind = String::from("AbletonDocument");
    let mut stack: Vec<String> = Vec::new();
    let mut references = Vec::new();

    let mut cur_branch_name: Option<String> = None;
    let mut cur_branch_note: Option<u8> = None;
    let mut in_sample_ref = false;
    let mut cur_rel_path: Option<String> = None;
    let mut cur_abs_path: Option<String> = None;
    let mut rel_segments: Vec<String> = Vec::new();
    let mut in_rel_path_elements = false;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if tag == "Ableton" {
                    creator = attr_value(e, b"Creator");
                } else if matches!(
                    tag.as_str(),
                    "LiveSet" | "DrumGroupDevice" | "InstrumentGroupDevice" | "OriginalSimpler" | "MultiSampler"
                ) && document_kind == "AbletonDocument"
                {
                    document_kind = tag.clone();
                }

                if tag == "DrumBranch" {
                    cur_branch_name = None;
                    cur_branch_note = None;
                } else if tag == "SampleRef" {
                    in_sample_ref = true;
                    cur_rel_path = None;
                    cur_abs_path = None;
                    rel_segments.clear();
                } else if tag == "RelativePath" && in_sample_ref {
                    if let Some(v) = attr_value(e, b"Value")
                        && !v.is_empty()
                    {
                        cur_rel_path = Some(v);
                    }
                    in_rel_path_elements = true;
                }
                stack.push(tag);
            }
            Ok(Event::Empty(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let parent = stack.last().map(String::as_str).unwrap_or("");
                if tag == "Name" && parent == "DrumBranch" {
                    if let Some(v) = attr_value(e, b"Value")
                        && !v.is_empty()
                    {
                        cur_branch_name = Some(v);
                    }
                } else if tag == "ReceivingNote" {
                    // Ableton DrumBranch stores ReceivingNote = 128 - midi_note
                    if let Some(v) = attr_value(e, b"Value")
                        && let Ok(raw_note) = v.parse::<i32>()
                    {
                        let midi = (128 - raw_note).clamp(0, 127) as u8;
                        cur_branch_note = Some(midi);
                    }
                } else if in_sample_ref {
                    if tag == "RelativePath" {
                        if let Some(v) = attr_value(e, b"Value")
                            && !v.is_empty()
                        {
                            cur_rel_path = Some(v);
                        }
                    } else if tag == "Path" {
                        if let Some(v) = attr_value(e, b"Value")
                            && !v.is_empty()
                        {
                            cur_abs_path = Some(v);
                        }
                    } else if tag == "RelativePathElement" && in_rel_path_elements {
                        if let Some(dir) = attr_value(e, b"Dir")
                            && !dir.is_empty()
                        {
                            rel_segments.push(dir);
                        }
                    } else if tag == "Name"
                        && parent == "FileRef"
                        && let Some(fname) = attr_value(e, b"Value")
                        && !fname.is_empty()
                        && cur_rel_path.is_none()
                    {
                        let mut parts = rel_segments.clone();
                        parts.push(fname);
                        cur_rel_path = Some(parts.join("/"));
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if tag == "RelativePath" {
                    in_rel_path_elements = false;
                } else if tag == "SampleRef" {
                    if cur_rel_path.is_some() || cur_abs_path.is_some() {
                        let resolved = resolve_sample_path(
                            path,
                            cur_abs_path.as_deref(),
                            cur_rel_path.as_deref(),
                            search_roots,
                        );
                        references.push(AbletonSampleReference {
                            pad_or_device_name: cur_branch_name.clone(),
                            midi_note: cur_branch_note,
                            relative_path: cur_rel_path.take(),
                            absolute_path: cur_abs_path.take(),
                            resolved_path: resolved,
                        });
                    }
                    in_sample_ref = false;
                } else if tag == "DrumBranch" {
                    cur_branch_name = None;
                    cur_branch_note = None;
                }
                stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ToneloomError::FormatParse {
                    format: "Ableton",
                    message: format!("XML parse error in {}: {e}", path.display()),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    let resolved_count = references
        .iter()
        .filter(|r| r.resolved_path.is_some())
        .count();
    let missing_count = references.len() - resolved_count;

    Ok(AbletonInspection {
        path: path.to_path_buf(),
        creator,
        document_kind,
        references,
        resolved_count,
        missing_count,
    })
}

/// Harvests and exports all resolved samples referenced by an Ableton `.als`/`.adg`/`.adv`/`.alc`
/// file (or recursively across an Ableton library folder), optionally converting through a
/// `TargetProfile` and writing an `.sfz` kit mapping.
pub fn export_ableton_samples(
    input: &Path,
    out_dir: &Path,
    search_roots: &[PathBuf],
    profile: Option<&TargetProfile>,
    write_sfz: bool,
) -> Result<AbletonExportReport> {
    let mut ableton_files = Vec::new();
    if input.is_file() {
        ableton_files.push(input.to_path_buf());
    } else {
        for entry in WalkDir::new(input)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "als" | "adg" | "adv" | "alc"
                        )
                    })
            {
                ableton_files.push(entry.into_path());
            }
        }
    }

    let samples_dir = out_dir.join("samples");
    std::fs::create_dir_all(&samples_dir)?;

    let mut exported_files = Vec::new();
    let mut missing_references = Vec::new();
    let mut sfz_lines = Vec::new();
    let mut counter = 0usize;

    for ab_file in &ableton_files {
        let Ok(insp) = inspect_ableton_file(ab_file, search_roots) else {
            continue;
        };
        for r in insp.references {
            let Some(src) = r.resolved_path else {
                let label = r
                    .relative_path
                    .or(r.absolute_path)
                    .unwrap_or_else(|| "<unknown>".into());
                missing_references.push(label);
                continue;
            };
            let base = r.pad_or_device_name.as_deref().unwrap_or_else(|| {
                src.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("sample")
            });
            let clean = sanitize_filename(base, true, 64);
            let out_name = if let Some(prof) = profile {
                let name = format!("{counter:03}_{clean}.wav");
                let dst = samples_dir.join(&name);
                convert_file(&src, &dst, prof, &ConvertOverrides::default())?;
                exported_files.push(dst);
                name
            } else {
                let ext = src
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("wav")
                    .to_ascii_lowercase();
                let name = format!("{counter:03}_{clean}.{ext}");
                let dst = samples_dir.join(&name);
                std::fs::copy(&src, &dst)?;
                exported_files.push(dst);
                name
            };
            if let Some(note) = r.midi_note {
                sfz_lines.push(format!(
                    "<region>\nsample=samples/{out_name}\nkey={note}\n"
                ));
            } else {
                sfz_lines.push(format!(
                    "<region>\nsample=samples/{out_name}\nkey={}\n",
                    36 + (counter % 64)
                ));
            }
            counter += 1;
        }
    }

    let sfz_path = if write_sfz && !sfz_lines.is_empty() {
        let stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("ableton_kit");
        let p = out_dir.join(format!("{}.sfz", sanitize_filename(stem, true, 64)));
        let mut content = String::from("// Exported from Ableton Live by Toneloom\n<global>\n\n");
        for l in sfz_lines {
            content.push_str(&l);
            content.push('\n');
        }
        std::fs::write(&p, content)?;
        Some(p)
    } else {
        None
    };

    Ok(AbletonExportReport {
        source: input.to_path_buf(),
        output_dir: out_dir.to_path_buf(),
        exported_files,
        missing_references,
        sfz_path,
    })
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Builds a valid gzip-compressed Ableton Live Drum Rack (`.adg`) mapping up to 128
/// audio files from a directory onto sequential pads starting at `start_midi_note` (default 36 = C1).
pub fn build_ableton_drum_rack(
    samples_input: &Path,
    output_adg: &Path,
    rack_name: &str,
    start_midi_note: u8,
) -> Result<AbletonRackBuildReport> {
    let mut files = collect_audio_files(samples_input);
    files.sort();
    if files.is_empty() {
        return Err(ToneloomError::InvalidInput(format!(
            "No audio files found in {}",
            samples_input.display()
        )));
    }
    build_ableton_drum_rack_from_files(&files, output_adg, rack_name, start_midi_note)
}

/// Builds a valid gzip-compressed Ableton Live Drum Rack (`.adg`) from an explicit
/// ordered list of up to 128 audio sample files (ideal for curated kits & MCP agents).
pub fn build_ableton_drum_rack_from_files(
    sample_files: &[PathBuf],
    output_adg: &Path,
    rack_name: &str,
    start_midi_note: u8,
) -> Result<AbletonRackBuildReport> {
    let files: Vec<PathBuf> = sample_files.iter().take(128).cloned().collect();
    if files.is_empty() {
        return Err(ToneloomError::InvalidInput(
            "Cannot build Ableton Drum Rack with zero sample files".into(),
        ));
    }

    if let Some(parent) = output_adg.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<Ableton MajorVersion=\"5\" MinorVersion=\"11.0_433\" SchemaChangeCount=\"3\" Creator=\"Toneloom 0.1\" Revision=\"\">\n");
    xml.push_str("  <GroupDevicePreset>\n");
    xml.push_str("    <OverwriteProtectionNumber Value=\"2816\" />\n");
    xml.push_str("    <Device>\n");
    xml.push_str("      <DrumGroupDevice Id=\"0\">\n");
    xml.push_str(&format!(
        "        <UserName Value=\"{}\" />\n",
        xml_escape(rack_name)
    ));
    xml.push_str("        <Branches>\n");

    let adg_dir = output_adg.parent().unwrap_or_else(|| Path::new("."));

    for (idx, sample_path) in files.iter().enumerate() {
        let midi_note = start_midi_note.saturating_add(idx as u8).min(127);
        let receiving_note = 128i32 - i32::from(midi_note);
        let pad_name = sample_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Pad");
        let abs = std::fs::canonicalize(sample_path).unwrap_or_else(|_| sample_path.clone());
        let rel = abs
            .strip_prefix(adg_dir)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| {
                sample_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            });

        xml.push_str(&format!("          <DrumBranch Id=\"{idx}\">\n"));
        xml.push_str(&format!(
            "            <Name Value=\"{}\" />\n",
            xml_escape(pad_name)
        ));
        xml.push_str("            <ZoneSettings>\n");
        xml.push_str(&format!(
            "              <ReceivingNote Value=\"{receiving_note}\" />\n"
        ));
        xml.push_str("              <SendingNote Value=\"60\" />\n");
        xml.push_str("              <ChokeGroup Value=\"0\" />\n");
        xml.push_str("            </ZoneSettings>\n");
        xml.push_str("            <DeviceChain>\n");
        xml.push_str("              <Devices>\n");
        xml.push_str(&format!("                <OriginalSimpler Id=\"{idx}\">\n"));
        xml.push_str("                  <Player>\n");
        xml.push_str("                    <MultiSampleMap>\n");
        xml.push_str("                      <SampleParts>\n");
        xml.push_str("                        <MultiSamplePart Id=\"0\">\n");
        xml.push_str(&format!(
            "                          <Name Value=\"{}\" />\n",
            xml_escape(pad_name)
        ));
        xml.push_str("                          <SampleRef>\n");
        xml.push_str("                            <FileRef>\n");
        xml.push_str("                              <RelativePathType Value=\"1\" />\n");
        xml.push_str(&format!(
            "                              <RelativePath Value=\"{}\" />\n",
            xml_escape(&rel)
        ));
        xml.push_str(&format!(
            "                              <Path Value=\"{}\" />\n",
            xml_escape(&abs.to_string_lossy())
        ));
        xml.push_str("                              <Type Value=\"1\" />\n");
        xml.push_str("                            </FileRef>\n");
        xml.push_str("                          </SampleRef>\n");
        xml.push_str("                        </MultiSamplePart>\n");
        xml.push_str("                      </SampleParts>\n");
        xml.push_str("                    </MultiSampleMap>\n");
        xml.push_str("                  </Player>\n");
        xml.push_str("                </OriginalSimpler>\n");
        xml.push_str("              </Devices>\n");
        xml.push_str("            </DeviceChain>\n");
        xml.push_str("          </DrumBranch>\n");
    }

    xml.push_str("        </Branches>\n");
    xml.push_str("      </DrumGroupDevice>\n");
    xml.push_str("    </Device>\n");
    xml.push_str("  </GroupDevicePreset>\n");
    xml.push_str("</Ableton>\n");

    let file = File::create(output_adg)?;
    let mut encoder = GzEncoder::new(file, Compression::default());
    encoder.write_all(xml.as_bytes())?;
    encoder.finish()?;

    Ok(AbletonRackBuildReport {
        output_adg: output_adg.to_path_buf(),
        rack_name: rack_name.to_string(),
        pad_count: files.len(),
    })
}

/// Parses every `<MidiClip>` inside an Ableton Live Set (`.als`) or Live Clip (`.alc`),
/// extracting project tempo, clip names, and enabled MIDI note events.
pub fn inspect_ableton_midi_clips(path: &Path) -> Result<AbletonMidiInspection> {
    let xml = read_ableton_xml(path)?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);

    let mut bpm = 120.0f64;
    let mut time_signature = TimeSignature::default();
    let mut stack: Vec<String> = Vec::new();
    let mut in_tempo = false;
    let mut in_arranger = false;
    let mut cur_track_name: Option<String> = None;
    let mut in_midi_track = false;

    let mut in_midi_clip = false;
    let mut in_key_track = false;
    let mut cur_clip_name = String::new();
    let mut cur_clip_arr_start: Option<f64> = None;
    let mut cur_clip_notes: Vec<SimpleMidiNote> = Vec::new();
    let mut cur_key_track_notes: Vec<SimpleMidiNote> = Vec::new();
    let mut cur_key_pitch: Option<u8> = None;
    let mut clips: Vec<AbletonMidiClip> = Vec::new();

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if tag == "Tempo" {
                    in_tempo = true;
                } else if tag == "ArrangerAutomation" {
                    in_arranger = true;
                } else if tag == "MidiTrack" {
                    in_midi_track = true;
                    cur_track_name = None;
                } else if tag == "MidiClip" {
                    in_midi_clip = true;
                    cur_clip_name.clear();
                    cur_clip_arr_start = if in_arranger {
                        attr_value(e, b"Time").and_then(|v| v.parse::<f64>().ok())
                    } else {
                        None
                    };
                    cur_clip_notes.clear();
                } else if tag == "KeyTrack" && in_midi_clip {
                    in_key_track = true;
                    cur_key_track_notes.clear();
                    cur_key_pitch = None;
                }
                stack.push(tag);
            }
            Ok(Event::Empty(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let parent = stack.last().map(String::as_str).unwrap_or("");
                if in_tempo && tag == "Manual" {
                    if let Some(v) = attr_value(e, b"Value")
                        && let Ok(parsed) = v.parse::<f64>()
                        && (20.0..=400.0).contains(&parsed)
                    {
                        bpm = parsed;
                    }
                } else if tag == "RemoteableTimeSignature" {
                    if let (Some(n), Some(d)) = (
                        attr_value(e, b"Numerator").and_then(|v| v.parse::<u8>().ok()),
                        attr_value(e, b"Denominator").and_then(|v| v.parse::<u8>().ok()),
                    ) && n > 0
                        && d > 0
                    {
                        time_signature = TimeSignature {
                            numerator: n,
                            denominator: d,
                        };
                    }
                } else if in_midi_track && !in_midi_clip && tag == "EffectiveName" {
                    if let Some(v) = attr_value(e, b"Value")
                        && !v.is_empty()
                    {
                        cur_track_name = Some(v);
                    }
                } else if in_midi_clip {
                    if tag == "Name" && parent == "MidiClip" {
                        if let Some(v) = attr_value(e, b"Value") {
                            cur_clip_name = v;
                        }
                    } else if tag == "CurrentStart" && parent == "MidiClip" && in_arranger {
                        if let Some(v) = attr_value(e, b"Value").and_then(|s| s.parse::<f64>().ok())
                            && cur_clip_arr_start.is_none()
                        {
                            cur_clip_arr_start = Some(v);
                        }
                    } else if tag == "MidiKey" && in_key_track {
                        if let Some(v) = attr_value(e, b"Value")
                            && let Ok(k) = v.parse::<u8>()
                        {
                            cur_key_pitch = Some(k.min(127));
                        }
                    } else if tag == "MidiNoteEvent" && in_key_track {
                        let enabled = attr_value(e, b"IsEnabled")
                            .map(|v| !v.eq_ignore_ascii_case("false"))
                            .unwrap_or(true);
                        if enabled {
                            let start_beats = attr_value(e, b"Time")
                                .and_then(|v| v.parse::<f64>().ok())
                                .unwrap_or(0.0);
                            let duration_beats = attr_value(e, b"Duration")
                                .and_then(|v| v.parse::<f64>().ok())
                                .unwrap_or(0.25);
                            let velocity = attr_value(e, b"Velocity")
                                .and_then(|v| v.parse::<f64>().ok())
                                .unwrap_or(100.0)
                                .round()
                                .clamp(1.0, 127.0) as u8;
                            if start_beats >= 0.0 && duration_beats > 0.0 {
                                cur_key_track_notes.push(SimpleMidiNote {
                                    start_beats,
                                    duration_beats,
                                    pitch: 60,
                                    velocity,
                                    channel: 0,
                                });
                            }
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if tag == "Tempo" {
                    in_tempo = false;
                } else if tag == "ArrangerAutomation" {
                    in_arranger = false;
                } else if tag == "KeyTrack" && in_key_track {
                    let pitch = cur_key_pitch.unwrap_or(60);
                    for mut n in cur_key_track_notes.drain(..) {
                        n.pitch = pitch;
                        cur_clip_notes.push(n);
                    }
                    in_key_track = false;
                } else if tag == "MidiClip" {
                    if !cur_clip_notes.is_empty() {
                        let length_beats = cur_clip_notes
                            .iter()
                            .map(|n| n.start_beats + n.duration_beats)
                            .fold(0.0f64, f64::max);
                        let name = if cur_clip_name.trim().is_empty() {
                            format!("Clip_{:02}", clips.len() + 1)
                        } else {
                            cur_clip_name.clone()
                        };
                        clips.push(AbletonMidiClip {
                            name,
                            track_name: cur_track_name.clone(),
                            arrangement_start_beats: cur_clip_arr_start,
                            note_count: cur_clip_notes.len(),
                            length_beats,
                            notes: std::mem::take(&mut cur_clip_notes),
                        });
                    }
                    in_midi_clip = false;
                } else if tag == "MidiTrack" {
                    in_midi_track = false;
                    cur_track_name = None;
                }
                stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ToneloomError::FormatParse {
                    format: "Ableton",
                    message: format!("XML parse error in {}: {e}", path.display()),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(AbletonMidiInspection {
        path: path.to_path_buf(),
        bpm,
        time_signature,
        clips,
    })
}

/// Decomposes an Ableton Live Set (`.als`) or Live Clip (`.alc`) into a full series of
/// sheet music files (MusicXML / LilyPond / ABC / SVG / PDF / PNG):
/// - `full_score`: a combined multi-part conductor score of all MIDI tracks
/// - `per_track` or `per_clip`: individual sheet music files for each track (concatenated
///   along arrangement offsets when present) or each clip.
pub fn decompose_ableton_to_sheets(
    input: &Path,
    out_dir: &Path,
    formats: &[SheetFormat],
    include_full_score: bool,
    split_by_clip: bool,
    opts: &QuantizeOptions,
) -> Result<AbletonSheetDecomposeReport> {
    let insp = inspect_ableton_midi_clips(input)?;
    if insp.clips.is_empty() {
        return Err(ToneloomError::InvalidInput(format!(
            "No MIDI clips with notes found in {}",
            input.display()
        )));
    }
    std::fs::create_dir_all(out_dir)?;

    let project_title = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Ableton Project")
        .to_string();

    // Group clips by track name (preserving encounter order).
    let mut track_order: Vec<String> = Vec::new();
    let mut by_track: std::collections::HashMap<String, Vec<&AbletonMidiClip>> =
        std::collections::HashMap::new();
    for clip in &insp.clips {
        let trk = clip
            .track_name
            .clone()
            .unwrap_or_else(|| "MIDI Track".into());
        if !by_track.contains_key(&trk) {
            track_order.push(trk.clone());
        }
        by_track.entry(trk).or_default().push(clip);
    }

    // Build combined per-track note timelines (respecting arrangement start offsets if present).
    let mut track_timelines: Vec<(String, Vec<SimpleMidiNote>)> = Vec::new();
    for trk_name in &track_order {
        let clips = &by_track[trk_name];
        let mut combined = Vec::new();
        let mut seq_cursor = 0.0f64;
        for clip in clips {
            let offset = clip.arrangement_start_beats.unwrap_or(seq_cursor);
            for n in &clip.notes {
                combined.push(SimpleMidiNote {
                    start_beats: n.start_beats + offset,
                    ..n.clone()
                });
            }
            seq_cursor = (offset + clip.length_beats).ceil();
        }
        track_timelines.push((trk_name.clone(), combined));
    }

    let full_score = if include_full_score {
        let score = score_from_named_tracks(
            &format!("{project_title} — Full Score"),
            Some("Decomposed from Ableton Live by Toneloom"),
            insp.bpm,
            insp.time_signature,
            &track_timelines,
            opts,
        )?;
        let stem = format!("00_{}_Full_Score", sanitize_filename(&project_title, true, 48));
        Some(export_score(&score, out_dir, Some(&stem), formats, false)?)
    } else {
        None
    };

    let mut part_sheets = Vec::new();
    if split_by_clip {
        for (idx, clip) in insp.clips.iter().enumerate() {
            let trk = clip.track_name.as_deref().unwrap_or("MIDI");
            let clip_title = format!("{project_title} — {trk}: {}", clip.name);
            let score = score_from_named_tracks(
                &clip_title,
                Some("Decomposed from Ableton Live clip by Toneloom"),
                insp.bpm,
                insp.time_signature,
                &[(trk.to_string(), clip.notes.clone())],
                opts,
            )?;
            let stem = format!(
                "{:02}_{}_{}",
                idx + 1,
                sanitize_filename(trk, true, 24),
                sanitize_filename(&clip.name, true, 32)
            );
            part_sheets.push(export_score(&score, out_dir, Some(&stem), formats, false)?);
        }
    } else {
        for (idx, (trk_name, notes)) in track_timelines.iter().enumerate() {
            let part_title = format!("{project_title} — {trk_name}");
            let score = score_from_named_tracks(
                &part_title,
                Some("Decomposed from Ableton Live track by Toneloom"),
                insp.bpm,
                insp.time_signature,
                &[(trk_name.clone(), notes.clone())],
                opts,
            )?;
            let stem = format!("{:02}_{}", idx + 1, sanitize_filename(trk_name, true, 48));
            part_sheets.push(export_score(&score, out_dir, Some(&stem), formats, false)?);
        }
    }

    Ok(AbletonSheetDecomposeReport {
        source: input.to_path_buf(),
        output_dir: out_dir.to_path_buf(),
        bpm: insp.bpm,
        time_signature: format!(
            "{}/{}",
            insp.time_signature.numerator, insp.time_signature.denominator
        ),
        full_score,
        part_sheets,
    })
}

/// Extracts all MIDI clips from an Ableton `.als`/`.alc` file (or recursively across a folder)
/// and writes them as clean Standard MIDI Files (`.mid`).
pub fn export_ableton_midi(input: &Path, out_dir: &Path) -> Result<AbletonMidiExportReport> {
    let mut files = Vec::new();
    if input.is_file() {
        files.push(input.to_path_buf());
    } else {
        for entry in WalkDir::new(input)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("als") || ext.eq_ignore_ascii_case("alc")
                    })
            {
                files.push(entry.into_path());
            }
        }
    }

    std::fs::create_dir_all(out_dir)?;
    let mut exported_midis = Vec::new();
    let mut total_notes = 0usize;
    let mut counter = 0usize;

    for ab_file in &files {
        let insp = if input.is_file() {
            inspect_ableton_midi_clips(ab_file)?
        } else {
            match inspect_ableton_midi_clips(ab_file) {
                Ok(i) => i,
                Err(_) => continue,
            }
        };
        let doc_stem = ab_file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("ableton");
        for clip in insp.clips {
            let base = if let Some(ref trk) = clip.track_name {
                format!("{doc_stem}_{trk}_{}", clip.name)
            } else {
                format!("{doc_stem}_{}", clip.name)
            };
            let clean = sanitize_filename(&base, true, 72);
            let midi_path = out_dir.join(format!("{counter:03}_{clean}.mid"));
            write_smf_type0(&midi_path, insp.bpm, Some(&clip.name), &clip.notes)?;
            total_notes += clip.note_count;
            exported_midis.push(midi_path);
            counter += 1;
        }
    }

    Ok(AbletonMidiExportReport {
        source: input.to_path_buf(),
        output_dir: out_dir.to_path_buf(),
        exported_midis,
        total_notes,
    })
}

/// Builds a minimal gzipped Ableton `.als` Live Set containing MIDI clips (handy for testing).
pub fn build_minimal_ableton_set_with_midi_bytes(
    bpm: f64,
    track_name: &str,
    clip_name: &str,
    notes: &[SimpleMidiNote],
) -> Result<Vec<u8>> {
    use std::collections::BTreeMap;
    let mut by_key: BTreeMap<u8, Vec<&SimpleMidiNote>> = BTreeMap::new();
    for n in notes {
        by_key.entry(n.pitch).or_default().push(n);
    }

    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<Ableton MajorVersion=\"5\" MinorVersion=\"12.0_12000\" Creator=\"Toneloom Test\">\n");
    xml.push_str("  <LiveSet>\n");
    xml.push_str("    <MainTrack>\n");
    xml.push_str("      <DeviceChain><Mixer><Tempo><Manual Value=\"");
    xml.push_str(&format!("{bpm}"));
    xml.push_str("\" /></Tempo></Mixer></DeviceChain>\n");
    xml.push_str("    </MainTrack>\n");
    xml.push_str("    <Tracks>\n");
    xml.push_str("      <MidiTrack Id=\"0\">\n");
    xml.push_str("        <Name><EffectiveName Value=\"");
    xml.push_str(&xml_escape(track_name));
    xml.push_str("\" /></Name>\n");
    xml.push_str("        <DeviceChain><MainSequencer><ClipSlotList><ClipSlot Id=\"0\"><Value>\n");
    xml.push_str("          <MidiClip Id=\"0\">\n");
    xml.push_str("            <Name Value=\"");
    xml.push_str(&xml_escape(clip_name));
    xml.push_str("\" />\n");
    xml.push_str("            <Notes><KeyTracks>\n");
    for (idx, (key, kn)) in by_key.into_iter().enumerate() {
        xml.push_str(&format!("              <KeyTrack Id=\"{idx}\">\n"));
        xml.push_str("                <Notes>\n");
        for n in kn {
            xml.push_str(&format!(
                "                  <MidiNoteEvent Time=\"{}\" Duration=\"{}\" Velocity=\"{}\" IsEnabled=\"true\" />\n",
                n.start_beats, n.duration_beats, n.velocity
            ));
        }
        xml.push_str("                </Notes>\n");
        xml.push_str(&format!("                <MidiKey Value=\"{key}\" />\n"));
        xml.push_str("              </KeyTrack>\n");
    }
    xml.push_str("            </KeyTracks></Notes>\n");
    xml.push_str("          </MidiClip>\n");
    xml.push_str("        </Value></ClipSlot></ClipSlotList></MainSequencer></DeviceChain>\n");
    xml.push_str("      </MidiTrack>\n");
    xml.push_str("    </Tracks>\n");
    xml.push_str("  </LiveSet>\n");
    xml.push_str("</Ableton>\n");

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(xml.as_bytes())?;
    Ok(enc.finish()?)
}
