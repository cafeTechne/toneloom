# Toneloom

**Toneloom** is a 100% Rust audio library unifier, preflight linter, mastering-grade batch converter, and **Ableton Live / SF2 / SFZ / MIDI** bridge — evolved from the original `to441` Python script into an **agent-first MCP server**, a fast **CLI**, and an optional native **`egui` Studio GUI**.

## Why Toneloom?

- **Multi-Drive Collation & Audio-Content Deduplication:** Crawl scattered drives for `.wav`, `.aif`, `.flac`, `.mp3`, `.ogg`, `.mid`, `.sf2`/`.sf3`, `.sfz`, and Ableton assets. Deduplicate by *decoded PCM audio content* (not just file bytes), keeping the highest-quality master and copying cleanly onto a target drive with dry-run previews and JSON manifests.
- **Mastering-Grade Pure-Rust DSP (No FFmpeg Required):** Native decoding (`symphonia`), band-limited sinc resampling (`rubato`), DC offset removal, zero-crossing auto-trim with micro-fades, ITU-R BS.1770 LUFS / true-peak normalization, phase-safe stereo-to-mono folding, and TPDF dithering.
- **Surgical RIFF/WAV Hygiene & Declarative Target Profiles:** Inspect and fix hidden hardware/DAW breakers (`WAVE_FORMAT_EXTENSIBLE`, stray `BEXT`/`iXML`/`ID3` chunks, non-ASCII filenames, RAM/duration budgets) while preserving `smpl` loop points. Driven by community-extensible TOML specs in [`profiles/`](profiles/).
- **Ableton, SF2/SF3, SFZ & MIDI Bridge:**
  - Decode installed Ableton libraries, sets (`.als`), racks (`.adg`), presets (`.adv`), and clips (`.alc`) to extract and export samples with pad/keyzone metadata.
  - Generate ready-to-drop Ableton `.adg` Drum Racks from curated folders or SoundFonts.
  - Unpack `.sf2`/`.sf3` banks into clean WAVs with `smpl` loop points + `.sfz` mappings, and audit/bundle `.sfz` instruments.

## Quick Start

```bash
# Build the entire workspace (CLI, MCP server, and optional native GUI)
cargo build --release

# Run the MCP server (for Antigravity, Claude Desktop, Cursor, etc.)
cargo run --release -p toneloom-mcp -- --default-db ~/toneloom.db

# Use the CLI directly
cargo run --release -p toneloom-cli -- --help

# Or launch the optional native egui Studio GUI
cargo run --release -p toneloom-gui
```

## MCP Server Setup (`toneloom-mcp`)

Toneloom is built **agent-first**: every capability in `toneloom-core` is exposed as a fast, zero-cloud MCP server over stdio (`toneloom-mcp`), designed to pair seamlessly with Ableton Live MCP workflows.

Add it to your MCP client configuration (Antigravity, Claude Desktop, Cursor, etc.):

```json
{
  "mcpServers": {
    "toneloom": {
      "command": "/path/to/to441/target/release/toneloom-mcp",
      "args": ["--default-db", "/path/to/your/toneloom.db"]
    }
  }
}
```

### Available MCP Tools (19)

| Tool | Purpose |
|---|---|
| `list_profiles` | List all built-in software & hardware target profiles (`profiles/*.toml`) |
| `inspect_audio` | Deep DSP + RIFF/WAV inspection (LUFS, peak, pitch, phase, `smpl` loops, chunks) |
| `inspect_midi` | Deep MIDI inspection (BPM, key, role, polyphony, musical-content fingerprint) |
| `audit_audio` | Preflight compatibility linter + device RAM budget check |
| `convert_audio` | Batch-convert audio via pure-Rust sinc resampling, TPDF dither & RIFF hygiene |
| `build_sample_chain` | Pack samples into a cue-marked or even-grid WAV sample chain + `.sfz` |
| `scan_library` | Parallel multi-drive scan across Audio, MIDI, SF2/SF3, SFZ & Ableton files |
| `catalog_stats` | Catalog totals, size breakdown by asset kind, and reclaimable duplicate space |
| `search_library` | Filter assets by query, kind, audio/MIDI role, character, pitch/key, BPM & duration |
| `find_duplicates` | Rank audio-content, musical-MIDI & file-hash duplicate groups (best master first) |
| `plan_collation` | Dry-run safe collation plan (with SFZ auto-bundling) onto a target drive |
| `execute_collation` | Copy-first, non-destructive collation onto a target drive with JSON manifest |
| `inspect_or_extract_sf2` | Inspect SoundFont (`.sf2`/`.sf3`) banks and extract WAVs (`smpl` loops) + `.sfz` |
| `inspect_or_bundle_sfz` | Audit `.sfz` missing samples or bundle into a self-contained pack |
| `ableton_inspect_or_export` | Decode `.als`/`.adg`/`.adv`/`.alc` files and harvest/export referenced samples |
| `ableton_export_midi` | Extract MIDI clips from Ableton `.als`/`.alc` files into standard `.mid` files |
| `ableton_build_drum_rack` | Build a ready-to-load Ableton `.adg` Drum Rack from a folder or curated file list |
| `midi_to_sheet_music` | Convert `.mid` to MusicXML 4.0, LilyPond `.ly`, ABC, vector SVG, PDF & PNG |
| `ableton_to_sheet_music` | Decompose `.als`/`.alc` into a Full Score + per-track/per-clip sheet music series |

Also exposes MCP Resources: `toneloom://profiles` and `toneloom://profiles/<id>`.

### Common CLI Workflows

```bash
# List built-in target profiles (44.1k/16-bit WAV, Ableton Library, MC-101, DTX Multi-12, Digitakt, SP-404...)
toneloom profiles

# Audit a folder against a target profile before converting
toneloom audit ./my-samples --profile roland-mc101

# Batch convert to canonical 44.1 kHz / 16-bit PCM WAV with TPDF dither & -1 dBTP ceiling
toneloom convert ./my-samples --out ./converted --profile wav-441-16

# Scan scattered folders into a local SQLite catalog & inspect audio-content duplicates
toneloom scan --db ./library.db /mnt/drive1/Samples /mnt/drive2/OldBeats
toneloom dedup --db ./library.db

# Dry-run & execute safe copy-first collation onto a destination drive
toneloom collate --db ./library.db --dest /mnt/master-drive/AudioLibrary --dry-run
toneloom collate --db ./library.db --dest /mnt/master-drive/AudioLibrary

# Extract a SoundFont (.sf2/.sf3) to clean WAVs + .sfz
toneloom extract-sf2 ./VintageKeys.sf2 --out ./VintageKeys_Export --sfz

# Harvest samples from an Ableton project/rack/library or build an Ableton .adg Drum Rack
toneloom ableton inspect ./MyKit.adg
toneloom ableton export ./MyProject.als --out ./HarvestedSamples
toneloom ableton build-rack ./MyDrumOneShots --out ./MyKit.adg --name "My Kit"
```

## Architecture & Roadmap

- See [ARCHITECTURE.md](ARCHITECTURE.md) for workspace crate boundaries and DSP design.
- See [ROADMAP.md](ROADMAP.md) for completed milestones (Phases 1–5) and future community ideas.

## Lineage

Toneloom grew out of `to441` (originally a 58-line Python script for converting WAVs to 44.1 kHz / 16-bit PCM for hardware samplers like the Roland MC-101/707 and Yamaha DTX Multi-12). The original script remains preserved in git history.

## License

MIT — © `cafeTechne`
