use std::f64::consts::PI;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::tempdir;
use toneloom_core::formats::ableton::build_minimal_ableton_set_with_midi_bytes;
use toneloom_core::formats::midi::SimpleMidiNote;
use toneloom_core::formats::sf2::build_minimal_sf2_bytes;
use toneloom_core::riff::{DitherMode, WavWriteOptions, write_canonical_pcm_wav};

fn mcp_bin() -> &'static str {
    env!("CARGO_BIN_EXE_toneloom-mcp")
}

fn sine(sr: u32, freq: f64, secs: f64) -> Vec<f64> {
    let n = (f64::from(sr) * secs).round() as usize;
    (0..n)
        .map(|i| 0.65 * (2.0 * PI * freq * (i as f64) / f64::from(sr)).sin())
        .collect()
}

fn call_rpc(
    stdin: &mut impl Write,
    stdout: &mut BufReader<impl std::io::Read>,
    msg: Value,
) -> Value {
    let line = serde_json::to_string(&msg).unwrap();
    writeln!(stdin, "{line}").unwrap();
    stdin.flush().unwrap();
    let mut resp_line = String::new();
    stdout.read_line(&mut resp_line).unwrap();
    serde_json::from_str(&resp_line).unwrap()
}

fn extract_tool_json(resp: &Value) -> Value {
    assert_eq!(resp["result"]["isError"], json!(false), "Tool failed: {resp}");
    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

#[test]
fn mcp_stdio_full_agentic_workflow() {
    let dir = tempdir().unwrap();
    let drive_a = dir.path().join("drive_a");
    let drive_b = dir.path().join("drive_b");
    std::fs::create_dir_all(&drive_a).unwrap();
    std::fs::create_dir_all(&drive_b).unwrap();

    // Seed A4 (440 Hz) master 24-bit on drive_a + duplicate 16-bit on drive_b + C5 on drive_a + SF2
    let a4 = vec![sine(48_000, 440.0, 0.25)];
    let c5 = vec![sine(48_000, 523.25, 0.25)];
    let a4_master = drive_a.join("synth_a4_24b.wav");
    let a4_dup = drive_b.join("synth_a4_copy.wav");
    let c5_path = drive_a.join("pluck_c5.wav");

    for (path, data, bd) in [
        (&a4_master, &a4, 24u16),
        (&a4_dup, &a4, 16u16),
        (&c5_path, &c5, 16u16),
    ] {
        write_canonical_pcm_wav(
            path,
            data,
            &WavWriteOptions {
                sample_rate: 48_000,
                bit_depth: bd,
                dither: DitherMode::None,
                smpl: None,
                cues: Vec::new(),
            },
        )
        .unwrap();
    }

    let sf2_path = drive_b.join("MiniBank.sf2");
    let pcm: Vec<i16> = a4[0].iter().map(|&s| (s * 32_767.0) as i16).collect();
    std::fs::write(
        &sf2_path,
        build_minimal_sf2_bytes("MiniBank", "LeadA4", &pcm, 48_000, 69, Some((200, 3000))),
    )
    .unwrap();

    let db_path = dir.path().join("mcp_catalog.db");
    let mut child = Command::new(mcp_bin())
        .args(["--default-db", db_path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    // 1. initialize
    let init = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "toneloom-mcp");
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

    // 2. notifications/initialized (must not emit any response!)
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )
    .unwrap();
    stdin.flush().unwrap();

    // 3. tools/list
    let tools = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    let tool_arr = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tool_arr.len(), 19);

    // 4. resources/read
    let res = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "resources/read",
            "params": { "uri": "toneloom://profiles/roland-mc101" }
        }),
    );
    let prof_text = res["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(prof_text.contains("Roland MC-101"));

    // 5. scan_library
    let scan = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "scan_library",
                "arguments": {
                    "roots": [drive_a.to_str().unwrap(), drive_b.to_str().unwrap()]
                }
            }
        }),
    ));
    assert_eq!(scan["scan_summary"]["indexed"], 4);

    // 6. find_duplicates
    let dups = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "find_duplicates", "arguments": {} }
        }),
    ));
    assert_eq!(dups["total_groups"], 1);
    assert!(
        dups["groups"][0]["master"]["filename"]
            .as_str()
            .unwrap()
            .contains("24b")
    );

    // 7. search_library filtered by note = "A4"
    let found = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "search_library",
                "arguments": { "kind": "audio", "note": "A4" }
            }
        }),
    ));
    assert_eq!(found["count"], 2);

    // 8. plan_collation -> execute_collation
    let dest = dir.path().join("MasterDrive");
    let plan = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "plan_collation",
                "arguments": { "dest": dest.to_str().unwrap() }
            }
        }),
    ));
    assert_eq!(plan["files_to_write"], 3);
    assert_eq!(plan["duplicates_skipped"], 1);
    assert!(!dest.exists());

    let exec = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "execute_collation",
                "arguments": { "dest": dest.to_str().unwrap() }
            }
        }),
    ));
    assert_eq!(exec["written_count"], 3);
    assert!(dest.join("toneloom-manifest.json").exists());

    // 9. ableton_build_drum_rack from explicit curated sample_paths + inspect back
    let adg = dir.path().join("Curated.adg");
    let rack = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "ableton_build_drum_rack",
                "arguments": {
                    "sample_paths": [a4_master.to_str().unwrap(), c5_path.to_str().unwrap()],
                    "output_adg": adg.to_str().unwrap(),
                    "rack_name": "Agent Kit"
                }
            }
        }),
    ));
    assert_eq!(rack["pad_count"], 2);

    let ab_insp = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "ableton_inspect_or_export",
                "arguments": { "input": adg.to_str().unwrap() }
            }
        }),
    ));
    assert_eq!(ab_insp["document_kind"], "DrumGroupDevice");
    assert_eq!(ab_insp["resolved_count"], 2);

    // 10. inspect_or_extract_sf2
    let sf2_out = dir.path().join("sf2_extracted");
    let sf2_res = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "inspect_or_extract_sf2",
                "arguments": {
                    "input": sf2_path.to_str().unwrap(),
                    "out": sf2_out.to_str().unwrap(),
                    "write_sfz": true
                }
            }
        }),
    ));
    assert_eq!(sf2_res["extraction"]["extracted_wavs"].as_array().unwrap().len(), 1);

    // 11. ableton_export_midi + inspect_midi
    let als_path = dir.path().join("Session.als");
    let als_notes = vec![
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.0, pitch: 60, velocity: 100, channel: 0 },
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.0, pitch: 64, velocity: 100, channel: 0 },
        SimpleMidiNote { start_beats: 0.0, duration_beats: 1.0, pitch: 67, velocity: 100, channel: 0 },
    ];
    std::fs::write(
        &als_path,
        build_minimal_ableton_set_with_midi_bytes(126.0, "Keys", "PadChord", &als_notes).unwrap(),
    )
    .unwrap();
    let midi_dir = dir.path().join("midi_out");
    let ab_midi = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "ableton_export_midi",
                "arguments": {
                    "input": als_path.to_str().unwrap(),
                    "out": midi_dir.to_str().unwrap()
                }
            }
        }),
    ));
    let exported_mid = ab_midi["exported_midis"][0].as_str().unwrap();
    let mid_insp = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "inspect_midi",
                "arguments": { "path": exported_mid }
            }
        }),
    ));
    assert_eq!(mid_insp["role"], "chords");

    // 12. build_sample_chain
    let chain_wav = dir.path().join("chain.wav");
    let chain = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "build_sample_chain",
                "arguments": {
                    "sample_paths": [a4_master.to_str().unwrap(), c5_path.to_str().unwrap()],
                    "output_wav": chain_wav.to_str().unwrap(),
                    "layout": "even_grid",
                    "pad_to_slot_count": 4,
                    "write_sfz": true
                }
            }
        }),
    ));
    assert_eq!(chain["slices"].as_array().unwrap().len(), 2);

    // 13. midi_to_sheet_music + ableton_to_sheet_music
    let midi_sheets = dir.path().join("mcp_midi_sheets");
    let midi_sheet_res = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "midi_to_sheet_music",
                "arguments": {
                    "input": exported_mid,
                    "out": midi_sheets.to_str().unwrap(),
                    "formats": ["musicxml", "ly", "abc", "svg"],
                    "include_abc_preview": true
                }
            }
        }),
    ));
    assert!(midi_sheet_res["files"]["musicxml"].as_str().is_some());
    assert!(midi_sheet_res["abc_preview"].as_str().unwrap().contains("X:1"));

    let als_sheets = dir.path().join("mcp_als_sheets");
    let als_sheet_res = extract_tool_json(&call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": "ableton_to_sheet_music",
                "arguments": {
                    "input": als_path.to_str().unwrap(),
                    "out": als_sheets.to_str().unwrap(),
                    "formats": ["musicxml", "svg"],
                    "include_full_score": true
                }
            }
        }),
    ));
    assert!(als_sheet_res["full_score"]["files"]["svg"].as_str().is_some());
    assert_eq!(als_sheet_res["part_sheets"].as_array().unwrap().len(), 1);

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
}
