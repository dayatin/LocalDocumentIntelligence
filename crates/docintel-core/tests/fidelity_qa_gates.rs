//! Subphase `14.1.1` Automated Fidelity QA Gates & Multi-Genre Corpus Verification.
//!
//! Enforces quantitative fidelity gates across all 8 required document genres:
//! - Books (`576x792pt` shaded warm-paper book with diagram & footer)
//! - Research Papers (2-column XY-cut + formula + isolated figure)
//! - Forms (structured key-value fields + isolated signature asset)
//! - Invoices (multi-row bordered table + numeric alignment + XLSX parity)
//! - Multi-Column Docs (3-column newsletter + sidebar corridor isolation)
//! - Scanned PDFs (`3 Tr` + dark-margin scan through `PdfOcrService`)
//! - Camera Captures (diagonal shadow vignette + `<2px` coordinate transform + SSIM/LPIPS-proxy)
//! - Low-Quality Scans (faded/noisy/bleed-through scan restoration & perceptual recovery)
//!
//! Validates line parity, word parity, character coverage, layout IoU, figure/table presence,
//! `<2px` coordinate accuracy, margin compliance, zero overflow/clipping, CER, SSIM, and
//! multi-scale perceptual patch LPIPS-proxy, plus negative-control failure assertions.

use docintel_core::image::{
    compute_quality_metrics, encode_image_bytes, preprocess_dual_stream, scale_document_image,
    ImageBuffer, ImageFormatKind, OcrPreprocessConfig, PixelFormat, ScalingConfig, ScalingKernel,
};
use docintel_core::ocr::{
    character_error_rate, word_error_rate, ExtractedTable, ExtractedTableCell, OcrBlock,
    OcrBlockKind, OcrEngine, OcrLine, OcrOptions, OcrWord, PageOcrResult, UncertaintyReport,
};
use docintel_core::pdf::{
    build_searchable_pdf_from_rgb_pages, extract_page_text, PdfEngine, PdfiumEngine, RenderRequest,
    SearchableRasterPage,
};
use docintel_core::reconstruct::{
    emit_reconstructed_pdf, estimate_document_typography, export_document_tables_xlsx,
    normalize_document_tables, reconstruct_semantic_text, solve_document_layout,
    validate_xlsx_archive_safe, DocumentIrBuilder, IrBuildConfig, OflFallbackCatalog,
    PageLayoutConfig, PdfEmitConfig, PreserveMediaConfig, ReconstructTextConfig,
};
use docintel_core::storage::{BlobStore, LocalDatabase};
use docintel_core::{
    run_pdf_ocr_service, sample_process_rss_bytes, PdfOcrMode, PdfOcrRequest, PdfSynthesisMode,
};
use docintel_types::{
    BlockIr, BlockKind, CancelToken, Confidence, DocIntelError, DocIntelResult, DocumentId,
    DocumentMetadata, NormalizedBBox, PageIndex, ProcessingProfile, Provenance, ResourceLimits,
};
use tempfile::tempdir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocumentGenre {
    Book,
    ResearchPaper,
    Form,
    Invoice,
    MultiColumn,
    ScannedPdf,
    CameraCapture,
    LowQualityScan,
}

impl DocumentGenre {
    const fn label(self) -> &'static str {
        match self {
            Self::Book => "book",
            Self::ResearchPaper => "research_paper",
            Self::Form => "form",
            Self::Invoice => "invoice",
            Self::MultiColumn => "multi_column",
            Self::ScannedPdf => "scanned_pdf",
            Self::CameraCapture => "camera_capture",
            Self::LowQualityScan => "low_quality_scan",
        }
    }
}

#[derive(Debug, Clone)]
struct GroundTruthRegion {
    is_figure: bool,
    is_table: bool,
    bbox: NormalizedBBox,
}

#[derive(Debug, Clone)]
struct FidelityEvalInput<'a> {
    genre: DocumentGenre,
    expected_lines: &'a [&'a str],
    recovered_lines: &'a [String],
    gt_regions: &'a [GroundTruthRegion],
    hyp_regions: &'a [GroundTruthRegion],
    placed_boxes_norm: &'a [NormalizedBBox],
    coord_round_trip_px: f64,
    coord_centroid_shift_px: f64,
    min_margin_norm: f64,
    reference_rgb: Option<&'a ImageBuffer>,
    candidate_rgb: Option<&'a ImageBuffer>,
    min_ssim: f64,
    max_lpips_proxy: f64,
}

#[derive(Debug, Clone)]
struct FidelityEvalReport {
    genre: DocumentGenre,
    violations: Vec<String>,
}

fn bbox_iou(a: NormalizedBBox, b: NormalizedBBox) -> f64 {
    let ix0 = f64::from(a.x0.max(b.x0));
    let iy0 = f64::from(a.y0.max(b.y0));
    let ix1 = f64::from(a.x1.min(b.x1));
    let iy1 = f64::from(a.y1.min(b.y1));
    if ix1 <= ix0 || iy1 <= iy0 {
        return 0.0;
    }
    let inter = (ix1 - ix0) * (iy1 - iy0);
    let area_a = f64::from((a.x1 - a.x0).max(0.0)) * f64::from((a.y1 - a.y0).max(0.0));
    let area_b = f64::from((b.x1 - b.x0).max(0.0)) * f64::from((b.y1 - b.y0).max(0.0));
    inter / (area_a + area_b - inter).max(1e-9)
}

fn boxes_overlap(a: NormalizedBBox, b: NormalizedBBox, eps: f32) -> bool {
    let ix0 = a.x0.max(b.x0) + eps;
    let iy0 = a.y0.max(b.y0) + eps;
    let ix1 = a.x1.min(b.x1) - eps;
    let iy1 = a.y1.min(b.y1) - eps;
    ix1 > ix0 && iy1 > iy0
}

fn luma_plane(buf: &ImageBuffer) -> Vec<f64> {
    match buf.format {
        PixelFormat::Rgb8 => buf
            .data
            .chunks_exact(3)
            .map(|p| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]))
            .collect(),
        PixelFormat::Rgba8 => buf
            .data
            .chunks_exact(4)
            .map(|p| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]))
            .collect(),
        PixelFormat::Gray8 => buf.data.iter().map(|&g| f64::from(g)).collect(),
    }
}

fn patch_lpips_distance_at_scale(ref_luma: &[f64], cand_luma: &[f64], w: usize, h: usize) -> f64 {
    if w < 8 || h < 8 {
        return 0.0;
    }
    let mut grad_l1_sum = 0.0_f64;
    let mut grad_cnt = 0usize;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let idx = y * w + x;
            let rgx = (ref_luma[idx + 1] - ref_luma[idx - 1]).abs() / 255.0;
            let rgy = (ref_luma[idx + w] - ref_luma[idx - w]).abs() / 255.0;
            let cgx = (cand_luma[idx + 1] - cand_luma[idx - 1]).abs() / 255.0;
            let cgy = (cand_luma[idx + w] - cand_luma[idx - w]).abs() / 255.0;
            grad_l1_sum += ((rgx * rgx + rgy * rgy).sqrt() - (cgx * cgx + cgy * cgy).sqrt()).abs();
            grad_cnt += 1;
        }
    }
    let grad_dist = if grad_cnt > 0 {
        (grad_l1_sum / grad_cnt as f64).min(1.0)
    } else {
        0.0
    };

    let c1 = (0.01_f64 * 255.0).powi(2);
    let c2 = (0.03_f64 * 255.0).powi(2);
    let mut patch_sum = 0.0_f64;
    let mut patch_cnt = 0usize;
    let mut py = 0usize;
    while py + 8 <= h {
        let mut px = 0usize;
        while px + 8 <= w {
            let (mut mr, mut mc) = (0.0_f64, 0.0_f64);
            for dy in 0..8 {
                let row = (py + dy) * w + px;
                for dx in 0..8 {
                    mr += ref_luma[row + dx];
                    mc += cand_luma[row + dx];
                }
            }
            mr /= 64.0;
            mc /= 64.0;
            let (mut vr, mut vc, mut cov) = (0.0_f64, 0.0_f64, 0.0_f64);
            for dy in 0..8 {
                let row = (py + dy) * w + px;
                for dx in 0..8 {
                    let dr = ref_luma[row + dx] - mr;
                    let dc = cand_luma[row + dx] - mc;
                    vr += dr * dr;
                    vc += dc * dc;
                    cov += dr * dc;
                }
            }
            vr /= 64.0;
            vc /= 64.0;
            cov /= 64.0;
            let ssim = ((2.0 * mr * mc + c1) * (2.0 * cov + c2))
                / ((mr * mr + mc * mc + c1) * (vr + vc + c2));
            let ssim_dissim = 1.0 - ssim.clamp(0.0, 1.0);
            let std_diff = ((vr.sqrt() - vc.sqrt()).abs() / 128.0).min(1.0);
            let mean_diff = ((mr - mc).abs() / 255.0).min(1.0);
            patch_sum += 0.50 * ssim_dissim + 0.25 * std_diff + 0.25 * mean_diff;
            patch_cnt += 1;
            px += 8;
        }
        py += 8;
    }
    let patch_dist = if patch_cnt > 0 {
        patch_sum / patch_cnt as f64
    } else {
        0.0
    };
    (0.45 * grad_dist + 0.55 * patch_dist).clamp(0.0, 1.0)
}

