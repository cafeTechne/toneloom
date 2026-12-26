use std::f64::consts::PI;

use tempfile::tempdir;
use toneloom_core::chain::{ChainLayout, build_sample_chain};
use toneloom_core::formats::ableton::{
    build_ableton_drum_rack, build_minimal_ableton_set_with_midi_bytes,
    decompose_ableton_to_sheets, export_ableton_midi, export_ableton_samples,
    inspect_ableton_file,
};
use toneloom_core::formats::midi::{MidiRole, SimpleMidiNote, inspect_midi, write_smf_type0};
use toneloom_core::formats::sf2::{build_minimal_sf2_bytes, extract_sf2, inspect_sf2};
use toneloom_core::formats::sfz::{bundle_sfz, inspect_sfz};
use toneloom_core::notation::{
    QuantizeOptions, SheetFormat, export_score, score_from_midi_file,
};
use toneloom_core::profiles::resolve_profile;
use toneloom_core::riff::{DitherMode, WavWriteOptions, inspect_wav, write_canonical_pcm_wav};

fn sine_f64(sr: u32, freq: f64, secs: f64) -> Vec<f64> {
    let n = (f64::from(sr) * secs).round() as usize;
    (0..n)
        .map(|i| 0.7 * (2.0 * PI * freq * (i as f64) / f64::from(sr)).sin())
        .collect()
}

#[test]
fn sf2_inspect_and_extract_preserves_loops_and_generates_sfz() {
    let dir = tempdir().unwrap();
    let sf2_path = dir.path().join("VintagePiano.sf2");
    let out_dir = dir.path().join("extracted");

    let pcm: Vec<i16> = sine_f64(44_100, 261.63, 0.25)
        .into_iter()
        .map(|s| (s * 32_767.0) as i16)
        .collect();
    let bytes = build_minimal_sf2_bytes(
        "VintagePiano",
        "GrandC4",
        &pcm,
        44_100,
        60,
        Some((1000, 8000)),
    );
    std::fs::write(&sf2_path, bytes).unwrap();

    let info = inspect_sf2(&sf2_path).unwrap();
    assert_eq!(info.name, "VintagePiano");
    assert_eq!(info.samples.len(), 1);
    assert_eq!(info.samples[0].name, "GrandC4");

    let report = extract_sf2(&sf2_path, &out_dir, true).unwrap();
    assert_eq!(report.extracted_wavs.len(), 1);
    let sfz_path = report.sfz_path.expect("should generate .sfz");
    assert!(sfz_path.exists());

    // Check extracted WAV has preserved smpl loop + unity pitch 60
    let wav_info = inspect_wav(&report.extracted_wavs[0]).unwrap();
    let smpl = wav_info.smpl.expect("smpl chunk should exist");
    assert_eq!(smpl.midi_unity_note, 60);
    assert_eq!(smpl.loops[0].start, 1000);
    assert_eq!(smpl.loops[0].end, 8000);

    // Round-trip inspect & bundle the generated SFZ!
    let sfz_insp = inspect_sfz(&sfz_path).unwrap();
    assert_eq!(sfz_insp.resolved_count, 1);
    assert_eq!(sfz_insp.missing_count, 0);

    let bundle_dir = dir.path().join("bundled");
    let prof = resolve_profile("wav-441-16").unwrap();
    let bundle = bundle_sfz(&sfz_path, &bundle_dir, Some(&prof)).unwrap();
    assert_eq!(bundle.samples_bundled, 1);
    assert_eq!(bundle.samples_missing, 0);
    assert!(bundle.output_sfz.exists());
}

