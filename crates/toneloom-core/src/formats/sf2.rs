//! Pure-Rust SoundFont 2 (`sfbk`) parser and sample/SFZ extractor.
//!
//! Supports 16-bit (`smpl`) and 24-bit (`smpl` + `sm24`) SoundFont banks,
//! automatically pairs stereo left/right linked samples, preserves loop points
//! and unity pitch in WAV `smpl` chunks, and optionally emits an `.sfz` mapping.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::error::{Result, ToneloomError};
use crate::profiles::sanitize_filename;
use crate::riff::{DitherMode, SmplChunk, WavWriteOptions, write_canonical_pcm_wav};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sf2PresetSummary {
    pub name: String,
    pub preset: u16,
    pub bank: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sf2SampleHeader {
    pub name: String,
    pub start: u32,
    pub end: u32,
    pub start_loop: u32,
    pub end_loop: u32,
    pub sample_rate: u32,
    pub original_pitch: u8,
    pub pitch_correction: i8,
    pub sample_link: u16,
    pub sample_type: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sf2BankInfo {
    pub path: PathBuf,
    pub name: String,
    pub engineer: Option<String>,
    pub copyright: Option<String>,
    pub comment: Option<String>,
    pub has_24bit_extension: bool,
    pub presets: Vec<Sf2PresetSummary>,
    pub instruments: Vec<String>,
    pub samples: Vec<Sf2SampleHeader>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sf2ExtractReport {
    pub source: PathBuf,
    pub output_dir: PathBuf,
    pub extracted_wavs: Vec<PathBuf>,
    pub skipped_compressed: usize,
    pub sfz_path: Option<PathBuf>,
}

struct ParsedSf2<'a> {
    info: Sf2BankInfo,
    smpl_data: &'a [u8],
    sm24_data: Option<&'a [u8]>,
}

fn cstr_20(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

fn parse_sf2_bytes<'a>(path: &Path, bytes: &'a [u8]) -> Result<ParsedSf2<'a>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"sfbk" {
        return Err(ToneloomError::FormatParse {
            format: "SF2",
            message: "File is not a valid RIFF/sfbk SoundFont".into(),
        });
    }

    let mut bank_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "SoundFont".into());
    let mut engineer = None;
    let mut copyright = None;
    let mut comment = None;
    let mut smpl_data: &'a [u8] = &[];
    let mut sm24_data: Option<&'a [u8]> = None;
    let mut presets = Vec::new();
    let mut instruments = Vec::new();
    let mut samples = Vec::new();

    let mut cursor = 12usize;
    while cursor + 8 <= bytes.len() {
        let id = &bytes[cursor..cursor + 4];
        let size = u32::from_le_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        cursor += 8;
        let payload_end = (cursor + size).min(bytes.len());
        let payload = &bytes[cursor..payload_end];

        if id == b"LIST" && payload.len() >= 4 {
            let list_type = &payload[0..4];
            let mut sub = 4usize;
            while sub + 8 <= payload.len() {
                let sub_id = &payload[sub..sub + 4];
                let sub_size = u32::from_le_bytes([
                    payload[sub + 4],
                    payload[sub + 5],
                    payload[sub + 6],
                    payload[sub + 7],
                ]) as usize;
                sub += 8;
                let sub_end = (sub + sub_size).min(payload.len());
                let sub_data = &payload[sub..sub_end];

                match (list_type, sub_id) {
                    (b"INFO", b"INAM") => {
                        let s = cstr_20(sub_data);
                        if !s.is_empty() {
                            bank_name = s;
                        }
                    }
                    (b"INFO", b"IENG") => {
                        let s = cstr_20(sub_data);
                        if !s.is_empty() {
                            engineer = Some(s);
                        }
                    }
                    (b"INFO", b"ICOP") => {
                        let s = cstr_20(sub_data);
                        if !s.is_empty() {
                            copyright = Some(s);
                        }
                    }
                    (b"INFO", b"ICMT") => {
                        let s = cstr_20(sub_data);
                        if !s.is_empty() {
                            comment = Some(s);
                        }
                    }
                    (b"sdta", b"smpl") => {
                        smpl_data = sub_data;
                    }
                    (b"sdta", b"sm24") => {
                        sm24_data = Some(sub_data);
                    }
                    (b"pdta", b"phdr") => {
                        for chunk in sub_data.as_chunks::<38>().0 {
                            let name = cstr_20(&chunk[0..20]);
                            if name == "EOP" {
                                continue;
                            }
                            let preset = u16::from_le_bytes([chunk[20], chunk[21]]);
                            let bank = u16::from_le_bytes([chunk[22], chunk[23]]);
                            presets.push(Sf2PresetSummary { name, preset, bank });
                        }
                    }
                    (b"pdta", b"inst") => {
                        for chunk in sub_data.as_chunks::<22>().0 {
                            let name = cstr_20(&chunk[0..20]);
                            if name == "EOI" {
                                continue;
                            }
                            instruments.push(name);
                        }
                    }
                    (b"pdta", b"shdr") => {
                        for chunk in sub_data.as_chunks::<46>().0 {
                            let name = cstr_20(&chunk[0..20]);
                            if name == "EOS" {
                                continue;
                            }
                            let rd32 = |o: usize| {
                                u32::from_le_bytes([
                                    chunk[o],
                                    chunk[o + 1],
                                    chunk[o + 2],
                                    chunk[o + 3],
                                ])
                            };
                            samples.push(Sf2SampleHeader {
                                name,
                                start: rd32(20),
                                end: rd32(24),
                                start_loop: rd32(28),
                                end_loop: rd32(32),
                                sample_rate: rd32(36),
                                original_pitch: chunk[40],
                                pitch_correction: chunk[41] as i8,
                                sample_link: u16::from_le_bytes([chunk[42], chunk[43]]),
                                sample_type: u16::from_le_bytes([chunk[44], chunk[45]]),
                            });
                        }
                    }
                    _ => {}
                }
                sub += sub_size + (sub_size & 1);
            }
        }

        cursor += size + (size & 1);
    }

    Ok(ParsedSf2 {
        info: Sf2BankInfo {
            path: path.to_path_buf(),
            name: bank_name,
            engineer,
            copyright,
            comment,
            has_24bit_extension: sm24_data.is_some(),
            presets,
            instruments,
            samples,
        },
        smpl_data,
        sm24_data,
    })
}