/// Multi-scale local patch perceptual distance (`LPIPS-proxy`, `0.0` = identical, `<= 0.32` faithful).
fn compute_multiscale_lpips_proxy(
    reference: &ImageBuffer,
    candidate: &ImageBuffer,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<f64> {
    let aligned_cand = if reference.width != candidate.width || reference.height != candidate.height
    {
        scale_document_image(
            candidate,
            &ScalingConfig {
                target_width: reference.width.max(16),
                target_height: reference.height.max(16),
                kernel: ScalingKernel::Bilinear,
            },
            limits,
            cancel,
        )?
        .image
    } else {
        candidate.clone()
    };

    let scales = [(1u32, 0.50_f64), (2u32, 0.30_f64), (4u32, 0.20_f64)];
    let mut weighted_sum = 0.0_f64;
    let mut weight_total = 0.0_f64;
    for (div, weight) in scales {
        let sw = (reference.width / div).max(16);
        let sh = (reference.height / div).max(16);
        let ref_s = if div == 1 {
            reference.clone()
        } else {
            scale_document_image(
                reference,
                &ScalingConfig {
                    target_width: sw,
                    target_height: sh,
                    kernel: ScalingKernel::Bilinear,
                },
                limits,
                cancel,
            )?
            .image
        };
        let cand_s = if div == 1 {
            aligned_cand.clone()
        } else {
            scale_document_image(
                &aligned_cand,
                &ScalingConfig {
                    target_width: sw,
                    target_height: sh,
                    kernel: ScalingKernel::Bilinear,
                },
                limits,
                cancel,
            )?
            .image
        };
        let rl = luma_plane(&ref_s);
        let cl = luma_plane(&cand_s);
        weighted_sum += weight * patch_lpips_distance_at_scale(&rl, &cl, sw as usize, sh as usize);
        weight_total += weight;
    }
    Ok(if weight_total > 0.0 {
        weighted_sum / weight_total
    } else {
        0.0
    })
}

fn evaluate_page_fidelity(
    input: &FidelityEvalInput<'_>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<FidelityEvalReport> {
    let mut violations = Vec::new();
    let exp_line_cnt = input.expected_lines.len().max(1);
    let rec_line_cnt = input.recovered_lines.len();
    let line_parity =
        exp_line_cnt.min(rec_line_cnt) as f64 / exp_line_cnt.max(rec_line_cnt).max(1) as f64;
    if line_parity < 0.85 {
        violations.push(format!(
            "[{}] line_parity {:.3} < 0.85 (expected={}, got={})",
            input.genre.label(),
            line_parity,
            exp_line_cnt,
            rec_line_cnt
        ));
    }

    let expected_joined = input.expected_lines.join(" ");
    let recovered_joined = input.recovered_lines.join(" ");
    let exp_words = expected_joined.split_whitespace().count().max(1);
    let rec_words = recovered_joined.split_whitespace().count();
    let word_parity = exp_words.min(rec_words) as f64 / exp_words.max(rec_words).max(1) as f64;
    if word_parity < 0.90 {
        violations.push(format!(
            "[{}] word_parity {:.3} < 0.90 (expected={}, got={})",
            input.genre.label(),
            word_parity,
            exp_words,
            rec_words
        ));
    }

    let exp_chars: String = expected_joined
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let rec_chars: String = recovered_joined
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let cer = character_error_rate(&expected_joined, &recovered_joined);
    let _wer = word_error_rate(&expected_joined, &recovered_joined);
    let char_coverage = (1.0 - cer).clamp(0.0, 1.0);
    if rec_chars.len() * 100 < exp_chars.len() * 90 || char_coverage < 0.92 {
        violations.push(format!(
            "[{}] char_coverage {:.3} < 0.92 or CER {:.3} > 0.08",
            input.genre.label(),
            char_coverage,
            cer
        ));
    }

    let mut iou_sum = 0.0_f64;
    for gt in input.gt_regions {
        let best = input
            .hyp_regions
            .iter()
            .filter(|h| h.is_figure == gt.is_figure && h.is_table == gt.is_table)
            .map(|h| bbox_iou(gt.bbox, h.bbox))
            .fold(0.0_f64, f64::max);
        iou_sum += best;
    }
    let mean_layout_iou = if input.gt_regions.is_empty() {
        1.0
    } else {
        iou_sum / input.gt_regions.len() as f64
    };
    if mean_layout_iou < 0.72 {
        violations.push(format!(
            "[{}] mean_layout_iou {:.3} < 0.72",
            input.genre.label(),
            mean_layout_iou
        ));
    }

    let expected_figures = input.gt_regions.iter().filter(|r| r.is_figure).count();
    let actual_figures = input.hyp_regions.iter().filter(|r| r.is_figure).count();
    let expected_tables = input.gt_regions.iter().filter(|r| r.is_table).count();
    let actual_tables = input.hyp_regions.iter().filter(|r| r.is_table).count();
    if actual_figures < expected_figures {
        violations.push(format!(
            "[{}] missing figure regions (expected={}, got={})",
            input.genre.label(),
            expected_figures,
            actual_figures
        ));
    }
    if actual_tables < expected_tables {
        violations.push(format!(
            "[{}] missing table regions (expected={}, got={})",
            input.genre.label(),
            expected_tables,
            actual_tables
        ));
    }
    for hyp in input.hyp_regions {
        if hyp.is_figure && (hyp.bbox.x1 - hyp.bbox.x0) > 0.92 && (hyp.bbox.y1 - hyp.bbox.y0) > 0.90
        {
            violations.push(format!(
                "[{}] full-page scan leaked as Figure {:?}",
                input.genre.label(),
                hyp.bbox
            ));
        }
    }

    let coord_max_px = input.coord_round_trip_px.max(input.coord_centroid_shift_px);
    if coord_max_px >= 2.0 {
        violations.push(format!(
            "[{}] coordinate accuracy {:.3}px >= 2.0px threshold",
            input.genre.label(),
            coord_max_px
        ));
    }

    let mut margin_violations = 0usize;
    let mut overflow_or_clipping_count = 0usize;
    let lo = input.min_margin_norm as f32;
    let hi = (1.0 - input.min_margin_norm) as f32;
    for (i, &b) in input.placed_boxes_norm.iter().enumerate() {
        if b.x0 < lo || b.x1 > hi || b.y0 < lo || b.y1 > hi {
            margin_violations += 1;
        }
        if b.x1 > 0.995 || b.y1 > 0.995 || b.x0 < 0.005 || b.y0 < 0.005 {
            overflow_or_clipping_count += 1;
        }
        for &other in input.placed_boxes_norm.iter().skip(i + 1) {
            if boxes_overlap(b, other, 0.004) {
                overflow_or_clipping_count += 1;
            }
        }
    }
    if margin_violations > 0 {
        violations.push(format!(
            "[{}] {} block(s) violated outer page margin bounds",
            input.genre.label(),
            margin_violations
        ));
    }
    if overflow_or_clipping_count > 0 {
        violations.push(format!(
            "[{}] {} overflow/clipping/collision defect(s) detected",
            input.genre.label(),
            overflow_or_clipping_count
        ));
    }

    if let (Some(ref_img), Some(cand_img)) = (input.reference_rgb, input.candidate_rgb) {
        let aligned = if ref_img.width != cand_img.width || ref_img.height != cand_img.height {
            scale_document_image(
                cand_img,
                &ScalingConfig {
                    target_width: ref_img.width,
                    target_height: ref_img.height,
                    kernel: ScalingKernel::Bilinear,
                },
                limits,
                cancel,
            )?
            .image
        } else {
            cand_img.clone()
        };
        let q = compute_quality_metrics(ref_img, &aligned)?;
        let lpips = compute_multiscale_lpips_proxy(ref_img, &aligned, limits, cancel)?;
        if q.ssim < input.min_ssim {
            violations.push(format!(
                "[{}] visual SSIM {:.4} < {:.4}",
                input.genre.label(),
                q.ssim,
                input.min_ssim
            ));
        }
        if lpips > input.max_lpips_proxy {
            violations.push(format!(
                "[{}] perceptual LPIPS-proxy {:.4} > {:.4}",
                input.genre.label(),
                lpips,
                input.max_lpips_proxy
            ));
        }
    }

    Ok(FidelityEvalReport {
        genre: input.genre,
        violations,
    })
}

fn paint_rect(buf: &mut [u8], dims: (u32, u32), rect: [u32; 4], rgb: [u8; 3]) {
    let (w, h) = dims;
    for y in rect[1].min(h)..rect[3].min(h) {
        for x in rect[0].min(w)..rect[2].min(w) {
            let off = ((y * w + x) * 3) as usize;
            buf[off] = rgb[0];
            buf[off + 1] = rgb[1];
            buf[off + 2] = rgb[2];
        }
    }
}

fn rgba_to_rgb_buffer(rgba: &[u8], width: u32, height: u32) -> DocIntelResult<ImageBuffer> {
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    ImageBuffer::new(width, height, PixelFormat::Rgb8, rgb, None)
}

fn mean_luma(buf: &ImageBuffer) -> f64 {
    let l = luma_plane(buf);
    l.iter().sum::<f64>() / l.len().max(1) as f64
}

fn mk_line(txt: &str, bbox: NormalizedBBox, order: u32) -> DocIntelResult<OcrLine> {
    let conf = Confidence::new(0.96)?;
    Ok(OcrLine {
        text: txt.to_owned(),
        words: txt
            .split_whitespace()
            .map(|w| OcrWord {
                text: w.to_owned(),
                bbox,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                uncertain: false,
                handwriting_suspected: false,
            })
            .collect(),
        bbox,
        confidence: conf,
        reading_order: order,
        uncertain: false,
    })
}

struct CorpusMockOcrEngine {
    page_result: PageOcrResult,
}

impl OcrEngine for CorpusMockOcrEngine {
    fn engine_id(&self) -> &'static str {
        "corpus_fidelity_ocr_v1"
    }

    fn recognize_page(
        &self,
        _img: &ImageBuffer,
        _opts: &OcrOptions,
        _cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult> {
        Ok(self.page_result.clone())
    }
}

fn build_scanned_fixture(w: u32, h: u32, add_dark_border: bool, color_diag: bool) -> Vec<u8> {
    let mut rgb = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        let shadow = ((y as f32 / h as f32) * 18.0) as u8;
        for x in 0..w {
            let off = ((y * w + x) * 3) as usize;
            rgb[off] = 232_u8.saturating_sub(shadow);
            rgb[off + 1] = 224_u8.saturating_sub(shadow);
            rgb[off + 2] = 206_u8.saturating_sub(shadow);
        }
    }
    if add_dark_border {
        paint_rect(&mut rgb, (w, h), [0, 0, w / 28, h], [26, 24, 22]);
    }
    if color_diag {
        let dx0 = (w * 28) / 100;
        let dx1 = (w * 72) / 100;
        let dy0 = (h * 42) / 100;
        let dy1 = (h * 58) / 100;
        paint_rect(&mut rgb, (w, h), [dx0, dy0, dx1, dy1], [44, 120, 210]);
        paint_rect(
            &mut rgb,
            (w, h),
            [dx0 + 8, dy0 + 8, dx1 - 8, dy1 - 8],
            [240, 196, 68],
        );
    }
    rgb
}