#[test]
fn ableton_drum_rack_build_inspect_and_export_roundtrip() {
    let dir = tempdir().unwrap();
    let kit_src = dir.path().join("kit_src");
    std::fs::create_dir_all(&kit_src).unwrap();

    for (name, freq) in [("01_Kick.wav", 65.0), ("02_Snare.wav", 210.0), ("03_Hat.wav", 1800.0)] {
        write_canonical_pcm_wav(
            &kit_src.join(name),
            &[sine_f64(48_000, freq, 0.15)],
            &WavWriteOptions {
                sample_rate: 48_000,
                bit_depth: 24,
                dither: DitherMode::None,
                smpl: None,
                cues: Vec::new(),
            },
        )
        .unwrap();
    }

    let adg_path = dir.path().join("MyStudioKit.adg");
    let built = build_ableton_drum_rack(&kit_src, &adg_path, "My Studio Kit", 36).unwrap();
    assert_eq!(built.pad_count, 3);
    assert!(adg_path.exists());

    // Inspect the gzipped .adg back
    let insp = inspect_ableton_file(&adg_path, &[]).unwrap();
    assert_eq!(insp.document_kind, "DrumGroupDevice");
    assert_eq!(insp.resolved_count, 3);
    assert_eq!(insp.missing_count, 0);
    assert_eq!(insp.references[0].midi_note, Some(36));
    assert_eq!(insp.references[1].midi_note, Some(37));
    assert_eq!(insp.references[2].midi_note, Some(38));

    // Export harvested samples from the .adg converted to 44.1 kHz / 16-bit + SFZ
    let export_dir = dir.path().join("exported");
    let prof = resolve_profile("wav-441-16").unwrap();
    let exported = export_ableton_samples(&adg_path, &export_dir, &[], Some(&prof), true).unwrap();
    assert_eq!(exported.exported_files.len(), 3);
    assert!(exported.missing_references.is_empty());
    assert!(exported.sfz_path.unwrap().exists());

    let wav_check = inspect_wav(&exported.exported_files[0]).unwrap();
    assert_eq!(wav_check.sample_rate, 44_100);
    assert_eq!(wav_check.bits_per_sample, 16);
}

#[test]
fn ableton_als_midi_extraction_roundtrip() {
    let dir = tempdir().unwrap();
    let als_path = dir.path().join("HouseIdea.als");
    let midi_out = dir.path().join("extracted_midi");

    let notes = vec![
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.5, pitch: 60, velocity: 100, channel: 0 },
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.5, pitch: 64, velocity: 95, channel: 0 },
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.5, pitch: 67, velocity: 90, channel: 0 },
        SimpleMidiNote { start_beats: 2.0, duration_beats: 1.5, pitch: 65, velocity: 100, channel: 0 },
        SimpleMidiNote { start_beats: 2.0, duration_beats: 1.5, pitch: 69, velocity: 95, channel: 0 },
        SimpleMidiNote { start_beats: 2.0, duration_beats: 1.5, pitch: 72, velocity: 90, channel: 0 },
    ];
    let als_bytes =
        build_minimal_ableton_set_with_midi_bytes(124.0, "Rhodes", "MainChords", &notes).unwrap();
    std::fs::write(&als_path, als_bytes).unwrap();

    let rep = export_ableton_midi(&als_path, &midi_out).unwrap();
    assert_eq!(rep.exported_midis.len(), 1);
    assert_eq!(rep.total_notes, 6);

    let midi_info = inspect_midi(&rep.exported_midis[0]).unwrap();
    assert!((midi_info.bpm.unwrap() - 124.0).abs() < 0.2);
    assert_eq!(midi_info.note_count, 6);
    assert_eq!(midi_info.role, MidiRole::Chords);
    assert_eq!(midi_info.min_note, Some(60));
    assert_eq!(midi_info.max_note, Some(72));
}

#[test]
fn sample_chain_builder_writes_cues_and_even_grid() {
    let dir = tempdir().unwrap();
    let s1 = dir.path().join("kick.wav");
    let s2 = dir.path().join("snare.wav");
    write_canonical_pcm_wav(
        &s1,
        &[sine_f64(48_000, 60.0, 0.1)],
        &WavWriteOptions { sample_rate: 48_000, bit_depth: 16, dither: DitherMode::None, smpl: None, cues: Vec::new() },
    )
    .unwrap();
    write_canonical_pcm_wav(
        &s2,
        &[sine_f64(44_100, 220.0, 0.2)],
        &WavWriteOptions { sample_rate: 44_100, bit_depth: 24, dither: DitherMode::None, smpl: None, cues: Vec::new() },
    )
    .unwrap();

    let chain_wav = dir.path().join("kit_chain.wav");
    let prof = resolve_profile("elektron-digitakt").unwrap();
    let rep = build_sample_chain(
        &[s1, s2],
        &chain_wav,
        &prof,
        ChainLayout::EvenGrid,
        0.0,
        Some(4),
        true,
    )
    .unwrap();
    assert_eq!(rep.slices.len(), 2);
    assert_eq!(rep.sample_rate, 48_000);
    assert_eq!(rep.channels, 1);
    assert!(rep.sfz_path.unwrap().exists());

    let wav = inspect_wav(&chain_wav).unwrap();
    assert_eq!(wav.cues.len(), 2);
    assert_eq!(wav.cues[0].sample_offset, 0);
    assert!(wav.cues[1].sample_offset > 0);
}

