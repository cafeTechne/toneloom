use std::f64::consts::PI;

use tempfile::tempdir;
use toneloom_core::catalog::{AssetFilter, AssetKind, Catalog};
use toneloom_core::collate::{CollateConfig, execute_collation, plan_collation};
use toneloom_core::formats::midi::{MidiRole, SimpleMidiNote, write_smf_type0};
use toneloom_core::formats::sfz::inspect_sfz;
use toneloom_core::riff::{DitherMode, WavWriteOptions, write_canonical_pcm_wav};

fn sine(sr: u32, freq: f64, secs: f64) -> Vec<f64> {
    let n = (f64::from(sr) * secs).round() as usize;
    (0..n)
        .map(|i| 0.6 * (2.0 * PI * freq * (i as f64) / f64::from(sr)).sin())
        .collect()
}

fn minimal_midi_drum_bytes() -> Vec<u8> {
    // Minimal Type-0 SMF, 480 TPB, tempo 120 BPM, 1 note on channel 9 (MIDI ch 10 drums)
    let mut track = Vec::new();
    // Delta 0, Meta Tempo 500000 (0x07A120)
    track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
    // Delta 0, NoteOn ch9 (0x99), note 36 (C1 kick), vel 100
    track.extend_from_slice(&[0x00, 0x99, 36, 100]);
    // Delta 480 (0x83 0x60), NoteOff ch9 (0x89), note 36, vel 0
    track.extend_from_slice(&[0x83, 0x60, 0x89, 36, 0]);
    // End of track
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

    let mut smf = Vec::new();
    smf.extend_from_slice(b"MThd");
    smf.extend_from_slice(&6u32.to_be_bytes());
    smf.extend_from_slice(&0u16.to_be_bytes()); // format 0
    smf.extend_from_slice(&1u16.to_be_bytes()); // 1 track
    smf.extend_from_slice(&480u16.to_be_bytes()); // 480 TPB
    smf.extend_from_slice(b"MTrk");
    smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
    smf.extend_from_slice(&track);
    smf
}

