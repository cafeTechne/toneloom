use std::f64::consts::PI;
use std::process::Command;

use tempfile::tempdir;
use toneloom_core::formats::sf2::build_minimal_sf2_bytes;
use toneloom_core::riff::{DitherMode, WavWriteOptions, write_canonical_pcm_wav};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_toneloom")
}

fn sine(sr: u32, freq: f64, secs: f64) -> Vec<f64> {
    let n = (f64::from(sr) * secs).round() as usize;
    (0..n)
        .map(|i| 0.65 * (2.0 * PI * freq * (i as f64) / f64::from(sr)).sin())
        .collect()
}

#[test]
fn cli_full_workflow_smoke_test() {
    let dir = tempdir().unwrap();
    let src_dir = dir.path().join("scattered");
    std::fs::create_dir_all(&src_dir).unwrap();

    // Seed two WAVs (48kHz 24-bit + duplicate 48kHz 16-bit) and an SF2
    let sig = vec![sine(48_000, 220.0, 0.25)];
    write_canonical_pcm_wav(
        &src_dir.join("bass_master.wav"),
        &sig,
        &WavWriteOptions {
            sample_rate: 48_000,
            bit_depth: 24,
            dither: DitherMode::None,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();
    write_canonical_pcm_wav(
        &src_dir.join("bass_copy.wav"),
        &sig,
        &WavWriteOptions {
            sample_rate: 48_000,
            bit_depth: 16,
            dither: DitherMode::Tpdf,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();

    let sf2_path = src_dir.join("LeadBank.sf2");
    let pcm_i16: Vec<i16> = sig[0].iter().map(|&s| (s * 32_767.0) as i16).collect();
    std::fs::write(
        &sf2_path,
        build_minimal_sf2_bytes("LeadBank", "SawA3", &pcm_i16, 48_000, 57, Some((200, 4000))),
    )
    .unwrap();

    // 1. profiles
    let out = Command::new(bin()).args(["profiles"]).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("wav-441-16"));

    // 2. audit
    let out = Command::new(bin())
        .args(["audit", src_dir.to_str().unwrap(), "--profile", "roland-mc101"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("SAMPLE_RATE_MISMATCH"));

    // 3. convert
    let conv_out = dir.path().join("converted");
    let out = Command::new(bin())
        .args([
            "convert",
            src_dir.to_str().unwrap(),
            "--out",
            conv_out.to_str().unwrap(),
            "--profile",
            "wav-441-16",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(conv_out.join("bass_master.wav").exists());

    // 4. scan + dedup + collate --dry-run
    let db_path = dir.path().join("lib.db");
    let out = Command::new(bin())
        .args(["scan", "--db", db_path.to_str().unwrap(), src_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());

    let out = Command::new(bin())
        .args(["dedup", "--db", db_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Duplicate groups: 1"));

    let collate_dest = dir.path().join("collated");
    let out = Command::new(bin())
        .args([
            "collate",
            "--db",
            db_path.to_str().unwrap(),
            "--dest",
            collate_dest.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Duplicates skipped: 1"));

    // 5. extract-sf2
    let sf2_out = dir.path().join("sf2_out");
    let out = Command::new(bin())
        .args([
            "extract-sf2",
            sf2_path.to_str().unwrap(),
            "--out",
            sf2_out.to_str().unwrap(),
            "--sfz",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(sf2_out.join("LeadBank.sfz").exists());

    // 6. ableton build-rack + inspect
    let rack_path = dir.path().join("TestKit.adg");
    let out = Command::new(bin())
        .args([
            "ableton",
            "build-rack",
            conv_out.to_str().unwrap(),
            "--out",
            rack_path.to_str().unwrap(),
            "--name",
            "Test Kit",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(rack_path.exists());

    let out = Command::new(bin())
        .args(["ableton", "inspect", rack_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("DrumGroupDevice"));
}
