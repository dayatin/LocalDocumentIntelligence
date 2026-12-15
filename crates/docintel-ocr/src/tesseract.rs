//! Optional local Tesseract CLI fallback adapter implementing [`crate::OcrEngine`] (`ADR-005`).
//!
//! Strictly local offline execution: locates a user-installed or bundled `tesseract` binary and
//! verified `tessdata` directory (`DOCINTEL_TESSERACT_PATH`, `TESSDATA_PREFIX`), runs TSV extraction
//! on a RAII-cleaned temp PNG, and converts word coordinates & confidences without network access.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use docintel_image::{persist_image_atomic, ImageBuffer, ImageFormatKind};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, Provenance,
    ResourceLimits,
};

use crate::engine::OcrEngine;
use crate::handwriting::{
    assess_page_handwriting_and_uncertainty, HandwritingConfig, UncertaintyIndicator,
    UncertaintyReason, UncertaintyReport,
};
use crate::languages::{primary_script_for_languages, resolve_tesseract_lang_arg};
use crate::layout::{analyze_page_layout, LayoutConfig};
use crate::math::{extract_formulas_from_lines, MathConfig};
use crate::table::{detect_ruled_table_grids, extract_tables_from_page, TableConfig};
use crate::types::{OcrBlockKind, OcrLine, OcrOptions, OcrWord, PageOcrResult};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Structured probe summary for a locally discovered Tesseract CLI installation (`1.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TesseractProbeInfo {
    /// Resolved executable binary path.
    pub binary_path: PathBuf,
    /// Resolved `tessdata` directory path if present.
    pub tessdata_dir: Option<PathBuf>,
    /// Normalized installed language tags (mapped to DocIntel ISO codes where known).
    pub languages: Vec<String>,
    /// Reported version banner line (first non-empty line of `tesseract --version`).
    pub version: Option<String>,
}

/// Optional offline Tesseract engine configured with a local executable path and `tessdata` dir.
#[derive(Debug, Clone)]
pub struct TesseractOcrEngine {
    binary_path: PathBuf,
    tessdata_dir: Option<PathBuf>,
    limits: ResourceLimits,
}

impl TesseractOcrEngine {
    /// Discovers a local `tesseract` binary via `DOCINTEL_TESSERACT_PATH`, app-bundled dirs,
    /// OS `PATH`, or standard platform install directories, auto-locating `tessdata` when omitted.
    pub fn discover(tessdata_dir: Option<PathBuf>, limits: ResourceLimits) -> DocIntelResult<Self> {
        let binary_path = Self::locate_binary().ok_or_else(|| DocIntelError::ModelUnavailable {
            model_id: "tesseract-cli".to_string(),
        })?;
        let resolved_tessdata = tessdata_dir.or_else(|| Self::locate_tessdata(Some(&binary_path)));
        Self::new(binary_path, resolved_tessdata, limits)
    }

    /// Probes the local `tesseract` installation, verifying `--version` execution and enumerating
    /// offline languages via `--list-langs` without spawning any shell (`1.1.1`).
    pub fn probe_installation(tessdata_dir: Option<PathBuf>) -> Option<TesseractProbeInfo> {
        let binary_path = Self::locate_binary()?;
        let resolved_tessdata = tessdata_dir.or_else(|| Self::locate_tessdata(Some(&binary_path)));

        let ver_out = Command::new(&binary_path).arg("--version").output().ok()?;
        if !ver_out.status.success() {
            return None;
        }
        let ver_str = String::from_utf8_lossy(&ver_out.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&ver_out.stderr).lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string);

        let mut langs_cmd = Command::new(&binary_path);
        if let Some(ref td) = resolved_tessdata {
            langs_cmd.arg("--tessdata-dir").arg(td);
        }
        langs_cmd.arg("--list-langs");

        let mut languages = Vec::new();
        if let Ok(lang_out) = langs_cmd.output() {
            if lang_out.status.success() {
                let raw = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&lang_out.stdout),
                    String::from_utf8_lossy(&lang_out.stderr)
                );
                languages = parse_tesseract_list_langs(&raw);
            }
        }

        Some(TesseractProbeInfo {
            binary_path,
            tessdata_dir: resolved_tessdata,
            languages,
            version: ver_str,
        })
    }

    /// Creates a [`TesseractOcrEngine`] validating that `binary_path` (and optional `tessdata_dir`) exist locally.
    pub fn new(
        binary_path: PathBuf,
        tessdata_dir: Option<PathBuf>,
        limits: ResourceLimits,
    ) -> DocIntelResult<Self> {
        if !binary_path.is_file() {
            return Err(DocIntelError::ModelUnavailable {
                model_id: "tesseract-cli".to_string(),
            });
        }
        if let Some(ref td) = tessdata_dir {
            if !td.is_dir() {
                return Err(DocIntelError::invalid_input(
                    "INVALID_TESSDATA_DIR",
                    "configured tessdata directory does not exist",
                ));
            }
        }
        Ok(Self {
            binary_path,
            tessdata_dir,
            limits,
        })
    }

    /// Locates local `tessdata` via `DOCINTEL_TESSDATA_DIR`, `TESSDATA_PREFIX`, binary-relative, and OS standard dirs.
    pub fn locate_tessdata(binary_path: Option<&PathBuf>) -> Option<PathBuf> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for env_key in ["DOCINTEL_TESSDATA_DIR", "TESSDATA_PREFIX"] {
            if let Ok(val) = std::env::var(env_key) {
                let p = PathBuf::from(val.trim());
                if !val.trim().is_empty() {
                    candidates.push(p.join("tessdata"));
                    candidates.push(p);
                }
            }
        }
        if let Some(bin) = binary_path {
            if let Some(dir) = bin.parent() {
                candidates.push(dir.join("tessdata"));
                candidates.push(dir.join("../share/tessdata"));
                candidates.push(dir.join("../share/tesseract-ocr/5/tessdata"));
                candidates.push(dir.join("../share/tesseract-ocr/4.00/tessdata"));
            }
        }
        for std_dir in [
            "/opt/homebrew/share/tessdata",
            "/usr/local/share/tessdata",
            "/usr/share/tesseract-ocr/5/tessdata",
            "/usr/share/tesseract-ocr/4.00/tessdata",
            "/usr/share/tessdata",
        ] {
            candidates.push(PathBuf::from(std_dir));
        }
        candidates
            .into_iter()
            .find(|dir| dir.is_dir() && dir.join("eng.traineddata").is_file())
            .or_else(|| {
                std::env::var("TESSDATA_PREFIX")
                    .ok()
                    .map(|v| PathBuf::from(v.trim()))
                    .filter(|d| d.is_dir())
            })
    }

    /// Searches `DOCINTEL_TESSERACT_PATH`, app-bundled executable dirs, OS `PATH`, and standard OS install dirs cleanly without spawning shells.
    pub fn locate_binary() -> Option<PathBuf> {
        let exe_name = if cfg!(target_os = "windows") {
            "tesseract.exe"
        } else {
            "tesseract"
        };

        if let Ok(explicit) = std::env::var("DOCINTEL_TESSERACT_PATH") {
            let p = PathBuf::from(explicit.trim());
            if p.is_file() {
                return Some(p);
            }
            let joined = p.join(exe_name);
            if joined.is_file() {
                return Some(joined);
            }
        }

        if let Ok(cur_exe) = std::env::current_exe() {
            if let Some(exe_dir) = cur_exe.parent() {
                for rel in [
                    exe_dir.join(exe_name),
                    exe_dir.join("bin").join(exe_name),
                    exe_dir.join("tesseract").join(exe_name),
                ] {
                    if rel.is_file() {
                        return Some(rel);
                    }
                }
            }
        }

        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let candidate = dir.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            for env_root in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
                if let Ok(base) = std::env::var(env_root) {
                    for candidate in [
                        PathBuf::from(&base).join("Tesseract-OCR").join(exe_name),
                        PathBuf::from(&base)
                            .join("Programs")
                            .join("Tesseract-OCR")
                            .join(exe_name),
                    ] {
                        if candidate.is_file() {
                            return Some(candidate);
                        }
                    }
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            for path in [
                "/opt/homebrew/bin/tesseract",
                "/usr/local/bin/tesseract",
                "/opt/local/bin/tesseract",
            ] {
                let p = PathBuf::from(path);
                if p.is_file() {
                    return Some(p);
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            for path in [
                "/usr/bin/tesseract",
                "/usr/local/bin/tesseract",
                "/snap/bin/tesseract",
            ] {
                let p = PathBuf::from(path);
                if p.is_file() {
                    return Some(p);
                }
            }
        }

        None
    }
}

impl OcrEngine for TesseractOcrEngine {
    fn engine_id(&self) -> &'static str {
        "tesseract_cli_v1"
    }

    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult> {
        let start = Instant::now();
        cancel.check("tesseract_start")?;
        opts.validate()?;
        if img.width < 8 || img.height < 8 {
            return Err(DocIntelError::invalid_input(
                "OCR_IMAGE_TOO_SMALL",
                "OCR input image must be at least 8x8 pixels",
            ));
        }
        self.limits
            .validate_image_dimensions(img.width, img.height)?;

        let seq = TEMP_SEQ.fetch_add(1, Ordering::AcqRel);
        let tmp_png =
            std::env::temp_dir().join(format!("docintel_tess_{}_{}.png", std::process::id(), seq));

        persist_image_atomic(img, &tmp_png, ImageFormatKind::Png, 95)?;
        let _cleanup = TempFileGuard(tmp_png.clone());

        cancel.check("tesseract_before_exec")?;
        let lang_arg = resolve_tesseract_lang_arg(&opts.languages);
        let mut cmd = Command::new(&self.binary_path);
        cmd.arg(&tmp_png)
            .arg("stdout")
            .arg("-l")
            .arg(&lang_arg)
            .arg("--psm")
            .arg("3")
            .arg("tsv");
        if let Some(ref td) = self.tessdata_dir {
            cmd.arg("--tessdata-dir").arg(td);
        }

        let output = cmd.output().map_err(|err| DocIntelError::EngineFailure {
            subsystem: "ocr".to_string(),
            code: "TESSERACT_EXEC_FAILED".to_string(),
            detail: format!("failed executing local tesseract binary: {err}"),
        })?;

        cancel.check("tesseract_after_exec")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(DocIntelError::EngineFailure {
                subsystem: "ocr".to_string(),
                code: "TESSERACT_NONZERO_EXIT".to_string(),
                detail: format!("tesseract failed: {}", stderr.trim()),
            });
        }

        let tsv_text = String::from_utf8_lossy(&output.stdout);
        let mut res = parse_tesseract_tsv(
            &tsv_text,
            img.width,
            img.height,
            self.engine_id(),
            opts,
            start.elapsed().as_secs_f64() * 1000.0,
        )?;
        let mut flat_lines: Vec<OcrLine> =
            res.blocks.iter().flat_map(|b| b.lines.clone()).collect();
        if !flat_lines.is_empty() {
            let hw_report = assess_page_handwriting_and_uncertainty(
                img,
                &mut flat_lines,
                opts,
                &HandwritingConfig::default(),
                cancel,
            )?;
            res.handwritten_word_count = hw_report.handwritten_word_count;
            res.uncertainty_report = hw_report;
        }
        let ruled = detect_ruled_table_grids(img, &TableConfig::default(), cancel)?;
        if !ruled.is_empty() {
            let all_lines: Vec<OcrLine> = res.blocks.iter().flat_map(|b| b.lines.clone()).collect();
            let rtl = primary_script_for_languages(&opts.languages).is_rtl();
            let extracted =
                extract_tables_from_page(&all_lines, &ruled, rtl, &TableConfig::default(), cancel)?;
            res.tables = extracted.tables;
            for blk in &mut res.blocks {
                let cx = (blk.bbox.x0 + blk.bbox.x1) * 0.5;
                let cy = (blk.bbox.y0 + blk.bbox.y1) * 0.5;
                if res.tables.iter().any(|t| {
                    cx >= t.bbox.x0 && cx <= t.bbox.x1 && cy >= t.bbox.y0 && cy <= t.bbox.y1
                }) {
                    blk.kind = OcrBlockKind::TableCell;
                }
            }
        }
        Ok(res)
    }
}

/// Parses Tesseract TSV output cleanly into structured blocks, lines, calibrated word confidences,
/// and normalized coordinates (`0.0..=1.0`), preserving explicit uncertainty indicators.
pub fn parse_tesseract_tsv(
    tsv: &str,
    img_width: u32,
    img_height: u32,
    engine_id: &str,
    opts: &OcrOptions,
    elapsed_ms: f64,
) -> DocIntelResult<PageOcrResult> {
    if img_width == 0 || img_height == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_IMAGE_DIMS",
            "image dimensions must be >= 1 for TSV normalization",
        ));
    }
    let wf = img_width as f32;
    let hf = img_height as f32;

    // Group word records by (block_num, par_num, line_num) while keeping file reading order.
    let mut line_groups: Vec<((u32, u32, u32), Vec<OcrWord>)> = Vec::new();
    let mut uncertain_word_count = 0u32;
    let mut conf_sum = 0.0f64;
    let mut word_count = 0u32;

    for (line_idx, row) in tsv.lines().enumerate() {
        if line_idx == 0 && row.starts_with("level\t") {
            continue;
        }
        let cols: Vec<&str> = row.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let level: u32 = cols[0].trim().parse().unwrap_or(0);
        if level != 5 {
            continue;
        }
        let block_num: u32 = cols[2].trim().parse().unwrap_or(0);
        let par_num: u32 = cols[3].trim().parse().unwrap_or(0);
        let line_num: u32 = cols[4].trim().parse().unwrap_or(0);
        let left: f32 = cols[6].trim().parse().unwrap_or(0.0);
        let top: f32 = cols[7].trim().parse().unwrap_or(0.0);
        let width: f32 = cols[8].trim().parse().unwrap_or(0.0);
        let height: f32 = cols[9].trim().parse().unwrap_or(0.0);
        let raw_conf: f32 = cols[10].trim().parse().unwrap_or(-1.0);
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }

        let x0 = (left / wf).clamp(0.0, 1.0);
        let y0 = (top / hf).clamp(0.0, 1.0);
        let x1 = ((left + width.max(0.0)) / wf).clamp(x0, 1.0);
        let y1 = ((top + height.max(0.0)) / hf).clamp(y0, 1.0);
        let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;

        let conf_val = if raw_conf < 0.0 {
            0.0
        } else {
            (raw_conf / 100.0).clamp(0.0, 1.0)
        };
        let conf = Confidence::new(conf_val)?;
        let uncertain = conf.is_uncertain(opts.uncertainty_threshold);
        if uncertain {
            uncertain_word_count += 1;
        }
        conf_sum += f64::from(conf.value());
        word_count += 1;

        let word = OcrWord {
            text: text.to_string(),
            bbox,
            confidence: conf,
            uncertain,
            handwriting_suspected: opts.flag_handwriting && uncertain,
            provenance: Provenance::RecoveredOcr,
        };

        let key = (block_num, par_num, line_num);
        if let Some((_, existing)) = line_groups.iter_mut().find(|(k, _)| *k == key) {
            existing.push(word);
        } else {
            line_groups.push((key, vec![word]));
        }
    }

    let mut ocr_lines: Vec<OcrLine> = Vec::new();
    let mut reading_order = 0u32;

    for (_, words) in line_groups {
        if words.is_empty() {
            continue;
        }
        let line_text = words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");

        let line_bbox = union_bboxes(words.iter().map(|w| w.bbox))?;
        let line_conf_avg = words
            .iter()
            .map(|w| f64::from(w.confidence.value()))
            .sum::<f64>()
            / (words.len() as f64);
        let line_conf = Confidence::new(line_conf_avg.clamp(0.0, 1.0) as f32)?;
        let line_uncertain = words.iter().any(|w| w.uncertain);

        ocr_lines.push(OcrLine {
            text: line_text,
            words,
            bbox: line_bbox,
            confidence: line_conf,
            reading_order,
            uncertain: line_uncertain,
        });
        reading_order += 1;
    }

    let rtl = primary_script_for_languages(&opts.languages).is_rtl();
    let table_res = extract_tables_from_page(
        &ocr_lines,
        &[],
        rtl,
        &TableConfig::default(),
        &CancelToken::new(),
    )?;
    let math_res =
        extract_formulas_from_lines(&ocr_lines, &MathConfig::default(), &CancelToken::new())?;

    let mut hw_report = UncertaintyReport::default();
    let mut hw_words = 0u32;
    for l in &ocr_lines {
        for w in &l.words {
            hw_report.total_words += 1;
            if w.uncertain {
                hw_report.uncertain_word_count += 1;
                if w.handwriting_suspected {
                    hw_words += 1;
                    hw_report.handwritten_word_count += 1;
                    hw_report.handwriting_suspected = true;
                }
                hw_report.indicators.push(UncertaintyIndicator {
                    bbox: w.bbox,
                    confidence: w.confidence,
                    handwriting_score: if w.handwriting_suspected { 0.60 } else { 0.0 },
                    handwriting_suspected: w.handwriting_suspected,
                    abstained: false,
                    reason: if w.handwriting_suspected {
                        UncertaintyReason::LowConfidenceHandwriting
                    } else {
                        UncertaintyReason::LowContrastOrNoise
                    },
                });
            }
        }
    }

    let layout_cfg = LayoutConfig {
        rtl_column_order: rtl,
        ..LayoutConfig::default()
    };
    let mut layout = analyze_page_layout(ocr_lines, &layout_cfg)?;
    if !table_res.tables.is_empty() || !math_res.formulas.is_empty() {
        for blk in &mut layout.blocks {
            let cx = (blk.bbox.x0 + blk.bbox.x1) * 0.5;
            let cy = (blk.bbox.y0 + blk.bbox.y1) * 0.5;
            if table_res
                .tables
                .iter()
                .any(|t| cx >= t.bbox.x0 && cx <= t.bbox.x1 && cy >= t.bbox.y0 && cy <= t.bbox.y1)
            {
                blk.kind = OcrBlockKind::TableCell;
            } else if math_res
                .formulas
                .iter()
                .any(|f| cx >= f.bbox.x0 && cx <= f.bbox.x1 && cy >= f.bbox.y0 && cy <= f.bbox.y1)
            {
                blk.kind = OcrBlockKind::Formula;
            }
        }
    }

    let mean_conf = if word_count == 0 {
        Confidence::new(1.0)?
    } else {
        Confidence::new((conf_sum / f64::from(word_count)).clamp(0.0, 1.0) as f32)?
    };

    Ok(PageOcrResult {
        page_index: PageIndex(0),
        engine_id: engine_id.to_string(),
        languages_applied: opts.languages.clone(),
        full_text: layout.full_text,
        blocks: layout.blocks,
        tables: table_res.tables,
        formulas: math_res.formulas,
        mean_confidence: mean_conf,
        uncertain_word_count,
        handwritten_word_count: hw_words,
        uncertainty_report: hw_report,
        elapsed_ms,
        provenance: Provenance::RecoveredOcr,
    })
}

fn union_bboxes(mut iter: impl Iterator<Item = NormalizedBBox>) -> DocIntelResult<NormalizedBBox> {
    let Some(first) = iter.next() else {
        return NormalizedBBox::new(0.0, 0.0, 0.0, 0.0);
    };
    let mut x0 = first.x0;
    let mut y0 = first.y0;
    let mut x1 = first.x1;
    let mut y1 = first.y1;
    for b in iter {
        x0 = x0.min(b.x0);
        y0 = y0.min(b.y0);
        x1 = x1.max(b.x1);
        y1 = y1.max(b.y1);
    }
    NormalizedBBox::new(x0, y0, x1, y1)
}

/// Maps raw `tesseract --list-langs` output lines to normalized ISO/Tesseract tags (`1.1.1`).
pub fn parse_tesseract_list_langs(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("List of available languages")
            || trimmed.contains('(')
            || trimmed.contains(':')
            || trimmed.contains('\\')
            || trimmed.contains('/')
            || trimmed.eq_ignore_ascii_case("osd")
        {
            continue;
        }
        let code = trimmed.to_ascii_lowercase();
        let mapped = crate::languages::builtin_language_packs()
            .iter()
            .find(|p| p.tesseract_code == code)
            .map(|p| p.iso_code.to_string())
            .unwrap_or(code);
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_tesseract_list_langs;

    #[test]
    fn parse_tesseract_list_langs_maps_codes_and_skips_osd() {
        let sample = "List of available languages in \"C:/Tesseract/tessdata/\" (4):\neng\nfra\nscript/Latin\nosd\nhin\neng\n";
        let langs = parse_tesseract_list_langs(sample);
        assert_eq!(
            langs,
            vec!["en".to_string(), "fr".to_string(), "hi".to_string()]
        );
    }
}