#[test]
fn scan_dedup_by_pcm_quality_and_safe_collate() {
    let drive_a = tempdir().unwrap();
    let drive_b = tempdir().unwrap();
    let dest = tempdir().unwrap();

    // Same audio written at 24-bit on drive_a and 16-bit (TPDF-dithered, different filename) on drive_b
    let audio = vec![sine(44_100, 330.0, 0.35)];
    let other_audio = vec![sine(44_100, 880.0, 0.35)];
    let hi_res = drive_a.path().join("lead_24bit.wav");
    let lo_res = drive_b.path().join("lead_copy_16bit.wav");
    let distinct = drive_a.path().join("pluck_880hz.wav");
    write_canonical_pcm_wav(
        &hi_res,
        &audio,
        &WavWriteOptions {
            sample_rate: 44_100,
            bit_depth: 24,
            dither: DitherMode::None,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();
    write_canonical_pcm_wav(
        &lo_res,
        &audio,
        &WavWriteOptions {
            sample_rate: 44_100,
            bit_depth: 16,
            dither: DitherMode::Tpdf,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();
    write_canonical_pcm_wav(
        &distinct,
        &other_audio,
        &WavWriteOptions {
            sample_rate: 44_100,
            bit_depth: 16,
            dither: DitherMode::None,
            smpl: None,
            cues: Vec::new(),
        },
    )
    .unwrap();

    // Also add a MIDI drum groove on drive_b
    let midi_path = drive_b.path().join("boom_bap.mid");
    std::fs::write(&midi_path, minimal_midi_drum_bytes()).unwrap();

    // Add two musically identical C-major chord progression MIDIs with different track names & filenames
    let chord_notes = vec![
        SimpleMidiNote { start_beats: 0.0, duration_beats: 2.0, pitch: 60, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 0.0, duration_beats: 2.0, pitch: 64, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 0.0, duration_beats: 2.0, pitch: 67, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 2.0, duration_beats: 2.0, pitch: 65, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 2.0, duration_beats: 2.0, pitch: 69, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 2.0, duration_beats: 2.0, pitch: 72, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 4.0, duration_beats: 2.0, pitch: 67, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 4.0, duration_beats: 2.0, pitch: 71, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 4.0, duration_beats: 2.0, pitch: 74, velocity: 90, channel: 0 },
    ];
    let chords_a = drive_a.path().join("c_chords_orig.mid");
    let chords_b = drive_b.path().join("c_chords_renamed.mid");
    write_smf_type0(&chords_a, 120.0, Some("Piano Chords"), &chord_notes).unwrap();
    write_smf_type0(&chords_b, 128.0, Some("Different Track Name"), &chord_notes).unwrap();

    // Add an SFZ referencing lead_24bit.wav in the same folder to verify auto-bundling during collation
    let sfz_path = drive_a.path().join("MySynth.sfz");
    std::fs::write(&sfz_path, "<region>\nsample=lead_24bit.wav\npitch_keycenter=64\n").unwrap();

    let mut cat = Catalog::open_in_memory().unwrap();
    let summary = cat
        .scan_roots(&[drive_a.path().to_path_buf(), drive_b.path().to_path_buf()])
        .unwrap();
    assert_eq!(summary.indexed, 7);
    assert_eq!(summary.failed, 0);

    // Verify both audio-content dedup AND musical-content MIDI dedup (2 duplicate groups total!)
    let dups = cat.duplicate_groups().unwrap();
    assert_eq!(dups.len(), 2);
    assert!(dups.iter().any(|g| g.master.path == hi_res && g.duplicates[0].path == lo_res));
    assert!(dups.iter().any(|g| g.master.kind == AssetKind::Midi));

    // Verify MIDI role & key classification
    let chords = cat
        .list_assets(&AssetFilter {
            kind: Some(AssetKind::Midi),
            midi_role: Some(MidiRole::Chords),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(chords.len(), 2);
    assert_eq!(chords[0].midi_key.as_deref(), Some("C major"));

    let drums = cat
        .list_assets(&AssetFilter {
            kind: Some(AssetKind::Midi),
            midi_role: Some(MidiRole::Drums),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(drums.len(), 1);
    assert_eq!(drums[0].midi_has_drums, Some(true));

    // Dry-run collation first (with SFZ auto-bundling enabled!)
    let dry_cfg = CollateConfig {
        dest_root: dest.path().join("MasterLibrary"),
        deduplicate: true,
        organize_by_taxonomy: true,
        bundle_sfz: true,
        transcode_audio_profile: None,
        dry_run: true,
    };
    let plan = plan_collation(&cat, &dry_cfg).unwrap();
    assert_eq!(plan.files_to_write, 5); // 2 audio + 2 unique midis + 1 sfz pack
    assert_eq!(plan.sfz_packs_to_bundle, 1);
    assert_eq!(plan.duplicates_skipped, 2); // 1 audio dup + 1 musical MIDI dup
    assert!(!dry_cfg.dest_root.exists());

    // Execute real collation
    let exec_cfg = CollateConfig {
        dry_run: false,
        ..dry_cfg
    };
    let manifest = execute_collation(&plan, &exec_cfg).unwrap();
    assert_eq!(manifest.written_count, 5);
    assert_eq!(manifest.sfz_samples_bundled, 1);
    assert_eq!(manifest.error_count, 0);
    assert!(manifest.manifest_path.exists());

    // Verify the auto-bundled SFZ inside MasterLibrary/Instruments/SFZ/MySynth/ resolves cleanly!
    let bundled_sfz = exec_cfg
        .dest_root
        .join("Instruments/SFZ/MySynth/MySynth.sfz");
    assert!(bundled_sfz.exists());
    let sfz_check = inspect_sfz(&bundled_sfz).unwrap();
    assert_eq!(sfz_check.resolved_count, 1);
    assert_eq!(sfz_check.missing_count, 0);

    // Originals must remain untouched
    assert!(hi_res.exists());
    assert!(lo_res.exists());
    assert!(midi_path.exists());
    assert!(sfz_path.exists());
}