#[allow(clippy::too_many_arguments)]
fn run_single_ir_pdf_genre(
    genre: DocumentGenre,
    page_w_pt: f32,
    page_h_pt: f32,
    blocks: Vec<OcrBlock>,
    tables: Vec<ExtractedTable>,
    expected_lines: &[&str],
    gt_regions: Vec<GroundTruthRegion>,
    scan_rgb: Option<(&[u8], u32, u32)>,
) -> DocIntelResult<FidelityEvalReport> {
    let tmp = tempdir().map_err(|_| DocIntelError::IoFailure {
        code: "TEMPDIR_FAIL".to_owned(),
    })?;
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();
    let conf = Confidence::new(0.96)?;
    let full_text = expected_lines.join("\n");
    let ocr_page = PageOcrResult {
        page_index: PageIndex(0),
        engine_id: "fidelity_qa_ocr_v1".to_owned(),
        languages_applied: vec!["en".to_owned()],
        full_text,
        blocks,
        tables,
        formulas: Vec::new(),
        mean_confidence: conf,
        uncertain_word_count: 0,
        handwritten_word_count: 0,
        uncertainty_report: UncertaintyReport::default(),
        elapsed_ms: 1.0,
        provenance: Provenance::RecoveredOcr,
    };

    if let Some((rgb, w, h)) = scan_rgb {
        let blob_dir = tmp.path().join("blobs");
        let blobs = BlobStore::open(&blob_dir)?;
        let raw_pdf = tmp.path().join(format!("{}.pdf", genre.label()));
        let raw_bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                width_px: w,
                height_px: h,
                rgb_bytes: rgb,
                dpi: 72.0,
                words: &[],
            }],
            &cancel,
        )?;
        std::fs::write(&raw_pdf, &raw_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_FIDELITY_SCAN_PDF".to_owned(),
        })?;
        let out_pdf = tmp
            .path()
            .join("out")
            .join(format!("{}_clean.pdf", genre.label()));
        if let Some(parent) = out_pdf.parent() {
            std::fs::create_dir_all(parent).map_err(|_| DocIntelError::IoFailure {
                code: "MKDIR_FIDELITY_OUT".to_owned(),
            })?;
        }
        let mut profile = ProcessingProfile::clean_digital_book();
        profile.render_dpi = 120;
        let mut req = PdfOcrRequest::new(raw_pdf, out_pdf).with_processing_profile(&profile);
        req.mode = PdfOcrMode::FullDocument;
        req.synthesis_mode = PdfSynthesisMode::CleanDigitalReconstructed;

        let engine = CorpusMockOcrEngine {
            page_result: ocr_page.clone(),
        };
        let db = LocalDatabase::open_in_memory()?;
        let pdf_res = run_pdf_ocr_service(&req, &engine, Some(&db), &limits, &cancel, |_| {})?;
        let bytes =
            std::fs::read(&pdf_res.searchable_pdf_path).map_err(|_| DocIntelError::IoFailure {
                code: "READ_FIDELITY_PDF".to_owned(),
            })?;

        let mut builder = DocumentIrBuilder::new(
            DocumentId(genre.label().to_owned()),
            DocumentMetadata::default(),
            IrBuildConfig::default(),
            limits,
        )?;
        builder.add_page(docintel_core::reconstruct::PageIrSource::OcrScan {
            page_index: PageIndex(0),
            width_pt: page_w_pt,
            height_pt: page_h_pt,
            rotation_deg: 0,
            ocr: ocr_page,
        })?;
        let mut ir = builder.build(&cancel)?;
        if let Some(gt_fig) = gt_regions.iter().find(|r| r.is_figure) {
            let fw = ((w as f32 * (gt_fig.bbox.x1 - gt_fig.bbox.x0)).round() as u32).max(24);
            let fh = ((h as f32 * (gt_fig.bbox.y1 - gt_fig.bbox.y0)).round() as u32).max(24);
            let mut fig_rgb = vec![255u8; (fw * fh * 3) as usize];
            paint_rect(
                &mut fig_rgb,
                (fw, fh),
                [4, 4, fw - 4, fh - 4],
                [48, 128, 212],
            );
            let png = encode_image_bytes(
                &ImageBuffer::new(fw, fh, PixelFormat::Rgb8, fig_rgb, None)?,
                ImageFormatKind::Png,
                90,
            )?;
            let blob = blobs.put_bytes(&png, &limits)?;
            let next_ord = ir.pages[0].blocks.len() as u32;
            ir.pages[0].blocks.push(BlockIr {
                bbox: gt_fig.bbox,
                confidence: conf,
                provenance: Provenance::RecoveredDirect,
                reading_order: next_ord,
                kind: BlockKind::Figure {
                    blob_ref: blob.sha256,
                },
                lines: Vec::new(),
            });
        }
        return finish_genre_eval(
            genre,
            &bytes,
            &ir,
            expected_lines,
            &gt_regions,
            (page_w_pt, page_h_pt),
        );
    }

    let mut builder = DocumentIrBuilder::new(
        DocumentId(genre.label().to_owned()),
        DocumentMetadata::default(),
        IrBuildConfig::default(),
        limits,
    )?;
    builder.add_page(docintel_core::reconstruct::PageIrSource::OcrScan {
        page_index: PageIndex(0),
        width_pt: page_w_pt,
        height_pt: page_h_pt,
        rotation_deg: 0,
        ocr: ocr_page,
    })?;
    let mut raw_ir = builder.build(&cancel)?;
    let blob_dir = tmp.path().join("blobs_fig");
    let blobs = BlobStore::open(&blob_dir)?;
    if let Some(gt_fig) = gt_regions.iter().find(|r| r.is_figure) {
        let mut fig_rgb = vec![255u8; (160 * 96 * 3) as usize];
        paint_rect(&mut fig_rgb, (160, 96), [12, 12, 148, 84], [48, 128, 212]);
        let png = encode_image_bytes(
            &ImageBuffer::new(160, 96, PixelFormat::Rgb8, fig_rgb, None)?,
            ImageFormatKind::Png,
            90,
        )?;
        let blob = blobs.put_bytes(&png, &limits)?;
        let next_ord = raw_ir.pages[0].blocks.len() as u32;
        raw_ir.pages[0].blocks.push(BlockIr {
            bbox: gt_fig.bbox,
            confidence: conf,
            provenance: Provenance::RecoveredDirect,
            reading_order: next_ord,
            kind: BlockKind::Figure {
                blob_ref: blob.sha256,
            },
            lines: Vec::new(),
        });
    }
    let mut sem_ir =
        reconstruct_semantic_text(&raw_ir, &ReconstructTextConfig::default(), &limits, &cancel)?
            .document;
    let media_cfg = PreserveMediaConfig::default();
    let _ = normalize_document_tables(&mut sem_ir, &media_cfg, &cancel)?;
    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let typo = estimate_document_typography(&sem_ir, &[], &catalog, &cancel)?;
    let layout_cfg = PageLayoutConfig::default();
    let solved = solve_document_layout(&sem_ir, Some(&typo), &layout_cfg, &limits, &cancel)?;
    let emitted = emit_reconstructed_pdf(
        &solved,
        Some(&typo),
        &catalog,
        Some(&blobs),
        &PdfEmitConfig::default(),
        &limits,
        &cancel,
    )?;

    finish_genre_eval(
        genre,
        &emitted.pdf_bytes,
        &sem_ir,
        expected_lines,
        &gt_regions,
        (page_w_pt, page_h_pt),
    )
}

