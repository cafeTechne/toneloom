# toneloom Architecture

toneloom is structured as a pure-Rust Cargo workspace with strict separation between the headless engine (`toneloom-core`) and frontends (`toneloom-cli`, `toneloom-gui`, and the upcoming `toneloom-mcp`).

## Workspace Crates

| Crate | Purpose |
|---|---|
| `crates/toneloom-core` | Pure-Rust audio DSP, surgical RIFF/WAV I/O, declarative TOML target profiles, preflight auditor, SQLite library catalog, audio-content deduplication, safe collation planner, and MIDI / SF2 / SF3 / SFZ / Ableton format bridges. |
| `crates/toneloom-cli` | Fast `clap`-based command-line interface exposing scanning, auditing, batch conversion, collation, SF2/SFZ extraction, and Ableton library export/rack building. |
| `crates/toneloom-gui` | Native dark-studio desktop application built on `egui` / `eframe` with asynchronous background workers and an interactive waveform inspector. |
| `crates/toneloom-mcp` | Spec-compliant Model Context Protocol (MCP) stdio server exposing 14 tools and profile resources directly over `toneloom-core` for agentic workflows. |

## Core Module Boundaries (`toneloom-core`)

- `riff`: Low-level RIFF/WAVE container parser and canonical PCM writer. Inspects format tags (`PCM 0x0001` vs `EXTENSIBLE 0xFFFE`), enumerates metadata chunks (`BEXT`, `iXML`, `ID3 `, `LIST`, `JUNK`), and preserves or writes `smpl` loop points and `cue ` markers.
- `dsp`: Multi-format decoding (`symphonia`), band-limited sinc resampling (`rubato`), DC offset removal, zero-crossing auto-trim with micro-fades, ITU-R BS.1770 K-weighted LUFS & peak measurement, stereo correlation & phase-safe mono folding, YIN fundamental pitch detection, spectral centroid / percussive heuristics, and TPDF dithering + optional 1st-order noise shaping.
- `profiles`: Declarative TOML target profile schema (`profiles/*.toml`) encoding audio format requirements, RIFF chunk hygiene, filename/path rules, and device RAM/duration budgets, plus the preflight compatibility linter.
- `catalog`: Parallel multi-drive walker (`walkdir` + `rayon`), decoded-PCM `blake3` fingerprinting for transcode-aware deduplication, MIDI/SF2/SFZ/Ableton asset indexing, and a portable SQLite catalog (`rusqlite`).
- `collate`: Quality-ranked master selector (lossless > lossy, higher bit depth & sample rate preferred), clean folder taxonomy builder, dry-run planner, and non-destructive copy-first executor emitting JSON audit manifests.
- `formats`:
  - `midi`: Standard MIDI file inspector (`midly`) extracting tracks, tempo, bar count, note range, and channel-10 percussion detection.
  - `sf2`: Pure-Rust SoundFont 2 / 3 (`sfbk`) parser & extractor unpacking 16-bit (`smpl`), 24-bit (`sm24`), and Ogg-compressed SF3 samples into clean WAVs with `smpl` loop chunks and optional `.sfz` mapping.
  - `sfz`: Pure-Rust SFZ parser, missing-sample auditor, and self-contained pack bundler.
  - `ableton`: Gzip-XML reader for installed Ableton Live assets (`.als`, `.adg`, `.adv`, `.alc`) harvesting sample references, Drum Rack pad layouts, Simpler/Sampler parameters, and loop bounds — plus a valid Ableton `.adg` Drum Rack generator.