#[test]
fn midi_and_ableton_als_decompose_to_sheet_music_formats() {
    let dir = tempdir().unwrap();
    let midi_path = dir.path().join("MelodyF.mid");
    let sheet_dir = dir.path().join("midi_sheets");

    // F major melody with a Bb4 (MIDI 70) and a note crossing a 4/4 barline to verify ties & flats
    let melody = vec![
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.0, pitch: 65, velocity: 95, channel: 0 }, // F4
        SimpleMidiNote { start_beats: 1.0, duration_beats: 1.0, pitch: 69, velocity: 95, channel: 0 }, // A4
        SimpleMidiNote { start_beats: 2.0, duration_beats: 1.0, pitch: 70, velocity: 95, channel: 0 }, // Bb4
        SimpleMidiNote { start_beats: 3.0, duration_beats: 2.0, pitch: 72, velocity: 95, channel: 0 }, // C5 tied over barline
        SimpleMidiNote { start_beats: 5.0, duration_beats: 1.0, pitch: 69, velocity: 95, channel: 0 }, // A4
        SimpleMidiNote { start_beats: 6.0, duration_beats: 2.0, pitch: 65, velocity: 95, channel: 0 }, // F4
    ];
    write_smf_type0(&midi_path, 112.0, Some("Flute"), &melody).unwrap();

    let formats = vec![
        SheetFormat::MusicXml,
        SheetFormat::LilyPond,
        SheetFormat::Abc,
        SheetFormat::Svg,
    ];
    let score = score_from_midi_file(&midi_path, None, &QuantizeOptions::default()).unwrap();
    let rep = export_score(&score, &sheet_dir, None, &formats, true).unwrap();
    assert_eq!(rep.part_count, 1);
    assert_eq!(rep.measure_count, 2);
    assert!(rep.files["musicxml"].exists());
    assert!(rep.files["lilypond"].exists());
    assert!(rep.files["abc"].exists());
    assert!(rep.files["svg"].exists());

    let xml = std::fs::read_to_string(&rep.files["musicxml"]).unwrap();
    assert!(xml.contains("<score-partwise version=\"4.0\">"));
    assert!(xml.contains("<tie type=\"start\"/>"));
    assert!(xml.contains("<tie type=\"stop\"/>"));

    let ly = std::fs::read_to_string(&rep.files["lilypond"]).unwrap();
    assert!(ly.contains("\\score"));
    assert!(ly.contains('~')); // barline tie

    let svg = std::fs::read_to_string(&rep.files["svg"]).unwrap();
    assert!(svg.contains("<svg") && svg.contains("<ellipse"));

    // Now test full Ableton .als -> decomposed series of sheet music files
    let als_path = dir.path().join("FullSong.als");
    let als_out = dir.path().join("als_sheets");
    std::fs::write(
        &als_path,
        build_minimal_ableton_set_with_midi_bytes(118.0, "LeadSynth", "VerseHook", &melody)
            .unwrap(),
    )
    .unwrap();
    let decomp = decompose_ableton_to_sheets(
        &als_path,
        &als_out,
        &formats,
        true,
        false,
        &QuantizeOptions::default(),
    )
    .unwrap();
    assert!(decomp.full_score.is_some());
    assert_eq!(decomp.part_sheets.len(), 1);
    assert!(decomp.full_score.unwrap().files["musicxml"].exists());
    assert!(decomp.part_sheets[0].files["svg"].exists());
}
