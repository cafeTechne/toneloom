//! Asynchronous background worker pool so multi-GB scans and DSP jobs never block the UI.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use toneloom_core::catalog::{AssetFilter, AssetRecord, Catalog, CatalogStats, ScanSummary};
use toneloom_core::collate::{
    CollateConfig, CollatePlan, CollationManifest, execute_collation, plan_collation,
};
use toneloom_core::formats::ableton::{
    AbletonExportReport, AbletonInspection, AbletonRackBuildReport, build_ableton_drum_rack,
    decompose_ableton_to_sheets, export_ableton_samples, inspect_ableton_file,
};
use toneloom_core::formats::sf2::{Sf2BankInfo, Sf2ExtractReport, extract_sf2, inspect_sf2};
use toneloom_core::formats::sfz::{SfzBundleReport, SfzInspection, bundle_sfz, inspect_sfz};
use toneloom_core::notation::{QuantizeOptions, SheetFormat, export_score, score_from_midi_file};
use toneloom_core::profiles::{
    BatchAuditSummary, ConversionResult, ConvertOverrides, TargetProfile, audit_path, convert_batch,
};
use toneloom_core::riff::{RiffInspection, inspect_wav};

pub enum WorkerJob {
    LoadCatalog {
        db_path: PathBuf,
    },
    ScanRoots {
        db_path: PathBuf,
        roots: Vec<PathBuf>,
    },
    InspectWavRiff {
        path: PathBuf,
    },
    AuditPath {
        input: PathBuf,
        profile: TargetProfile,
    },
    ConvertBatch {
        input: PathBuf,
        out: PathBuf,
        profile: TargetProfile,
        overrides: ConvertOverrides,
    },
    PlanCollation {
        db_path: PathBuf,
        config: CollateConfig,
    },
    ExecuteCollation {
        plan: CollatePlan,
        config: CollateConfig,
    },
    InspectSf2 {
        path: PathBuf,
    },
    ExtractSf2 {
        path: PathBuf,
        out: PathBuf,
        write_sfz: bool,
    },
    InspectSfz {
        path: PathBuf,
    },
    BundleSfz {
        path: PathBuf,
        out: PathBuf,
        profile: Option<TargetProfile>,
    },
    InspectAbleton {
        path: PathBuf,
        search_roots: Vec<PathBuf>,
    },
    ExportAbleton {
        path: PathBuf,
        out: PathBuf,
        search_roots: Vec<PathBuf>,
        profile: Option<TargetProfile>,
        write_sfz: bool,
    },
    BuildAbletonRack {
        input: PathBuf,
        out: PathBuf,
        name: String,
        start_note: u8,
    },
    RenderSheetMusic {
        input: PathBuf,
        out: PathBuf,
        split_by_clip: bool,
    },
}

pub enum WorkerEvent {
    CatalogLoaded {
        assets: Vec<AssetRecord>,
        stats: CatalogStats,
    },
    ScanCompleted {
        summary: ScanSummary,
        assets: Vec<AssetRecord>,
        stats: CatalogStats,
    },
    WavRiffInspected {
        path: PathBuf,
        inspection: Option<RiffInspection>,
    },
    AuditCompleted(BatchAuditSummary),
    ConvertCompleted {
        results: Vec<std::result::Result<ConversionResult, String>>,
    },
    CollationPlanned(CollatePlan),
    CollationExecuted(CollationManifest),
    Sf2Inspected(Sf2BankInfo),
    Sf2Extracted(Sf2ExtractReport),
    SfzInspected(SfzInspection),
    SfzBundled(SfzBundleReport),
    AbletonInspected(AbletonInspection),
    AbletonExported(AbletonExportReport),
    AbletonRackBuilt(AbletonRackBuildReport),
    SheetRendered {
        summary: String,
    },
    Error(String),
}

pub struct WorkerHandle {
    tx: Sender<WorkerJob>,
    rx: Receiver<WorkerEvent>,
}

impl WorkerHandle {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<WorkerJob>();
        let (evt_tx, evt_rx) = mpsc::channel::<WorkerEvent>();

        thread::spawn(move || {
            while let Ok(job) = job_rx.recv() {
                let evt = run_job(job);
                let _ = evt_tx.send(evt);
                ctx.request_repaint();
            }
        });

        Self {
            tx: job_tx,
            rx: evt_rx,
        }
    }

    pub fn send(&self, job: WorkerJob) {
        let _ = self.tx.send(job);
    }

    pub fn poll(&self) -> Vec<WorkerEvent> {
        let mut out = Vec::new();
        while let Ok(e) = self.rx.try_recv() {
            out.push(e);
        }
        out
    }
}

