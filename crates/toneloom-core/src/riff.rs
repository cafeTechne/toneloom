//! Surgical RIFF/WAVE inspector and canonical PCM writer.
//!
//! Hardware samplers and DAWs frequently stumble on subtle WAV issues:
//! `WAVE_FORMAT_EXTENSIBLE` (`0xFFFE`) headers, 32-bit IEEE float payloads,
//! and stray metadata chunks (`BEXT`, `iXML`, `ID3 `, `LIST`, `JUNK`, `FLLR`).
//! At the same time, sampler loop points (`smpl`) and slice markers (`cue `)
//! should be preserved whenever the target supports them.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Result, ToneloomError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WavFormatTag {
    Pcm,
    IeeeFloat,
    Extensible,
    Other(u16),
}

impl WavFormatTag {
    pub fn from_u16(raw: u16) -> Self {
        match raw {
            0x0001 => Self::Pcm,
            0x0003 => Self::IeeeFloat,
            0xFFFE => Self::Extensible,
            other => Self::Other(other),
        }
    }

    pub fn as_u16(self) -> u16 {
        match self {
            Self::Pcm => 0x0001,
            Self::IeeeFloat => 0x0003,
            Self::Extensible => 0xFFFE,
            Self::Other(v) => v,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Pcm => "PCM (0x0001)".to_string(),
            Self::IeeeFloat => "IEEE Float (0x0003)".to_string(),
            Self::Extensible => "WAVE_FORMAT_EXTENSIBLE (0xFFFE)".to_string(),
            Self::Other(v) => format!("Other (0x{v:04X})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkSummary {
    pub id: String,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmplLoop {
    pub cue_point_id: u32,
    pub loop_type: u32,
    pub start: u32,
    pub end: u32,
    pub fraction: u32,
    pub play_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmplChunk {
    pub manufacturer: u32,
    pub product: u32,
    pub sample_period: u32,
    pub midi_unity_note: u32,
    pub midi_pitch_fraction: u32,
    pub smpte_format: u32,
    pub smpte_offset: u32,
    pub loops: Vec<SmplLoop>,
    pub sampler_data: Vec<u8>,
}

impl SmplChunk {
    pub fn with_single_loop(sample_rate: u32, midi_unity_note: u32, start: u32, end: u32) -> Self {
        let sample_period = if sample_rate > 0 {
            (1_000_000_000u64 / u64::from(sample_rate)) as u32
        } else {
            22_675
        };
        Self {
            manufacturer: 0,
            product: 0,
            sample_period,
            midi_unity_note,
            midi_pitch_fraction: 0,
            smpte_format: 0,
            smpte_offset: 0,
            loops: vec![SmplLoop {
                cue_point_id: 0,
                loop_type: 0,
                start,
                end,
                fraction: 0,
                play_count: 0,
            }],
            sampler_data: Vec::new(),
        }
    }

    pub fn rescaled(
        &self,
        orig_sr: u32,
        new_sr: u32,
        trim_start_frames: usize,
        new_num_frames: usize,
    ) -> Self {
        let ratio = if orig_sr > 0 {
            f64::from(new_sr) / f64::from(orig_sr)
        } else {
            1.0
        };
        let max_frame = new_num_frames.saturating_sub(1) as u32;
        let loops = self
            .loops
            .iter()
            .filter_map(|l| {
                let s = (l.start as usize).saturating_sub(trim_start_frames);
                let e = (l.end as usize).saturating_sub(trim_start_frames);
                let new_start = ((s as f64) * ratio).round() as u32;
                let new_end = ((e as f64) * ratio).round() as u32;
                let clamped_start = new_start.min(max_frame);
                let clamped_end = new_end.min(max_frame);
                if clamped_end > clamped_start {
                    Some(SmplLoop {
                        start: clamped_start,
                        end: clamped_end,
                        ..l.clone()
                    })
                } else {
                    None
                }
            })
            .collect();

        Self {
            sample_period: if new_sr > 0 {
                (1_000_000_000u64 / u64::from(new_sr)) as u32
            } else {
                self.sample_period
            },
            loops,
            ..self.clone()
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(36 + self.loops.len() * 24 + self.sampler_data.len());
        buf.extend_from_slice(&self.manufacturer.to_le_bytes());
        buf.extend_from_slice(&self.product.to_le_bytes());
        buf.extend_from_slice(&self.sample_period.to_le_bytes());
        buf.extend_from_slice(&self.midi_unity_note.to_le_bytes());
        buf.extend_from_slice(&self.midi_pitch_fraction.to_le_bytes());
        buf.extend_from_slice(&self.smpte_format.to_le_bytes());
        buf.extend_from_slice(&self.smpte_offset.to_le_bytes());
        buf.extend_from_slice(&(self.loops.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(self.sampler_data.len() as u32).to_le_bytes());
        for lp in &self.loops {
            buf.extend_from_slice(&lp.cue_point_id.to_le_bytes());
            buf.extend_from_slice(&lp.loop_type.to_le_bytes());
            buf.extend_from_slice(&lp.start.to_le_bytes());
            buf.extend_from_slice(&lp.end.to_le_bytes());
            buf.extend_from_slice(&lp.fraction.to_le_bytes());
            buf.extend_from_slice(&lp.play_count.to_le_bytes());
        }
        buf.extend_from_slice(&self.sampler_data);
        buf
    }

    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 36 {
            return None;
        }
        let rd = |off: usize| -> u32 {
            u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        };
        let num_loops = rd(28) as usize;
        let sampler_data_len = rd(32) as usize;
        let mut loops = Vec::with_capacity(num_loops.min(64));
        let mut cursor = 36;
        for _ in 0..num_loops {
            if cursor + 24 > data.len() {
                break;
            }
            loops.push(SmplLoop {
                cue_point_id: rd(cursor),
                loop_type: rd(cursor + 4),
                start: rd(cursor + 8),
                end: rd(cursor + 12),
                fraction: rd(cursor + 16),
                play_count: rd(cursor + 20),
            });
            cursor += 24;
        }
        let end = (cursor + sampler_data_len).min(data.len());
        let sampler_data = if cursor < end {
            data[cursor..end].to_vec()
        } else {
            Vec::new()
        };
        Some(Self {
            manufacturer: rd(0),
            product: rd(4),
            sample_period: rd(8),
            midi_unity_note: rd(12),
            midi_pitch_fraction: rd(16),
            smpte_format: rd(20),
            smpte_offset: rd(24),
            loops,
            sampler_data,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuePoint {
    pub id: u32,
    pub position: u32,
    pub chunk_id: [u8; 4],
    pub chunk_start: u32,
    pub block_start: u32,
    pub sample_offset: u32,
}

impl CuePoint {
    pub fn parse_chunk(data: &[u8]) -> Vec<Self> {
        if data.len() < 4 {
            return Vec::new();
        }
        let rd = |off: usize| -> u32 {
            u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        };
        let count = rd(0) as usize;
        let mut cues = Vec::with_capacity(count.min(1024));
        let mut cursor = 4;
        for _ in 0..count {
            if cursor + 24 > data.len() {
                break;
            }
            cues.push(Self {
                id: rd(cursor),
                position: rd(cursor + 4),
                chunk_id: [
                    data[cursor + 8],
                    data[cursor + 9],
                    data[cursor + 10],
                    data[cursor + 11],
                ],
                chunk_start: rd(cursor + 12),
                block_start: rd(cursor + 16),
                sample_offset: rd(cursor + 20),
            });
            cursor += 24;
        }
        cues
    }

    pub fn encode_chunk(cues: &[Self]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(4 + cues.len() * 24);
        buf.extend_from_slice(&(cues.len() as u32).to_le_bytes());
        for c in cues {
            buf.extend_from_slice(&c.id.to_le_bytes());
            buf.extend_from_slice(&c.position.to_le_bytes());
            buf.extend_from_slice(&c.chunk_id);
            buf.extend_from_slice(&c.chunk_start.to_le_bytes());
            buf.extend_from_slice(&c.block_start.to_le_bytes());
            buf.extend_from_slice(&c.sample_offset.to_le_bytes());
        }
        buf
    }

    pub fn rescale_all(
        cues: &[Self],
        orig_sr: u32,
        new_sr: u32,
        trim_start_frames: usize,
        new_num_frames: usize,
    ) -> Vec<Self> {
        let ratio = if orig_sr > 0 {
            f64::from(new_sr) / f64::from(orig_sr)
        } else {
            1.0
        };
        let max_frame = new_num_frames.saturating_sub(1) as u32;
        cues.iter()
            .filter_map(|c| {
                let offset = (c.sample_offset as usize).checked_sub(trim_start_frames)?;
                let scaled = ((offset as f64) * ratio).round() as u32;
                if scaled <= max_frame {
                    Some(Self {
                        position: scaled,
                        sample_offset: scaled,
                        ..c.clone()
                    })
                } else {
                    None
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiffInspection {
    pub file_size: u64,
    pub format_tag: WavFormatTag,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub data_bytes: u32,
    pub num_frames: u64,
    pub chunks: Vec<ChunkSummary>,
    pub extra_chunks: Vec<String>,
    pub smpl: Option<SmplChunk>,
    pub cues: Vec<CuePoint>,
    pub is_canonical_pcm: bool,
}

pub fn inspect_wav(path: &Path) -> Result<RiffInspection> {
    let bytes = std::fs::read(path)?;
    inspect_wav_bytes(&bytes)
}

pub fn inspect_wav_bytes(bytes: &[u8]) -> Result<RiffInspection> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(ToneloomError::Riff(
            "File is not a standard RIFF/WAVE container".into(),
        ));
    }

    let mut cursor = 12usize;
    let mut format_tag = None;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut block_align = 0u16;
    let mut data_bytes = 0u32;
    let mut chunks = Vec::new();
    let mut extra_chunks = Vec::new();
    let mut smpl = None;
    let mut cues = Vec::new();

    while cursor + 8 <= bytes.len() {
        let id_bytes = &bytes[cursor..cursor + 4];
        let id = String::from_utf8_lossy(id_bytes).to_string();
        let size = u32::from_le_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]);
        cursor += 8;

        let payload_end = (cursor + size as usize).min(bytes.len());
        let payload = &bytes[cursor..payload_end];

        chunks.push(ChunkSummary {
            id: id.clone(),
            size,
        });

        match id_bytes {
            b"fmt " => {
                if payload.len() < 16 {
                    return Err(ToneloomError::Riff("Truncated fmt chunk".into()));
                }
                format_tag = Some(WavFormatTag::from_u16(u16::from_le_bytes([
                    payload[0], payload[1],
                ])));
                channels = u16::from_le_bytes([payload[2], payload[3]]);
                sample_rate =
                    u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                block_align = u16::from_le_bytes([payload[12], payload[13]]);
                bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);
            }
            b"data" => {
                data_bytes = size;
            }
            b"smpl" => {
                smpl = SmplChunk::parse(payload);
            }
            b"cue " => {
                cues = CuePoint::parse_chunk(payload);
            }
            _ => {
                extra_chunks.push(id);
            }
        }

        // RIFF chunks are word-aligned (padded by 1 byte if odd size).
        let padded = (size as usize) + ((size as usize) & 1);
        cursor = cursor.saturating_add(padded);
    }

    let format_tag = format_tag.ok_or_else(|| ToneloomError::Riff("Missing fmt chunk".into()))?;
    let frame_bytes = if block_align > 0 {
        u64::from(block_align)
    } else {
        u64::from(channels) * u64::from(bits_per_sample / 8).max(1)
    };
    let num_frames = u64::from(data_bytes).checked_div(frame_bytes).unwrap_or(0);
    let is_canonical_pcm = format_tag == WavFormatTag::Pcm;

    Ok(RiffInspection {
        file_size: bytes.len() as u64,
        format_tag,
        channels,
        sample_rate,
        bits_per_sample,
        data_bytes,
        num_frames,
        chunks,
        extra_chunks,
        smpl,
        cues,
        is_canonical_pcm,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DitherMode {
    None,
    #[default]
    Tpdf,
    TpdfNoiseShaped,
}

#[derive(Debug, Clone)]
pub struct WavWriteOptions {
    pub sample_rate: u32,
    pub bit_depth: u16,
    pub dither: DitherMode,
    pub smpl: Option<SmplChunk>,
    pub cues: Vec<CuePoint>,
}

impl Default for WavWriteOptions {
    fn default() -> Self {
        Self {
            sample_rate: 44_100,
            bit_depth: 16,
            dither: DitherMode::Tpdf,
            smpl: None,
            cues: Vec::new(),
        }
    }
}

/// Deterministic xorshift64* PRNG for reproducible TPDF dithering.
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [0.0, 1.0)
    #[inline]
    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// Triangular PDF in (-1.0, 1.0)
    #[inline]
    fn next_tpdf(&mut self) -> f64 {
        self.next_f64() - self.next_f64()
    }
}

fn push_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() & 1 == 1 {
        out.push(0);
    }
}

/// Encodes planar f64 audio in `[-1.0, 1.0]` into a strictly canonical RIFF/WAVE
/// integer PCM container (`format_tag = 0x0001`), supporting 16-bit and 24-bit output
/// with optional TPDF dithering and `smpl` / `cue ` chunk preservation.
pub fn encode_canonical_pcm_wav_bytes(
    channels: &[Vec<f64>],
    opts: &WavWriteOptions,
) -> Result<Vec<u8>> {
    if channels.is_empty() {
        return Err(ToneloomError::InvalidInput(
            "Cannot write WAV with zero channels".into(),
        ));
    }
    if opts.bit_depth != 16 && opts.bit_depth != 24 {
        return Err(ToneloomError::InvalidInput(format!(
            "Unsupported PCM bit depth: {} (supported: 16, 24)",
            opts.bit_depth
        )));
    }
    let num_channels = channels.len();
    let num_frames = channels[0].len();
    for ch in channels {
        if ch.len() != num_frames {
            return Err(ToneloomError::InvalidInput(
                "Channel buffers have mismatched lengths".into(),
            ));
        }
    }

    let bytes_per_sample = usize::from(opts.bit_depth / 8);
    let block_align = (num_channels * bytes_per_sample) as u16;
    let byte_rate = opts.sample_rate.saturating_mul(u32::from(block_align));
    let data_len = num_frames
        .checked_mul(num_channels)
        .and_then(|v| v.checked_mul(bytes_per_sample))
        .ok_or_else(|| ToneloomError::Riff("WAV data payload exceeds 4 GiB RIFF limit".into()))?;
    if data_len > u32::MAX as usize {
        return Err(ToneloomError::Riff(
            "WAV data payload exceeds 4 GiB RIFF limit".into(),
        ));
    }

    let mut fmt_payload = Vec::with_capacity(16);
    fmt_payload.extend_from_slice(&WavFormatTag::Pcm.as_u16().to_le_bytes());
    fmt_payload.extend_from_slice(&(num_channels as u16).to_le_bytes());
    fmt_payload.extend_from_slice(&opts.sample_rate.to_le_bytes());
    fmt_payload.extend_from_slice(&byte_rate.to_le_bytes());
    fmt_payload.extend_from_slice(&block_align.to_le_bytes());
    fmt_payload.extend_from_slice(&opts.bit_depth.to_le_bytes());

    let mut data_payload = Vec::with_capacity(data_len);
    let mut rng = XorShift64::new(0x544F_4E45_4C4F_4F4D); // "TONELOOM"
    let mut err_state = vec![0.0f64; num_channels];

    match opts.bit_depth {
        16 => {
            let scale = 32_767.0f64;
            for frame in 0..num_frames {
                for (ch_idx, ch) in channels.iter().enumerate() {
                    let s = ch[frame].clamp(-1.0, 1.0) * scale;
                    let q = match opts.dither {
                        DitherMode::None => s.round(),
                        DitherMode::Tpdf => (s + rng.next_tpdf()).round(),
                        DitherMode::TpdfNoiseShaped => {
                            let shaped = s - 0.5 * err_state[ch_idx];
                            let quant = (shaped + rng.next_tpdf()).round();
                            err_state[ch_idx] = quant - shaped;
                            quant
                        }
                    };
                    let val = q.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
                    data_payload.extend_from_slice(&val.to_le_bytes());
                }
            }
        }
        24 => {
            let scale = 8_388_607.0f64;
            let min_24 = -8_388_608.0f64;
            let max_24 = 8_388_607.0f64;
            for frame in 0..num_frames {
                for (ch_idx, ch) in channels.iter().enumerate() {
                    let s = ch[frame].clamp(-1.0, 1.0) * scale;
                    let q = match opts.dither {
                        DitherMode::None => s.round(),
                        DitherMode::Tpdf => (s + rng.next_tpdf()).round(),
                        DitherMode::TpdfNoiseShaped => {
                            let shaped = s - 0.5 * err_state[ch_idx];
                            let quant = (shaped + rng.next_tpdf()).round();
                            err_state[ch_idx] = quant - shaped;
                            quant
                        }
                    };
                    let val = q.clamp(min_24, max_24) as i32;
                    let le = val.to_le_bytes();
                    data_payload.extend_from_slice(&le[0..3]);
                }
            }
        }
        _ => unreachable!(),
    }

    let mut out = Vec::with_capacity(64 + data_payload.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&0u32.to_le_bytes()); // placeholder
    out.extend_from_slice(b"WAVE");

    push_chunk(&mut out, b"fmt ", &fmt_payload);
    push_chunk(&mut out, b"data", &data_payload);

    if let Some(smpl) = &opts.smpl {
        let smpl_bytes = smpl.to_bytes();
        push_chunk(&mut out, b"smpl", &smpl_bytes);
    }
    if !opts.cues.is_empty() {
        let cue_bytes = CuePoint::encode_chunk(&opts.cues);
        push_chunk(&mut out, b"cue ", &cue_bytes);
    }

    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Ok(out)
}

pub fn write_canonical_pcm_wav(
    path: &Path,
    channels: &[Vec<f64>],
    opts: &WavWriteOptions,
) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = encode_canonical_pcm_wav_bytes(channels, opts)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    Ok(())
}
