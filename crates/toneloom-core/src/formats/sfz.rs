//! Pure-Rust SFZ instrument parser, missing-sample auditor, and self-contained bundler.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::profiles::{ConvertOverrides, TargetProfile, convert_file, sanitize_filename};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SfzRegion {
    pub sample_raw: String,
    pub resolved_path: Option<PathBuf>,
    pub exists: bool,
    pub opcodes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SfzInspection {
    pub path: PathBuf,
    pub default_path: Option<String>,
    pub regions: Vec<SfzRegion>,
    pub resolved_count: usize,
    pub missing_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SfzBundleReport {
    pub source_sfz: PathBuf,
    pub output_sfz: PathBuf,
    pub samples_bundled: usize,
    pub samples_missing: usize,
}

/// Parses an SFZ file (`<control>`, `<global>`, `<group>`, `<region>`), properly
/// handling unquoted sample paths that contain spaces.
pub fn inspect_sfz(path: &Path) -> Result<SfzInspection> {
    let raw = std::fs::read_to_string(path)?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Control,
        Global,
        Group,
        Region,
    }

    let mut section = Section::None;
    let mut default_path: Option<String> = None;
    let mut global_ops: BTreeMap<String, String> = BTreeMap::new();
    let mut group_ops: BTreeMap<String, String> = BTreeMap::new();
    let mut cur_region: Option<BTreeMap<String, String>> = None;
    let mut raw_regions: Vec<BTreeMap<String, String>> = Vec::new();

    let flush_region = |cur: &mut Option<BTreeMap<String, String>>,
                        out: &mut Vec<BTreeMap<String, String>>| {
        if let Some(ops) = cur.take()
            && ops.contains_key("sample")
        {
            out.push(ops);
        }
    };

    for raw_line in raw.lines() {
        let line = match raw_line.find("//") {
            Some(idx) => &raw_line[..idx],
            None => raw_line,
        }
        .trim();
        if line.is_empty() {
            continue;
        }

        // Split tokens while keeping headers (`<region>`) and `sample=...` paths intact.
        let mut rest = line;
        while !rest.is_empty() {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            if rest.starts_with('<')
                && let Some(end) = rest.find('>')
            {
                let tag = rest[1..end].trim().to_ascii_lowercase();
                rest = &rest[end + 1..];
                match tag.as_str() {
                    "control" => {
                        flush_region(&mut cur_region, &mut raw_regions);
                        section = Section::Control;
                    }
                    "global" => {
                        flush_region(&mut cur_region, &mut raw_regions);
                        section = Section::Global;
                    }
                    "group" => {
                        flush_region(&mut cur_region, &mut raw_regions);
                        group_ops.clear();
                        section = Section::Group;
                    }
                    "region" => {
                        flush_region(&mut cur_region, &mut raw_regions);
                        let mut inherited = global_ops.clone();
                        for (k, v) in &group_ops {
                            inherited.insert(k.clone(), v.clone());
                        }
                        cur_region = Some(inherited);
                        section = Section::Region;
                    }
                    _ => {}
                }
                continue;
            }

            if let Some(eq_idx) = rest.find('=') {
                let key = rest[..eq_idx].trim().to_ascii_lowercase();
                let after_eq = &rest[eq_idx + 1..];
                // For `sample` or `default_path`, consume until next `<header>` or next `opcode=` token.
                let (val, next_rest) = if key == "sample" || key == "default_path" {
                    let mut split_at = after_eq.len();
                    let bytes = after_eq.as_bytes();
                    for i in 0..bytes.len() {
                        if bytes[i] == b'<' {
                            split_at = i;
                            break;
                        }
                        if i > 0 && bytes[i - 1].is_ascii_whitespace() {
                            // Check if a new `ident=` starts here
                            let rem = &after_eq[i..];
                            if let Some(next_eq) = rem.find('=') {
                                let cand = &rem[..next_eq];
                                if !cand.is_empty()
                                    && cand
                                        .chars()
                                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                                {
                                    split_at = i;
                                    break;
                                }
                            }
                        }
                    }
                    (after_eq[..split_at].trim(), &after_eq[split_at..])
                } else {
                    match after_eq.find(|c: char| c.is_ascii_whitespace() || c == '<') {
                        Some(sp) => (after_eq[..sp].trim(), &after_eq[sp..]),
                        None => (after_eq.trim(), ""),
                    }
                };

                match section {
                    Section::Control => {
                        if key == "default_path" {
                            default_path = Some(val.to_string());
                        }
                    }
                    Section::Global => {
                        global_ops.insert(key, val.to_string());
                    }
                    Section::Group => {
                        group_ops.insert(key, val.to_string());
                    }
                    Section::Region => {
                        if let Some(ref mut map) = cur_region {
                            map.insert(key, val.to_string());
                        }
                    }
                    Section::None => {}
                }
                rest = next_rest;
            } else {
                break;
            }
        }
    }
    flush_region(&mut cur_region, &mut raw_regions);

    let mut regions = Vec::with_capacity(raw_regions.len());
    let mut resolved_count = 0usize;
    let mut missing_count = 0usize;

    for ops in raw_regions {
        let sample_raw = ops.get("sample").cloned().unwrap_or_default();
        let normalized_sample = sample_raw.replace('\\', "/");
        let combined = if let Some(ref dp) = default_path {
            let dp_norm = dp.replace('\\', "/");
            base_dir.join(dp_norm).join(&normalized_sample)
        } else {
            base_dir.join(&normalized_sample)
        };
        let exists = combined.exists() && combined.is_file();
        if exists {
            resolved_count += 1;
        } else {
            missing_count += 1;
        }
        regions.push(SfzRegion {
            sample_raw,
            resolved_path: if exists { Some(combined) } else { None },
            exists,
            opcodes: ops,
        });
    }

    Ok(SfzInspection {
        path: path.to_path_buf(),
        default_path,
        regions,
        resolved_count,
        missing_count,
    })
}

