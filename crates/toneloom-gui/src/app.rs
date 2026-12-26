//! toneloom Studio `egui` application with 4 workspaces:
//! 1. Library & Waveform Inspector
//! 2. Preflight & Batch Converter
//! 3. Collate to Drive
//! 4. Instruments & Ableton Bridge

use std::collections::HashSet;
use std::path::PathBuf;

use egui::{Color32, RichText, ScrollArea};
use egui_extras::{Column, TableBuilder};
use toneloom_core::catalog::{AssetKind, AssetRecord, CatalogStats};
use toneloom_core::collate::{CollateConfig, CollatePlan, CollationManifest};
use toneloom_core::dsp::{ChannelMode, NormalizeMode};
use toneloom_core::formats::ableton::{AbletonExportReport, AbletonInspection, AbletonRackBuildReport};
use toneloom_core::formats::sf2::{Sf2BankInfo, Sf2ExtractReport};
use toneloom_core::formats::sfz::{SfzBundleReport, SfzInspection};
use toneloom_core::profiles::{
    BatchAuditSummary, ConvertOverrides, Severity, TargetProfile, builtin_profiles,
};
use toneloom_core::riff::{DitherMode, RiffInspection};

use crate::theme::{
    ACCENT_TEAL, BG_PANEL, STATUS_FAIL, STATUS_PASS, STATUS_WARN, TEXT_MUTED, TEXT_PRIMARY,
    apply_studio_theme, card_frame,
};
use crate::waveform::draw_waveform;
use crate::worker::{WorkerEvent, WorkerHandle, WorkerJob};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceTab {
    Library,
    PreflightConvert,
    Collate,
    InstrumentsAbleton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KindFilter {
    All,
    Audio,
    Midi,
    Sf2,
    Sfz,
    Ableton,
    DuplicatesOnly,
}

pub struct ToneloomApp {
    worker: WorkerHandle,
    tab: WorkspaceTab,
    busy: bool,
    status_line: String,

    // Shared profiles
    profiles: Vec<TargetProfile>,

    // Workspace 1: Library & Inspector
    db_path: PathBuf,
    scan_roots: Vec<PathBuf>,
    assets: Vec<AssetRecord>,
    stats: Option<CatalogStats>,
    search_query: String,
    kind_filter: KindFilter,
    selected_asset_idx: Option<usize>,
    selected_riff: Option<(PathBuf, RiffInspection)>,

    // Workspace 2: Preflight & Convert
    conv_input: String,
    conv_output: String,
    selected_profile_idx: usize,
    override_trim: bool,
    override_dither: DitherMode,
    override_channel_mode: ChannelMode,
    override_norm_mode: NormalizeMode,
    override_norm_target: f64,
    audit_summary: Option<BatchAuditSummary>,
    convert_log: Vec<String>,

    // Workspace 3: Collate to Drive
    collate_dest: String,
    collate_dedup: bool,
    collate_taxonomy: bool,
    collate_bundle_sfz: bool,
    collate_transcode_profile_idx: Option<usize>,
    collate_plan: Option<CollatePlan>,
    collate_manifest: Option<CollationManifest>,

    // Workspace 4: Instruments & Ableton Bridge
    sf2_input: String,
    sf2_out: String,
    sf2_write_sfz: bool,
    sf2_info: Option<Sf2BankInfo>,
    sf2_report: Option<Sf2ExtractReport>,

    sfz_input: String,
    sfz_out: String,
    sfz_profile_idx: Option<usize>,
    sfz_inspection: Option<SfzInspection>,
    sfz_report: Option<SfzBundleReport>,

    ableton_input: String,
    ableton_out: String,
    ableton_library_roots: Vec<PathBuf>,
    ableton_write_sfz: bool,
    ableton_profile_idx: Option<usize>,
    ableton_inspection: Option<AbletonInspection>,
    ableton_export_report: Option<AbletonExportReport>,

    rack_samples_dir: String,
    rack_out_adg: String,
    rack_name: String,
    rack_start_note: u8,
    rack_report: Option<AbletonRackBuildReport>,

    sheet_input: String,
    sheet_out: String,
    sheet_split_by_clip: bool,
    sheet_summary: Option<String>,
}

impl ToneloomApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_studio_theme(&cc.egui_ctx);
        let worker = WorkerHandle::spawn(cc.egui_ctx.clone());
        let profiles = builtin_profiles();
        let default_db = PathBuf::from("toneloom.db");
        let first_prof = profiles.first();

        let app = Self {
            worker,
            tab: WorkspaceTab::Library,
            busy: false,
            status_line: "Ready — add folders to scan or drop files into Preflight & Convert.".into(),
            override_trim: first_prof.is_some_and(|p| p.audio.trim_silence),
            override_dither: first_prof.map_or(DitherMode::Tpdf, |p| p.audio.dither),
            override_channel_mode: first_prof.map_or(ChannelMode::Preserve, |p| p.audio.channel_mode),
            override_norm_mode: first_prof.map_or(NormalizeMode::Peak, |p| p.audio.normalize_mode),
            override_norm_target: first_prof.map_or(-0.3, |p| p.audio.normalize_target_db),
            profiles,
            db_path: default_db.clone(),
            scan_roots: Vec::new(),
            assets: Vec::new(),
            stats: None,
            search_query: String::new(),
            kind_filter: KindFilter::All,
            selected_asset_idx: None,
            selected_riff: None,
            conv_input: String::new(),
            conv_output: String::new(),
            selected_profile_idx: 0,
            audit_summary: None,
            convert_log: Vec::new(),
            collate_dest: String::new(),
            collate_dedup: true,
            collate_taxonomy: true,
            collate_bundle_sfz: true,
            collate_transcode_profile_idx: None,
            collate_plan: None,
            collate_manifest: None,
            sf2_input: String::new(),
            sf2_out: String::new(),
            sf2_write_sfz: true,
            sf2_info: None,
            sf2_report: None,
            sfz_input: String::new(),
            sfz_out: String::new(),
            sfz_profile_idx: None,
            sfz_inspection: None,
            sfz_report: None,
            ableton_input: String::new(),
            ableton_out: String::new(),
            ableton_library_roots: Vec::new(),
            ableton_write_sfz: true,
            ableton_profile_idx: None,
            ableton_inspection: None,
            ableton_export_report: None,
            rack_samples_dir: String::new(),
            rack_out_adg: String::new(),
            rack_name: "toneloom Kit".into(),
            rack_start_note: 36,
            rack_report: None,
            sheet_input: String::new(),
            sheet_out: String::new(),
            sheet_split_by_clip: false,
            sheet_summary: None,
        };

        if default_db.exists() {
            app.worker.send(WorkerJob::LoadCatalog { db_path: default_db });
        }
        app
    }

    fn sync_profile_defaults(&mut self) {
        if let Some(p) = self.profiles.get(self.selected_profile_idx) {
            self.override_trim = p.audio.trim_silence;
            self.override_dither = p.audio.dither;
            self.override_channel_mode = p.audio.channel_mode;
            self.override_norm_mode = p.audio.normalize_mode;
            self.override_norm_target = p.audio.normalize_target_db;
        }
    }

    fn process_events(&mut self) {
        for evt in self.worker.poll() {
            self.busy = false;
            match evt {
                WorkerEvent::CatalogLoaded { assets, stats } => {
                    self.status_line = format!(
                        "Loaded catalog: {} assets ({:.2} MB), {} duplicate group(s).",
                        stats.total_assets,
                        stats.total_bytes as f64 / (1024.0 * 1024.0),
                        stats.duplicate_groups
                    );
                    self.assets = assets;
                    self.stats = Some(stats);
                }
                WorkerEvent::ScanCompleted {
                    summary,
                    assets,
                    stats,
                } => {
                    self.status_line = format!(
                        "Scan complete: indexed {} / {} files ({} failed). {} duplicate group(s) found.",
                        summary.indexed, summary.discovered, summary.failed, stats.duplicate_groups
                    );
                    self.assets = assets;
                    self.stats = Some(stats);
                }
                WorkerEvent::WavRiffInspected { path, inspection } => {
                    self.selected_riff = inspection.map(|i| (path, i));
                }
                WorkerEvent::AuditCompleted(summary) => {
                    self.status_line = format!(
                        "Audit ({}) complete: {} PASS, {} WARN, {} FAIL.",
                        summary.profile_id, summary.pass_count, summary.warn_count, summary.fail_count
                    );
                    self.audit_summary = Some(summary);
                }
                WorkerEvent::ConvertCompleted { results } => {
                    self.convert_log.clear();
                    let mut ok = 0usize;
                    let mut err = 0usize;
                    for r in results {
                        match r {
                            Ok(c) => {
                                ok += 1;
                                self.convert_log.push(format!(
                                    "OK  {} -> {} ({}Hz {}ch -> {}Hz {}ch, {:.1} LUFS)",
                                    c.input.file_name().unwrap_or_default().to_string_lossy(),
                                    c.output.display(),
                                    c.before.sample_rate,
                                    c.before.channels,
                                    c.after.sample_rate,
                                    c.after.channels,
                                    c.after.integrated_lufs
                                ));
                            }
                            Err(e) => {
                                err += 1;
                                self.convert_log.push(format!("ERR {e}"));
                            }
                        }
                    }
                    self.status_line = format!("Conversion finished: {ok} succeeded, {err} failed.");
                }
                WorkerEvent::CollationPlanned(plan) => {
                    self.status_line = format!(
                        "Dry-run ready: {} files to write, {} duplicates skipped ({:.2} MB saved).",
                        plan.files_to_write,
                        plan.duplicates_skipped,
                        plan.bytes_saved_by_dedup as f64 / (1024.0 * 1024.0)
                    );
                    self.collate_plan = Some(plan);
                }
                WorkerEvent::CollationExecuted(manifest) => {
                    self.status_line = format!(
                        "Collation finished: wrote {} files ({} errors). Manifest saved to {}",
                        manifest.written_count,
                        manifest.error_count,
                        manifest.manifest_path.display()
                    );
                    self.collate_manifest = Some(manifest);
                }
                WorkerEvent::Sf2Inspected(info) => {
                    self.status_line = format!(
                        "SF2 '{}' inspected: {} presets, {} samples.",
                        info.name,
                        info.presets.len(),
                        info.samples.len()
                    );
                    self.sf2_info = Some(info);
                }
                WorkerEvent::Sf2Extracted(rep) => {
                    self.status_line = format!(
                        "Extracted {} WAVs from SF2 into {}",
                        rep.extracted_wavs.len(),
                        rep.output_dir.display()
                    );
                    self.sf2_report = Some(rep);
                }
                WorkerEvent::SfzInspected(insp) => {
                    self.status_line = format!(
                        "SFZ inspected: {} regions ({} resolved, {} missing).",
                        insp.regions.len(),
                        insp.resolved_count,
                        insp.missing_count
                    );
                    self.sfz_inspection = Some(insp);
                }
                WorkerEvent::SfzBundled(rep) => {
                    self.status_line = format!(
                        "Bundled {} SFZ sample(s) -> {}",
                        rep.samples_bundled,
                        rep.output_sfz.display()
                    );
                    self.sfz_report = Some(rep);
                }
                WorkerEvent::AbletonInspected(insp) => {
                    self.status_line = format!(
                        "Ableton {} inspected: {} resolved, {} missing sample ref(s).",
                        insp.document_kind, insp.resolved_count, insp.missing_count
                    );
                    self.ableton_inspection = Some(insp);
                }
                WorkerEvent::AbletonExported(rep) => {
                    self.status_line = format!(
                        "Exported {} sample(s) from Ableton asset into {}",
                        rep.exported_files.len(),
                        rep.output_dir.display()
                    );
                    self.ableton_export_report = Some(rep);
                }
                WorkerEvent::AbletonRackBuilt(rep) => {
                    self.status_line = format!(
                        "Built Ableton Drum Rack '{}' ({} pads) -> {}",
                        rep.rack_name,
                        rep.pad_count,
                        rep.output_adg.display()
                    );
                    self.rack_report = Some(rep);
                }
                WorkerEvent::SheetRendered { summary, .. } => {
                    self.status_line = summary.clone();
                    self.sheet_summary = Some(summary);
                }
                WorkerEvent::Error(msg) => {
                    self.status_line = format!("Error: {msg}");
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        match self.tab {
            WorkspaceTab::Library => {
                for p in dropped {
                    if !self.scan_roots.contains(&p) {
                        self.scan_roots.push(p);
                    }
                }
                self.status_line = "Added dropped path(s) to scan roots.".into();
            }
            WorkspaceTab::PreflightConvert => {
                if let Some(p) = dropped.first() {
                    self.conv_input = p.to_string_lossy().to_string();
                }
            }
            WorkspaceTab::InstrumentsAbleton => {
                if let Some(p) = dropped.first() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    match ext.as_str() {
                        "sf2" | "sf3" => self.sf2_input = p.to_string_lossy().to_string(),
                        "sfz" => self.sfz_input = p.to_string_lossy().to_string(),
                        "als" | "adg" | "adv" | "alc" => {
                            self.ableton_input = p.to_string_lossy().to_string()
                        }
                        _ if p.is_dir() => self.rack_samples_dir = p.to_string_lossy().to_string(),
                        _ => {}
                    }
                }
            }
            WorkspaceTab::Collate => {
                if let Some(p) = dropped.first() {
                    self.collate_dest = p.to_string_lossy().to_string();
                }
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("toneloom_sidebar")
            .resizable(false)
            .exact_width(210.0)
            .frame(egui::Frame::new().fill(BG_PANEL).inner_margin(14.0))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("toneloom")
                        .size(20.0)
                        .strong()
                        .color(ACCENT_TEAL),
                );
                ui.label(
                    RichText::new("Audio Library & Format Studio")
                        .size(11.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(16.0);

                let nav_items = [
                    (WorkspaceTab::Library, "Library & Inspector"),
                    (WorkspaceTab::PreflightConvert, "Preflight & Convert"),
                    (WorkspaceTab::Collate, "Collate to Drive"),
                    (WorkspaceTab::InstrumentsAbleton, "Instruments & Ableton"),
                ];
                for (t, label) in nav_items {
                    let selected = self.tab == t;
                    let text = if selected {
                        RichText::new(label).strong().color(Color32::WHITE)
                    } else {
                        RichText::new(label).color(TEXT_PRIMARY)
                    };
                    if ui
                        .add_sized(
                            [ui.available_width(), 34.0],
                            egui::Button::new(text).selected(selected),
                        )
                        .clicked()
                    {
                        self.tab = t;
                    }
                    ui.add_space(4.0);
                }

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);

                if let Some(ref st) = self.stats {
                    ui.label(RichText::new("CATALOG SUMMARY").size(11.0).color(TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.label(format!("Assets: {}", st.total_assets));
                    ui.label(format!(
                        "Size: {:.2} MB",
                        st.total_bytes as f64 / (1024.0 * 1024.0)
                    ));
                    ui.label(
                        RichText::new(format!(
                            "Duplicates: {} ({:.2} MB)",
                            st.duplicate_files,
                            st.reclaimable_bytes as f64 / (1024.0 * 1024.0)
                        ))
                        .color(if st.duplicate_files > 0 {
                            STATUS_WARN
                        } else {
                            STATUS_PASS
                        }),
                    );
                } else {
                    ui.label(
                        RichText::new("No catalog loaded yet.\nAdd folders in Library to scan.")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new("v0.1.0 • Pure Rust + egui")
                            .size(10.5)
                            .color(TEXT_MUTED),
                    );
                });
            });
    }

    fn render_status_bar(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status_bar")
            .frame(egui::Frame::new().fill(BG_PANEL).inner_margin(8.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.busy {
                        ui.spinner();
                        ui.label(RichText::new("Working...").color(ACCENT_TEAL));
                        ui.separator();
                    }
                    ui.label(&self.status_line);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("DB: {}", self.db_path.display()))
                                .monospace()
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    });
                });
            });
    }

    fn render_library_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Library & Waveform Inspector");
        ui.add_space(6.0);

        // Top controls card
        card_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("+ Add Source Folder").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    && !self.scan_roots.contains(&dir)
                {
                    self.scan_roots.push(dir);
                }
                if ui.button("Select Catalog DB").clicked()
                    && let Some(file) = rfd::FileDialog::new()
                        .set_file_name("toneloom.db")
                        .save_file()
                {
                    self.db_path = file;
                    self.busy = true;
                    self.worker.send(WorkerJob::LoadCatalog {
                        db_path: self.db_path.clone(),
                    });
                }
                if ui
                    .add_enabled(
                        !self.busy && !self.scan_roots.is_empty(),
                        egui::Button::new(RichText::new("Scan Folders").strong().color(ACCENT_TEAL)),
                    )
                    .clicked()
                {
                    self.busy = true;
                    self.status_line = "Scanning source folders...".into();
                    self.worker.send(WorkerJob::ScanRoots {
                        db_path: self.db_path.clone(),
                        roots: self.scan_roots.clone(),
                    });
                }
                if ui
                    .add_enabled(!self.scan_roots.is_empty(), egui::Button::new("Clear Roots"))
                    .clicked()
                {
                    self.scan_roots.clear();
                }
            });

            if !self.scan_roots.is_empty() {
                ui.add_space(4.0);
                let mut remove_idx = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Roots:").color(TEXT_MUTED));
                    for (i, r) in self.scan_roots.iter().enumerate() {
                        if ui
                            .small_button(format!("{} ×", r.display()))
                            .on_hover_text("Click to remove")
                            .clicked()
                        {
                            remove_idx = Some(i);
                        }
                    }
                });
                if let Some(i) = remove_idx {
                    self.scan_roots.remove(i);
                }
            }
        });

        ui.add_space(8.0);

        // Search & filter bar
        ui.horizontal_wrapped(|ui| {
            ui.label("Search:");
            ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("filename, note (e.g. A4), path...")
                    .desired_width(240.0),
            );
            ui.separator();
            for (f, lbl) in [
                (KindFilter::All, "All"),
                (KindFilter::Audio, "Audio"),
                (KindFilter::Midi, "MIDI"),
                (KindFilter::Sf2, "SF2"),
                (KindFilter::Sfz, "SFZ"),
                (KindFilter::Ableton, "Ableton"),
                (KindFilter::DuplicatesOnly, "Duplicates"),
            ] {
                ui.selectable_value(&mut self.kind_filter, f, lbl);
            }
        });

        ui.add_space(6.0);

        // Compute duplicate fingerprints if needed
        let dup_fps: HashSet<String> = if self.kind_filter == KindFilter::DuplicatesOnly {
            let mut counts = std::collections::HashMap::<String, usize>::new();
            for a in &self.assets {
                let fp = a
                    .content_hash
                    .clone()
                    .unwrap_or_else(|| a.file_hash.clone());
                *counts.entry(fp).or_default() += 1;
            }
            counts
                .into_iter()
                .filter(|(_, c)| *c > 1)
                .map(|(k, _)| k)
                .collect()
        } else {
            HashSet::new()
        };

        let needle = self.search_query.to_ascii_lowercase();
        let filtered_indices: Vec<usize> = self
            .assets
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                let kind_ok = match self.kind_filter {
                    KindFilter::All => true,
                    KindFilter::Audio => a.kind == AssetKind::Audio,
                    KindFilter::Midi => a.kind == AssetKind::Midi,
                    KindFilter::Sf2 => a.kind == AssetKind::Sf2,
                    KindFilter::Sfz => a.kind == AssetKind::Sfz,
                    KindFilter::Ableton => matches!(
                        a.kind,
                        AssetKind::AbletonSet
                            | AssetKind::AbletonRack
                            | AssetKind::AbletonPreset
                            | AssetKind::AbletonClip
                    ),
                    KindFilter::DuplicatesOnly => {
                        let fp = a.content_hash.as_deref().unwrap_or(&a.file_hash);
                        dup_fps.contains(fp)
                    }
                };
                if !kind_ok {
                    return false;
                }
                if !needle.is_empty() {
                    let hay = format!(
                        "{} {} {}",
                        a.filename.to_ascii_lowercase(),
                        a.path.to_string_lossy().to_ascii_lowercase(),
                        a.estimated_note
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                    );
                    if !hay.contains(&needle) {
                        return false;
                    }
                }
                true
            })
            .map(|(i, _)| i)
            .collect();

        // Asset table (top ~55% of remaining height)
        let table_height = (ui.available_height() - 210.0).max(160.0);
        let mut newly_selected: Option<usize> = None;

        egui::Frame::new()
            .fill(BG_PANEL)
            .corner_radius(6.0)
            .inner_margin(6.0)
            .show(ui, |ui| {
                TableBuilder::new(ui)
                    .striped(true)
                    .max_scroll_height(table_height)
                    .column(Column::initial(95.0))
                    .column(Column::remainder().at_least(180.0))
                    .column(Column::initial(95.0))
                    .column(Column::initial(75.0))
                    .column(Column::initial(80.0))
                    .column(Column::initial(65.0))
                    .header(22.0, |mut h| {
                        for col in ["Kind", "Filename", "Format / BPM", "Duration", "LUFS", "Pitch"] {
                            h.col(|ui| {
                                ui.strong(col);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(22.0, filtered_indices.len(), |mut row| {
                            let idx = filtered_indices[row.index()];
                            let a = &self.assets[idx];
                            let is_sel = self.selected_asset_idx == Some(idx);

                            row.col(|ui| {
                                if ui.selectable_label(is_sel, a.kind.as_str()).clicked() {
                                    newly_selected = Some(idx);
                                }
                            });
                            row.col(|ui| {
                                if ui
                                    .selectable_label(is_sel, &a.filename)
                                    .on_hover_text(a.path.to_string_lossy())
                                    .clicked()
                                {
                                    newly_selected = Some(idx);
                                }
                            });
                            row.col(|ui| {
                                let fmt = match a.kind {
                                    AssetKind::Audio => format!(
                                        "{}k/{}b {}c",
                                        a.sample_rate.unwrap_or(0) / 1000,
                                        a.bit_depth.unwrap_or(0),
                                        a.channels.unwrap_or(0)
                                    ),
                                    AssetKind::Midi => {
                                        format!("{:.0} BPM", a.midi_bpm.unwrap_or(120.0))
                                    }
                                    _ => format!("{:.1} KB", a.file_size as f64 / 1024.0),
                                };
                                ui.label(RichText::new(fmt).monospace().size(11.5));
                            });
                            row.col(|ui| {
                                let dur = a
                                    .duration_secs
                                    .map(|d| format!("{d:.2}s"))
                                    .unwrap_or_else(|| "-".into());
                                ui.label(dur);
                            });
                            row.col(|ui| {
                                let lufs = a
                                    .integrated_lufs
                                    .map(|l| format!("{l:.1}"))
                                    .unwrap_or_else(|| "-".into());
                                ui.label(lufs);
                            });
                            row.col(|ui| {
                                ui.label(a.estimated_note.as_deref().unwrap_or("-"));
                            });
                        });
                    });
            });

        if let Some(idx) = newly_selected {
            self.selected_asset_idx = Some(idx);
            let p = self.assets[idx].path.clone();
            if p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            {
                self.worker.send(WorkerJob::InspectWavRiff { path: p });
            } else {
                self.selected_riff = None;
            }
        }

        ui.add_space(8.0);

        // Bottom Waveform & RIFF Inspector card
        card_frame().show(ui, |ui| {
            if let Some(idx) = self.selected_asset_idx
                && let Some(a) = self.assets.get(idx)
            {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&a.filename).strong().color(ACCENT_TEAL));
                    ui.separator();
                    ui.label(
                        RichText::new(a.path.to_string_lossy())
                            .monospace()
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                });
                ui.add_space(4.0);
                let riff_ref = self
                    .selected_riff
                    .as_ref()
                    .filter(|(p, _)| *p == a.path)
                    .map(|(_, r)| r);
                draw_waveform(
                    ui,
                    &a.waveform_peaks,
                    a.duration_secs.unwrap_or(0.0),
                    riff_ref.map(|r| r.num_frames),
                    riff_ref.and_then(|r| r.smpl.as_ref()),
                    96.0,
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(pk) = a.peak_db {
                        ui.label(format!("Peak: {pk:.2} dBFS"));
                        ui.separator();
                    }
                    if let Some(lufs) = a.integrated_lufs {
                        ui.label(format!("LUFS: {lufs:.1}"));
                        ui.separator();
                    }
                    if let Some(r) = a.stereo_correlation {
                        let col = if r < 0.1 { STATUS_WARN } else { STATUS_PASS };
                        ui.label(RichText::new(format!("Phase Corr: {r:.2}")).color(col));
                        ui.separator();
                    }
                    if let Some(riff) = riff_ref {
                        let fmt_col = if riff.is_canonical_pcm {
                            STATUS_PASS
                        } else {
                            STATUS_FAIL
                        };
                        ui.label(RichText::new(riff.format_tag.label()).color(fmt_col));
                        if !riff.extra_chunks.is_empty() {
                            ui.separator();
                            ui.label(
                                RichText::new(format!(
                                    "Extra chunks: {}",
                                    riff.extra_chunks.join(", ")
                                ))
                                .color(STATUS_WARN),
                            );
                        }
                        if let Some(ref smpl) = riff.smpl {
                            ui.separator();
                            ui.label(
                                RichText::new(format!(
                                    "Loops: {} (Unity MIDI {})",
                                    smpl.loops.len(),
                                    smpl.midi_unity_note
                                ))
                                .color(ACCENT_TEAL),
                            );
                        }
                    }
                });
            } else {
                draw_waveform(ui, &[], 0.0, None, None, 96.0);
            }
        });
    }

    fn render_preflight_convert_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Preflight Auditor & Mastering Batch Converter");
        ui.add_space(6.0);

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Input Folder/File:");
                ui.add(egui::TextEdit::singleline(&mut self.conv_input).desired_width(360.0));
                if ui.button("Browse Folder").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    self.conv_input = dir.to_string_lossy().to_string();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Output Directory:");
                ui.add(egui::TextEdit::singleline(&mut self.conv_output).desired_width(360.0));
                if ui.button("Browse Output").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    self.conv_output = dir.to_string_lossy().to_string();
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Target Profile:");
                let cur_name = self
                    .profiles
                    .get(self.selected_profile_idx)
                    .map(|p| format!("{} ({})", p.name, p.id))
                    .unwrap_or_default();
                let mut changed = false;
                egui::ComboBox::from_id_salt("profile_select")
                    .selected_text(cur_name)
                    .width(340.0)
                    .show_ui(ui, |ui| {
                        for (i, p) in self.profiles.iter().enumerate() {
                            if ui
                                .selectable_value(
                                    &mut self.selected_profile_idx,
                                    i,
                                    format!("[{}] {} — {}", p.category, p.name, p.id),
                                )
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
                if changed {
                    self.sync_profile_defaults();
                }
            });

            if let Some(p) = self.profiles.get(self.selected_profile_idx) {
                ui.label(RichText::new(&p.description).size(11.5).color(TEXT_MUTED));
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.override_trim, "Auto-Trim Silence");
                ui.separator();
                ui.label("Channels:");
                egui::ComboBox::from_id_salt("ch_mode")
                    .selected_text(format!("{:?}", self.override_channel_mode))
                    .show_ui(ui, |ui| {
                        for m in [
                            ChannelMode::Preserve,
                            ChannelMode::MonoAutoSafe,
                            ChannelMode::ForceMonoSum,
                            ChannelMode::ForceMonoLeft,
                            ChannelMode::ForceMonoRight,
                        ] {
                            ui.selectable_value(&mut self.override_channel_mode, m, format!("{m:?}"));
                        }
                    });
                ui.label("Dither:");
                egui::ComboBox::from_id_salt("dither_mode")
                    .selected_text(format!("{:?}", self.override_dither))
                    .show_ui(ui, |ui| {
                        for d in [DitherMode::None, DitherMode::Tpdf, DitherMode::TpdfNoiseShaped] {
                            ui.selectable_value(&mut self.override_dither, d, format!("{d:?}"));
                        }
                    });
                ui.label("Normalize:");
                egui::ComboBox::from_id_salt("norm_mode")
                    .selected_text(format!("{:?}", self.override_norm_mode))
                    .show_ui(ui, |ui| {
                        for n in [NormalizeMode::None, NormalizeMode::Peak, NormalizeMode::Lufs] {
                            ui.selectable_value(&mut self.override_norm_mode, n, format!("{n:?}"));
                        }
                    });
                ui.add(
                    egui::DragValue::new(&mut self.override_norm_target)
                        .speed(0.1)
                        .range(-24.0..=-0.1)
                        .suffix(" dB"),
                );
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let has_in = !self.conv_input.trim().is_empty();
                let has_out = !self.conv_output.trim().is_empty();
                if ui
                    .add_enabled(!self.busy && has_in, egui::Button::new("Run Preflight Audit"))
                    .clicked()
                    && let Some(prof) = self.profiles.get(self.selected_profile_idx).cloned()
                {
                    self.busy = true;
                    self.status_line = "Running preflight audit...".into();
                    self.worker.send(WorkerJob::AuditPath {
                        input: PathBuf::from(self.conv_input.trim()),
                        profile: prof,
                    });
                }
                if ui
                    .add_enabled(
                        !self.busy && has_in && has_out,
                        egui::Button::new(RichText::new("Convert Batch").strong().color(ACCENT_TEAL)),
                    )
                    .clicked()
                    && let Some(prof) = self.profiles.get(self.selected_profile_idx).cloned()
                {
                    self.busy = true;
                    self.status_line = "Converting batch...".into();
                    let overrides = ConvertOverrides {
                        channel_mode: Some(self.override_channel_mode),
                        dither: Some(self.override_dither),
                        trim_silence: Some(self.override_trim),
                        normalize_mode: Some(self.override_norm_mode),
                        normalize_target_db: Some(self.override_norm_target),
                        ..Default::default()
                    };
                    self.worker.send(WorkerJob::ConvertBatch {
                        input: PathBuf::from(self.conv_input.trim()),
                        out: PathBuf::from(self.conv_output.trim()),
                        profile: prof,
                        overrides,
                    });
                }
            });
        });

        ui.add_space(8.0);

        // Audit results + RAM budget gauge
        if let Some(ref summary) = self.audit_summary {
            card_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("Preflight Results — {}", summary.profile_name));
                    ui.separator();
                    ui.label(RichText::new(format!("PASS: {}", summary.pass_count)).color(STATUS_PASS));
                    ui.label(RichText::new(format!("WARN: {}", summary.warn_count)).color(STATUS_WARN));
                    ui.label(RichText::new(format!("FAIL: {}", summary.fail_count)).color(STATUS_FAIL));
                });

                if let Some(budget) = summary.ram_budget_bytes {
                    let frac = (summary.total_estimated_bytes as f32 / budget as f32).clamp(0.0, 1.0);
                    let est_mb = summary.total_estimated_bytes as f64 / (1024.0 * 1024.0);
                    let bud_mb = budget as f64 / (1024.0 * 1024.0);
                    let bar = egui::ProgressBar::new(frac)
                        .text(format!("Device RAM Budget: {est_mb:.2} MB / {bud_mb:.0} MB"))
                        .fill(if summary.ram_budget_exceeded {
                            STATUS_FAIL
                        } else {
                            ACCENT_TEAL
                        });
                    ui.add(bar);
                }

                ui.add_space(4.0);
                ScrollArea::vertical().max_height(210.0).show(ui, |ui| {
                    for f in &summary.files {
                        let (badge, col) = match f.status {
                            Severity::Pass => ("PASS", STATUS_PASS),
                            Severity::Warn => ("WARN", STATUS_WARN),
                            Severity::Fail => ("FAIL", STATUS_FAIL),
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("[{badge}]")).strong().color(col));
                            ui.label(f.path.file_name().unwrap_or_default().to_string_lossy());
                            ui.label(
                                RichText::new(format!(
                                    "{}Hz {}ch {:.2}s {:.1} LUFS",
                                    f.sample_rate, f.channels, f.duration_secs, f.integrated_lufs
                                ))
                                .monospace()
                                .size(11.0)
                                .color(TEXT_MUTED),
                            );
                        });
                        for finding in &f.findings {
                            ui.label(
                                RichText::new(format!("    • [{}] {}", finding.code, finding.message))
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        }
                    }
                });
            });
        }

        if !self.convert_log.is_empty() {
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.strong("Conversion Log");
                ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for line in &self.convert_log {
                        ui.label(RichText::new(line).monospace().size(11.0));
                    }
                });
            });
        }
    }

    fn render_collate_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Collate Scattered Libraries to Target Drive");
        ui.label(
            RichText::new(
                "Uses your scanned catalog to deduplicate by audio content (keeping the highest-quality master) and copy cleanly into a structured library — originals are never deleted.",
            )
            .color(TEXT_MUTED),
        );
        ui.add_space(8.0);

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Destination Drive / Folder:");
                ui.add(egui::TextEdit::singleline(&mut self.collate_dest).desired_width(360.0));
                if ui.button("Pick Destination").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    self.collate_dest = dir.to_string_lossy().to_string();
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut self.collate_dedup,
                    "Deduplicate by decoded audio content & file hash (keep best master)",
                );
                ui.checkbox(
                    &mut self.collate_taxonomy,
                    "Organize into clean taxonomy (Audio/One-Shots, Loops, MIDI/Drums|Chords|Bass|Melody, SF2, SFZ, Ableton)",
                );
                ui.checkbox(
                    &mut self.collate_bundle_sfz,
                    "Auto-bundle .sfz instruments with their referenced samples into self-contained folders",
                );
            });

            ui.horizontal(|ui| {
                ui.label("Optional Audio Conversion Profile:");
                let label = self
                    .collate_transcode_profile_idx
                    .and_then(|i| self.profiles.get(i))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Copy original audio verbatim (no transcode)".into());
                egui::ComboBox::from_id_salt("collate_prof")
                    .selected_text(label)
                    .width(340.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.collate_transcode_profile_idx,
                            None,
                            "Copy original audio verbatim (no transcode)",
                        );
                        for (i, p) in self.profiles.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.collate_transcode_profile_idx,
                                Some(i),
                                format!("Convert audio -> {}", p.name),
                            );
                        }
                    });
            });

            ui.add_space(8.0);
            let can_plan = !self.busy && !self.collate_dest.trim().is_empty();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_plan, egui::Button::new("1. Preview Dry-Run Plan"))
                    .clicked()
                {
                    let cfg = self.build_collate_config(true);
                    self.busy = true;
                    self.status_line = "Computing dry-run collation plan...".into();
                    self.worker.send(WorkerJob::PlanCollation {
                        db_path: self.db_path.clone(),
                        config: cfg,
                    });
                }

                let can_exec = !self.busy && self.collate_plan.is_some();
                if ui
                    .add_enabled(
                        can_exec,
                        egui::Button::new(
                            RichText::new("2. Execute Safe Copy-First Collation")
                                .strong()
                                .color(STATUS_PASS),
                        ),
                    )
                    .clicked()
                    && let Some(plan) = self.collate_plan.clone()
                {
                    let cfg = self.build_collate_config(false);
                    self.busy = true;
                    self.status_line = "Executing collation onto target drive...".into();
                    self.worker
                        .send(WorkerJob::ExecuteCollation { plan, config: cfg });
                }
            });
        });

        ui.add_space(8.0);

        if let Some(ref plan) = self.collate_plan {
            card_frame().show(ui, |ui| {
                ui.strong("Dry-Run Collation Summary");
                ui.add_space(4.0);
                ui.label(format!(
                    "Files to write: {} ({:.2} MB)",
                    plan.files_to_write,
                    plan.bytes_to_write as f64 / (1024.0 * 1024.0)
                ));
                ui.label(
                    RichText::new(format!(
                        "Duplicates skipped: {} ({:.2} MB saved)",
                        plan.duplicates_skipped,
                        plan.bytes_saved_by_dedup as f64 / (1024.0 * 1024.0)
                    ))
                    .color(STATUS_PASS),
                );
                ui.add_space(4.0);
                for (cat, count) in &plan.category_counts {
                    ui.label(RichText::new(format!("  {cat:<32} {count} file(s)")).monospace());
                }
            });
        }

        if let Some(ref manifest) = self.collate_manifest {
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Collation Complete — Wrote {} files ({} errors)",
                        manifest.written_count, manifest.error_count
                    ))
                    .strong()
                    .color(STATUS_PASS),
                );
                ui.label(
                    RichText::new(format!("Manifest: {}", manifest.manifest_path.display()))
                        .monospace()
                        .size(11.5),
                );
            });
        }
    }

    fn build_collate_config(&self, dry_run: bool) -> CollateConfig {
        let transcode_audio_profile = self
            .collate_transcode_profile_idx
            .and_then(|i| self.profiles.get(i).cloned());
        CollateConfig {
            dest_root: PathBuf::from(self.collate_dest.trim()),
            deduplicate: self.collate_dedup,
            organize_by_taxonomy: self.collate_taxonomy,
            bundle_sfz: self.collate_bundle_sfz,
            transcode_audio_profile,
            dry_run,
        }
    }

    fn render_instruments_ableton_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Instruments & Ableton Live Bridge");
        ui.add_space(6.0);

        ScrollArea::vertical().show(ui, |ui| {
            // Card 1: Ableton Live Library Decoder & Exporter + Drum Rack Builder
            card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("Ableton Live (.als / .adg / .adv / .alc) — Decode & Export")
                        .strong()
                        .color(ACCENT_TEAL),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Ableton File / Folder:");
                    ui.add(egui::TextEdit::singleline(&mut self.ableton_input).desired_width(320.0));
                    if ui.button("File").clicked()
                        && let Some(f) = rfd::FileDialog::new()
                            .add_filter("Ableton Live", &["als", "adg", "adv", "alc"])
                            .pick_file()
                    {
                        self.ableton_input = f.to_string_lossy().to_string();
                    }
                    if ui.button("Folder").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.ableton_input = d.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Export Output Dir:    ");
                    ui.add(egui::TextEdit::singleline(&mut self.ableton_out).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.ableton_out = d.to_string_lossy().to_string();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("+ Add Ableton Library Search Root").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                        && !self.ableton_library_roots.contains(&d)
                    {
                        self.ableton_library_roots.push(d);
                    }
                    ui.checkbox(&mut self.ableton_write_sfz, "Also generate .sfz mapping");
                });
                if !self.ableton_library_roots.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "Search roots: {}",
                            self.ableton_library_roots
                                .iter()
                                .map(|p| p.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                }
                ui.horizontal(|ui| {
                    let has_in = !self.ableton_input.trim().is_empty();
                    let has_out = !self.ableton_out.trim().is_empty();
                    if ui
                        .add_enabled(!self.busy && has_in, egui::Button::new("Inspect Ableton File"))
                        .clicked()
                    {
                        self.busy = true;
                        self.worker.send(WorkerJob::InspectAbleton {
                            path: PathBuf::from(self.ableton_input.trim()),
                            search_roots: self.ableton_library_roots.clone(),
                        });
                    }
                    if ui
                        .add_enabled(
                            !self.busy && has_in && has_out,
                            egui::Button::new("Export Referenced Samples"),
                        )
                        .clicked()
                    {
                        let prof = self
                            .ableton_profile_idx
                            .and_then(|i| self.profiles.get(i).cloned());
                        self.busy = true;
                        self.worker.send(WorkerJob::ExportAbleton {
                            path: PathBuf::from(self.ableton_input.trim()),
                            out: PathBuf::from(self.ableton_out.trim()),
                            search_roots: self.ableton_library_roots.clone(),
                            profile: prof,
                            write_sfz: self.ableton_write_sfz,
                        });
                    }
                });
                if let Some(ref insp) = self.ableton_inspection {
                    ui.label(format!(
                        "{} ({}) — {} resolved, {} missing sample ref(s)",
                        insp.document_kind,
                        insp.creator.as_deref().unwrap_or("unknown"),
                        insp.resolved_count,
                        insp.missing_count
                    ));
                }
                if let Some(ref rep) = self.ableton_export_report {
                    ui.label(
                        RichText::new(format!(
                            "Exported {} file(s) into {}",
                            rep.exported_files.len(),
                            rep.output_dir.display()
                        ))
                        .color(STATUS_PASS),
                    );
                }

                ui.separator();
                ui.label(
                    RichText::new("Generate Ableton Drum Rack (.adg) from Sample Folder")
                        .strong(),
                );
                ui.horizontal(|ui| {
                    ui.label("Samples Folder:");
                    ui.add(egui::TextEdit::singleline(&mut self.rack_samples_dir).desired_width(280.0));
                    if ui.button("Browse").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.rack_samples_dir = d.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Output .adg:   ");
                    ui.add(egui::TextEdit::singleline(&mut self.rack_out_adg).desired_width(280.0));
                    if ui.button("Save As").clicked()
                        && let Some(f) = rfd::FileDialog::new()
                            .set_file_name("toneloom-kit.adg")
                            .save_file()
                    {
                        self.rack_out_adg = f.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Rack Name:");
                    ui.add(egui::TextEdit::singleline(&mut self.rack_name).desired_width(160.0));
                    ui.label("Start MIDI Note:");
                    ui.add(egui::DragValue::new(&mut self.rack_start_note).range(0..=127));
                    let ready = !self.busy
                        && !self.rack_samples_dir.trim().is_empty()
                        && !self.rack_out_adg.trim().is_empty();
                    if ui
                        .add_enabled(ready, egui::Button::new("Build .adg Drum Rack"))
                        .clicked()
                    {
                        self.busy = true;
                        self.worker.send(WorkerJob::BuildAbletonRack {
                            input: PathBuf::from(self.rack_samples_dir.trim()),
                            out: PathBuf::from(self.rack_out_adg.trim()),
                            name: self.rack_name.clone(),
                            start_note: self.rack_start_note,
                        });
                    }
                });
                if let Some(ref rep) = self.rack_report {
                    ui.label(
                        RichText::new(format!(
                            "Built '{}' with {} pad(s) -> {}",
                            rep.rack_name,
                            rep.pad_count,
                            rep.output_adg.display()
                        ))
                        .color(STATUS_PASS),
                    );
                }
            });

            ui.add_space(10.0);

            // Card 2: SoundFont (.sf2) Extractor
            card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("SoundFont (.sf2) Inspector & WAV/SFZ Extractor")
                        .strong()
                        .color(ACCENT_TEAL),
                );
                ui.horizontal(|ui| {
                    ui.label("SF2 File:  ");
                    ui.add(egui::TextEdit::singleline(&mut self.sf2_input).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(f) = rfd::FileDialog::new()
                            .add_filter("SoundFont", &["sf2", "sf3"])
                            .pick_file()
                    {
                        self.sf2_input = f.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Output Dir:");
                    ui.add(egui::TextEdit::singleline(&mut self.sf2_out).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.sf2_out = d.to_string_lossy().to_string();
                    }
                    ui.checkbox(&mut self.sf2_write_sfz, "Generate .sfz");
                });
                ui.horizontal(|ui| {
                    let has_in = !self.sf2_input.trim().is_empty();
                    let has_out = !self.sf2_out.trim().is_empty();
                    if ui
                        .add_enabled(!self.busy && has_in, egui::Button::new("Inspect SF2"))
                        .clicked()
                    {
                        self.busy = true;
                        self.worker.send(WorkerJob::InspectSf2 {
                            path: PathBuf::from(self.sf2_input.trim()),
                        });
                    }
                    if ui
                        .add_enabled(!self.busy && has_in && has_out, egui::Button::new("Extract WAVs"))
                        .clicked()
                    {
                        self.busy = true;
                        self.worker.send(WorkerJob::ExtractSf2 {
                            path: PathBuf::from(self.sf2_input.trim()),
                            out: PathBuf::from(self.sf2_out.trim()),
                            write_sfz: self.sf2_write_sfz,
                        });
                    }
                });
                if let Some(ref info) = self.sf2_info {
                    ui.label(format!(
                        "Bank '{}' — {} presets, {} instruments, {} samples (24-bit ext: {})",
                        info.name,
                        info.presets.len(),
                        info.instruments.len(),
                        info.samples.len(),
                        info.has_24bit_extension
                    ));
                }
                if let Some(ref rep) = self.sf2_report {
                    ui.label(
                        RichText::new(format!(
                            "Extracted {} WAVs into {}",
                            rep.extracted_wavs.len(),
                            rep.output_dir.display()
                        ))
                        .color(STATUS_PASS),
                    );
                }
            });

            ui.add_space(10.0);

            // Card 3: SFZ Auditor & Self-Contained Bundler
            card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("SFZ Instrument Auditor & Self-Contained Pack Bundler")
                        .strong()
                        .color(ACCENT_TEAL),
                );
                ui.horizontal(|ui| {
                    ui.label("SFZ File:  ");
                    ui.add(egui::TextEdit::singleline(&mut self.sfz_input).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(f) = rfd::FileDialog::new()
                            .add_filter("SFZ", &["sfz"])
                            .pick_file()
                    {
                        self.sfz_input = f.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Bundle Dir:");
                    ui.add(egui::TextEdit::singleline(&mut self.sfz_out).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.sfz_out = d.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    let has_in = !self.sfz_input.trim().is_empty();
                    let has_out = !self.sfz_out.trim().is_empty();
                    if ui
                        .add_enabled(!self.busy && has_in, egui::Button::new("Audit SFZ"))
                        .clicked()
                    {
                        self.busy = true;
                        self.worker.send(WorkerJob::InspectSfz {
                            path: PathBuf::from(self.sfz_input.trim()),
                        });
                    }
                    if ui
                        .add_enabled(!self.busy && has_in && has_out, egui::Button::new("Bundle Pack"))
                        .clicked()
                    {
                        let prof = self
                            .sfz_profile_idx
                            .and_then(|i| self.profiles.get(i).cloned());
                        self.busy = true;
                        self.worker.send(WorkerJob::BundleSfz {
                            path: PathBuf::from(self.sfz_input.trim()),
                            out: PathBuf::from(self.sfz_out.trim()),
                            profile: prof,
                        });
                    }
                });
                if let Some(ref insp) = self.sfz_inspection {
                    let col = if insp.missing_count > 0 {
                        STATUS_WARN
                    } else {
                        STATUS_PASS
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} regions ({} resolved, {} missing)",
                            insp.regions.len(),
                            insp.resolved_count,
                            insp.missing_count
                        ))
                        .color(col),
                    );
                }
                if let Some(ref rep) = self.sfz_report {
                    ui.label(
                        RichText::new(format!(
                            "Bundled {} sample(s) -> {}",
                            rep.samples_bundled,
                            rep.output_sfz.display()
                        ))
                        .color(STATUS_PASS),
                    );
                }
            });

            ui.add_space(10.0);

            // Card 4: MIDI & Ableton -> Sheet Music Engraver
            card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("MIDI / Ableton (.mid, .als, .alc) -> Sheet Music (MusicXML, LilyPond, ABC, SVG, PDF)")
                        .strong()
                        .color(ACCENT_TEAL),
                );
                ui.horizontal(|ui| {
                    ui.label("MIDI / .als:");
                    ui.add(egui::TextEdit::singleline(&mut self.sheet_input).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(f) = rfd::FileDialog::new()
                            .add_filter("MIDI / Ableton", &["mid", "midi", "als", "alc"])
                            .pick_file()
                    {
                        self.sheet_input = f.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Output Dir: ");
                    ui.add(egui::TextEdit::singleline(&mut self.sheet_out).desired_width(320.0));
                    if ui.button("Browse").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.sheet_out = d.to_string_lossy().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.sheet_split_by_clip,
                        "Split Ableton sets by clip (instead of per-track)",
                    );
                    let ready = !self.busy
                        && !self.sheet_input.trim().is_empty()
                        && !self.sheet_out.trim().is_empty();
                    if ui
                        .add_enabled(ready, egui::Button::new("Engrave Sheet Music"))
                        .clicked()
                    {
                        self.busy = true;
                        self.status_line = "Engraving sheet music...".into();
                        self.worker.send(WorkerJob::RenderSheetMusic {
                            input: PathBuf::from(self.sheet_input.trim()),
                            out: PathBuf::from(self.sheet_out.trim()),
                            split_by_clip: self.sheet_split_by_clip,
                        });
                    }
                });
                if let Some(ref msg) = self.sheet_summary {
                    ui.label(RichText::new(msg).color(STATUS_PASS));
                }
            });
        });
    }
}

impl eframe::App for ToneloomApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events();
        self.handle_dropped_files(ctx);
        self.render_sidebar(ctx);
        self.render_status_bar(ctx);

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            WorkspaceTab::Library => self.render_library_tab(ui),
            WorkspaceTab::PreflightConvert => self.render_preflight_convert_tab(ui),
            WorkspaceTab::Collate => self.render_collate_tab(ui),
            WorkspaceTab::InstrumentsAbleton => self.render_instruments_ableton_tab(ui),
        });
    }
}