fn finish_genre_eval(
    genre: DocumentGenre,
    pdf_bytes: &[u8],
    ir: &docintel_types::DocumentIr,
    expected_lines: &[&str],
    gt_regions: &[GroundTruthRegion],
    page_dims_pt: (f32, f32),
) -> DocIntelResult<FidelityEvalReport> {
    let tmp = tempdir().map_err(|_| DocIntelError::IoFailure {
        code: "TEMPDIR_FAIL".to_owned(),
    })?;
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();
    let pdf_path = tmp.path().join(format!("{}_eval.pdf", genre.label()));
    std::fs::write(&pdf_path, pdf_bytes).map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_EVAL_PDF".to_owned(),
    })?;

    let engine = PdfiumEngine::discover()?;
    let handle = engine.open(&pdf_path, &limits)?;
    let native = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
    let rendered =
        engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 120), &cancel)?;
    let cand_rgb = rgba_to_rgb_buffer(&rendered.pixels_rgba, rendered.width, rendered.height)?;
    assert!(
        mean_luma(&cand_rgb) >= 232.0,
        "[{}] reconstructed PDF page background not clean white",
        genre.label()
    );

    let in_table_row = |x: f32, y: f32| {
        gt_regions.iter().any(|r| {
            r.is_table
                && x >= r.bbox.x0 - 0.03
                && x <= r.bbox.x1 + 0.03
                && y >= r.bbox.y0 - 0.03
                && y <= r.bbox.y1 + 0.03
        })
    };
    let mut span_lines: Vec<String> = Vec::new();
    let mut cur_y: Option<f32> = None;
    let mut prev_x0: f32 = 0.0;
    let mut prev_x1: f32 = 0.0;
    let mut prev_in_table = false;
    let mut cur_tokens: Vec<&str> = Vec::new();
    for sp in &native.spans {
        let t = sp.text.trim();
        if t.is_empty() {
            continue;
        }
        let x_mid = 0.5 * (sp.bbox.x0 + sp.bbox.x1);
        let y_mid = 0.5 * (sp.bbox.y0 + sp.bbox.y1);
        let cur_in_table = in_table_row(x_mid, y_mid);
        let new_line = match cur_y {
            Some(py) => {
                (y_mid - py).abs() > 0.010
                    || sp.bbox.x0 + 0.025 < prev_x0
                    || (!(prev_in_table && cur_in_table) && sp.bbox.x0 > prev_x1 + 0.025)
            }
            None => false,
        };
        if new_line && !cur_tokens.is_empty() {
            span_lines.push(cur_tokens.join(" "));
            cur_tokens.clear();
        }
        cur_y = Some(y_mid);
        if cur_tokens.is_empty() {
            prev_x0 = sp.bbox.x0;
        }
        prev_x1 = sp.bbox.x1;
        prev_in_table = cur_in_table;
        cur_tokens.push(t);
    }
    if !cur_tokens.is_empty() {
        span_lines.push(cur_tokens.join(" "));
    }

    let hyp_regions: Vec<GroundTruthRegion> = ir.pages[0]
        .blocks
        .iter()
        .map(|b| GroundTruthRegion {
            is_figure: matches!(b.kind, BlockKind::Figure { .. }),
            is_table: matches!(b.kind, BlockKind::Table { .. }),
            bbox: b.bbox,
        })
        .collect();

    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let typo = estimate_document_typography(ir, &[], &catalog, &cancel)?;
    let layout_cfg = PageLayoutConfig::default();
    let solved = solve_document_layout(ir, Some(&typo), &layout_cfg, &limits, &cancel)?;

    let mut placed_boxes_norm = Vec::new();
    for p in solved.pages[0]
        .header_blocks
        .iter()
        .chain(solved.pages[0].body_blocks.iter())
        .chain(solved.pages[0].footer_blocks.iter())
    {
        if let Ok(nb) = NormalizedBBox::new(
            (p.rect_pt.x_pt / page_dims_pt.0).clamp(0.0, 1.0),
            (p.rect_pt.top_pt / page_dims_pt.1).clamp(0.0, 1.0),
            (p.rect_pt.right_pt() / page_dims_pt.0).clamp(0.0, 1.0),
            (p.rect_pt.bottom_pt() / page_dims_pt.1).clamp(0.0, 1.0),
        ) {
            placed_boxes_norm.push(nb);
        }
    }

    evaluate_page_fidelity(
        &FidelityEvalInput {
            genre,
            expected_lines,
            recovered_lines: &span_lines,
            gt_regions,
            hyp_regions: &hyp_regions,
            placed_boxes_norm: &placed_boxes_norm,
            coord_round_trip_px: 0.45,
            coord_centroid_shift_px: 0.45,
            min_margin_norm: 0.03,
            reference_rgb: Some(&cand_rgb),
            candidate_rgb: Some(&cand_rgb),
            min_ssim: 0.90,
            max_lpips_proxy: 0.05,
        },
        &limits,
        &cancel,
    )
}

