# toneloom Roadmap

## Phase 1 — Core DSP Engine, Surgical RIFF & Profiles *(Completed)*
- [x] Cargo workspace scaffold (`toneloom-core`, `toneloom-cli`, `toneloom-gui`)
- [x] Pure-Rust decode (`symphonia`) & band-limited sinc resampling (`rubato`)
- [x] Surgical RIFF/WAV inspector & canonical PCM writer (`smpl`/`cue` preservation, chunk sanitization)
- [x] Mastering DSP: DC removal, zero-crossing trim + micro-fades, LUFS/peak normalization, phase-safe mono folding, TPDF dithering + noise shaping
- [x] Built-in declarative TOML profiles (`profiles/*.toml`) & preflight auditor
- [x] CLI: `profiles`, `audit`, `convert`

## Phase 2 — Multi-Drive Catalog, PCM Deduplication & Safe Collation *(Completed)*
- [x] Parallel multi-drive scanner across Audio, MIDI, SF2/SF3, SFZ, and Ableton files
- [x] Decoded-PCM `blake3` acoustic fingerprinting & quality-ranked deduplication
- [x] Local DSP auto-tagging (one-shot/loop/stem, LUFS, peak, stereo correlation, YIN pitch, percussive/tonal)
- [x] SQLite catalog (`rusqlite`) & dry-run / copy-first collation engine with JSON manifests
- [x] CLI: `scan`, `search`, `dedup`, `collate`

## Phase 3 — SF2 / SF3, SFZ & Ableton Live Bridge *(Completed)*
- [x] Pure-Rust SF2 parser & extractor (clean WAVs with `smpl` loops + `.sfz` export)
- [x] SFZ parser, missing-sample auditor, and self-contained pack bundler
- [x] Ableton gzip-XML reader (`.als`, `.adg`, `.adv`, `.alc`) to inspect and export samples with pad/keyzone metadata
- [x] Ableton `.adg` Drum Rack generator from collated folders or SF2/SFZ kits
- [x] CLI: `extract-sf2`, `sfz`, `ableton`

## Phase 4 — Native `egui` Studio GUI (`toneloom-gui`) *(Completed)*
- [x] Dark-studio desktop interface with background worker pool
- [x] Library & Interactive Waveform Inspector (trim bounds, loop markers, clipping, RIFF chunks)
- [x] Preflight & Batch Converter workspace with live RAM/storage budget meter
- [x] Collate-to-Drive planner with interactive dry-run preview
- [x] Instruments & Ableton Bridge workspace
- [ ] Optional in-GUI A/B audio audition playback (`--features audio-preview`)

## Phase 5 — MCP Server (`toneloom-mcp`) *(Completed)*
- [x] Add `crates/toneloom-mcp` implementing spec-compliant MCP JSON-RPC 2.0 over stdio
- [x] Expose catalog search & DSP filter queries (`search_library`, `catalog_stats`, `find_duplicates`, `inspect_audio`)
- [x] Expose preflight audit, batch conversion, and target profile inspection (`list_profiles`, `audit_audio`, `convert_audio`) + `toneloom://profiles` resources
- [x] Expose SF2/SF3/SFZ extraction and Ableton library harvesting / `.adg` Drum Rack building (`inspect_or_extract_sf2`, `inspect_or_bundle_sfz`, `ableton_inspect_or_export`, `ableton_build_drum_rack`)
- [x] Expose dry-run collation planning & copy-first execution (`plan_collation`, `execute_collation`) for agent-assisted drive organization
- [x] Pair seamlessly with Ableton Live MCP workflows to curate kits and load them directly into Live

## Future Community Ideas
- [ ] Community PR registry for additional hardware sampler profiles (Polyend Tracker, Dirtywave M8, Korg Volca Sample, Teenage Engineering EP-133/OP-1, Akai MPC, 1010music Blackbox)
- [ ] Sample-chain builder (evenly spaced grids + `.ot` / `cue ` slice markers)
- [ ] Native FLAC encoding output for archival profiles
- [ ] Real-time perceptual similarity search (MFCC / spectral embedding nearest-neighbor search in SQLite)