pub fn inspect_sf2(path: &Path) -> Result<Sf2BankInfo> {
    let bytes = std::fs::read(path)?;
    Ok(parse_sf2_bytes(path, &bytes)?.info)
}

fn read_sf2_channel(
    smpl_data: &[u8],
    sm24_data: Option<&[u8]>,
    start: u32,
    end: u32,
) -> Option<Vec<f64>> {
    if end <= start {
        return None;
    }
    let s = start as usize;
    let e = end as usize;
    let byte_end = e.checked_mul(2)?;
    if byte_end > smpl_data.len() {
        return None;
    }
    let mut out = Vec::with_capacity(e - s);
    for idx in s..e {
        let hi = i16::from_le_bytes([smpl_data[idx * 2], smpl_data[idx * 2 + 1]]);
        if let Some(ext) = sm24_data
            && idx < ext.len()
        {
            let combined = (i32::from(hi) << 8) | i32::from(ext[idx]);
            out.push(f64::from(combined) / 8_388_608.0);
        } else {
            out.push(f64::from(hi) / 32_768.0);
        }
    }
    Some(out)
}

/// Decodes an SF3 Ogg Vorbis compressed sample slice from `smpl_data[start..end]`.
fn decode_sf3_ogg_channel(smpl_data: &[u8], start: u32, end: u32) -> Option<Vec<f64>> {
    let s = start as usize;
    let e = end as usize;
    if e <= s || e > smpl_data.len() {
        return None;
    }
    let cursor = Cursor::new(smpl_data[s..e].to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;

    let mut out = Vec::new();
    let mut sbuf: Option<SampleBuffer<f64>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let spec = *decoded.spec();
        let ch_count = spec.channels.count().max(1);
        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }
        let buf = sbuf.get_or_insert_with(|| SampleBuffer::<f64>::new(frames as u64, spec));
        if buf.capacity() < frames * ch_count {
            *buf = SampleBuffer::<f64>::new(frames as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks_exact(ch_count) {
            out.push(frame[0]);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

pub fn extract_sf2(path: &Path, out_dir: &Path, write_sfz: bool) -> Result<Sf2ExtractReport> {
    let bytes = std::fs::read(path)?;
    let parsed = parse_sf2_bytes(path, &bytes)?;

    let samples_dir = out_dir.join("samples");
    std::fs::create_dir_all(&samples_dir)?;

    let bit_depth = if parsed.sm24_data.is_some() { 24 } else { 16 };
    let mut visited: HashSet<usize> = HashSet::new();
    let mut extracted_wavs = Vec::new();
    let mut skipped_compressed = 0usize;
    let mut sfz_regions = Vec::new();

    for (idx, sh) in parsed.info.samples.iter().enumerate() {
        if visited.contains(&idx) {
            continue;
        }
        let is_sf3_ogg = (sh.sample_type & 0x10) != 0;
        let read_ch = |sample: &Sf2SampleHeader| -> Option<Vec<f64>> {
            if (sample.sample_type & 0x10) != 0 {
                decode_sf3_ogg_channel(parsed.smpl_data, sample.start, sample.end)
            } else {
                read_sf2_channel(parsed.smpl_data, parsed.sm24_data, sample.start, sample.end)
            }
        };

        let mut channels = Vec::new();
        let mut base_name = sh.name.clone();

        // Stereo left (4) linked to right (2)
        if (sh.sample_type & 0x04) != 0
            && let Some(right) = parsed.info.samples.get(usize::from(sh.sample_link))
            && (right.sample_type & 0x02) != 0
        {
            if let (Some(l), Some(r)) = (read_ch(sh), read_ch(right)) {
                let len = l.len().min(r.len());
                channels.push(l[..len].to_vec());
                channels.push(r[..len].to_vec());
                visited.insert(usize::from(sh.sample_link));
                base_name = base_name
                    .trim_end_matches('L')
                    .trim_end_matches("_L")
                    .trim_end_matches("(L)")
                    .trim()
                    .to_string();
                if base_name.is_empty() {
                    base_name = sh.name.clone();
                }
            }
        } else if (sh.sample_type & 0x02) != 0 {
            // Right channel whose left pair is earlier or later — skip if left exists
            if parsed
                .info
                .samples
                .get(usize::from(sh.sample_link))
                .is_some_and(|l| (l.sample_type & 0x04) != 0)
            {
                continue;
            }
        }

        if channels.is_empty() {
            if let Some(mono) = read_ch(sh) {
                channels.push(mono);
            } else {
                if is_sf3_ogg {
                    skipped_compressed += 1;
                }
                continue;
            }
        }
        visited.insert(idx);

        let sr = if sh.sample_rate > 0 {
            sh.sample_rate
        } else {
            44_100
        };
        let unity = if sh.original_pitch <= 127 {
            u32::from(sh.original_pitch)
        } else {
            60
        };

        let frame_len = channels[0].len() as u32;
        let loop_rel = if is_sf3_ogg {
            // SF3 stores loop points directly as sample-frame offsets relative to the decoded clip.
            if sh.end_loop > sh.start_loop && sh.end_loop <= frame_len {
                Some((sh.start_loop, sh.end_loop))
            } else {
                None
            }
        } else if sh.end_loop > sh.start_loop
            && sh.start_loop >= sh.start
            && sh.end_loop <= sh.end
        {
            Some((sh.start_loop - sh.start, sh.end_loop - sh.start))
        } else {
            None
        };

        let smpl = loop_rel.map(|(ls, le)| SmplChunk::with_single_loop(sr, unity, ls, le));
        let clean = sanitize_filename(&base_name, true, 64);
        let rel_wav_name = format!("{idx:03}_{clean}.wav");
        let wav_path = samples_dir.join(&rel_wav_name);

        write_canonical_pcm_wav(
            &wav_path,
            &channels,
            &WavWriteOptions {
                sample_rate: sr,
                bit_depth,
                dither: DitherMode::None,
                smpl,
                cues: Vec::new(),
            },
        )?;
        extracted_wavs.push(wav_path);

        let mut region = format!(
            "<region>\nsample=samples/{rel_wav_name}\npitch_keycenter={unity}\n"
        );
        if let Some((ls, le)) = loop_rel {
            region.push_str(&format!(
                "loop_mode=loop_continuous\nloop_start={ls}\nloop_end={le}\n"
            ));
        }
        sfz_regions.push(region);
    }

    let sfz_path = if write_sfz && !sfz_regions.is_empty() {
        let sfz_name = sanitize_filename(&parsed.info.name, true, 64);
        let p = out_dir.join(format!("{sfz_name}.sfz"));
        let mut content = format!(
            "// Exported by Toneloom from {}\n<global>\n\n",
            parsed.info.name
        );
        for r in sfz_regions {
            content.push_str(&r);
            content.push('\n');
        }
        std::fs::write(&p, content)?;
        Some(p)
    } else {
        None
    };

    Ok(Sf2ExtractReport {
        source: path.to_path_buf(),
        output_dir: out_dir.to_path_buf(),
        extracted_wavs,
        skipped_compressed,
        sfz_path,
    })
}

/// Helper to build a minimal valid 16-bit SF2 SoundFont in memory (great for testing & fixtures).
pub fn build_minimal_sf2_bytes(
    bank_name: &str,
    sample_name: &str,
    pcm_i16: &[i16],
    sample_rate: u32,
    original_pitch: u8,
    loop_range: Option<(u32, u32)>,
) -> Vec<u8> {
    fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len() + 1);
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() & 1 == 1 {
            out.push(0);
        }
        out
    }
    fn list(kind: &[u8; 4], inner: &[u8]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(4 + inner.len());
        payload.extend_from_slice(kind);
        payload.extend_from_slice(inner);
        chunk(b"LIST", &payload)
    }
    fn pad20(s: &str) -> [u8; 20] {
        let mut buf = [0u8; 20];
        let b = s.as_bytes();
        let n = b.len().min(19);
        buf[..n].copy_from_slice(&b[..n]);
        buf
    }

    let mut inam = bank_name.as_bytes().to_vec();
    inam.push(0);
    let info_list = list(b"INFO", &chunk(b"INAM", &inam));

    let mut smpl_bytes = Vec::with_capacity(pcm_i16.len() * 2);
    for &s in pcm_i16 {
        smpl_bytes.extend_from_slice(&s.to_le_bytes());
    }
    let sdta_list = list(b"sdta", &chunk(b"smpl", &smpl_bytes));

    let mut phdr = Vec::new();
    phdr.extend_from_slice(&pad20(bank_name));
    phdr.extend_from_slice(&0u16.to_le_bytes()); // preset
    phdr.extend_from_slice(&0u16.to_le_bytes()); // bank
    phdr.extend_from_slice(&[0u8; 14]);
    phdr.extend_from_slice(&pad20("EOP"));
    phdr.extend_from_slice(&[0u8; 18]);

    let mut shdr = Vec::new();
    shdr.extend_from_slice(&pad20(sample_name));
    shdr.extend_from_slice(&0u32.to_le_bytes()); // start
    shdr.extend_from_slice(&(pcm_i16.len() as u32).to_le_bytes()); // end
    let (ls, le) = loop_range.unwrap_or((0, 0));
    shdr.extend_from_slice(&ls.to_le_bytes());
    shdr.extend_from_slice(&le.to_le_bytes());
    shdr.extend_from_slice(&sample_rate.to_le_bytes());
    shdr.push(original_pitch);
    shdr.push(0); // pitch correction
    shdr.extend_from_slice(&0u16.to_le_bytes()); // link
    shdr.extend_from_slice(&1u16.to_le_bytes()); // monoSample
    shdr.extend_from_slice(&pad20("EOS"));
    shdr.extend_from_slice(&[0u8; 26]);

    let mut pdta_inner = Vec::new();
    pdta_inner.extend_from_slice(&chunk(b"phdr", &phdr));
    pdta_inner.extend_from_slice(&chunk(b"shdr", &shdr));
    let pdta_list = list(b"pdta", &pdta_inner);

    let mut body = Vec::new();
    body.extend_from_slice(b"sfbk");
    body.extend_from_slice(&info_list);
    body.extend_from_slice(&sdta_list);
    body.extend_from_slice(&pdta_list);

    let mut riff = Vec::with_capacity(8 + body.len());
    riff.extend_from_slice(b"RIFF");
    riff.extend_from_slice(&(body.len() as u32).to_le_bytes());
    riff.extend_from_slice(&body);
    riff
}