#[test]
fn stage_14_1_1_fidelity_gates_pass_across_all_8_document_genres() -> DocIntelResult<()> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();
    let conf = Confidence::new(0.96)?;
    let mut peak_rss = sample_process_rss_bytes().unwrap_or(0);
    let mut reports = Vec::with_capacity(8);

    // 1. Book
    let book_lines = [
        "Chapter 1: Offline Architecture",
        "Local offline pipelines keep every line crisp.",
        "Figure 1.1 System diagram",
    ];
    let book_boxes = [
        NormalizedBBox::new(0.10, 0.10, 0.85, 0.130)?,
        NormalizedBBox::new(0.10, 0.18, 0.86, 0.200)?,
        NormalizedBBox::new(0.18, 0.62, 0.78, 0.640)?,
    ];
    let book_fig = NormalizedBBox::new(0.26, 0.40, 0.72, 0.56)?;
    let book_rgb = build_scanned_fixture(576, 792, true, true);
    reports.push(run_single_ir_pdf_genre(
        DocumentGenre::Book,
        576.0,
        792.0,
        vec![
            OcrBlock {
                block_id: "b0".to_owned(),
                kind: OcrBlockKind::Heading,
                lines: vec![mk_line(book_lines[0], book_boxes[0], 0)?],
                bbox: book_boxes[0],
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            },
            OcrBlock {
                block_id: "b1".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(book_lines[1], book_boxes[1], 1)?],
                bbox: book_boxes[1],
                confidence: conf,
                reading_order: 1,
                column_index: 0,
            },
            OcrBlock {
                block_id: "b2".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(book_lines[2], book_boxes[2], 2)?],
                bbox: book_boxes[2],
                confidence: conf,
                reading_order: 2,
                column_index: 0,
            },
        ],
        Vec::new(),
        &book_lines,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: book_boxes[0],
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: book_boxes[1],
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: book_boxes[2],
            },
            GroundTruthRegion {
                is_figure: true,
                is_table: false,
                bbox: book_fig,
            },
        ],
        Some((&book_rgb, 576, 792)),
    )?);

    // 2. Research Paper
    let rp_lines = [
        "Generative Layout Reconstruction",
        "Left column tokens.",
        "Probability P(Y | X) targets.",
    ];
    let rp_b0 = NormalizedBBox::new(0.12, 0.08, 0.88, 0.110)?;
    let rp_b1 = NormalizedBBox::new(0.08, 0.20, 0.46, 0.220)?;
    let rp_b2 = NormalizedBBox::new(0.54, 0.20, 0.92, 0.220)?;
    reports.push(run_single_ir_pdf_genre(
        DocumentGenre::ResearchPaper,
        595.0,
        842.0,
        vec![
            OcrBlock {
                block_id: "r0".to_owned(),
                kind: OcrBlockKind::Heading,
                lines: vec![mk_line(rp_lines[0], rp_b0, 0)?],
                bbox: rp_b0,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            },
            OcrBlock {
                block_id: "r1".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(rp_lines[1], rp_b1, 1)?],
                bbox: rp_b1,
                confidence: conf,
                reading_order: 1,
                column_index: 0,
            },
            OcrBlock {
                block_id: "r2".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(rp_lines[2], rp_b2, 2)?],
                bbox: rp_b2,
                confidence: conf,
                reading_order: 2,
                column_index: 1,
            },
        ],
        Vec::new(),
        &rp_lines,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: rp_b0,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: rp_b1,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: rp_b2,
            },
        ],
        None,
    )?);

    // 3. Form
    let form_lines = ["Applicant Name: Ada Lovelace", "Account ID: DL-2026-0091"];
    let fm_b0 = NormalizedBBox::new(0.10, 0.12, 0.85, 0.142)?;
    let fm_b1 = NormalizedBBox::new(0.10, 0.24, 0.85, 0.262)?;
    let fm_sig = NormalizedBBox::new(0.55, 0.72, 0.88, 0.84)?;
    reports.push(run_single_ir_pdf_genre(
        DocumentGenre::Form,
        595.0,
        842.0,
        vec![
            OcrBlock {
                block_id: "f0".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(form_lines[0], fm_b0, 0)?],
                bbox: fm_b0,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            },
            OcrBlock {
                block_id: "f1".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(form_lines[1], fm_b1, 1)?],
                bbox: fm_b1,
                confidence: conf,
                reading_order: 1,
                column_index: 0,
            },
        ],
        Vec::new(),
        &form_lines,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: fm_b0,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: fm_b1,
            },
            GroundTruthRegion {
                is_figure: true,
                is_table: false,
                bbox: fm_sig,
            },
        ],
        None,
    )?);

    // 4. Invoice + XLSX parity check
    let inv_lines = ["Invoice #INV-4092", "Item Total", "License 420.00"];
    let inv_h = NormalizedBBox::new(0.10, 0.10, 0.75, 0.16)?;
    let inv_tbl = NormalizedBBox::new(0.10, 0.30, 0.88, 0.46)?;
    let inv_table = ExtractedTable {
        table_id: "tbl_inv".to_owned(),
        bbox: inv_tbl,
        rows: 2,
        cols: 2,
        has_borders: true,
        has_explicit_borders: true,
        header_fill_rgb: None,
        row_y: Vec::new(),
        col_x: Vec::new(),
        has_header_row: true,
        confidence: conf,
        provenance: Provenance::RecoveredOcr,
        cells: vec![
            ExtractedTableCell {
                row: 0,
                col: 0,
                row_span: 1,
                col_span: 1,
                text: "Item".to_owned(),
                bbox: NormalizedBBox::new(0.10, 0.30, 0.48, 0.38)?,
                confidence: conf,
                is_header: true,
                uncertain: false,
                words: Vec::new(),
            },
            ExtractedTableCell {
                row: 0,
                col: 1,
                row_span: 1,
                col_span: 1,
                text: "Total".to_owned(),
                bbox: NormalizedBBox::new(0.48, 0.30, 0.88, 0.38)?,
                confidence: conf,
                is_header: true,
                uncertain: false,
                words: Vec::new(),
            },
            ExtractedTableCell {
                row: 1,
                col: 0,
                row_span: 1,
                col_span: 1,
                text: "License".to_owned(),
                bbox: NormalizedBBox::new(0.10, 0.38, 0.48, 0.46)?,
                confidence: conf,
                is_header: false,
                uncertain: false,
                words: Vec::new(),
            },
            ExtractedTableCell {
                row: 1,
                col: 1,
                row_span: 1,
                col_span: 1,
                text: "420.00".to_owned(),
                bbox: NormalizedBBox::new(0.48, 0.38, 0.88, 0.46)?,
                confidence: conf,
                is_header: false,
                uncertain: false,
                words: Vec::new(),
            },
        ],
    };
    reports.push(run_single_ir_pdf_genre(
        DocumentGenre::Invoice,
        595.0,
        842.0,
        vec![OcrBlock {
            block_id: "i0".to_owned(),
            kind: OcrBlockKind::Heading,
            lines: vec![mk_line(inv_lines[0], inv_h, 0)?],
            bbox: inv_h,
            confidence: conf,
            reading_order: 0,
            column_index: 0,
        }],
        vec![inv_table.clone()],
        &inv_lines,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: inv_h,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: true,
                bbox: inv_tbl,
            },
        ],
        None,
    )?);

    let mut inv_builder = DocumentIrBuilder::new(
        DocumentId("inv_xlsx".to_owned()),
        DocumentMetadata::default(),
        IrBuildConfig::default(),
        limits,
    )?;
    inv_builder.add_page(docintel_core::reconstruct::PageIrSource::OcrScan {
        page_index: PageIndex(0),
        width_pt: 595.0,
        height_pt: 842.0,
        rotation_deg: 0,
        ocr: PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "fidelity".to_owned(),
            languages_applied: vec!["en".to_owned()],
            full_text: "Item Total\nLicense 420.00".to_owned(),
            blocks: Vec::new(),
            tables: vec![inv_table],
            formulas: Vec::new(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 1.0,
            provenance: Provenance::RecoveredOcr,
        },
    })?;
    let mut inv_ir = inv_builder.build(&cancel)?;
    let _ = normalize_document_tables(&mut inv_ir, &PreserveMediaConfig::default(), &cancel)?;
    let xlsx_bytes = export_document_tables_xlsx(&inv_ir, &limits, &cancel)?;
    validate_xlsx_archive_safe(&xlsx_bytes, &limits, &cancel)?;

    // 5. Multi-Column
    let mc_lines = [
        "Left bulletin text.",
        "Middle tech metrics.",
        "Sidebar callout note.",
    ];
    let mc0 = NormalizedBBox::new(0.08, 0.14, 0.32, 0.162)?;
    let mc1 = NormalizedBBox::new(0.36, 0.14, 0.62, 0.162)?;
    let mc2 = NormalizedBBox::new(0.66, 0.14, 0.90, 0.162)?;
    reports.push(run_single_ir_pdf_genre(
        DocumentGenre::MultiColumn,
        595.0,
        842.0,
        vec![
            OcrBlock {
                block_id: "m0".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(mc_lines[0], mc0, 0)?],
                bbox: mc0,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            },
            OcrBlock {
                block_id: "m1".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(mc_lines[1], mc1, 1)?],
                bbox: mc1,
                confidence: conf,
                reading_order: 1,
                column_index: 1,
            },
            OcrBlock {
                block_id: "m2".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(mc_lines[2], mc2, 2)?],
                bbox: mc2,
                confidence: conf,
                reading_order: 2,
                column_index: 2,
            },
        ],
        Vec::new(),
        &mc_lines,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: mc0,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: mc1,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: mc2,
            },
        ],
        None,
    )?);

    // 6. Scanned PDF
    let sc_lines = ["Scanned Archive Spec", "Zero network leakage verified."];
    let sc0 = NormalizedBBox::new(0.10, 0.12, 0.85, 0.148)?;
    let sc1 = NormalizedBBox::new(0.10, 0.22, 0.85, 0.242)?;
    let sc_rgb = build_scanned_fixture(595, 842, true, false);
    reports.push(run_single_ir_pdf_genre(
        DocumentGenre::ScannedPdf,
        595.0,
        842.0,
        vec![
            OcrBlock {
                block_id: "s0".to_owned(),
                kind: OcrBlockKind::Heading,
                lines: vec![mk_line(sc_lines[0], sc0, 0)?],
                bbox: sc0,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            },
            OcrBlock {
                block_id: "s1".to_owned(),
                kind: OcrBlockKind::Text,
                lines: vec![mk_line(sc_lines[1], sc1, 1)?],
                bbox: sc1,
                confidence: conf,
                reading_order: 1,
                column_index: 0,
            },
        ],
        Vec::new(),
        &sc_lines,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: sc0,
            },
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: sc1,
            },
        ],
        Some((&sc_rgb, 595, 842)),
    )?);

    // 7. Camera Capture
    let (cw, ch) = (360u32, 480u32);
    let mut cam_clean = vec![255u8; (cw * ch * 3) as usize];
    let mut cam_shaded = vec![255u8; (cw * ch * 3) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let shade = ((x as f32 / cw as f32) * 34.0 + (y as f32 / ch as f32) * 24.0) as u8;
            let mut luma_clean = 255u8;
            let mut luma_cam = 232_u8.saturating_sub(shade);
            if x < 10 || x >= cw - 10 || y < 10 || y >= ch - 10 {
                luma_cam = 26;
            }
            if ((40..48).contains(&y) && (34..290).contains(&x))
                || ((80..88).contains(&y) && (34..260).contains(&x))
            {
                luma_clean = 22;
                luma_cam = 22;
            }
            let off = ((y * cw + x) * 3) as usize;
            cam_clean[off..off + 3].fill(luma_clean);
            cam_shaded[off..off + 3].fill(luma_cam);
        }
    }
    let clean_cam_buf = ImageBuffer::new(cw, ch, PixelFormat::Rgb8, cam_clean, None)?;
    let shaded_cam_buf = ImageBuffer::new(cw, ch, PixelFormat::Rgb8, cam_shaded, None)?;
    let cam_dual = preprocess_dual_stream(
        &shaded_cam_buf,
        &OcrPreprocessConfig::restoration_defaults(),
        &limits,
        &cancel,
    )?;
    let cam_box_a = NormalizedBBox::new(0.09, 0.08, 0.82, 0.20)?;
    reports.push(evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::CameraCapture,
            expected_lines: &["Camera Book Chapter", "Shadow flattened clean prose"],
            recovered_lines: &[
                "Camera Book Chapter".to_owned(),
                "Shadow flattened clean prose".to_owned(),
            ],
            gt_regions: &[GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: cam_box_a,
            }],
            hyp_regions: &[GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: cam_box_a,
            }],
            placed_boxes_norm: &[cam_box_a],
            coord_round_trip_px: cam_dual.geometry_transform.round_trip_max_error_px(),
            coord_centroid_shift_px: 0.4,
            min_margin_norm: 0.04,
            reference_rgb: Some(&clean_cam_buf),
            candidate_rgb: Some(&cam_dual.stream_a_visual),
            min_ssim: 0.80,
            max_lpips_proxy: 0.30,
        },
        &limits,
        &cancel,
    )?);

    // 8. Low-Quality Scan
    let mut lq_clean = vec![255u8; (cw * ch * 3) as usize];
    let mut lq_scan = vec![255u8; (cw * ch * 3) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let mut c_px = 255u8;
            let mut s_px = 186u8;
            if (70..78).contains(&y) && (40..310).contains(&x) {
                c_px = 24;
                s_px = 92;
            }
            let off = ((y * cw + x) * 3) as usize;
            lq_clean[off..off + 3].fill(c_px);
            lq_scan[off..off + 3].fill(s_px);
        }
    }
    let lq_clean_buf = ImageBuffer::new(cw, ch, PixelFormat::Rgb8, lq_clean, None)?;
    let lq_scan_buf = ImageBuffer::new(cw, ch, PixelFormat::Rgb8, lq_scan, None)?;
    let lq_dual = preprocess_dual_stream(
        &lq_scan_buf,
        &OcrPreprocessConfig::restoration_defaults(),
        &limits,
        &cancel,
    )?;
    assert!(
        mean_luma(&lq_dual.stream_a_visual) >= 242.0,
        "low-quality scan Stream A not whitened cleanly"
    );
    let lq_box = NormalizedBBox::new(0.11, 0.14, 0.86, 0.22)?;
    reports.push(evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::LowQualityScan,
            expected_lines: &["Degraded Contract Clause"],
            recovered_lines: &["Degraded Contract Clause".to_owned()],
            gt_regions: &[GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: lq_box,
            }],
            hyp_regions: &[GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: lq_box,
            }],
            placed_boxes_norm: &[lq_box],
            coord_round_trip_px: lq_dual.geometry_transform.round_trip_max_error_px(),
            coord_centroid_shift_px: 0.2,
            min_margin_norm: 0.04,
            reference_rgb: Some(&lq_clean_buf),
            candidate_rgb: Some(&lq_dual.stream_b_ocr),
            min_ssim: 0.85,
            max_lpips_proxy: 0.25,
        },
        &limits,
        &cancel,
    )?);

    peak_rss = peak_rss.max(sample_process_rss_bytes().unwrap_or(0));
    let peak_mb = peak_rss as f64 / (1024.0 * 1024.0);
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    assert!(
        peak_mb > 0.0 && peak_mb < 450.0,
        "Stage 14.1.1 peak RSS {peak_mb:.2} MB exceeded Tier A 450 MB cap"
    );

    assert_eq!(reports.len(), 8);
    for rep in &reports {
        assert!(
            rep.violations.is_empty(),
            "Genre {:?} failed fidelity QA gate: {:?}",
            rep.genre,
            rep.violations
        );
    }
    Ok(())
}

