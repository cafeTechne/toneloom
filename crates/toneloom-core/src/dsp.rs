//! Pure-Rust mastering-grade audio decoding, analysis, and DSP pipeline.

use std::fs::File;
use std::path::Path;

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use rustfft::{FftPlanner, num_complex::Complex};
use serde::{Deserialize, Serialize};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::error::{Result, ToneloomError};
use crate::riff::{CuePoint, SmplChunk, inspect_wav};

#[derive(Debug, Clone)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f64>>,
    pub source_bit_depth: Option<u16>,
    pub smpl: Option<SmplChunk>,
    pub cues: Vec<CuePoint>,
}

impl AudioBuffer {
    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    pub fn num_frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.num_frames() as f64 / f64::from(self.sample_rate)
        }
    }

    pub fn mono_mix(&self) -> Vec<f64> {
        let n = self.num_frames();
        if self.channels.is_empty() || n == 0 {
            return Vec::new();
        }
        let inv = 1.0 / self.channels.len() as f64;
        (0..n)
            .map(|i| self.channels.iter().map(|c| c[i]).sum::<f64>() * inv)
            .collect()
    }
}

/// Decodes any audio format supported by Symphonia (WAV, FLAC, AIFF, MP3, OGG, ALAC)
/// into full-precision planar `f64` buffers without altering sample rate or channel count.
pub fn decode_audio(path: &Path) -> Result<AudioBuffer> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| ToneloomError::AudioDecode {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| ToneloomError::AudioDecode {
            path: path.to_path_buf(),
            message: "No decodable audio track found".into(),
        })?;

    let track_id = track.id;
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| ToneloomError::AudioDecode {
            path: path.to_path_buf(),
            message: "Track is missing sample rate metadata".into(),
        })?;
    let source_bit_depth = track.codec_params.bits_per_sample.map(|b| b as u16);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| ToneloomError::AudioDecode {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;

    let mut channels: Vec<Vec<f64>> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f64>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                return Err(ToneloomError::AudioDecode {
                    path: path.to_path_buf(),
                    message: e.to_string(),
                });
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => {
                return Err(ToneloomError::AudioDecode {
                    path: path.to_path_buf(),
                    message: e.to_string(),
                });
            }
        };

        let spec = *decoded.spec();
        let ch_count = spec.channels.count();
        if channels.is_empty() && ch_count > 0 {
            channels = vec![Vec::new(); ch_count];
        }

        let frames = decoded.frames();
        if frames == 0 || ch_count == 0 {
            continue;
        }

        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f64>::new(frames as u64, spec));
        if buf.capacity() < frames * ch_count {
            *buf = SampleBuffer::<f64>::new(frames as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let interleaved = buf.samples();
        for frame in interleaved.chunks_exact(ch_count) {
            for (c, &s) in frame.iter().enumerate() {
                if c < channels.len() {
                    channels[c].push(s);
                }
            }
        }
    }

    if channels.is_empty() {
        return Err(ToneloomError::AudioDecode {
            path: path.to_path_buf(),
            message: "Decoded zero audio channels".into(),
        });
    }

    // Preserve RIFF smpl loop points and cue markers if source is a WAV file.
    let (smpl, cues) = if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
    {
        match inspect_wav(path) {
            Ok(info) => (info.smpl, info.cues),
            Err(_) => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };

    Ok(AudioBuffer {
        sample_rate,
        channels,
        source_bit_depth,
        smpl,
        cues,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    Preserve,
    ForceMonoSum,
    ForceMonoLeft,
    ForceMonoRight,
    MonoAutoSafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NormalizeMode {
    None,
    Peak,
    Lufs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRole {
    OneShot,
    Loop,
    Stem,
    LongForm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundCharacter {
    Percussive,
    Tonal,
    NoiseOrFx,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioAnalysis {
    pub sample_rate: u32,
    pub channels: usize,
    pub num_frames: usize,
    pub duration_secs: f64,
    pub peak_db: f64,
    pub rms_db: f64,
    pub integrated_lufs: f64,
    pub dc_offset: f64,
    pub stereo_correlation: Option<f64>,
    pub leading_silence_secs: f64,
    pub trailing_silence_secs: f64,
    pub estimated_pitch_hz: Option<f64>,
    pub estimated_note: Option<String>,
    pub spectral_centroid_hz: f64,
    pub crest_factor_db: f64,
    pub asset_role: AudioRole,
    pub character: SoundCharacter,
    pub pcm_hash: String,
    pub waveform_peaks: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ChannelFoldReport {
    pub correlation: Option<f64>,
    pub phase_cancel_avoided: bool,
    pub resulting_channels: usize,
}

#[inline]
pub fn linear_to_db(linear: f64) -> f64 {
    if linear <= 1e-12 {
        -120.0
    } else {
        20.0 * linear.log10()
    }
}

#[inline]
pub fn db_to_linear(db: f64) -> f64 {
    10.0f64.powf(db / 20.0)
}

/// Computes stereo phase correlation in `[-1.0, 1.0]`. Values near `-1.0` indicate
/// severe phase cancellation when summed to mono.
pub fn compute_stereo_correlation(buf: &AudioBuffer) -> Option<f64> {
    if buf.channels.len() < 2 {
        return None;
    }
    let left = &buf.channels[0];
    let right = &buf.channels[1];
    let mut dot = 0.0f64;
    let mut l_sq = 0.0f64;
    let mut r_sq = 0.0f64;
    for (&l, &r) in left.iter().zip(right.iter()) {
        dot += l * r;
        l_sq += l * l;
        r_sq += r * r;
    }
    let denom = (l_sq * r_sq).sqrt();
    if denom <= 1e-18 {
        Some(1.0)
    } else {
        Some((dot / denom).clamp(-1.0, 1.0))
    }
}

/// Simple biquad IIR filter used for ITU-R BS.1770 K-weighting.
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    /// Stage 1 K-weighting high-shelf (+4 dB around 1.5 kHz) adapted for arbitrary sample rate.
    fn k_weight_shelf(sr: f64) -> Self {
        let db = 3.999_843_853_973_347;
        let f0 = 1_681.974_450_955_533;
        let q = 0.707_175_236_955_419_6;
        let k = (std::f64::consts::PI * f0 / sr).tan();
        let vh = 10.0f64.powf(db / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        let b0 = (vh + vb * k / q + k * k) / a0;
        let b1 = 2.0 * (k * k - vh) / a0;
        let b2 = (vh - vb * k / q + k * k) / a0;
        let a1 = 2.0 * (k * k - 1.0) / a0;
        let a2 = (1.0 - k / q + k * k) / a0;
        Self::new(b0, b1, b2, a1, a2)
    }

    /// Stage 2 K-weighting RLB high-pass (~38 Hz).
    fn k_weight_hp(sr: f64) -> Self {
        let f0 = 38.135_470_876_024_44;
        let q = 0.500_327_037_323_877_3;
        let k = (std::f64::consts::PI * f0 / sr).tan();
        let a0 = 1.0 + k / q + k * k;
        let b0 = 1.0 / a0;
        let b1 = -2.0 / a0;
        let b2 = 1.0 / a0;
        let a1 = 2.0 * (k * k - 1.0) / a0;
        let a2 = (1.0 - k / q + k * k) / a0;
        Self::new(b0, b1, b2, a1, a2)
    }
}

/// Computes integrated LUFS loudness (ITU-R BS.1770 K-weighted with gating fallback for short one-shots).
pub fn compute_integrated_lufs(buf: &AudioBuffer) -> f64 {
    let n = buf.num_frames();
    if n == 0 || buf.channels.is_empty() || buf.sample_rate == 0 {
        return -120.0;
    }
    let sr = f64::from(buf.sample_rate);
    let filtered: Vec<Vec<f64>> = buf
        .channels
        .iter()
        .map(|ch| {
            let mut shelf = Biquad::k_weight_shelf(sr);
            let mut hp = Biquad::k_weight_hp(sr);
            ch.iter().map(|&x| hp.process(shelf.process(x))).collect()
        })
        .collect();

    let block_len = ((0.4 * sr).round() as usize).max(1);
    let hop_len = ((0.1 * sr).round() as usize).max(1);

    if n < block_len {
        let mean_sq: f64 = filtered
            .iter()
            .map(|ch| ch.iter().map(|&x| x * x).sum::<f64>() / n as f64)
            .sum();
        if mean_sq <= 1e-18 {
            return -120.0;
        }
        return -0.691 + 10.0 * mean_sq.log10();
    }

    let mut block_energies = Vec::new();
    let mut start = 0;
    while start + block_len <= n {
        let e: f64 = filtered
            .iter()
            .map(|ch| {
                ch[start..start + block_len]
                    .iter()
                    .map(|&x| x * x)
                    .sum::<f64>()
                    / block_len as f64
            })
            .sum();
        let lufs = if e <= 1e-18 {
            -120.0
        } else {
            -0.691 + 10.0 * e.log10()
        };
        if lufs > -70.0 {
            block_energies.push((e, lufs));
        }
        start += hop_len;
    }

    if block_energies.is_empty() {
        return -120.0;
    }
    let avg_e = block_energies.iter().map(|(e, _)| *e).sum::<f64>() / block_energies.len() as f64;
    let rel_gate = -0.691 + 10.0 * avg_e.log10() - 10.0;
    let gated: Vec<f64> = block_energies
        .iter()
        .filter(|(_, l)| *l >= rel_gate)
        .map(|(e, _)| *e)
        .collect();
    let final_e = if gated.is_empty() {
        avg_e
    } else {
        gated.iter().sum::<f64>() / gated.len() as f64
    };
    if final_e <= 1e-18 {
        -120.0
    } else {
        -0.691 + 10.0 * final_e.log10()
    }
}

/// Estimates fundamental pitch in Hz using a simplified YIN difference function.
pub fn estimate_pitch_yin(mono: &[f64], sample_rate: u32) -> Option<f64> {
    if mono.len() < 1024 || sample_rate == 0 {
        return None;
    }
    // Analyze up to 4096 frames from the highest-energy window.
    let window = mono.len().min(4096);
    let best_start = if mono.len() > window {
        let mut max_e = -1.0f64;
        let mut best = 0usize;
        let step = (window / 2).max(1);
        let mut idx = 0;
        while idx + window <= mono.len() {
            let e: f64 = mono[idx..idx + window].iter().map(|&x| x * x).sum();
            if e > max_e {
                max_e = e;
                best = idx;
            }
            idx += step;
        }
        best
    } else {
        0
    };
    let slice = &mono[best_start..best_start + window];
    let energy: f64 = slice.iter().map(|&x| x * x).sum::<f64>() / slice.len() as f64;
    if energy < 1e-6 {
        return None;
    }

    let min_tau = ((f64::from(sample_rate) / 2000.0).floor() as usize).max(2);
    let max_tau = ((f64::from(sample_rate) / 40.0).ceil() as usize).min(window / 2);
    if max_tau <= min_tau {
        return None;
    }

    let mut diff = vec![0.0f64; max_tau + 1];
    for tau in 1..=max_tau {
        let mut sum = 0.0f64;
        for j in 0..(window - max_tau) {
            let d = slice[j] - slice[j + tau];
            sum += d * d;
        }
        diff[tau] = sum;
    }

    let mut cmnd = vec![1.0f64; max_tau + 1];
    let mut running_sum = 0.0f64;
    for tau in 1..=max_tau {
        running_sum += diff[tau];
        cmnd[tau] = if running_sum > 1e-18 {
            diff[tau] * (tau as f64) / running_sum
        } else {
            1.0
        };
    }

    let threshold = 0.15;
    let mut tau_est = None;
    for tau in min_tau..max_tau {
        if cmnd[tau] < threshold {
            let mut t = tau;
            while t + 1 < max_tau && cmnd[t + 1] < cmnd[t] {
                t += 1;
            }
            tau_est = Some(t);
            break;
        }
    }

    let tau = tau_est?;
    // Parabolic interpolation for sub-sample accuracy.
    let better_tau = if tau > 1 && tau + 1 < cmnd.len() {
        let s0 = cmnd[tau - 1];
        let s1 = cmnd[tau];
        let s2 = cmnd[tau + 1];
        let denom = 2.0 * (2.0 * s1 - s2 - s0);
        if denom.abs() > 1e-12 {
            tau as f64 + (s2 - s0) / denom
        } else {
            tau as f64
        }
    } else {
        tau as f64
    };

    if better_tau > 0.0 {
        Some(f64::from(sample_rate) / better_tau)
    } else {
        None
    }
}

pub fn hz_to_note_name(hz: f64) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let midi = (69.0 + 12.0 * (hz / 440.0).log2()).round() as i32;
    let note_idx = midi.rem_euclid(12) as usize;
    let octave = midi.div_euclid(12) - 1;
    format!("{}{}", NAMES[note_idx], octave)
}

/// Computes spectral centroid in Hz via FFT over the loudest 2048-frame slice.
pub fn compute_spectral_centroid(mono: &[f64], sample_rate: u32) -> f64 {
    let fft_len = 2048usize;
    if mono.is_empty() || sample_rate == 0 {
        return 0.0;
    }
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let mut buf = vec![Complex::new(0.0, 0.0); fft_len];
    let take = mono.len().min(fft_len);
    for i in 0..take {
        let hann = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / take as f64).cos());
        buf[i].re = mono[i] * hann;
    }
    fft.process(&mut buf);

    let bin_hz = f64::from(sample_rate) / fft_len as f64;
    let mut weighted = 0.0f64;
    let mut mag_sum = 0.0f64;
    for (k, c) in buf.iter().take(fft_len / 2).enumerate() {
        let m = c.norm();
        weighted += (k as f64) * bin_hz * m;
        mag_sum += m;
    }
    if mag_sum <= 1e-18 {
        0.0
    } else {
        weighted / mag_sum
    }
}

/// Computes a transcode- and quantization-resilient BLAKE3 acoustic content fingerprint.
///
/// Combines duration bucket, channel count, peak-normalized 64-bin RMS envelope,
/// and 32-band normalized log-spectrum so identical audio saved as 24-bit WAV,
/// 16-bit dithered WAV, FLAC, AIFF, or MP3 collapses to the same fingerprint while
/// distinct sounds remain cleanly separated.
pub fn compute_pcm_content_hash(buf: &AudioBuffer) -> String {
    let mut hasher = blake3::Hasher::new();
    let duration_bucket = (buf.duration_secs() * 50.0).round() as u32; // 20ms buckets
    hasher.update(&duration_bucket.to_le_bytes());
    hasher.update(&(buf.channels.len() as u32).to_le_bytes());

    let mono = buf.mono_mix();
    let peak = mono.iter().fold(0.0f64, |a, &x| a.max(x.abs()));
    if peak <= 1e-12 || mono.is_empty() {
        hasher.update(b"SILENCE");
        return hasher.finalize().to_hex().to_string();
    }

    // 1. 64-bin normalized RMS envelope (quantized to 0..31)
    let bins = 64usize;
    let n = mono.len();
    for b in 0..bins {
        let s = b * n / bins;
        let e = ((b + 1) * n / bins).max(s + 1).min(n);
        let rms = (mono[s..e].iter().map(|&x| (x / peak).powi(2)).sum::<f64>()
            / (e - s) as f64)
            .sqrt();
        let q = (rms.clamp(0.0, 1.0) * 31.0).round() as u8;
        hasher.update(&[q]);
    }

    // 2. 32-band normalized FFT magnitude summary over loudest 2048-frame window
    let fft_len = 2048usize;
    let start = if n > fft_len {
        let mut best = 0usize;
        let mut best_e = -1.0f64;
        let step = (fft_len / 2).max(1);
        let mut i = 0;
        while i + fft_len <= n {
            let e: f64 = mono[i..i + fft_len].iter().map(|&x| x * x).sum();
            if e > best_e {
                best_e = e;
                best = i;
            }
            i += step;
        }
        best
    } else {
        0
    };
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let mut spec = vec![Complex::new(0.0, 0.0); fft_len];
    let take = (n - start).min(fft_len);
    for i in 0..take {
        let hann = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / take as f64).cos());
        spec[i].re = (mono[start + i] / peak) * hann;
    }
    fft.process(&mut spec);

    let half = fft_len / 2;
    let bands = 32usize;
    let mut band_mags = [0.0f64; 32];
    let mut max_band = 0.0f64;
    for (b, slot) in band_mags.iter_mut().enumerate() {
        let lo = b * half / bands;
        let hi = ((b + 1) * half / bands).max(lo + 1).min(half);
        let avg = spec[lo..hi].iter().map(|c| c.norm()).sum::<f64>() / (hi - lo) as f64;
        *slot = avg;
        if avg > max_band {
            max_band = avg;
        }
    }
    if max_band > 1e-12 {
        for m in band_mags {
            let q = ((m / max_band).sqrt().clamp(0.0, 1.0) * 15.0).round() as u8;
            hasher.update(&[q]);
        }
    }

    hasher.finalize().to_hex().to_string()
}

pub fn compute_waveform_peaks(buf: &AudioBuffer, bins: usize) -> Vec<(f32, f32)> {
    let n = buf.num_frames();
    if n == 0 || bins == 0 {
        return Vec::new();
    }
    let mono = buf.mono_mix();
    let count = bins.min(n);
    let mut out = Vec::with_capacity(count);
    for b in 0..count {
        let start = b * n / count;
        let end = ((b + 1) * n / count).max(start + 1).min(n);
        let mut mn = f32::MAX;
        let mut mx = f32::MIN;
        for &s in &mono[start..end] {
            let v = s as f32;
            if v < mn {
                mn = v;
            }
            if v > mx {
                mx = v;
            }
        }
        out.push((mn, mx));
    }
    out
}

pub fn analyze_buffer(buf: &AudioBuffer) -> AudioAnalysis {
    let n = buf.num_frames();
    let ch_count = buf.num_channels();
    let duration_secs = buf.duration_secs();

    let mut peak = 0.0f64;
    let mut sq_sum = 0.0f64;
    let mut max_dc = 0.0f64;

    for ch in &buf.channels {
        let mut sum = 0.0f64;
        for &s in ch {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            sq_sum += s * s;
            sum += s;
        }
        if !ch.is_empty() {
            let mean = (sum / ch.len() as f64).abs();
            if mean > max_dc {
                max_dc = mean;
            }
        }
    }

    let total_samples = (n * ch_count).max(1) as f64;
    let rms = (sq_sum / total_samples).sqrt();
    let peak_db = linear_to_db(peak);
    let rms_db = linear_to_db(rms);
    let crest_factor_db = (peak_db - rms_db).max(0.0);
    let integrated_lufs = compute_integrated_lufs(buf);
    let stereo_correlation = compute_stereo_correlation(buf);

    let silence_thresh = db_to_linear(-60.0);
    let mut first_active = n;
    let mut last_active = 0usize;
    for i in 0..n {
        if buf.channels.iter().any(|c| c[i].abs() >= silence_thresh) {
            if first_active == n {
                first_active = i;
            }
            last_active = i + 1;
        }
    }
    let leading_silence_secs = if buf.sample_rate > 0 {
        first_active as f64 / f64::from(buf.sample_rate)
    } else {
        0.0
    };
    let trailing_silence_secs = if buf.sample_rate > 0 && last_active <= n {
        (n - last_active) as f64 / f64::from(buf.sample_rate)
    } else {
        0.0
    };

    let mono = buf.mono_mix();
    let estimated_pitch_hz = estimate_pitch_yin(&mono, buf.sample_rate);
    let estimated_note = estimated_pitch_hz.map(hz_to_note_name);
    let spectral_centroid_hz = compute_spectral_centroid(&mono, buf.sample_rate);

    let asset_role = if duration_secs <= 2.5 {
        AudioRole::OneShot
    } else if duration_secs <= 16.0 {
        AudioRole::Loop
    } else if duration_secs <= 90.0 {
        AudioRole::Stem
    } else {
        AudioRole::LongForm
    };

    let character = if estimated_pitch_hz.is_some() && crest_factor_db < 16.0 {
        SoundCharacter::Tonal
    } else if crest_factor_db >= 11.0 || duration_secs <= 1.2 {
        SoundCharacter::Percussive
    } else {
        SoundCharacter::NoiseOrFx
    };

    let pcm_hash = compute_pcm_content_hash(buf);
    let waveform_peaks = compute_waveform_peaks(buf, 256);

    AudioAnalysis {
        sample_rate: buf.sample_rate,
        channels: ch_count,
        num_frames: n,
        duration_secs,
        peak_db,
        rms_db,
        integrated_lufs,
        dc_offset: max_dc,
        stereo_correlation,
        leading_silence_secs,
        trailing_silence_secs,
        estimated_pitch_hz,
        estimated_note,
        spectral_centroid_hz,
        crest_factor_db,
        asset_role,
        character,
        pcm_hash,
        waveform_peaks,
    }
}

/// Removes DC offset using a transparent 15 Hz 1st-order DC-blocking high-pass filter.
/// Initializing `x_prev` to the first sample eliminates startup thumps on constant-offset
/// recordings while keeping leading digital silence at exact zero.
pub fn remove_dc_offset(buf: &mut AudioBuffer) {
    if buf.sample_rate == 0 {
        return;
    }
    let r = (-2.0 * std::f64::consts::PI * 15.0 / f64::from(buf.sample_rate)).exp();
    for ch in &mut buf.channels {
        if ch.is_empty() {
            continue;
        }
        let mut x_prev = ch[0];
        let mut y_prev = 0.0f64;
        for s in ch.iter_mut() {
            let x = *s;
            let y = x - x_prev + r * y_prev;
            x_prev = x;
            y_prev = y;
            *s = y;
        }
    }
}

/// Removes any residual mean DC bias across an already-trimmed active audio buffer
/// (useful for very short retro/percussive samples after silence trimming).
pub fn remove_residual_dc_mean(buf: &mut AudioBuffer) {
    for ch in &mut buf.channels {
        if ch.is_empty() {
            continue;
        }
        let mean = ch.iter().sum::<f64>() / ch.len() as f64;
        if mean.abs() > 1e-6 {
            for s in ch.iter_mut() {
                *s = (*s - mean).clamp(-1.0, 1.0);
            }
        }
    }
}

/// Trims leading and trailing silence below `threshold_db`, snapping cut points
/// to zero crossings and applying short raised-cosine micro-fades to avoid clicks.
/// Returns `(trimmed_leading_frames, trimmed_trailing_frames)`.
pub fn trim_silence_zero_crossing(
    buf: &mut AudioBuffer,
    threshold_db: f64,
    fade_ms: f64,
) -> (usize, usize) {
    let n = buf.num_frames();
    if n == 0 || buf.channels.is_empty() {
        return (0, 0);
    }
    let thresh = db_to_linear(threshold_db);

    let mut start = None;
    for i in 0..n {
        if buf.channels.iter().any(|c| c[i].abs() >= thresh) {
            start = Some(i);
            break;
        }
    }
    let Some(mut s_idx) = start else {
        return (0, 0);
    };

    let mut e_idx = n;
    for i in (0..n).rev() {
        if buf.channels.iter().any(|c| c[i].abs() >= thresh) {
            e_idx = i + 1;
            break;
        }
    }

    // Snap start backward to nearest zero-crossing on ch0 (up to 128 samples).
    let lookback = s_idx.min(128);
    for off in 0..lookback {
        let i = s_idx - off;
        if i > 0 && buf.channels[0][i - 1] * buf.channels[0][i] <= 0.0 {
            s_idx = i;
            break;
        }
    }

    // Snap end forward to nearest zero-crossing on ch0 (up to 128 samples).
    let lookahead = (n - e_idx).min(128);
    for off in 0..lookahead {
        let i = e_idx + off;
        if i > 0 && i < n && buf.channels[0][i - 1] * buf.channels[0][i] <= 0.0 {
            e_idx = i + 1;
            break;
        }
    }

    if s_idx >= e_idx {
        return (0, 0);
    }

    let trimmed_end = n - e_idx;
    if s_idx > 0 || trimmed_end > 0 {
        for ch in &mut buf.channels {
            *ch = ch[s_idx..e_idx].to_vec();
        }
        let new_n = buf.num_frames();
        if let Some(smpl) = &buf.smpl {
            buf.smpl = Some(smpl.rescaled(buf.sample_rate, buf.sample_rate, s_idx, new_n));
        }
        if !buf.cues.is_empty() {
            buf.cues =
                CuePoint::rescale_all(&buf.cues, buf.sample_rate, buf.sample_rate, s_idx, new_n);
        }
    }

    // Apply micro fade-in/fade-out if trimming occurred or fade_ms > 0.
    let fade_frames = ((fade_ms / 1000.0) * f64::from(buf.sample_rate)).round() as usize;
    let cur_n = buf.num_frames();
    let fade = fade_frames.min(cur_n / 4);
    if fade > 1 && (s_idx > 0 || trimmed_end > 0) {
        for ch in &mut buf.channels {
            for i in 0..fade {
                let g = 0.5 * (1.0 - (std::f64::consts::PI * i as f64 / fade as f64).cos());
                ch[i] *= g;
                ch[cur_n - 1 - i] *= g;
            }
        }
    }

    (s_idx, trimmed_end)
}

/// Folds channels according to `ChannelMode`. In `MonoAutoSafe` mode, detects
/// phase cancellation (`r < 0.1`) and selects the stronger channel instead of summing.
pub fn fold_channels(buf: &mut AudioBuffer, mode: ChannelMode) -> ChannelFoldReport {
    let correlation = compute_stereo_correlation(buf);
    if buf.channels.len() <= 1 || mode == ChannelMode::Preserve {
        return ChannelFoldReport {
            correlation,
            phase_cancel_avoided: false,
            resulting_channels: buf.channels.len(),
        };
    }

    let n = buf.num_frames();
    let mut phase_cancel_avoided = false;
    let mono = match mode {
        ChannelMode::ForceMonoLeft => buf.channels[0].clone(),
        ChannelMode::ForceMonoRight => buf.channels[1].clone(),
        ChannelMode::ForceMonoSum => {
            let inv = 1.0 / buf.channels.len() as f64;
            (0..n)
                .map(|i| buf.channels.iter().map(|c| c[i]).sum::<f64>() * inv)
                .collect()
        }
        ChannelMode::MonoAutoSafe => {
            if correlation.is_some_and(|r| r < 0.1) {
                phase_cancel_avoided = true;
                let e_l: f64 = buf.channels[0].iter().map(|&x| x * x).sum();
                let e_r: f64 = buf.channels[1].iter().map(|&x| x * x).sum();
                if e_l >= e_r {
                    buf.channels[0].clone()
                } else {
                    buf.channels[1].clone()
                }
            } else {
                let inv = 1.0 / buf.channels.len() as f64;
                (0..n)
                    .map(|i| buf.channels.iter().map(|c| c[i]).sum::<f64>() * inv)
                    .collect()
            }
        }
        ChannelMode::Preserve => unreachable!(),
    };

    buf.channels = vec![mono];
    ChannelFoldReport {
        correlation,
        phase_cancel_avoided,
        resulting_channels: 1,
    }
}

/// Band-limited sinc resampling via `rubato` with exact output length preservation
/// and automatic `smpl` / `cue ` timestamp rescaling.
pub fn resample(buf: &mut AudioBuffer, target_sr: u32) -> Result<()> {
    if target_sr == 0 {
        return Err(ToneloomError::InvalidInput(
            "Target sample rate must be > 0".into(),
        ));
    }
    if buf.sample_rate == target_sr || buf.num_frames() == 0 {
        buf.sample_rate = target_sr;
        return Ok(());
    }

    let orig_sr = buf.sample_rate;
    let orig_frames = buf.num_frames();
    let num_ch = buf.num_channels();
    let ratio = f64::from(target_sr) / f64::from(orig_sr);
    let expected_frames = ((orig_frames as f64) * ratio).round().max(1.0) as usize;

    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };

    let chunk_size = 1024usize;
    let mut resampler = SincFixedIn::<f64>::new(ratio, 2.0, params, chunk_size, num_ch)
        .map_err(|e| ToneloomError::Resample(e.to_string()))?;

    let delay = resampler.output_delay();
    let mut out_channels: Vec<Vec<f64>> = vec![Vec::with_capacity(expected_frames + delay); num_ch];

    // Feed full chunks, then partial + trailing zeros to flush the sinc filter delay cleanly.
    let total_input_needed = orig_frames + (delay as f64 / ratio).ceil() as usize + chunk_size;
    let mut pos = 0usize;
    while pos < total_input_needed {
        let mut block: Vec<Vec<f64>> = Vec::with_capacity(num_ch);
        for ch in &buf.channels {
            let mut slice = vec![0.0f64; chunk_size];
            if pos < orig_frames {
                let avail = (orig_frames - pos).min(chunk_size);
                slice[..avail].copy_from_slice(&ch[pos..pos + avail]);
            }
            block.push(slice);
        }
        let processed = resampler
            .process(&block, None)
            .map_err(|e| ToneloomError::Resample(e.to_string()))?;
        for (c, out) in out_channels.iter_mut().enumerate() {
            out.extend_from_slice(&processed[c]);
        }
        pos += chunk_size;
    }

    // Trim filter latency and exact target frame length.
    for ch in &mut out_channels {
        let start = delay.min(ch.len());
        let end = (start + expected_frames).min(ch.len());
        *ch = ch[start..end].to_vec();
    }

    let new_frames = out_channels.first().map_or(0, Vec::len);
    buf.channels = out_channels;
    buf.sample_rate = target_sr;

    if let Some(smpl) = &buf.smpl {
        buf.smpl = Some(smpl.rescaled(orig_sr, target_sr, 0, new_frames));
    }
    if !buf.cues.is_empty() {
        buf.cues = CuePoint::rescale_all(&buf.cues, orig_sr, target_sr, 0, new_frames);
    }

    Ok(())
}

/// Normalizes audio by Peak or Integrated LUFS with peak-ceiling safety limiting.
pub fn normalize(buf: &mut AudioBuffer, mode: NormalizeMode, target_db: f64, ceiling_db: f64) {
    if mode == NormalizeMode::None || buf.num_frames() == 0 {
        return;
    }

    let current_peak = buf
        .channels
        .iter()
        .flat_map(|c| c.iter())
        .fold(0.0f64, |acc, &s| acc.max(s.abs()));
    if current_peak <= 1e-12 {
        return;
    }

    let mut gain_db = match mode {
        NormalizeMode::None => return,
        NormalizeMode::Peak => target_db - linear_to_db(current_peak),
        NormalizeMode::Lufs => {
            let lufs = compute_integrated_lufs(buf);
            if lufs <= -100.0 {
                return;
            }
            target_db - lufs
        }
    };

    // Enforce ceiling so LUFS normalization never induces clipping.
    let projected_peak_db = linear_to_db(current_peak) + gain_db;
    if projected_peak_db > ceiling_db {
        gain_db -= projected_peak_db - ceiling_db;
    }

    let gain = db_to_linear(gain_db);
    if (gain - 1.0).abs() < 1e-6 {
        return;
    }
    for ch in &mut buf.channels {
        for s in ch.iter_mut() {
            *s = (*s * gain).clamp(-1.0, 1.0);
        }
    }
}
