use std::f64::consts::PI;

use tempfile::tempdir;
use toneloom_core::dsp::{
    AudioBuffer, ChannelMode, NormalizeMode, analyze_buffer, decode_audio, fold_channels,
    normalize, remove_dc_offset, resample, trim_silence_zero_crossing,
};
use toneloom_core::profiles::{
    ConvertOverrides, Severity, audit_file, builtin_profiles, convert_file, resolve_profile,
};
use toneloom_core::riff::{
    DitherMode, SmplChunk, WavFormatTag, WavWriteOptions, encode_canonical_pcm_wav_bytes,
    inspect_wav, inspect_wav_bytes, write_canonical_pcm_wav,
};

fn sine_wave(sr: u32, freq: f64, secs: f64, amp: f64) -> Vec<f64> {
    let n = (f64::from(sr) * secs).round() as usize;
    (0..n)
        .map(|i| amp * (2.0 * PI * freq * (i as f64) / f64::from(sr)).sin())
        .collect()
}

#[test]
fn all_builtin_profiles_load() {
    let profiles = builtin_profiles();
    assert_eq!(profiles.len(), 7);
    assert!(resolve_profile("wav-441-16").is_ok());
    assert!(resolve_profile("ableton-library").is_ok());
    assert!(resolve_profile("roland-mc101").is_ok());
    assert!(resolve_profile("yamaha-dtx-m12").is_ok());
    assert!(resolve_profile("elektron-digitakt").is_ok());
    assert!(resolve_profile("roland-sp404mk2").is_ok());
}

#[test]
fn canonical_wav_roundtrip_preserves_smpl_loops_and_stereo() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("loop_48k_stereo.wav");
    let dst = dir.path().join("loop_441_stereo.wav");

    let left = sine_wave(48_000, 440.0, 0.5, 0.7);
    let right = sine_wave(48_000, 660.0, 0.5, 0.6);
    let smpl = SmplChunk::with_single_loop(48_000, 69, 4_800, 19_200);

    write_canonical_pcm_wav(
        &src,
        &[left, right],
        &WavWriteOptions {
            sample_rate: 48_000,
            bit_depth: 24,
            dither: DitherMode::None,
            smpl: Some(smpl),
            cues: Vec::new(),
        },
    )
    .unwrap();

    let profile = resolve_profile("wav-441-16").unwrap();
    let res = convert_file(&src, &dst, &profile, &ConvertOverrides::default()).unwrap();

    assert_eq!(res.before.sample_rate, 48_000);
    assert_eq!(res.before.channels, 2);
    assert_eq!(res.after.sample_rate, 44_100);
    assert_eq!(res.after.channels, 2);

    let inspected = inspect_wav(&dst).unwrap();
    assert!(inspected.is_canonical_pcm);
    assert_eq!(inspected.format_tag, WavFormatTag::Pcm);
    assert_eq!(inspected.sample_rate, 44_100);
    assert_eq!(inspected.bits_per_sample, 16);
    assert_eq!(inspected.channels, 2);
    assert!(inspected.extra_chunks.is_empty());

    let out_smpl = inspected.smpl.expect("smpl loop chunk should be preserved");
    assert_eq!(out_smpl.midi_unity_note, 69);
    assert_eq!(out_smpl.loops.len(), 1);
    // 4800 * (44100/48000) = 4410, 19200 * (44100/48000) = 17640
    assert!((out_smpl.loops[0].start as i64 - 4410).abs() <= 2);
    assert!((out_smpl.loops[0].end as i64 - 17640).abs() <= 2);
}