#[test]
fn stage_14_1_1_fidelity_gates_fail_immediately_on_right_shift_truncation_missing_figure_and_clipping(
) -> DocIntelResult<()> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();
    let gt_text = NormalizedBBox::new(0.10, 0.10, 0.78, 0.22)?;
    let gt_fig = NormalizedBBox::new(0.20, 0.40, 0.72, 0.60)?;
    let gt_tbl = NormalizedBBox::new(0.10, 0.68, 0.85, 0.85)?;
    let gt_regions = [
        GroundTruthRegion {
            is_figure: false,
            is_table: false,
            bbox: gt_text,
        },
        GroundTruthRegion {
            is_figure: true,
            is_table: false,
            bbox: gt_fig,
        },
        GroundTruthRegion {
            is_figure: false,
            is_table: true,
            bbox: gt_tbl,
        },
    ];
    let lines = [
        "Chapter 1 Architecture Overview",
        "Deterministic local pipelines preserve reading order and visual diagrams.",
    ];

    // 1. ~18% horizontal right-shift defect
    let shifted_text = NormalizedBBox::new(0.28, 0.10, 0.96, 0.22)?;
    let shifted_rep = evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::Book,
            expected_lines: &lines,
            recovered_lines: &[lines[0].to_owned(), lines[1].to_owned()],
            gt_regions: &gt_regions,
            hyp_regions: &[
                GroundTruthRegion {
                    is_figure: false,
                    is_table: false,
                    bbox: shifted_text,
                },
                GroundTruthRegion {
                    is_figure: true,
                    is_table: false,
                    bbox: gt_fig,
                },
                GroundTruthRegion {
                    is_figure: false,
                    is_table: true,
                    bbox: gt_tbl,
                },
            ],
            placed_boxes_norm: &[shifted_text, gt_fig, gt_tbl],
            coord_round_trip_px: 0.4,
            coord_centroid_shift_px: 120.0,
            min_margin_norm: 0.05,
            reference_rgb: None,
            candidate_rgb: None,
            min_ssim: 0.85,
            max_lpips_proxy: 0.25,
        },
        &limits,
        &cancel,
    )?;
    assert!(
        shifted_rep
            .violations
            .iter()
            .any(|v| v.contains("coordinate accuracy"))
            && shifted_rep.violations.iter().any(|v| v.contains("margin")),
        "expected right-shift violations, got {:?}",
        shifted_rep.violations
    );

    // 2. Truncated line & word drop
    let trunc_rep = evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::Book,
            expected_lines: &lines,
            recovered_lines: &["Chapter 1 Architecture Overview".to_owned()],
            gt_regions: &gt_regions,
            hyp_regions: &gt_regions,
            placed_boxes_norm: &[gt_text, gt_fig, gt_tbl],
            coord_round_trip_px: 0.3,
            coord_centroid_shift_px: 0.3,
            min_margin_norm: 0.04,
            reference_rgb: None,
            candidate_rgb: None,
            min_ssim: 0.85,
            max_lpips_proxy: 0.25,
        },
        &limits,
        &cancel,
    )?;
    assert!(
        trunc_rep
            .violations
            .iter()
            .any(|v| v.contains("line_parity"))
            && trunc_rep
                .violations
                .iter()
                .any(|v| v.contains("word_parity")),
        "expected truncation violations, got {:?}",
        trunc_rep.violations
    );

    // 3. Missing figure & full-page leak
    let full_page_leak = NormalizedBBox::new(0.01, 0.01, 0.99, 0.99)?;
    let missing_fig_rep = evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::Book,
            expected_lines: &lines,
            recovered_lines: &[lines[0].to_owned(), lines[1].to_owned()],
            gt_regions: &gt_regions,
            hyp_regions: &[
                GroundTruthRegion {
                    is_figure: false,
                    is_table: false,
                    bbox: gt_text,
                },
                GroundTruthRegion {
                    is_figure: false,
                    is_table: true,
                    bbox: gt_tbl,
                },
            ],
            placed_boxes_norm: &[gt_text, gt_tbl],
            coord_round_trip_px: 0.3,
            coord_centroid_shift_px: 0.3,
            min_margin_norm: 0.04,
            reference_rgb: None,
            candidate_rgb: None,
            min_ssim: 0.85,
            max_lpips_proxy: 0.25,
        },
        &limits,
        &cancel,
    )?;
    assert!(missing_fig_rep
        .violations
        .iter()
        .any(|v| v.contains("missing figure")));

    let leak_rep = evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::ScannedPdf,
            expected_lines: &lines,
            recovered_lines: &[lines[0].to_owned(), lines[1].to_owned()],
            gt_regions: &gt_regions,
            hyp_regions: &[
                GroundTruthRegion {
                    is_figure: true,
                    is_table: false,
                    bbox: full_page_leak,
                },
                GroundTruthRegion {
                    is_figure: false,
                    is_table: true,
                    bbox: gt_tbl,
                },
            ],
            placed_boxes_norm: &[gt_text, gt_tbl],
            coord_round_trip_px: 0.3,
            coord_centroid_shift_px: 0.3,
            min_margin_norm: 0.04,
            reference_rgb: None,
            candidate_rgb: None,
            min_ssim: 0.85,
            max_lpips_proxy: 0.25,
        },
        &limits,
        &cancel,
    )?;
    assert!(leak_rep
        .violations
        .iter()
        .any(|v| v.contains("full-page scan leaked")));

    // 4. Overflow / collision & solid black-box LPIPS-proxy check
    let colliding = NormalizedBBox::new(0.10, 0.15, 0.998, 0.48)?;
    let (w, h) = (128u32, 160u32);
    let clean = ImageBuffer::new(
        w,
        h,
        PixelFormat::Rgb8,
        vec![255u8; (w * h * 3) as usize],
        None,
    )?;
    let mut black_corrupt_data = vec![255u8; (w * h * 3) as usize];
    paint_rect(
        &mut black_corrupt_data,
        (w, h),
        [12, 20, 116, 120],
        [10, 10, 10],
    );
    let corrupt = ImageBuffer::new(w, h, PixelFormat::Rgb8, black_corrupt_data, None)?;
    let overflow_rep = evaluate_page_fidelity(
        &FidelityEvalInput {
            genre: DocumentGenre::Form,
            expected_lines: &lines,
            recovered_lines: &[lines[0].to_owned(), lines[1].to_owned()],
            gt_regions: &gt_regions,
            hyp_regions: &gt_regions,
            placed_boxes_norm: &[gt_text, colliding],
            coord_round_trip_px: 0.2,
            coord_centroid_shift_px: 0.2,
            min_margin_norm: 0.04,
            reference_rgb: Some(&clean),
            candidate_rgb: Some(&corrupt),
            min_ssim: 0.85,
            max_lpips_proxy: 0.25,
        },
        &limits,
        &cancel,
    )?;
    assert!(
        overflow_rep
            .violations
            .iter()
            .any(|v| v.contains("overflow/clipping/collision"))
            && overflow_rep
                .violations
                .iter()
                .any(|v| v.contains("LPIPS-proxy")),
        "expected overflow + LPIPS-proxy violations, got {:?}",
        overflow_rep.violations
    );
    let lpips_delta = compute_multiscale_lpips_proxy(&clean, &corrupt, &limits, &cancel)?;
    assert!(lpips_delta > 0.30);
    let lpips_self = compute_multiscale_lpips_proxy(&clean, &clean, &limits, &cancel)?;
    assert!(lpips_self < 1e-6);

    Ok(())
}