fn run_job(job: WorkerJob) -> WorkerEvent {
    match job {
        WorkerJob::LoadCatalog { db_path } => match Catalog::open(&db_path) {
            Ok(cat) => match (cat.list_assets(&AssetFilter::default()), cat.stats()) {
                (Ok(assets), Ok(stats)) => WorkerEvent::CatalogLoaded { assets, stats },
                (Err(e), _) | (_, Err(e)) => WorkerEvent::Error(e.to_string()),
            },
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::ScanRoots { db_path, roots } => match Catalog::open(&db_path) {
            Ok(mut cat) => match cat.scan_roots(&roots) {
                Ok(summary) => match (cat.list_assets(&AssetFilter::default()), cat.stats()) {
                    (Ok(assets), Ok(stats)) => WorkerEvent::ScanCompleted {
                        summary,
                        assets,
                        stats,
                    },
                    (Err(e), _) | (_, Err(e)) => WorkerEvent::Error(e.to_string()),
                },
                Err(e) => WorkerEvent::Error(e.to_string()),
            },
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::InspectWavRiff { path } => {
            let inspection = inspect_wav(&path).ok();
            WorkerEvent::WavRiffInspected { path, inspection }
        }
        WorkerJob::AuditPath { input, profile } => {
            let summary = audit_path(&input, &profile);
            WorkerEvent::AuditCompleted(summary)
        }
        WorkerJob::ConvertBatch {
            input,
            out,
            profile,
            overrides,
        } => {
            let results = convert_batch(&input, &out, &profile, &overrides)
                .into_iter()
                .map(|r| r.map_err(|e| e.to_string()))
                .collect();
            WorkerEvent::ConvertCompleted { results }
        }
        WorkerJob::PlanCollation { db_path, config } => match Catalog::open(&db_path) {
            Ok(cat) => match plan_collation(&cat, &config) {
                Ok(plan) => WorkerEvent::CollationPlanned(plan),
                Err(e) => WorkerEvent::Error(e.to_string()),
            },
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::ExecuteCollation { plan, config } => match execute_collation(&plan, &config) {
            Ok(manifest) => WorkerEvent::CollationExecuted(manifest),
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::InspectSf2 { path } => match inspect_sf2(&path) {
            Ok(info) => WorkerEvent::Sf2Inspected(info),
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::ExtractSf2 {
            path,
            out,
            write_sfz,
        } => match extract_sf2(&path, &out, write_sfz) {
            Ok(rep) => WorkerEvent::Sf2Extracted(rep),
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::InspectSfz { path } => match inspect_sfz(&path) {
            Ok(insp) => WorkerEvent::SfzInspected(insp),
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::BundleSfz { path, out, profile } => {
            match bundle_sfz(&path, &out, profile.as_ref()) {
                Ok(rep) => WorkerEvent::SfzBundled(rep),
                Err(e) => WorkerEvent::Error(e.to_string()),
            }
        }
        WorkerJob::InspectAbleton { path, search_roots } => {
            match inspect_ableton_file(&path, &search_roots) {
                Ok(insp) => WorkerEvent::AbletonInspected(insp),
                Err(e) => WorkerEvent::Error(e.to_string()),
            }
        }
        WorkerJob::ExportAbleton {
            path,
            out,
            search_roots,
            profile,
            write_sfz,
        } => match export_ableton_samples(&path, &out, &search_roots, profile.as_ref(), write_sfz) {
            Ok(rep) => WorkerEvent::AbletonExported(rep),
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::BuildAbletonRack {
            input,
            out,
            name,
            start_note,
        } => match build_ableton_drum_rack(&input, &out, &name, start_note) {
            Ok(rep) => WorkerEvent::AbletonRackBuilt(rep),
            Err(e) => WorkerEvent::Error(e.to_string()),
        },
        WorkerJob::RenderSheetMusic {
            input,
            out,
            split_by_clip,
        } => {
            let formats = vec![
                SheetFormat::MusicXml,
                SheetFormat::LilyPond,
                SheetFormat::Abc,
                SheetFormat::Svg,
                SheetFormat::Pdf,
            ];
            let opts = QuantizeOptions::default();
            let is_ableton = input
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("als") || e.eq_ignore_ascii_case("alc"));
            if is_ableton {
                match decompose_ableton_to_sheets(&input, &out, &formats, true, split_by_clip, &opts) {
                    Ok(rep) => WorkerEvent::SheetRendered {
                        summary: format!(
                            "Decomposed Ableton set into {} part sheet(s) + full score in {}",
                            rep.part_sheets.len(),
                            rep.output_dir.display()
                        ),
                    },
                    Err(e) => WorkerEvent::Error(e.to_string()),
                }
            } else {
                match score_from_midi_file(&input, None, &opts)
                    .and_then(|sc| export_score(&sc, &out, None, &formats, false))
                {
                    Ok(rep) => WorkerEvent::SheetRendered {
                        summary: format!(
                            "Engraved '{}' ({} parts, {} measures) -> {}",
                            rep.title,
                            rep.part_count,
                            rep.measure_count,
                            out.display()
                        ),
                    },
                    Err(e) => WorkerEvent::Error(e.to_string()),
                }
            }
        }
    }
}
