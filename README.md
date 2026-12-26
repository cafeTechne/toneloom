# toneloom

[![Rust](https://img.shields.io/badge/rust-100%25-orange?logo=rust)](https://www.rust-lang.org/)
[![MCP Server](https://img.shields.io/badge/MCP-19%20tools-22d3ee)](crates/toneloom-mcp)
[![License: MIT](https://img.shields.io/badge/license-MIT-10b981.svg)](https://opensource.org/licenses/MIT)

## About

**toneloom** is a 100% pure-Rust **MCP server**, fast **CLI**, and native **`egui` desktop studio** for unifying, auditing, converting, and liberating scattered music production libraries — bridging **Ableton Live**, **MIDI**, **SoundFont (`.sf2`/`.sf3`)**, **SFZ (`.sfz`)**, **hardware samplers**, and **sheet music engraving** (MusicXML, LilyPond, ABC, SVG, PDF, PNG) with zero cloud dependencies and zero FFmpeg/C++ build requirements.

> **Topics & Keywords:** `mcp` · `mcp-server` · `rust` · `ableton` · `ableton-live` · `midi` · `sfz` · `sf2` · `sf3` · `soundfont` · `sheet-music` · `musicxml` · `lilypond` · `abc-notation` · `audio-processing` · `dsp` · `wav` · `hardware-sampler` · `sample-manager` · `egui`

---

## Key Capabilities

- **Agent-First MCP Server (`toneloom-mcp`, 19 Tools + Resources):** Built to pair seamlessly with Ableton Live MCP workflows and coding/music agents over stdio — scan drives, search by DSP/musical attributes, deduplicate, collate, extract instruments, build `.adg` Drum Racks, and engrave sheet music directly from natural language.
- **Multi-Drive Collation & Content Deduplication:** Crawl scattered drives for `.wav`, `.aif`, `.flac`, `.mp3`, `.ogg`, `.mid`/`.midi`, `.sf2`/`.sf3`, `.sfz`, and Ableton assets (`.als`, `.adg`, `.adv`, `.alc`). Deduplicates audio by *transcode-resilient acoustic content* and MIDI by *beat-normalized musical notes*, selects the highest-quality master, auto-bundles `.sfz` instruments with their referenced samples, and copies cleanly onto a target drive with dry-run previews and JSON manifests (originals untouched).
- **MIDI & Ableton Live → Sheet Music Engraving:** Convert any `.mid` or decompose an entire **Ableton Live Set (`.als`) / Clip (`.alc`)** into a **Full Conductor Score + per-track or per-clip sheet music series** in **MusicXML 4.0**, **LilyPond (`.ly`)**, **ABC Notation (`.abc`)**, pure-Rust **Vector SVG**, **PDF**, and **PNG** — with key-aware enharmonic spelling, grid quantization, chord stacking, barline ties, rests, and automatic Treble/Bass/Percussion clefs.
- **Ableton Live, SoundFont (`.sf2`/`.sf3`), SFZ & MIDI Bridge:**
  - Decode installed Ableton libraries, sets (`.als`), racks (`.adg`), presets (`.adv`), and clips (`.alc`) to extract samples (with pad/keyzone metadata) and pull MIDI clips to standard `.mid` files.
  - Generate ready-to-load Ableton `.adg` Drum Racks from folders or curated sample lists.
  - Unpack `.sf2` (16-bit & 24-bit `sm24`) and `.sf3` (Ogg Vorbis) SoundFonts into clean WAVs with `smpl` loop points + `.sfz` mappings, and audit/bundle `.sfz` instruments.
  - Classify MIDI libraries by musical role (`drums`, `bass`, `chords`, `melody`, `multi_track`), BPM, and Krumhansl-Schmuckler estimated key.
- **Mastering-Grade Pure-Rust DSP & Hardware Sampler Profiles:** Native decoding (`symphonia`), band-limited sinc resampling (`rubato`), DC blocking + post-trim residual DC removal, zero-crossing auto-trim with micro-fades, ITU-R BS.1770 LUFS & peak normalization, phase-safe stereo-to-mono folding, TPDF dithering, surgical RIFF/WAV hygiene (`smpl` & `cue ` preservation), sample-chain building, and declarative TOML profiles in [`profiles/`](profiles/).

---

## Quick Start

```bash
# Build the entire workspace (MCP server, CLI, and optional native egui GUI)
cargo build --release

# Run the MCP server (for Antigravity, Claude Desktop, Cursor, etc.)
cargo run --release -p toneloom-mcp -- --default-db ~/.local/share/toneloom/toneloom.db

# Use the CLI directly
cargo run --release -p toneloom-cli -- --help

# Or launch the optional native egui studio GUI
cargo run --release -p toneloom-gui
```

## MCP Server Setup (`toneloom-mcp`)

Add `toneloom` to your MCP client configuration (`~/.gemini/config/mcp_config.json`, Claude Desktop, Cursor, etc.):

```json
{
  "mcpServers": {
    "toneloom": {
      "command": "/path/to/toneloom/target/release/toneloom-mcp",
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

---

## Common CLI Workflows

```bash
# List built-in target profiles (wav-441-16, ableton-library, roland-mc101, yamaha-dtx-m12, elektron-digitakt, roland-sp404mk2...)
toneloom profiles

# Audit and batch-convert audio to canonical 44.1 kHz / 16-bit PCM WAV
toneloom audit ./my-samples --profile roland-mc101
toneloom convert ./my-samples --out ./converted --profile wav-441-16

# Scan scattered drives into a local SQLite catalog, inspect duplicates & safely collate (with SFZ auto-bundling)
toneloom scan --db ./toneloom.db /mnt/drive1/Samples /mnt/drive2/OldBeats
toneloom dedup --db ./toneloom.db
toneloom collate --db ./toneloom.db --dest /mnt/master-drive/AudioLibrary --dry-run
toneloom collate --db ./toneloom.db --dest /mnt/master-drive/AudioLibrary

# Extract SoundFont (.sf2/.sf3) to clean WAVs + .sfz, or audit/bundle .sfz packs
toneloom extract-sf2 ./VintageKeys.sf2 --out ./VintageKeys_Export --sfz
toneloom sfz bundle ./VintageKeys_Export/VintageKeys.sfz --out ./Bundled --profile wav-441-16

# Ableton Live workflows: harvest samples, pull MIDI clips, build .adg Drum Racks, or build sample chains
toneloom ableton export ./MyProject.als --out ./HarvestedSamples --sfz
toneloom ableton export-midi ./MyProject.als --out ./HarvestedMidi
toneloom ableton build-rack ./MyDrumOneShots --out ./MyKit.adg --name "my kit"
toneloom chain ./MyDrumOneShots --out ./kit_chain.wav --profile elektron-digitakt --layout grid --slots 16 --sfz

# Sheet music engraving: MIDI or full Ableton Live Set (.als) -> MusicXML, LilyPond, ABC, SVG, PDF, PNG
toneloom sheet midi ./song.mid --out ./sheets --formats musicxml,ly,abc,svg,pdf,png
toneloom sheet ableton ./MyProject.als --out ./project_sheets --formats musicxml,ly,abc,svg,pdf
```

## Architecture & Roadmap

- See [ARCHITECTURE.md](ARCHITECTURE.md) for workspace crate boundaries and DSP/notation design.
- See [ROADMAP.md](ROADMAP.md) for completed milestones (Phases 1–5) and future ideas.

## Lineage

toneloom grew out of `to441` (originally a 58-line Python script for converting WAVs to 44.1 kHz / 16-bit PCM for hardware samplers like the Roland MC-101/707 and Yamaha DTX Multi-12). The original script remains preserved in git history.

## License

MIT — © `cafeTechne`