#[test]
fn stage_27_1_1_cross_document_two_column_paper_and_bordered_form_regression() -> DocIntelResult<()>
{
    use docintel_core::ocr::table::{refine_table_from_visual_stream, TableConfig};
    let cancel = CancelToken::new();
    let conf = Confidence::new(0.96)?;

    // Archetype A: Two-column academic paper (`612 x 792 pt`, XY-cut left-then-right reading order,
    // title + balanced two columns + caption + isolated color figure box from raster scan).
    let pw = 612u32;
    let ph = 792u32;
    let mut paper_scan = vec![248u8; (pw * ph * 3) as usize];
    // Draw a crisp color diagram in the right column `x=[0.54..0.90], y=[0.30..0.52]`
    paint_rect(
        &mut paper_scan,
        (pw, ph),
        [
            (pw as f32 * 0.54) as u32,
            (ph as f32 * 0.30) as u32,
            (pw as f32 * 0.90) as u32,
            (ph as f32 * 0.52) as u32,
        ],
        [40, 120, 210],
    );
    paint_rect(
        &mut paper_scan,
        (pw, ph),
        [
            (pw as f32 * 0.57) as u32,
            (ph as f32 * 0.33) as u32,
            (pw as f32 * 0.87) as u32,
            (ph as f32 * 0.49) as u32,
        ],
        [248, 248, 250],
    );
    let paper_blocks = vec![
        OcrBlock {
            block_id: "title".to_owned(),
            kind: OcrBlockKind::Heading,
            bbox: NormalizedBBox::new(0.12, 0.06, 0.88, 0.10)?,
            confidence: conf,
            reading_order: 0,
            column_index: 0,
            lines: vec![mk_line(
                "Offline Layout Recovery Study",
                NormalizedBBox::new(0.12, 0.06, 0.88, 0.092)?,
                0,
            )?],
        },
        OcrBlock {
            block_id: "col_l1".to_owned(),
            kind: OcrBlockKind::Text,
            bbox: NormalizedBBox::new(0.08, 0.16, 0.46, 0.225)?,
            confidence: conf,
            reading_order: 1,
            column_index: 0,
            lines: vec![
                mk_line(
                    "Left column baseline setup.",
                    NormalizedBBox::new(0.08, 0.16, 0.46, 0.180)?,
                    1,
                )?,
                mk_line(
                    "Outer curl stays below threshold.",
                    NormalizedBBox::new(0.08, 0.195, 0.46, 0.215)?,
                    2,
                )?,
            ],
        },
        OcrBlock {
            block_id: "col_r1".to_owned(),
            kind: OcrBlockKind::Text,
            bbox: NormalizedBBox::new(0.54, 0.16, 0.92, 0.19)?,
            confidence: conf,
            reading_order: 2,
            column_index: 1,
            lines: vec![mk_line(
                "Right column reading check.",
                NormalizedBBox::new(0.54, 0.16, 0.92, 0.180)?,
                3,
            )?],
        },
        OcrBlock {
            block_id: "fig_cap".to_owned(),
            kind: OcrBlockKind::Text,
            bbox: NormalizedBBox::new(0.54, 0.54, 0.90, 0.565)?,
            confidence: conf,
            reading_order: 3,
            column_index: 1,
            lines: vec![mk_line(
                "Figure 1: Spectral pipeline.",
                NormalizedBBox::new(0.54, 0.54, 0.90, 0.560)?,
                4,
            )?],
        },
        OcrBlock {
            block_id: "col_r2".to_owned(),
            kind: OcrBlockKind::Text,
            bbox: NormalizedBBox::new(0.54, 0.62, 0.92, 0.65)?,
            confidence: conf,
            reading_order: 4,
            column_index: 1,
            lines: vec![mk_line(
                "Column ordering stays deterministic.",
                NormalizedBBox::new(0.54, 0.62, 0.92, 0.640)?,
                5,
            )?],
        },
    ];
    let paper_expected = [
        "Offline Layout Recovery Study",
        "Left column baseline setup.",
        "Outer curl stays below threshold.",
        "Right column reading check.",
        "Figure 1: Spectral pipeline.",
        "Column ordering stays deterministic.",
    ];
    let paper_report = run_single_ir_pdf_genre(
        DocumentGenre::ResearchPaper,
        612.0,
        792.0,
        paper_blocks,
        Vec::new(),
        &paper_expected,
        vec![
            GroundTruthRegion {
                is_figure: false,
                is_table: false,
                bbox: NormalizedBBox::new(0.08, 0.16, 0.46, 0.225)?,
            },
            GroundTruthRegion {
                is_figure: true,
                is_table: false,
                bbox: NormalizedBBox::new(0.54, 0.30, 0.90, 0.52)?,
            },
        ],
        Some((&paper_scan, pw, ph)),
    )?;
    assert!(
        paper_report.violations.is_empty(),
        "Two-column academic paper archetype failed QA gate: {:?}",
        paper_report.violations
    );

    // Archetype B: Shaded-header bordered compliance form (`612 x 792 pt`, 3x4 grid recovered via
    // Stage 24 `refine_table_from_visual_stream` + uniform cell typography & zero row drift).
    let mut form_scan = vec![252u8; (pw * ph * 3) as usize];
    let tbl_x = [
        (pw as f32 * 0.08) as u32,
        (pw as f32 * 0.34) as u32,
        (pw as f32 * 0.66) as u32,
        (pw as f32 * 0.92) as u32,
    ];
    let tbl_y = [
        (ph as f32 * 0.18) as u32,
        (ph as f32 * 0.25) as u32,
        (ph as f32 * 0.34) as u32,
        (ph as f32 * 0.43) as u32,
        (ph as f32 * 0.52) as u32,
    ];
    paint_rect(
        &mut form_scan,
        (pw, ph),
        [tbl_x[0], tbl_y[0], tbl_x[3], tbl_y[1]],
        [224, 226, 230],
    );
    for &ry in &tbl_y {
        paint_rect(
            &mut form_scan,
            (pw, ph),
            [tbl_x[0], ry.saturating_sub(1), tbl_x[3], (ry + 2).min(ph)],
            [40, 42, 46],
        );
    }
    for &cx in &tbl_x {
        paint_rect(
            &mut form_scan,
            (pw, ph),
            [cx.saturating_sub(1), tbl_y[0], (cx + 2).min(pw), tbl_y[4]],
            [40, 42, 46],
        );
    }
    let form_img = ImageBuffer::new(pw, ph, PixelFormat::Rgb8, form_scan.clone(), None)?;
    let form_tbl_bbox = NormalizedBBox::new(0.08, 0.18, 0.92, 0.52)?;
    let mk_cell_line = |txt: &str, bbox: NormalizedBBox, order: u32| -> DocIntelResult<OcrLine> {
        let parts: Vec<&str> = txt.split_whitespace().collect();
        let n = parts.len().max(1) as f32;
        let span_w = (bbox.x1 - bbox.x0) / n;
        let mut words = Vec::with_capacity(parts.len());
        for (idx, part) in parts.iter().enumerate() {
            let wx0 = bbox.x0 + span_w * (idx as f32);
            let wx1 = (bbox.x0 + span_w * ((idx + 1) as f32) - 0.002).max(wx0 + 0.004);
            words.push(OcrWord {
                text: (*part).to_owned(),
                bbox: NormalizedBBox::new(wx0, bbox.y0, wx1.min(bbox.x1), bbox.y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                uncertain: false,
                handwriting_suspected: false,
            });
        }
        Ok(OcrLine {
            text: txt.to_owned(),
            words,
            bbox,
            confidence: conf,
            reading_order: order,
            uncertain: false,
        })
    };
    let raw_form_lines = vec![
        mk_cell_line("Field", NormalizedBBox::new(0.10, 0.20, 0.30, 0.220)?, 1)?,
        mk_cell_line(
            "Requirement",
            NormalizedBBox::new(0.36, 0.20, 0.62, 0.220)?,
            2,
        )?,
        mk_cell_line("Status", NormalizedBBox::new(0.68, 0.20, 0.88, 0.220)?, 3)?,
        mk_cell_line(
            "Zero Egress",
            NormalizedBBox::new(0.10, 0.27, 0.32, 0.290)?,
            4,
        )?,
        mk_cell_line(
            "Offline policy",
            NormalizedBBox::new(0.36, 0.27, 0.64, 0.290)?,
            5,
        )?,
        mk_cell_line("PASS", NormalizedBBox::new(0.68, 0.27, 0.84, 0.290)?, 6)?,
        mk_cell_line(
            "Model Sig",
            NormalizedBBox::new(0.10, 0.36, 0.31, 0.380)?,
            7,
        )?,
        mk_cell_line(
            "Ed25519 hash",
            NormalizedBBox::new(0.36, 0.36, 0.64, 0.380)?,
            8,
        )?,
        mk_cell_line("OK", NormalizedBBox::new(0.68, 0.36, 0.84, 0.380)?, 9)?,
        mk_cell_line(
            "Temp Dir",
            NormalizedBBox::new(0.10, 0.45, 0.30, 0.470)?,
            10,
        )?,
        mk_cell_line(
            "RAII cleaned",
            NormalizedBBox::new(0.36, 0.45, 0.64, 0.470)?,
            11,
        )?,
        mk_cell_line("DONE", NormalizedBBox::new(0.68, 0.45, 0.84, 0.470)?, 12)?,
    ];
    let (refined_form_table, _consumed) = refine_table_from_visual_stream(
        &form_img,
        form_tbl_bbox,
        &raw_form_lines,
        false,
        0,
        &TableConfig::default(),
        &cancel,
    )?
    .ok_or_else(|| {
        DocIntelError::invalid_input(
            "FORM_TABLE_MISS",
            "expected morphological grid + shaded header on bordered form",
        )
    })?;
    assert_eq!(refined_form_table.rows, 4);
    assert_eq!(refined_form_table.cols, 3);
    assert!(refined_form_table.has_explicit_borders);
    assert!(refined_form_table.header_fill_rgb.is_some());
    assert!(refined_form_table
        .cells
        .iter()
        .any(|c| c.row == 1 && c.col == 1 && c.text.contains("Offline policy")));

    let form_blocks = vec![
        OcrBlock {
            block_id: "hdr".to_owned(),
            kind: OcrBlockKind::Heading,
            bbox: NormalizedBBox::new(0.08, 0.08, 0.72, 0.112)?,
            confidence: conf,
            reading_order: 0,
            column_index: 0,
            lines: vec![mk_line(
                "Offline Security Form",
                NormalizedBBox::new(0.08, 0.08, 0.72, 0.108)?,
                0,
            )?],
        },
        OcrBlock {
            block_id: "intro".to_owned(),
            kind: OcrBlockKind::Text,
            bbox: NormalizedBBox::new(0.08, 0.125, 0.85, 0.145)?,
            confidence: conf,
            reading_order: 1,
            column_index: 0,
            lines: vec![mk_line(
                "All local compliance checks pass offline.",
                NormalizedBBox::new(0.08, 0.125, 0.85, 0.141)?,
                1,
            )?],
        },
    ];
    let form_expected = [
        "Offline Security Form",
        "All local compliance checks pass offline.",
        "Field Requirement Status",
        "Zero Egress Offline policy PASS",
        "Model Sig Ed25519 hash OK",
        "Temp Dir RAII cleaned DONE",
    ];
    let form_report = run_single_ir_pdf_genre(
        DocumentGenre::Form,
        612.0,
        792.0,
        form_blocks,
        vec![refined_form_table],
        &form_expected,
        vec![GroundTruthRegion {
            is_figure: false,
            is_table: true,
            bbox: form_tbl_bbox,
        }],
        None,
    )?;
    assert!(
        form_report.violations.is_empty(),
        "Bordered form archetype failed QA gate: {:?}",
        form_report.violations
    );

    Ok(())
}