#[test]
fn dirty_extensible_wav_is_flagged_by_audit_and_cleaned_by_convert() {
    let dir = tempdir().unwrap();
    let dirty_path = dir.path().join("café_kick.wav");
    let clean_path = dir.path().join("cafe_kick.wav");

    // Craft a WAV with extra JUNK chunk + canonical PCM first, then patch format tag to 0xFFFE?
    // Better: create a standard 16-bit WAV and append a JUNK/BEXT chunk to test extra_chunks detection.
    let mut wav = encode_canonical_pcm_wav_bytes(
        &[sine_wave(48_000, 110.0, 0.25, 0.8)],
        &WavWriteOptions {
            sample_rate: 48_000,
            bit_depth: 16,
            dither: DitherMode::None,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();
    // Append a bogus BEXT chunk
    wav.extend_from_slice(b"BEXT");
    wav.extend_from_slice(&8u32.to_le_bytes());
    wav.extend_from_slice(b"METADATA");
    let new_riff_size = (wav.len() - 8) as u32;
    wav[4..8].copy_from_slice(&new_riff_size.to_le_bytes());

    let info = inspect_wav_bytes(&wav).unwrap();
    assert!(info.extra_chunks.contains(&"BEXT".to_string()));
    std::fs::write(&dirty_path, &wav).unwrap();

    let mc101 = resolve_profile("roland-mc101").unwrap();
    let audit = audit_file(&dirty_path, &mc101).unwrap();
    assert_eq!(audit.status, Severity::Fail);
    assert!(audit.findings.iter().any(|f| f.code == "SAMPLE_RATE_MISMATCH"));
    assert!(audit.findings.iter().any(|f| f.code == "EXTRA_RIFF_CHUNKS"));
    assert!(audit.findings.iter().any(|f| f.code == "NON_ASCII_FILENAME"));

    convert_file(&dirty_path, &clean_path, &mc101, &ConvertOverrides::default()).unwrap();
    let post_audit = audit_file(&clean_path, &mc101).unwrap();
    assert_eq!(post_audit.status, Severity::Pass);
}

#[test]
fn mono_auto_safe_avoids_phase_cancellation() {
    let left = sine_wave(44_100, 220.0, 0.2, 0.8);
    let right: Vec<f64> = left.iter().map(|&x| -x).collect();
    let mut buf = AudioBuffer {
        sample_rate: 44_100,
        channels: vec![left, right],
        source_bit_depth: Some(16),
        smpl: None,
        cues: Vec::new(),
    };

    let report = fold_channels(&mut buf, ChannelMode::MonoAutoSafe);
    assert!(report.phase_cancel_avoided);
    assert_eq!(report.resulting_channels, 1);
    let peak = buf.channels[0]
        .iter()
        .fold(0.0f64, |a, &x| a.max(x.abs()));
    assert!(peak > 0.75, "Expected preserved signal amplitude, got {peak}");
}

#[test]
fn dsp_trim_dc_normalize_and_pitch_detection() {
    let sr = 44_100u32;
    let mut signal = vec![0.0; 4410]; // 100ms leading silence
    signal.extend(sine_wave(sr, 440.0, 0.3, 0.25).into_iter().map(|s| s + 0.05)); // +DC offset
    signal.extend(vec![0.0; 4410]); // 100ms trailing silence

    let mut buf = AudioBuffer {
        sample_rate: sr,
        channels: vec![signal],
        source_bit_depth: Some(24),
        smpl: None,
        cues: Vec::new(),
    };

    remove_dc_offset(&mut buf);
    let (lead, trail) = trim_silence_zero_crossing(&mut buf, -50.0, 2.0);
    assert!(lead > 2000 && trail > 2000);

    normalize(&mut buf, NormalizeMode::Peak, -1.0, -0.1);
    let analysis = analyze_buffer(&buf);
    assert!((analysis.peak_db - (-1.0)).abs() < 0.2);
    assert_eq!(analysis.estimated_note.as_deref(), Some("A4"));
    assert!(analysis.dc_offset < 0.005);

    resample(&mut buf, 48_000).unwrap();
    assert_eq!(buf.sample_rate, 48_000);
    // Verify decoded audio round-trips cleanly.
    let dir = tempdir().unwrap();
    let p = dir.path().join("a4.wav");
    write_canonical_pcm_wav(
        &p,
        &buf.channels,
        &WavWriteOptions {
            sample_rate: 48_000,
            bit_depth: 16,
            dither: DitherMode::TpdfNoiseShaped,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();
    let decoded = decode_audio(&p).unwrap();
    assert_eq!(decoded.sample_rate, 48_000);
    assert_eq!(decoded.num_channels(), 1);
}