/// Bundles an SFZ instrument and all its resolved samples into a clean self-contained folder,
/// optionally converting every sample through a `TargetProfile`.
pub fn bundle_sfz(
    sfz_path: &Path,
    out_dir: &Path,
    profile: Option<&TargetProfile>,
) -> Result<SfzBundleReport> {
    let inspection = inspect_sfz(sfz_path)?;
    let samples_dir = out_dir.join("samples");
    std::fs::create_dir_all(&samples_dir)?;

    let mut copied_map: HashMap<PathBuf, String> = HashMap::new();
    let mut samples_bundled = 0usize;
    let mut samples_missing = 0usize;

    let mut out_sfz_text = format!(
        "// Bundled by toneloom from {}\n",
        sfz_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    );

    for (idx, reg) in inspection.regions.iter().enumerate() {
        let Some(ref src) = reg.resolved_path else {
            samples_missing += 1;
            continue;
        };

        let rel_target = if let Some(existing) = copied_map.get(src) {
            existing.clone()
        } else {
            let stem = src
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("sample");
            let clean = sanitize_filename(stem, true, 64);
            let (filename, dst) = if let Some(prof) = profile {
                let name = format!("{idx:03}_{clean}.wav");
                let dst = samples_dir.join(&name);
                convert_file(src, &dst, prof, &ConvertOverrides::default())?;
                (name, dst)
            } else {
                let ext = src
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("wav")
                    .to_ascii_lowercase();
                let name = format!("{idx:03}_{clean}.{ext}");
                let dst = samples_dir.join(&name);
                std::fs::copy(src, &dst)?;
                (name, dst)
            };
            let _ = dst;
            let rel = format!("samples/{filename}");
            copied_map.insert(src.clone(), rel.clone());
            samples_bundled += 1;
            rel
        };

        out_sfz_text.push_str("\n<region>\n");
        out_sfz_text.push_str(&format!("sample={rel_target}\n"));
        for (k, v) in &reg.opcodes {
            if k != "sample" {
                out_sfz_text.push_str(&format!("{k}={v}\n"));
            }
        }
    }

    let sfz_name = sfz_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("instrument");
    let output_sfz = out_dir.join(format!("{}.sfz", sanitize_filename(sfz_name, true, 64)));
    std::fs::write(&output_sfz, out_sfz_text)?;

    Ok(SfzBundleReport {
        source_sfz: sfz_path.to_path_buf(),
        output_sfz,
        samples_bundled,
        samples_missing,
    })
}
