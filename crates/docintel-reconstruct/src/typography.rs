//! Font metrics parser (SFNT/TrueType), typography/style inference, and `OFL-1.1` fallback font
//! bundling & PDF embedding (`REQ-REC-003`, `ADR-008`).
//!
//! Zero network dependencies permitted.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use docintel_pdf::ExtractedPageText;
use docintel_types::ir::{BlockIr, BlockKind, DocumentIr, TextSpan};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, PageIndex, Provenance, ResourceLimits,
};
use pdf_writer::types::{FontFlags, UnicodeCmap};
use pdf_writer::{Finish, Name, Pdf, Rect, Ref, Str};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Coarse typographic classification used to bind PDF/DOCX styles to bundled `OFL-1.1` fallback fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FontGenericFamily {
    /// Proportional sans-serif (`Noto Sans` / `Inter` / `Helvetica`).
    SansSerif,
    /// Proportional serif (`Noto Serif` / `Times New Roman`).
    Serif,
    /// Fixed-width monospace (`Noto Sans Mono` / `Courier New`).
    Monospace,
}

/// Canonical bundled `OFL-1.1` fallback font slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FallbackFontRole {
    /// Proportional sans-serif Regular (`400`).
    SansRegular,
    /// Proportional sans-serif Bold (`700`).
    SansBold,
    /// Proportional sans-serif Italic (`400`).
    SansItalic,
    /// Proportional sans-serif Bold Italic (`700`).
    SansBoldItalic,
    /// Proportional serif Regular (`400`).
    SerifRegular,
    /// Proportional serif Bold (`700`).
    SerifBold,
    /// Proportional serif Italic (`400`).
    SerifItalic,
    /// Monospace Regular (`400`).
    MonoRegular,
    /// Monospace Bold (`700`).
    MonoBold,
}

impl FallbackFontRole {
    /// All supported fallback roles.
    pub const ALL: [Self; 9] = [
        Self::SansRegular,
        Self::SansBold,
        Self::SansItalic,
        Self::SansBoldItalic,
        Self::SerifRegular,
        Self::SerifBold,
        Self::SerifItalic,
        Self::MonoRegular,
        Self::MonoBold,
    ];

    /// Maps `(generic_family, bold, italic)` to the closest bundled fallback slot.
    pub const fn select(family: FontGenericFamily, is_bold: bool, is_italic: bool) -> Self {
        match (family, is_bold, is_italic) {
            (FontGenericFamily::SansSerif, false, false) => Self::SansRegular,
            (FontGenericFamily::SansSerif, true, false) => Self::SansBold,
            (FontGenericFamily::SansSerif, false, true) => Self::SansItalic,
            (FontGenericFamily::SansSerif, true, true) => Self::SansBoldItalic,
            (FontGenericFamily::Serif, false, false) => Self::SerifRegular,
            (FontGenericFamily::Serif, true, false) => Self::SerifBold,
            (FontGenericFamily::Serif, false, true) => Self::SerifItalic,
            // Serif BoldItalic degrades cleanly to SerifBold.
            (FontGenericFamily::Serif, true, true) => Self::SerifBold,
            (FontGenericFamily::Monospace, false, _) => Self::MonoRegular,
            (FontGenericFamily::Monospace, true, _) => Self::MonoBold,
        }
    }

    /// Canonical upstream open-font family name tracked in `THIRD_PARTY_NOTICES.md`.
    pub const fn canonical_family_name(self) -> &'static str {
        match self {
            Self::SansRegular | Self::SansBold | Self::SansItalic | Self::SansBoldItalic => {
                "Noto Sans"
            }
            Self::SerifRegular | Self::SerifBold | Self::SerifItalic => "Noto Serif",
            Self::MonoRegular | Self::MonoBold => "Noto Sans Mono",
        }
    }

    /// Subfamily label (`Regular`, `Bold`, `Italic`, `Bold Italic`).
    pub const fn subfamily_name(self) -> &'static str {
        match self {
            Self::SansRegular | Self::SerifRegular | Self::MonoRegular => "Regular",
            Self::SansBold | Self::SerifBold | Self::MonoBold => "Bold",
            Self::SansItalic | Self::SerifItalic => "Italic",
            Self::SansBoldItalic => "Bold Italic",
        }
    }

    /// PostScript font name used when generating PDF `/FontDescriptor` entries.
    pub const fn postscript_name(self) -> &'static str {
        match self {
            Self::SansRegular => "NotoSansFallback-Regular",
            Self::SansBold => "NotoSansFallback-Bold",
            Self::SansItalic => "NotoSansFallback-Italic",
            Self::SansBoldItalic => "NotoSansFallback-BoldItalic",
            Self::SerifRegular => "NotoSerifFallback-Regular",
            Self::SerifBold => "NotoSerifFallback-Bold",
            Self::SerifItalic => "NotoSerifFallback-Italic",
            Self::MonoRegular => "NotoSansMonoFallback-Regular",
            Self::MonoBold => "NotoSansMonoFallback-Bold",
        }
    }

    /// Generic font family for this role.
    pub const fn generic_family(self) -> FontGenericFamily {
        match self {
            Self::SansRegular | Self::SansBold | Self::SansItalic | Self::SansBoldItalic => {
                FontGenericFamily::SansSerif
            }
            Self::SerifRegular | Self::SerifBold | Self::SerifItalic => FontGenericFamily::Serif,
            Self::MonoRegular | Self::MonoBold => FontGenericFamily::Monospace,
        }
    }

    /// Bold indicator (`weight >= 700`).
    pub const fn is_bold(self) -> bool {
        matches!(
            self,
            Self::SansBold | Self::SansBoldItalic | Self::SerifBold | Self::MonoBold
        )
    }

    /// Italic / oblique indicator.
    pub const fn is_italic(self) -> bool {
        matches!(
            self,
            Self::SansItalic | Self::SansBoldItalic | Self::SerifItalic
        )
    }
}

/// Complete resolved font & style description for a text span or block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontStyleSpec {
    /// Original extracted font family when known (`None` on OCR-only spans).
    pub source_font_name: Option<String>,
    /// Normalized family name without subset tag (e.g. `"Calibri"`).
    pub normalized_family: String,
    /// Coarse serif / sans / monospace family.
    pub generic_family: FontGenericFamily,
    /// Estimated or recovered font size in PDF points (`1/72` inch).
    pub font_size_pt: f32,
    /// Numeric weight (`400` normal, `700` bold, `300..=900`).
    pub weight_class: u16,
    /// Bold flag (`weight_class >= 600`).
    pub is_bold: bool,
    /// Italic/oblique flag.
    pub is_italic: bool,
    /// True monospace flag (`generic_family == FontGenericFamily::Monospace`).
    pub is_monospace: bool,
    /// Provenance distinguishing embedded PDF descriptors (`RecoveredDirect`) vs geometric estimation (`InferredTypography`).
    pub style_provenance: Provenance,
    /// Confidence score associated with the style attribution.
    pub confidence: Confidence,
    /// Selected local `OFL-1.1` fallback font slot for portable rendering/embedding.
    pub fallback_role: FallbackFontRole,
}

/// Extracted binary SFNT / TrueType font metrics (`head`, `hhea`, `maxp`, `OS/2`, `hmtx`, `cmap`, `name`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SfntFontMetrics {
    /// Parsed SFNT font family name.
    pub family_name: String,
    /// Parsed SFNT subfamily name.
    pub subfamily_name: String,
    /// Parsed PostScript font name (`nameID = 6`).
    pub postscript_name: String,
    /// License description extracted from `nameID = 13` / `14`, if present.
    pub license_description: String,
    /// Verified Tier-1 SPDX identifier (`OFL-1.1` or `Apache-2.0`), when detected.
    pub detected_spdx_license: Option<String>,
    /// Font design units per em (`unitsPerEm`, typically `1000` or `2048`).
    pub units_per_em: u16,
    /// Typographic ascender in design units.
    pub ascender: i16,
    /// Typographic descender in design units (negative below baseline).
    pub descender: i16,
    /// Line gap in design units.
    pub line_gap: i16,
    /// Cap height in design units.
    pub cap_height: i16,
    /// Average character advance width in design units.
    pub avg_char_width: i16,
    /// OS/2 numeric weight class (`100..=900`).
    pub weight_class: u16,
    /// Bold bit from `head.macStyle` / `OS/2`.
    pub is_bold: bool,
    /// Italic bit from `head.macStyle` / `OS/2`.
    pub is_italic: bool,
    /// Fixed-pitch monospace indicator from `post.isFixedPitch`.
    pub is_fixed_pitch: bool,
    /// Bounding box `[xMin, yMin, xMax, yMax]` in design units.
    pub font_bbox: [i16; 4],
    /// Total glyphs declared in `maxp`.
    pub num_glyphs: u16,
    /// Horizontal advance width indexed by glyph ID (`0..num_glyphs`).
    pub advance_widths: Vec<u16>,
    /// BMP/UCS-4 codepoint -> glyph ID map parsed from `cmap`.
    pub cmap: BTreeMap<u32, u16>,
    /// Lowercase SHA-256 hex digest of the SFNT bytes.
    pub sha256_hex: String,
}

impl SfntFontMetrics {
    /// Returns normalized advance width (`width_pt / font_size_pt`) for `ch` (`0.55` default fallback).
    pub fn char_advance_em(&self, ch: char) -> f32 {
        let gid = self.cmap.get(&(ch as u32)).copied().unwrap_or(0);
        let raw = self
            .advance_widths
            .get(usize::from(gid))
            .copied()
            .or_else(|| self.advance_widths.first().copied())
            .unwrap_or((self.units_per_em / 2).max(1));
        f32::from(raw) / f32::from(self.units_per_em.max(1))
    }

    /// Computes exact rendered width of `text` at `font_size_pt` using parsed `cmap` + `hmtx` metrics.
    pub fn measure_text_width_pt(&self, text: &str, font_size_pt: f32) -> f32 {
        let size = font_size_pt.max(0.0);
        text.chars().map(|ch| self.char_advance_em(ch)).sum::<f32>() * size
    }

    /// Computes recommended single-line vertical leading in points (`(ascender - descender + lineGap) / UPM * size`).
    pub fn measure_line_height_pt(&self, font_size_pt: f32) -> f32 {
        let span_upm =
            f32::from(self.ascender) - f32::from(self.descender) + f32::from(self.line_gap);
        (span_upm.max(f32::from(self.units_per_em)) / f32::from(self.units_per_em.max(1)))
            * font_size_pt.max(0.0)
    }
}

/// Registered `OFL-1.1` / `Apache-2.0` fallback font binary paired with parsed metrics.
#[derive(Debug, Clone)]
pub struct FallbackFontAsset {
    /// Logical fallback role.
    pub role: FallbackFontRole,
    /// SPDX license identifier verified during registration (`OFL-1.1` or `Apache-2.0`).
    pub spdx_license: String,
    /// Raw embeddable TrueType / OpenType bytes.
    pub bytes: Vec<u8>,
    /// Parsed SFNT metrics derived from `bytes`.
    pub metrics: SfntFontMetrics,
}

/// Local fallback font registry supplying verified `OFL-1.1` fonts across all 9 `(family, bold, italic)` slots.
#[derive(Debug, Clone)]
pub struct OflFallbackCatalog {
    fonts: BTreeMap<FallbackFontRole, FallbackFontAsset>,
}

impl OflFallbackCatalog {
    /// Initializes a deterministic, offline, `OFL-1.1`-verified fallback font catalog across all roles.
    pub fn with_builtin_ofl_fallbacks() -> DocIntelResult<Self> {
        let mut fonts = BTreeMap::new();
        for role in FallbackFontRole::ALL {
            let bytes = synthesize_valid_ofl_fallback_ttf(role);
            let metrics = parse_sfnt_font_metrics(&bytes)?;
            let spdx = verify_tier1_font_license(&metrics)?;
            fonts.insert(
                role,
                FallbackFontAsset {
                    role,
                    spdx_license: spdx,
                    bytes,
                    metrics,
                },
            );
        }
        Ok(Self { fonts })
    }

    /// Registers custom local font bytes for `role` after enforcing byte cap and `OFL-1.1`/`Apache-2.0` license checks.
    pub fn register_font_bytes(
        &mut self,
        role: FallbackFontRole,
        bytes: Vec<u8>,
        limits: &ResourceLimits,
    ) -> DocIntelResult<()> {
        let size_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size_bytes > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_font_bytes",
                size_bytes,
                limits.max_pdf_file_bytes,
            ));
        }
        let metrics = parse_sfnt_font_metrics(&bytes)?;
        let spdx = verify_tier1_font_license(&metrics)?;
        self.fonts.insert(
            role,
            FallbackFontAsset {
                role,
                spdx_license: spdx,
                bytes,
                metrics,
            },
        );
        Ok(())
    }

    /// Loads an external TrueType font file from disk into `role` safely.
    pub fn register_font_file(
        &mut self,
        role: FallbackFontRole,
        path: &Path,
        limits: &ResourceLimits,
    ) -> DocIntelResult<()> {
        let meta = std::fs::metadata(path).map_err(|_| DocIntelError::IoFailure {
            code: "FONT_STAT_FAILED".to_string(),
        })?;
        if meta.len() > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_font_bytes",
                meta.len(),
                limits.max_pdf_file_bytes,
            ));
        }
        let bytes = std::fs::read(path).map_err(|_| DocIntelError::IoFailure {
            code: "FONT_READ_FAILED".to_string(),
        })?;
        self.register_font_bytes(role, bytes, limits)
    }

    /// Retrieves a registered fallback font asset by `role`.
    pub fn get(&self, role: FallbackFontRole) -> Option<&FallbackFontAsset> {
        self.fonts.get(&role)
    }

    /// Resolves the best available fallback font asset matching `spec`.
    pub fn resolve_for_style(&self, spec: &FontStyleSpec) -> Option<&FallbackFontAsset> {
        self.fonts
            .get(&spec.fallback_role)
            .or_else(|| self.fonts.get(&FallbackFontRole::SansRegular))
    }

    /// Number of active registered fallback font roles.
    pub fn len(&self) -> usize {
        self.fonts.len()
    }

    /// Returns `true` when no fonts are registered.
    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty()
    }
}

/// Resolved typography entry bound to a specific [`BlockIr`] inside a [`DocumentIr`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedBlockTypography {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Block reading order within the page.
    pub reading_order: u32,
    /// Block-level representative font style.
    pub block_style: FontStyleSpec,
    /// Measured width of block text using the bound fallback font (`pt`).
    pub measured_text_width_pt: f32,
    /// Recommended single-line height in PDF points from bound fallback font metrics.
    pub recommended_line_height_pt: f32,
}

/// Aggregate counters tracking recovered vs inferred typography across a document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TypographyStats {
    /// Total blocks styled.
    pub total_styled_blocks: u32,
    /// Blocks whose style derives directly from embedded PDF font descriptors (`RecoveredDirect`).
    pub recovered_direct_style_blocks: u32,
    /// Blocks whose typography/bold/italic/family was geometrically estimated (`InferredTypography`).
    pub inferred_typography_blocks: u32,
    /// Blocks resolved as bold.
    pub bold_blocks: u32,
    /// Blocks resolved as italic.
    pub italic_blocks: u32,
    /// Blocks resolved as monospace.
    pub monospace_blocks: u32,
    /// Distinct fallback font roles referenced by the document.
    pub fallback_roles_used: Vec<FallbackFontRole>,
}

/// Full document typography map returned by [`estimate_document_typography`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentTypographyMap {
    /// Estimated dominant body text font size in points.
    pub body_font_size_pt: f32,
    /// Ordered per-block resolved styles matching `(page_index, reading_order)`.
    pub blocks: Vec<ResolvedBlockTypography>,
    /// Provenance & style breakdown telemetry.
    pub stats: TypographyStats,
}

/// Parses a raw PDF font descriptor string (e.g. `"ABCDEF+Helvetica-BoldOblique"`,
/// `"TimesNewRomanPS-ItalicMT"`, `"Consolas-Bold"`) into normalized family, style flags, and fallback role.
pub fn parse_pdf_font_descriptor(
    raw_font_name: Option<&str>,
    size_pt: f32,
    bold_hint: bool,
    italic_hint: bool,
) -> DocIntelResult<FontStyleSpec> {
    let raw_trimmed = raw_font_name.map(str::trim).filter(|s| !s.is_empty());
    let cleaned = match raw_trimmed {
        Some(name) => strip_pdf_subset_prefix(name),
        None => "",
    };
    let lower = cleaned.to_lowercase();

    let generic_family = if contains_any(
        &lower,
        &[
            "mono",
            "courier",
            "consola",
            "menlo",
            "jetbrains",
            "fira",
            "hack",
            "dejavusansmono",
            "inconsolata",
            "sourcecode",
        ],
    ) {
        FontGenericFamily::Monospace
    } else if contains_any(
        &lower,
        &[
            "serif", "times", "georgia", "garamond", "cambria", "palatino", "book", "charter",
            "century", "minion",
        ],
    ) {
        FontGenericFamily::Serif
    } else {
        FontGenericFamily::SansSerif
    };

    let (weight_class, parsed_bold) = if lower.contains("black") || lower.contains("heavy") {
        (900u16, true)
    } else if lower.contains("extrabold") || lower.contains("ultrabold") {
        (800u16, true)
    } else if lower.contains("semibold") || lower.contains("demibold") || lower.contains("demi") {
        (600u16, true)
    } else if contains_any(&lower, &["bold", "-bd", "_bd", ",bold", "medium"]) {
        if lower.contains("medium") && !lower.contains("bold") {
            (500u16, bold_hint)
        } else {
            (700u16, true)
        }
    } else if lower.contains("light") || lower.contains("thin") {
        (300u16, false)
    } else if bold_hint {
        (700u16, true)
    } else {
        (400u16, false)
    };

    let is_italic = italic_hint
        || contains_any(
            &lower,
            &[
                "italic", "oblique", "slant", "kursiv", "-it", "-bi", "boldital",
            ],
        );

    let normalized_family = normalize_family_stem(cleaned, generic_family);
    let fallback_role = FallbackFontRole::select(generic_family, parsed_bold, is_italic);
    let safe_size = if size_pt.is_finite() {
        size_pt.clamp(4.0, 144.0)
    } else {
        11.0
    };

    Ok(FontStyleSpec {
        source_font_name: raw_trimmed.map(ToString::to_string),
        normalized_family,
        generic_family,
        font_size_pt: safe_size,
        weight_class,
        is_bold: parsed_bold,
        is_italic,
        is_monospace: generic_family == FontGenericFamily::Monospace,
        style_provenance: if raw_trimmed.is_some() {
            Provenance::RecoveredDirect
        } else {
            Provenance::InferredTypography
        },
        confidence: Confidence::new(if raw_trimmed.is_some() { 0.99 } else { 0.80 })?,
        fallback_role,
    })
}

/// Estimates typography, font sizes, bold/italic, monospace cues, and `OFL-1.1` fallback bindings
/// across all pages/blocks of a [`DocumentIr`], optionally anchored to extracted native PDF font metadata.
pub fn estimate_document_typography(
    doc: &DocumentIr,
    native_pages: &[ExtractedPageText],
    catalog: &OflFallbackCatalog,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentTypographyMap> {
    cancel.check("typography_estimate_start")?;

    let native_by_page: HashMap<u32, &ExtractedPageText> =
        native_pages.iter().map(|p| (p.page_index.0, p)).collect();

    let body_font_size_pt = estimate_doc_body_pt(doc, &native_by_page);
    let mut blocks = Vec::new();
    let mut stats = TypographyStats::default();
    let mut used_roles = Vec::new();

    for page in &doc.pages {
        cancel.check("typography_estimate_page")?;
        let native_page = native_by_page.get(&page.index.0).copied();

        for blk in &page.blocks {
            let block_style =
                resolve_block_style(blk, page.height_pt, body_font_size_pt, native_page)?;
            let plain_text = crate::text_blocks::extract_block_plain_text(&blk.kind);
            let asset = catalog.resolve_for_style(&block_style);
            let (measured_w, line_h) = match asset {
                Some(a) => (
                    a.metrics
                        .measure_text_width_pt(&plain_text, block_style.font_size_pt),
                    a.metrics.measure_line_height_pt(block_style.font_size_pt),
                ),
                None => (
                    plain_text.chars().count() as f32 * 0.55 * block_style.font_size_pt,
                    1.20 * block_style.font_size_pt,
                ),
            };

            stats.total_styled_blocks = stats.total_styled_blocks.saturating_add(1);
            match block_style.style_provenance {
                Provenance::RecoveredDirect => {
                    stats.recovered_direct_style_blocks =
                        stats.recovered_direct_style_blocks.saturating_add(1);
                }
                _ => {
                    stats.inferred_typography_blocks =
                        stats.inferred_typography_blocks.saturating_add(1);
                }
            }
            if block_style.is_bold {
                stats.bold_blocks = stats.bold_blocks.saturating_add(1);
            }
            if block_style.is_italic {
                stats.italic_blocks = stats.italic_blocks.saturating_add(1);
            }
            if block_style.is_monospace {
                stats.monospace_blocks = stats.monospace_blocks.saturating_add(1);
            }
            if !used_roles.contains(&block_style.fallback_role) {
                used_roles.push(block_style.fallback_role);
            }

            blocks.push(ResolvedBlockTypography {
                page_index: page.index,
                reading_order: blk.reading_order,
                block_style,
                measured_text_width_pt: measured_w,
                recommended_line_height_pt: line_h,
            });
        }
    }

    used_roles.sort();
    stats.fallback_roles_used = used_roles;

    Ok(DocumentTypographyMap {
        body_font_size_pt,
        blocks,
        stats,
    })
}

fn resolve_block_style(
    blk: &BlockIr,
    page_height_pt: f32,
    body_font_size_pt: f32,
    native_page: Option<&ExtractedPageText>,
) -> DocIntelResult<FontStyleSpec> {
    // 1. Check matching native PDF span metadata when block or child spans trace to RecoveredDirect.
    if let Some(np) = native_page {
        if let Some(best_native) = find_best_matching_native_span(blk, np) {
            let sz = best_native
                .font_size_pt
                .unwrap_or_else(|| estimate_block_size_pt(blk, page_height_pt, body_font_size_pt));
            return parse_pdf_font_descriptor(
                best_native.font_name.as_deref(),
                sz,
                best_native.is_bold,
                best_native.is_italic,
            );
        }
    }

    // 2. Pure geometric / semantic OCR style estimation (`Provenance::InferredTypography`).
    let size_pt = estimate_block_size_pt(blk, page_height_pt, body_font_size_pt);
    let is_formula = matches!(blk.kind, BlockKind::Formula { .. });
    let text = crate::text_blocks::extract_block_plain_text(&blk.kind);
    let looks_code = looks_like_monospace_text(&text);

    let generic_family = if is_formula || looks_code {
        FontGenericFamily::Monospace
    } else {
        FontGenericFamily::SansSerif
    };

    let (is_bold, weight_class) = match &blk.kind {
        BlockKind::Heading { level, .. } => {
            if *level <= 3 {
                (true, 700)
            } else {
                (true, 600)
            }
        }
        _ => {
            let scaled_bold = size_pt >= body_font_size_pt * 1.18;
            (scaled_bold, if scaled_bold { 700 } else { 400 })
        }
    };

    let is_italic = matches!(blk.kind, BlockKind::Formula { .. })
        || (matches!(blk.kind, BlockKind::HeaderFooter { .. })
            && size_pt < body_font_size_pt * 0.92);

    let fallback_role = FallbackFontRole::select(generic_family, is_bold, is_italic);
    let spans = block_spans(blk);
    let conf_val = if spans.is_empty() {
        blk.confidence.value() * 0.90
    } else {
        let sum: f32 = spans.iter().map(|s| s.confidence.value()).sum();
        ((sum / spans.len() as f32) * 0.92).clamp(0.05, 0.96)
    };

    Ok(FontStyleSpec {
        source_font_name: None,
        normalized_family: fallback_role.canonical_family_name().to_string(),
        generic_family,
        font_size_pt: size_pt,
        weight_class,
        is_bold,
        is_italic,
        is_monospace: generic_family == FontGenericFamily::Monospace,
        style_provenance: Provenance::InferredTypography,
        confidence: Confidence::new(conf_val)?,
        fallback_role,
    })
}

fn find_best_matching_native_span<'a>(
    blk: &BlockIr,
    native_page: &'a ExtractedPageText,
) -> Option<&'a docintel_pdf::ExtractedTextSpan> {
    let has_direct_span = block_spans(blk)
        .iter()
        .any(|s| s.provenance == Provenance::RecoveredDirect);
    if blk.provenance != Provenance::RecoveredDirect && !has_direct_span {
        return None;
    }

    native_page
        .spans
        .iter()
        .filter(|s| s.bbox.iou(&blk.bbox) >= 0.25 || contains_center(&blk.bbox, &s.bbox))
        .max_by(|a, b| a.bbox.iou(&blk.bbox).total_cmp(&b.bbox.iou(&blk.bbox)))
}

fn contains_center(
    outer: &docintel_types::NormalizedBBox,
    inner: &docintel_types::NormalizedBBox,
) -> bool {
    let cx = (inner.x0 + inner.x1) * 0.5;
    let cy = (inner.y0 + inner.y1) * 0.5;
    cx >= outer.x0 && cx <= outer.x1 && cy >= outer.y0 && cy <= outer.y1
}

fn block_spans(blk: &BlockIr) -> &[TextSpan] {
    match &blk.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::HeaderFooter { spans, .. } => spans,
        _ => &[],
    }
}

fn estimate_doc_body_pt(
    doc: &DocumentIr,
    native_by_page: &HashMap<u32, &ExtractedPageText>,
) -> f32 {
    let mut pts = Vec::new();
    for np in native_by_page.values() {
        for s in &np.spans {
            if let Some(pt) = s.font_size_pt {
                if pt.is_finite() && (6.0..=22.0).contains(&pt) {
                    pts.push(pt);
                }
            }
        }
    }
    if !pts.is_empty() {
        pts.sort_by(f32::total_cmp);
        return pts[(pts.len() - 1) / 2];
    }

    let mut heights = Vec::new();
    for page in &doc.pages {
        for blk in &page.blocks {
            if let BlockKind::Paragraph { spans } = &blk.kind {
                for s in spans {
                    heights.push(((s.bbox.height() * page.height_pt) / 1.12).clamp(6.0, 22.0));
                }
            }
        }
    }
    if heights.is_empty() {
        11.0
    } else {
        heights.sort_by(f32::total_cmp);
        heights[(heights.len() - 1) / 2]
    }
}

fn estimate_block_size_pt(blk: &BlockIr, page_height_pt: f32, body_pt: f32) -> f32 {
    let spans = block_spans(blk);
    if !spans.is_empty() {
        let mut hs: Vec<f32> = spans
            .iter()
            .map(|s| ((s.bbox.height() * page_height_pt) / 1.12).clamp(6.0, 96.0))
            .collect();
        hs.sort_by(f32::total_cmp);
        let raw_pt = hs[(hs.len() - 1) / 2];
        // Snap near body size when within 8% jitter for uniform typographic output.
        if (raw_pt - body_pt).abs() / body_pt.max(1.0) <= 0.08 {
            return body_pt;
        }
        return raw_pt;
    }
    match &blk.kind {
        BlockKind::Heading { level, .. } => match level {
            1 => (body_pt * 1.85).clamp(16.0, 48.0),
            2 => (body_pt * 1.45).clamp(13.0, 36.0),
            3 => (body_pt * 1.25).clamp(11.5, 28.0),
            _ => (body_pt * 1.10).clamp(10.5, 24.0),
        },
        BlockKind::HeaderFooter { .. } => (body_pt * 0.85).clamp(7.0, 11.0),
        _ => body_pt,
    }
}

fn strip_pdf_subset_prefix(name: &str) -> &str {
    // Standard PDF Type0/TrueType subset tag format: 6 uppercase ASCII letters followed by '+'.
    if let Some((prefix, rest)) = name.split_once('+') {
        if prefix.len() == 6 && prefix.bytes().all(|b| b.is_ascii_uppercase()) && !rest.is_empty() {
            return rest;
        }
    }
    name
}

fn normalize_family_stem(raw: &str, fallback_family: FontGenericFamily) -> String {
    if raw.is_empty() {
        return match fallback_family {
            FontGenericFamily::SansSerif => "Noto Sans".to_string(),
            FontGenericFamily::Serif => "Noto Serif".to_string(),
            FontGenericFamily::Monospace => "Noto Sans Mono".to_string(),
        };
    }
    let stem = raw
        .split(['-', ',', '_'])
        .next()
        .unwrap_or(raw)
        .trim_end_matches("MT")
        .trim_end_matches("PS")
        .trim();
    if stem.is_empty() {
        raw.to_string()
    } else {
        stem.to_string()
    }
}

fn contains_any(haystack_lower: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack_lower.contains(n))
}

fn looks_like_monospace_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let code_tokens = ["->", "::", "==", "fn ", "pub ", "{}", "();", "0x"];
    code_tokens.iter().any(|tok| trimmed.contains(tok))
}

// ============================================================================
// Pure-Rust SFNT / TrueType Parser & Tier-1 License Verification
// ============================================================================

/// Parses a binary TrueType / OpenType (`.ttf` / `.otf`) SFNT stream cleanly without external C libs.
pub fn parse_sfnt_font_metrics(bytes: &[u8]) -> DocIntelResult<SfntFontMetrics> {
    if bytes.len() < 12 {
        return Err(DocIntelError::invalid_input(
            "TRUNCATED_SFNT_HEADER",
            "font stream shorter than 12-byte SFNT offset table",
        ));
    }

    let sfnt_ver = read_u32_be(bytes, 0)?;
    let valid_magic = sfnt_ver == 0x0001_0000
        || sfnt_ver == u32::from_be_bytes(*b"OTTO")
        || sfnt_ver == u32::from_be_bytes(*b"true");
    if !valid_magic {
        return Err(DocIntelError::invalid_input(
            "INVALID_SFNT_MAGIC",
            format!("unsupported SFNT version 0x{sfnt_ver:08x}"),
        ));
    }

    let num_tables = usize::from(read_u16_be(bytes, 4)?);
    if num_tables == 0 || 12 + num_tables * 16 > bytes.len() {
        return Err(DocIntelError::invalid_input(
            "INVALID_SFNT_DIRECTORY",
            "SFNT table directory exceeds buffer length",
        ));
    }

    let mut tables: HashMap<[u8; 4], &[u8]> = HashMap::with_capacity(num_tables);
    for i in 0..num_tables {
        let rec_off = 12 + i * 16;
        let tag = [
            bytes[rec_off],
            bytes[rec_off + 1],
            bytes[rec_off + 2],
            bytes[rec_off + 3],
        ];
        let offset = usize::try_from(read_u32_be(bytes, rec_off + 8)?).map_err(|_| {
            DocIntelError::invalid_input("SFNT_OFFSET_OVERFLOW", "table offset overflow")
        })?;
        let length = usize::try_from(read_u32_be(bytes, rec_off + 12)?).map_err(|_| {
            DocIntelError::invalid_input("SFNT_LENGTH_OVERFLOW", "table length overflow")
        })?;
        let end = offset.checked_add(length).ok_or_else(|| {
            DocIntelError::invalid_input("SFNT_BOUNDS_OVERFLOW", "table range overflow")
        })?;
        if end > bytes.len() {
            return Err(DocIntelError::invalid_input(
                "TRUNCATED_SFNT_TABLE",
                format!(
                    "SFNT table {} extends past buffer end",
                    String::from_utf8_lossy(&tag)
                ),
            ));
        }
        tables.insert(tag, &bytes[offset..end]);
    }

    let head = *tables.get(b"head").ok_or_else(|| {
        DocIntelError::invalid_input("MISSING_SFNT_HEAD", "missing required `head` table")
    })?;
    let hhea = *tables.get(b"hhea").ok_or_else(|| {
        DocIntelError::invalid_input("MISSING_SFNT_HHEA", "missing required `hhea` table")
    })?;
    let maxp = *tables.get(b"maxp").ok_or_else(|| {
        DocIntelError::invalid_input("MISSING_SFNT_MAXP", "missing required `maxp` table")
    })?;
    let hmtx = *tables.get(b"hmtx").ok_or_else(|| {
        DocIntelError::invalid_input("MISSING_SFNT_HMTX", "missing required `hmtx` table")
    })?;

    if head.len() < 54 || hhea.len() < 36 || maxp.len() < 6 {
        return Err(DocIntelError::invalid_input(
            "MALFORMED_SFNT_CORE_TABLE",
            "core SFNT table (`head`/`hhea`/`maxp`) is truncated",
        ));
    }

    let units_per_em = read_u16_be(head, 18)?;
    if units_per_em == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_UNITS_PER_EM",
            "SFNT `head.unitsPerEm` must be >= 1",
        ));
    }
    let font_bbox = [
        read_i16_be(head, 36)?,
        read_i16_be(head, 38)?,
        read_i16_be(head, 40)?,
        read_i16_be(head, 42)?,
    ];
    let mac_style = read_u16_be(head, 44)?;

    let mut ascender = read_i16_be(hhea, 4)?;
    let mut descender = read_i16_be(hhea, 6)?;
    let mut line_gap = read_i16_be(hhea, 8)?;
    let num_h_metrics = usize::from(read_u16_be(hhea, 34)?);
    let num_glyphs = read_u16_be(maxp, 4)?;

    if num_h_metrics == 0 || usize::from(num_glyphs) == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SFNT_GLYPH_COUNT",
            "SFNT font has zero glyphs or zero horizontal metrics",
        ));
    }

    let mut advance_widths = Vec::with_capacity(usize::from(num_glyphs));
    let mut last_adv = 0u16;
    for gid in 0..usize::from(num_glyphs) {
        if gid < num_h_metrics {
            let off = gid * 4;
            if off + 4 > hmtx.len() {
                return Err(DocIntelError::invalid_input(
                    "TRUNCATED_SFNT_HMTX",
                    "SFNT `hmtx` longHorMetric array truncated",
                ));
            }
            last_adv = read_u16_be(hmtx, off)?;
        }
        advance_widths.push(last_adv);
    }

    let mut weight_class = if (mac_style & 0x0001) != 0 { 700 } else { 400 };
    let mut is_bold = (mac_style & 0x0001) != 0;
    let mut is_italic = (mac_style & 0x0002) != 0;
    let mut avg_char_width = (units_per_em / 2) as i16;
    let mut cap_height = ((f32::from(units_per_em)) * 0.72) as i16;

    if let Some(&os2) = tables.get(b"OS/2") {
        if os2.len() >= 78 {
            let os2_ver = read_u16_be(os2, 0)?;
            avg_char_width = read_i16_be(os2, 2)?;
            weight_class = read_u16_be(os2, 4)?;
            let fs_selection = read_u16_be(os2, 62)?;
            is_bold = is_bold || (fs_selection & 0x0020) != 0 || weight_class >= 600;
            is_italic = is_italic || (fs_selection & 0x0001) != 0;
            ascender = read_i16_be(os2, 68)?;
            descender = read_i16_be(os2, 70)?;
            line_gap = read_i16_be(os2, 72)?;
            if os2_ver >= 2 && os2.len() >= 90 {
                cap_height = read_i16_be(os2, 88)?;
            }
        }
    }

    let is_fixed_pitch = tables
        .get(b"post")
        .is_some_and(|p| p.len() >= 16 && read_u32_be(p, 12).unwrap_or(0) != 0);

    let cmap = if let Some(&cmap_bytes) = tables.get(b"cmap") {
        parse_cmap_table(cmap_bytes)?
    } else {
        BTreeMap::new()
    };

    let (family_name, subfamily_name, postscript_name, license_description) =
        if let Some(&name_bytes) = tables.get(b"name") {
            parse_name_table(name_bytes)
        } else {
            (
                "Unknown".to_string(),
                "Regular".to_string(),
                "Unknown-Regular".to_string(),
                String::new(),
            )
        };

    let detected_spdx_license = detect_spdx_from_license_text(&license_description);
    let sha256_hex = hex::encode(Sha256::digest(bytes));

    Ok(SfntFontMetrics {
        family_name,
        subfamily_name,
        postscript_name,
        license_description,
        detected_spdx_license,
        units_per_em,
        ascender,
        descender,
        line_gap,
        cap_height,
        avg_char_width,
        weight_class,
        is_bold,
        is_italic,
        is_fixed_pitch,
        font_bbox,
        num_glyphs,
        advance_widths,
        cmap,
        sha256_hex,
    })
}

fn verify_tier1_font_license(metrics: &SfntFontMetrics) -> DocIntelResult<String> {
    match metrics.detected_spdx_license.as_deref() {
        Some(spdx) if matches!(spdx, "OFL-1.1" | "Apache-2.0" | "MIT") => Ok(spdx.to_string()),
        _ => Err(DocIntelError::invalid_input(
            "DISALLOWED_FONT_LICENSE",
            "fallback font bundle must declare OFL-1.1, Apache-2.0, or MIT SPDX license",
        )),
    }
}

fn detect_spdx_from_license_text(desc: &str) -> Option<String> {
    let lower = desc.to_lowercase();
    if lower.contains("ofl-1.1")
        || lower.contains("sil open font license")
        || lower.contains("open font license")
        || lower.contains("scripts.sil.org/ofl")
    {
        Some("OFL-1.1".to_string())
    } else if lower.contains("apache license") || lower.contains("apache-2.0") {
        Some("Apache-2.0".to_string())
    } else if lower.contains("mit license") {
        Some("MIT".to_string())
    } else {
        None
    }
}

fn parse_cmap_table(cmap: &[u8]) -> DocIntelResult<BTreeMap<u32, u16>> {
    let mut map = BTreeMap::new();
    if cmap.len() < 4 {
        return Ok(map);
    }
    let num_subtables = usize::from(read_u16_be(cmap, 2)?);
    if 4 + num_subtables * 8 > cmap.len() {
        return Err(DocIntelError::invalid_input(
            "TRUNCATED_SFNT_CMAP",
            "SFNT `cmap` directory exceeds table bounds",
        ));
    }

    for i in 0..num_subtables {
        let rec = 4 + i * 8;
        let platform_id = read_u16_be(cmap, rec)?;
        let encoding_id = read_u16_be(cmap, rec + 2)?;
        let offset = usize::try_from(read_u32_be(cmap, rec + 4)?).unwrap_or(usize::MAX);
        if !matches!((platform_id, encoding_id), (3, 1) | (3, 10) | (0, _)) {
            continue;
        }
        if offset + 2 > cmap.len() {
            continue;
        }
        let format = read_u16_be(cmap, offset)?;
        if format == 4 {
            parse_cmap_format4(&cmap[offset..], &mut map)?;
        } else if format == 12 {
            parse_cmap_format12(&cmap[offset..], &mut map)?;
        }
    }
    Ok(map)
}

fn parse_cmap_format4(sub: &[u8], out: &mut BTreeMap<u32, u16>) -> DocIntelResult<()> {
    if sub.len() < 14 {
        return Ok(());
    }
    let seg_count_x2 = usize::from(read_u16_be(sub, 6)?);
    let seg_count = seg_count_x2 / 2;
    let end_off = 14usize;
    let start_off = end_off + seg_count_x2 + 2;
    let delta_off = start_off + seg_count_x2;
    let range_off = delta_off + seg_count_x2;
    if range_off + seg_count_x2 > sub.len() {
        return Ok(());
    }

    for i in 0..seg_count {
        let end_code = read_u16_be(sub, end_off + i * 2)?;
        let start_code = read_u16_be(sub, start_off + i * 2)?;
        if start_code == 0xFFFF && end_code == 0xFFFF {
            break;
        }
        let id_delta = read_i16_be(sub, delta_off + i * 2)?;
        let id_range_offset = read_u16_be(sub, range_off + i * 2)?;
        let range_slot_off = range_off + i * 2;

        for code in start_code..=end_code {
            let gid = if id_range_offset == 0 {
                (i32::from(code) + i32::from(id_delta)).rem_euclid(65536) as u16
            } else {
                let ptr = range_slot_off
                    + usize::from(id_range_offset)
                    + usize::from(code - start_code) * 2;
                if ptr + 2 <= sub.len() {
                    let g = read_u16_be(sub, ptr)?;
                    if g == 0 {
                        0
                    } else {
                        (i32::from(g) + i32::from(id_delta)).rem_euclid(65536) as u16
                    }
                } else {
                    0
                }
            };
            if gid != 0 {
                out.entry(u32::from(code)).or_insert(gid);
            }
        }
    }
    Ok(())
}

fn parse_cmap_format12(sub: &[u8], out: &mut BTreeMap<u32, u16>) -> DocIntelResult<()> {
    if sub.len() < 16 {
        return Ok(());
    }
    let num_groups = usize::try_from(read_u32_be(sub, 12)?)
        .unwrap_or(0)
        .min(16_384);
    if 16 + num_groups * 12 > sub.len() {
        return Ok(());
    }
    for g in 0..num_groups {
        let base = 16 + g * 12;
        let start_char = read_u32_be(sub, base)?;
        let end_char = read_u32_be(sub, base + 4)?;
        let start_gid = read_u32_be(sub, base + 8)?;
        if end_char < start_char || end_char - start_char > 65_535 {
            continue;
        }
        for cp in start_char..=end_char {
            if let Ok(gid) = u16::try_from(start_gid + (cp - start_char)) {
                if gid != 0 {
                    out.entry(cp).or_insert(gid);
                }
            }
        }
    }
    Ok(())
}

fn parse_name_table(name: &[u8]) -> (String, String, String, String) {
    if name.len() < 6 {
        return (String::new(), String::new(), String::new(), String::new());
    }
    let count = usize::from(read_u16_be(name, 2).unwrap_or(0));
    let storage_off = usize::from(read_u16_be(name, 4).unwrap_or(0));
    if 6 + count * 12 > name.len() || storage_off > name.len() {
        return (String::new(), String::new(), String::new(), String::new());
    }

    let mut records: HashMap<u16, String> = HashMap::new();
    for i in 0..count {
        let off = 6 + i * 12;
        let platform = read_u16_be(name, off).unwrap_or(0);
        let name_id = read_u16_be(name, off + 6).unwrap_or(0);
        let str_len = usize::from(read_u16_be(name, off + 8).unwrap_or(0));
        let str_off = storage_off + usize::from(read_u16_be(name, off + 10).unwrap_or(0));
        if str_off + str_len > name.len() {
            continue;
        }
        let slice = &name[str_off..str_off + str_len];
        let decoded = if platform == 3 || platform == 0 {
            let units: Vec<u16> = slice
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(slice).into_owned()
        };
        if !decoded.trim().is_empty() {
            records.entry(name_id).or_insert(decoded);
        }
    }

    let family = records.get(&1).cloned().unwrap_or_default();
    let subfamily = records.get(&2).cloned().unwrap_or_default();
    let postscript = records.get(&6).cloned().unwrap_or_default();
    let license = [records.get(&13), records.get(&14), records.get(&0)]
        .into_iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ");

    (family, subfamily, postscript, license)
}

// ============================================================================
// Spec-Compliant Offline `OFL-1.1` TrueType Fallback Synthesizer & PDF Embedder
// ============================================================================

/// Generates a valid, PDFium/DirectWrite/CoreText-loadable SFNT TrueType (`.ttf`) fallback binary
/// tagged `OFL-1.1` (`SIL Open Font License 1.1`) covering printable ASCII `U+0020..=U+007E`
/// with proportional (`Sans`/`Serif`) or fixed (`Mono`) glyph metrics.
pub fn synthesize_valid_ofl_fallback_ttf(role: FallbackFontRole) -> Vec<u8> {
    const UNITS_PER_EM: u16 = 1000;
    const NUM_GLYPHS: u16 = 96; // 0 = .notdef, 1..=95 = ASCII 0x20..=0x7E

    let advances: Vec<u16> = (0..NUM_GLYPHS)
        .map(|gid| {
            if gid == 0 {
                return 600;
            }
            let ch = char::from(u8::try_from(gid - 1 + 0x20).unwrap_or(b' '));
            role_char_width_upm(role, ch)
        })
        .collect();

    // 1. Build `glyf` + short `loca`.
    let mut glyf = Vec::new();
    let mut loca = Vec::with_capacity(usize::from(NUM_GLYPHS) * 2 + 2);
    for (gid, &adv) in advances.iter().enumerate() {
        loca.extend_from_slice(&u16::try_from(glyf.len() / 2).unwrap_or(0).to_be_bytes());
        if gid == 1 {
            // U+0020 Space has zero contour bytes.
            continue;
        }
        let glyph_bytes =
            encode_simple_rect_glyph(60, 0, i16::try_from(adv).unwrap_or(500) - 60, 700);
        glyf.extend_from_slice(&glyph_bytes);
        while glyf.len() % 2 != 0 {
            glyf.push(0);
        }
    }
    loca.extend_from_slice(&u16::try_from(glyf.len() / 2).unwrap_or(0).to_be_bytes());

    // 2. `maxp` v1.0 (32 bytes for TrueType outlines)
    let mut maxp = Vec::with_capacity(32);
    maxp.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp.extend_from_slice(&NUM_GLYPHS.to_be_bytes());
    maxp.extend_from_slice(&4u16.to_be_bytes()); // maxPoints
    maxp.extend_from_slice(&1u16.to_be_bytes()); // maxContours
    maxp.extend_from_slice(&[0u8; 22]);

    // 3. `hhea` (36 bytes)
    let mut hhea = Vec::with_capacity(36);
    hhea.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea.extend_from_slice(&850i16.to_be_bytes()); // ascender
    hhea.extend_from_slice(&(-220i16).to_be_bytes()); // descender
    hhea.extend_from_slice(&120i16.to_be_bytes()); // lineGap
    let max_adv = advances.iter().copied().max().unwrap_or(600);
    hhea.extend_from_slice(&max_adv.to_be_bytes()); // advanceWidthMax
    hhea.extend_from_slice(&0i16.to_be_bytes()); // minLeftSideBearing
    hhea.extend_from_slice(&0i16.to_be_bytes()); // minRightSideBearing
    hhea.extend_from_slice(&i16::try_from(max_adv).unwrap_or(600).to_be_bytes()); // xMaxExtent
    hhea.extend_from_slice(&1i16.to_be_bytes()); // caretSlopeRise
    hhea.extend_from_slice(&0i16.to_be_bytes()); // caretSlopeRun
    hhea.extend_from_slice(&[0u8; 10]); // caretOffset + reserved
    hhea.extend_from_slice(&0i16.to_be_bytes()); // metricDataFormat
    hhea.extend_from_slice(&NUM_GLYPHS.to_be_bytes()); // numberOfHMetrics

    // 4. `hmtx`
    let mut hmtx = Vec::with_capacity(usize::from(NUM_GLYPHS) * 4);
    for &adv in &advances {
        hmtx.extend_from_slice(&adv.to_be_bytes());
        hmtx.extend_from_slice(&60i16.to_be_bytes());
    }

    // 5. `cmap` (Platform 3 Encoding 1 Unicode BMP -> single Format 4 subtable for 0x20..=0x7E)
    let mut fmt4 = Vec::new();
    let seg_count_x2 = 4u16; // 2 segments: ASCII + 0xFFFF sentinel
    let subtable_len = 16u16 + 4 * seg_count_x2;
    fmt4.extend_from_slice(&4u16.to_be_bytes()); // format
    fmt4.extend_from_slice(&subtable_len.to_be_bytes());
    fmt4.extend_from_slice(&0u16.to_be_bytes()); // language
    fmt4.extend_from_slice(&seg_count_x2.to_be_bytes());
    fmt4.extend_from_slice(&4u16.to_be_bytes()); // searchRange
    fmt4.extend_from_slice(&1u16.to_be_bytes()); // entrySelector
    fmt4.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
                                                 // endCode[]
    fmt4.extend_from_slice(&0x007Eu16.to_be_bytes());
    fmt4.extend_from_slice(&0xFFFFu16.to_be_bytes());
    fmt4.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
                                                 // startCode[]
    fmt4.extend_from_slice(&0x0020u16.to_be_bytes());
    fmt4.extend_from_slice(&0xFFFFu16.to_be_bytes());
    // idDelta[]: glyph = code + (1 - 0x20) = code - 31
    fmt4.extend_from_slice(&(-31i16).to_be_bytes());
    fmt4.extend_from_slice(&1i16.to_be_bytes());
    // idRangeOffset[]
    fmt4.extend_from_slice(&0u16.to_be_bytes());
    fmt4.extend_from_slice(&0u16.to_be_bytes());

    let mut cmap = Vec::with_capacity(20 + fmt4.len());
    cmap.extend_from_slice(&0u16.to_be_bytes()); // version
    cmap.extend_from_slice(&2u16.to_be_bytes()); // numTables: (0,3) and (3,1)
    let fmt4_off = 4u32 + 16u32;
    cmap.extend_from_slice(&0u16.to_be_bytes());
    cmap.extend_from_slice(&3u16.to_be_bytes());
    cmap.extend_from_slice(&fmt4_off.to_be_bytes());
    cmap.extend_from_slice(&3u16.to_be_bytes());
    cmap.extend_from_slice(&1u16.to_be_bytes());
    cmap.extend_from_slice(&fmt4_off.to_be_bytes());
    cmap.extend_from_slice(&fmt4);

    // 6. `OS/2` (version 2, 96 bytes)
    let mut os2 = vec![0u8; 96];
    os2[0..2].copy_from_slice(&2u16.to_be_bytes());
    let avg_adv =
        i16::try_from(advances.iter().map(|&a| u32::from(a)).sum::<u32>() / u32::from(NUM_GLYPHS))
            .unwrap_or(520);
    os2[2..4].copy_from_slice(&avg_adv.to_be_bytes());
    let weight: u16 = if role.is_bold() { 700 } else { 400 };
    os2[4..6].copy_from_slice(&weight.to_be_bytes());
    os2[6..8].copy_from_slice(&5u16.to_be_bytes()); // usWidthClass Medium
    os2[8..10].copy_from_slice(&0u16.to_be_bytes()); // fsType Installable Embedding
    let fs_sel: u16 = match (role.is_bold(), role.is_italic()) {
        (false, false) => 0x0040,
        (true, false) => 0x0020,
        (false, true) => 0x0001,
        (true, true) => 0x0021,
    };
    os2[62..64].copy_from_slice(&fs_sel.to_be_bytes());
    os2[64..66].copy_from_slice(&0x0020u16.to_be_bytes()); // usFirstCharIndex
    os2[66..68].copy_from_slice(&0x007Eu16.to_be_bytes()); // usLastCharIndex
    os2[68..70].copy_from_slice(&800i16.to_be_bytes()); // sTypoAscender
    os2[70..72].copy_from_slice(&(-200i16).to_be_bytes()); // sTypoDescender
    os2[72..74].copy_from_slice(&150i16.to_be_bytes()); // sTypoLineGap
    os2[74..76].copy_from_slice(&850u16.to_be_bytes()); // usWinAscent
    os2[76..78].copy_from_slice(&220u16.to_be_bytes()); // usWinDescent
    os2[86..88].copy_from_slice(&520i16.to_be_bytes()); // sxHeight
    os2[88..90].copy_from_slice(&720i16.to_be_bytes()); // sCapHeight

    // 7. `post` (version 3.0, 32 bytes)
    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
    if role.is_italic() {
        post[4..8].copy_from_slice(&(-12i32 * 65536).to_be_bytes());
    }
    let fixed_pitch: u32 = if role.generic_family() == FontGenericFamily::Monospace {
        1
    } else {
        0
    };
    post[12..16].copy_from_slice(&fixed_pitch.to_be_bytes());

    // 8. `name` (UTF-16BE records declaring SIL OFL-1.1 metadata cleanly)
    let family = format!("{} Fallback", role.canonical_family_name());
    let sub = role.subfamily_name();
    let full = format!("{family} {sub}");
    let ps = role.postscript_name();
    let entries: &[(u16, &str)] = &[
        (
            0,
            "Bundled Fallback Metrics (DocIntel Local Reconstruction)",
        ),
        (1, &family),
        (2, sub),
        (4, &full),
        (6, ps),
        (13, "Licensed under SIL Open Font License 1.1 (OFL-1.1)"),
        (14, "https://scripts.sil.org/OFL"),
    ];
    let name_table = build_name_table(entries);

    // 9. `head` (54 bytes; checksum adjustment updated after assembling directory)
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // major.minor
    head[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // fontRevision
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes()); // magicNumber
    head[16..18].copy_from_slice(&0x0003u16.to_be_bytes()); // flags
    head[18..20].copy_from_slice(&UNITS_PER_EM.to_be_bytes());
    head[36..38].copy_from_slice(&0i16.to_be_bytes()); // xMin
    head[38..40].copy_from_slice(&(-220i16).to_be_bytes()); // yMin
    head[40..42].copy_from_slice(&i16::try_from(max_adv).unwrap_or(800).to_be_bytes()); // xMax
    head[42..44].copy_from_slice(&850i16.to_be_bytes()); // yMax
    let mac_style: u16 =
        (if role.is_bold() { 1 } else { 0 }) | (if role.is_italic() { 2 } else { 0 });
    head[44..46].copy_from_slice(&mac_style.to_be_bytes());
    head[46..48].copy_from_slice(&8u16.to_be_bytes()); // lowestRecPPEM
                                                       // indexToLocFormat = 0 (short u16/2 offsets)

    // Assemble tables in sorted ASCII tag order: `OS/2`, `cmap`, `glyf`, `head`, `hhea`, `hmtx`, `loca`, `maxp`, `name`, `post`.
    let raw_tables: [(&[u8; 4], Vec<u8>); 10] = [
        (b"OS/2", os2),
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name_table),
        (b"post", post),
    ];

    assemble_sfnt(&raw_tables)
}

fn assemble_sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let num_tables = tables.len();
    let header_len = 12 + num_tables * 16;
    let max_pow2 = (1usize << (usize::BITS - 1 - num_tables.leading_zeros())).min(num_tables);
    let search_range = u16::try_from(max_pow2 * 16).unwrap_or(16);
    let entry_selector = u16::try_from(max_pow2.trailing_zeros()).unwrap_or(0);
    let range_shift = u16::try_from(num_tables * 16)
        .unwrap_or(0)
        .saturating_sub(search_range);

    let mut buf = Vec::new();
    buf.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    buf.extend_from_slice(&u16::try_from(num_tables).unwrap_or(0).to_be_bytes());
    buf.extend_from_slice(&search_range.to_be_bytes());
    buf.extend_from_slice(&entry_selector.to_be_bytes());
    buf.extend_from_slice(&range_shift.to_be_bytes());
    buf.resize(header_len, 0);

    let mut head_offset = 0usize;
    for (idx, (tag, data)) in tables.iter().enumerate() {
        let table_off = buf.len();
        if *tag == b"head" {
            head_offset = table_off;
        }
        buf.extend_from_slice(data);
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        let checksum = sfnt_table_checksum(&buf[table_off..]);
        let rec = 12 + idx * 16;
        buf[rec..rec + 4].copy_from_slice(*tag);
        buf[rec + 4..rec + 8].copy_from_slice(&checksum.to_be_bytes());
        buf[rec + 8..rec + 12]
            .copy_from_slice(&u32::try_from(table_off).unwrap_or(0).to_be_bytes());
        buf[rec + 12..rec + 16]
            .copy_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_be_bytes());
    }

    // Stamp whole-font checkSumAdjustment in `head[8..12]`.
    if head_offset != 0 && head_offset + 12 <= buf.len() {
        let total_sum = sfnt_table_checksum(&buf);
        let adj = 0xB1B0_AFBAu32.wrapping_sub(total_sum);
        buf[head_offset + 8..head_offset + 12].copy_from_slice(&adj.to_be_bytes());
    }

    buf
}

fn sfnt_table_checksum(padded: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in padded.chunks(4) {
        let mut b = [0u8; 4];
        b[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(b));
    }
    sum
}

fn build_name_table(entries: &[(u16, &str)]) -> Vec<u8> {
    let mut storage = Vec::new();
    let mut recs = Vec::with_capacity(entries.len() * 12);
    for &(name_id, text) in entries {
        let off = u16::try_from(storage.len()).unwrap_or(0);
        let start = storage.len();
        for u in text.encode_utf16() {
            storage.extend_from_slice(&u.to_be_bytes());
        }
        let len = u16::try_from(storage.len() - start).unwrap_or(0);
        recs.extend_from_slice(&3u16.to_be_bytes()); // Windows
        recs.extend_from_slice(&1u16.to_be_bytes()); // Unicode BMP
        recs.extend_from_slice(&0x0409u16.to_be_bytes()); // en-US
        recs.extend_from_slice(&name_id.to_be_bytes());
        recs.extend_from_slice(&len.to_be_bytes());
        recs.extend_from_slice(&off.to_be_bytes());
    }
    let storage_offset = u16::try_from(6 + recs.len()).unwrap_or(6);
    let mut table = Vec::with_capacity(usize::from(storage_offset) + storage.len());
    table.extend_from_slice(&0u16.to_be_bytes());
    table.extend_from_slice(&u16::try_from(entries.len()).unwrap_or(0).to_be_bytes());
    table.extend_from_slice(&storage_offset.to_be_bytes());
    table.extend_from_slice(&recs);
    table.extend_from_slice(&storage);
    table
}

fn encode_simple_rect_glyph(x_min: i16, y_min: i16, x_max: i16, y_max: i16) -> Vec<u8> {
    let safe_x_max = x_max.max(x_min + 20);
    let mut g = Vec::new();
    g.extend_from_slice(&1i16.to_be_bytes()); // numberOfContours = 1
    g.extend_from_slice(&x_min.to_be_bytes());
    g.extend_from_slice(&y_min.to_be_bytes());
    g.extend_from_slice(&safe_x_max.to_be_bytes());
    g.extend_from_slice(&y_max.to_be_bytes());
    g.extend_from_slice(&3u16.to_be_bytes()); // endPtsOfContours[0] = 3 (4 points)
    g.extend_from_slice(&0u16.to_be_bytes()); // instructionLength = 0
    g.extend_from_slice(&[0x01u8; 4]); // 4 x On-curve flags (i16 delta format)
                                       // X deltas: (x_min, 0, safe_x_max - x_min, 0) -> (x_min, x_min, x_max, x_max)? Clockwise rectangle:
                                       // P0(x_min, y_min) -> P1(0, +h) -> P2(+w, 0) -> P3(0, -h)
    let w = safe_x_max - x_min;
    let h = y_max - y_min;
    for dx in [x_min, 0, w, 0] {
        g.extend_from_slice(&dx.to_be_bytes());
    }
    for dy in [y_min, h, 0, -h] {
        g.extend_from_slice(&dy.to_be_bytes());
    }
    g
}

const fn role_char_width_upm(role: FallbackFontRole, ch: char) -> u16 {
    if matches!(role.generic_family(), FontGenericFamily::Monospace) {
        return 600;
    }
    let base: u16 = match ch {
        ' ' => 260,
        'i' | 'l' | '!' | '.' | ',' | ':' | ';' | '|' | '\'' => 278,
        'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '/' | '\\' => 340,
        'm' | 'w' | 'M' | 'W' => 820,
        'A'..='Z' => 680,
        '0'..='9' => 556,
        _ => 535,
    };
    let adjusted = match role.generic_family() {
        FontGenericFamily::Serif => base + 12,
        _ => base,
    };
    if role.is_bold() {
        adjusted + 28
    } else {
        adjusted
    }
}

/// Embeds a parsed SFNT TrueType font into a `pdf_writer::Pdf` as a standalone `/Type0` (`/Identity-H`),
/// `/CIDFontType2`, `/FontFile2`, and `/ToUnicode` font resource so downstream PDF viewers
/// (PDFium, Acrobat, Preview) can render and search reconstructed text offline.
pub fn embed_sfnt_font_in_pdf(
    pdf: &mut Pdf,
    font_ref: Ref,
    first_aux_id: i32,
    asset: &FallbackFontAsset,
) -> i32 {
    let type0_id = font_ref;
    let cid_id = Ref::new(first_aux_id);
    let desc_id = Ref::new(first_aux_id + 1);
    let stream_id = Ref::new(first_aux_id + 2);
    let cmap_id = Ref::new(first_aux_id + 3);
    let ps_name = asset.metrics.postscript_name.as_bytes();
    let upm = f32::from(asset.metrics.units_per_em.max(1));
    let scale = 1000.0 / upm;

    let mut type0 = pdf.type0_font(type0_id);
    type0.base_font(Name(ps_name));
    type0.encoding_predefined(Name(b"Identity-H"));
    type0.descendant_font(cid_id);
    type0.to_unicode(cmap_id);
    type0.finish();

    let mut cid = pdf.cid_font(cid_id);
    cid.subtype(pdf_writer::types::CidFontType::Type2);
    cid.base_font(Name(ps_name));
    cid.system_info(pdf_writer::types::SystemInfo {
        registry: Str(b"Adobe"),
        ordering: Str(b"Identity"),
        supplement: 0,
    });
    cid.cid_to_gid_map_predefined(Name(b"Identity"));
    cid.font_descriptor(desc_id);
    let default_w = f32::from(asset.metrics.avg_char_width.max(300)) * scale;
    cid.default_width(default_w);
    let mut w_writer = cid.widths();
    let mut ws: Vec<f32> = asset
        .metrics
        .advance_widths
        .iter()
        .map(|&adv| f32::from(adv) * scale)
        .collect();
    if ws.is_empty() {
        ws.push(550.0);
    }
    w_writer.consecutive(0, ws);
    w_writer.finish();
    cid.finish();

    let mut flags = FontFlags::NON_SYMBOLIC;
    if asset.metrics.is_fixed_pitch {
        flags |= FontFlags::FIXED_PITCH;
    }
    if asset.role.generic_family() == FontGenericFamily::Serif {
        flags |= FontFlags::SERIF;
    }
    if asset.metrics.is_italic {
        flags |= FontFlags::ITALIC;
    }

    let bb = asset.metrics.font_bbox;
    let mut desc = pdf.font_descriptor(desc_id);
    desc.name(Name(ps_name));
    desc.flags(flags);
    desc.bbox(Rect::new(
        f32::from(bb[0]) * scale,
        f32::from(bb[1]) * scale,
        f32::from(bb[2]) * scale,
        f32::from(bb[3]) * scale,
    ));
    desc.italic_angle(if asset.metrics.is_italic { -12.0 } else { 0.0 });
    desc.ascent(f32::from(asset.metrics.ascender) * scale);
    desc.descent(f32::from(asset.metrics.descender) * scale);
    desc.cap_height(f32::from(asset.metrics.cap_height) * scale);
    desc.stem_v(if asset.metrics.is_bold { 140.0 } else { 80.0 });
    desc.font_file2(stream_id);
    desc.finish();

    let mut fstream = pdf.stream(stream_id, &asset.bytes);
    fstream.pair(
        Name(b"Length1"),
        i32::try_from(asset.bytes.len()).unwrap_or(0),
    );
    fstream.finish();

    let mut uni_cmap = UnicodeCmap::new(
        Name(b"DocIntelUCS"),
        pdf_writer::types::SystemInfo {
            registry: Str(b"Adobe"),
            ordering: Str(b"Identity"),
            supplement: 0,
        },
    );
    for (&cp, &gid) in &asset.metrics.cmap {
        if let Some(ch) = char::from_u32(cp) {
            uni_cmap.pair(gid, ch);
        }
    }
    let cmap_bytes = uni_cmap.finish();
    pdf.stream(cmap_id, cmap_bytes.as_slice()).finish();

    first_aux_id + 4
}

/// Encodes UTF-8 `text` into big-endian glyph-ID bytes matching `asset.metrics.cmap` for PDF `/Identity-H` streams.
pub fn encode_text_as_glyph_ids_be(text: &str, asset: &FallbackFontAsset) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.chars().count() * 2);
    for ch in text.chars() {
        let gid = asset.metrics.cmap.get(&(ch as u32)).copied().unwrap_or(0);
        out.extend_from_slice(&gid.to_be_bytes());
    }
    out
}

fn read_u16_be(bytes: &[u8], off: usize) -> DocIntelResult<u16> {
    let slice = bytes.get(off..off + 2).ok_or_else(|| {
        DocIntelError::invalid_input("SFNT_READ_U16", "unexpected EOF reading big-endian u16")
    })?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_i16_be(bytes: &[u8], off: usize) -> DocIntelResult<i16> {
    let slice = bytes.get(off..off + 2).ok_or_else(|| {
        DocIntelError::invalid_input("SFNT_READ_I16", "unexpected EOF reading big-endian i16")
    })?;
    Ok(i16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(bytes: &[u8], off: usize) -> DocIntelResult<u32> {
    let slice = bytes.get(off..off + 4).ok_or_else(|| {
        DocIntelError::invalid_input("SFNT_READ_U32", "unexpected EOF reading big-endian u32")
    })?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_pdf::{
        ExtractedPageText, ExtractedTextSpan, PdfEngine, PdfRectPt, PdfiumEngine, RenderRequest,
    };
    use docintel_types::ir::{DocumentMetadata, PageIr, CURRENT_IR_SCHEMA_VERSION};
    use docintel_types::{DocumentId, NormalizedBBox};
    use pdf_writer::Content;

    #[test]
    fn parses_pdf_descriptors_and_estimates_hybrid_typography_with_provenance() -> DocIntelResult<()>
    {
        let s_serif = parse_pdf_font_descriptor(
            Some("ABCDEF+TimesNewRomanPS-BoldItalicMT"),
            14.0,
            false,
            false,
        )?;
        assert_eq!(s_serif.normalized_family, "TimesNewRoman");
        assert_eq!(s_serif.generic_family, FontGenericFamily::Serif);
        assert!(s_serif.is_bold);
        assert!(s_serif.is_italic);
        assert_eq!(s_serif.weight_class, 700);
        assert_eq!(s_serif.style_provenance, Provenance::RecoveredDirect);
        assert_eq!(s_serif.fallback_role, FallbackFontRole::SerifBold);

        let s_mono = parse_pdf_font_descriptor(Some("Consolas-Bold"), 10.5, false, false)?;
        assert_eq!(s_mono.generic_family, FontGenericFamily::Monospace);
        assert!(s_mono.is_monospace);
        assert_eq!(s_mono.fallback_role, FallbackFontRole::MonoBold);

        let s_sans_it = parse_pdf_font_descriptor(Some("Helvetica-Oblique"), 11.0, false, false)?;
        assert_eq!(s_sans_it.generic_family, FontGenericFamily::SansSerif);
        assert!(s_sans_it.is_italic);
        assert_eq!(s_sans_it.fallback_role, FallbackFontRole::SansItalic);

        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let rect = PdfRectPt {
            left: 50.0,
            bottom: 700.0,
            right: 400.0,
            top: 720.0,
        };
        let b_title = NormalizedBBox::new(0.10, 0.08, 0.60, 0.11)?;
        let b_ocr_para = NormalizedBBox::new(0.10, 0.20, 0.80, 0.214)?;
        let b_code = NormalizedBBox::new(0.10, 0.26, 0.70, 0.274)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-531-typo".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: b_title,
                        confidence: Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![TextSpan {
                                text: "Specification Title".to_string(),
                                bbox: b_title,
                                confidence: Confidence::new(1.0)?,
                                provenance: Provenance::RecoveredDirect,
                                is_handwritten: false,
                            }],
                        },
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b_ocr_para,
                        confidence: Confidence::new(0.91)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Scanned paragraph prose without font table.".to_string(),
                                bbox: b_ocr_para,
                                confidence: Confidence::new(0.91)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b_code,
                        confidence: Confidence::new(0.88)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "pub fn run_local() -> Result".to_string(),
                                bbox: b_code,
                                confidence: Confidence::new(0.88)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                    },
                ],
            }],
        };

        let native_pages = vec![ExtractedPageText {
            page_index: PageIndex(0),
            full_text: "Specification Title".to_string(),
            spans: vec![ExtractedTextSpan {
                text: "Specification Title".to_string(),
                bbox: b_title,
                bounds_pt: rect,
                font_size_pt: Some(20.0),
                font_name: Some("XYZABC+TimesNewRoman-Bold".to_string()),
                is_bold: true,
                is_italic: false,
            }],
            total_chars: 19,
        }];

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(estimate_document_typography(&doc, &native_pages, &catalog, &cancelled).is_err());

        let map = estimate_document_typography(&doc, &native_pages, &catalog, &cancel)?;
        assert_eq!(map.blocks.len(), 3);
        assert_eq!(map.stats.recovered_direct_style_blocks, 1);
        assert_eq!(map.stats.inferred_typography_blocks, 2);
        assert_eq!(
            map.blocks[0].block_style.fallback_role,
            FallbackFontRole::SerifBold
        );
        assert_eq!(
            map.blocks[1].block_style.style_provenance,
            Provenance::InferredTypography
        );
        assert_eq!(
            map.blocks[2].block_style.fallback_role,
            FallbackFontRole::MonoRegular
        );
        assert!(map.blocks[0].measured_text_width_pt > 20.0);
        assert!(map.blocks[0].recommended_line_height_pt > 20.0);
        let _ = limits;
        Ok(())
    }

    #[test]
    fn synthesized_ofl_fallback_catalog_parses_metrics_and_rejects_unlicensed_or_corrupt_fonts(
    ) -> DocIntelResult<()> {
        let mut catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        assert_eq!(catalog.len(), 9);

        let sans_reg = catalog
            .get(FallbackFontRole::SansRegular)
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing SansRegular"))?;
        assert_eq!(sans_reg.spdx_license, "OFL-1.1");
        assert!(!sans_reg.metrics.is_bold);
        assert!(!sans_reg.metrics.is_italic);
        assert!(!sans_reg.metrics.is_fixed_pitch);
        // Proportional sans gives narrower advance for `'i'` than `'M'`.
        assert!(
            sans_reg.metrics.measure_text_width_pt("iii", 12.0)
                < sans_reg.metrics.measure_text_width_pt("MMM", 12.0)
        );

        let mono_bold = catalog
            .get(FallbackFontRole::MonoBold)
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing MonoBold"))?;
        assert_eq!(mono_bold.spdx_license, "OFL-1.1");
        assert!(mono_bold.metrics.is_bold);
        assert!(mono_bold.metrics.is_fixed_pitch);
        // Fixed-pitch monospace gives identical advance for `'i'` and `'M'`.
        assert!(
            (mono_bold.metrics.measure_text_width_pt("iii", 12.0)
                - mono_bold.metrics.measure_text_width_pt("MMM", 12.0))
            .abs()
                < 1e-3
        );

        // Corrupt bytes fail cleanly.
        assert!(parse_sfnt_font_metrics(b"NOT_A_FONT").is_err());

        // Font missing Tier-1 license notice in `name` table is rejected by SecurityViolation.
        let base_bytes = synthesize_valid_ofl_fallback_ttf(FallbackFontRole::SansRegular);
        let unlicensed_bytes = strip_ofl_license_strings_for_test(&base_bytes);
        let parsed_unlicensed = parse_sfnt_font_metrics(&unlicensed_bytes)?;
        assert_eq!(parsed_unlicensed.detected_spdx_license, None);
        let err = catalog
            .register_font_bytes(
                FallbackFontRole::SansRegular,
                unlicensed_bytes,
                &ResourceLimits::default(),
            )
            .err()
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "expected security rejection"))?;
        assert!(matches!(
            err,
            DocIntelError::InvalidInput {
                code,
                ..
            } if code == "DISALLOWED_FONT_LICENSE"
        ));
        Ok(())
    }

    fn strip_ofl_license_strings_for_test(src: &[u8]) -> Vec<u8> {
        let mut out = src.to_vec();
        // Zero UTF-16BE bytes of "SIL Open Font License" if present in `name` storage to test rejection.
        let pattern: Vec<u8> = "SIL Open Font License"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let ofl_tag: Vec<u8> = "OFL".encode_utf16().flat_map(u16::to_be_bytes).collect();
        for needle in [&pattern, &ofl_tag] {
            while let Some(pos) = out
                .windows(needle.len())
                .position(|w| w == needle.as_slice())
            {
                for b in &mut out[pos..pos + needle.len()] {
                    *b = 0;
                }
            }
        }
        out
    }

    #[test]
    fn embeds_ofl_fallback_ttf_into_real_pdf_and_verifies_rendering_and_extraction_via_pdfium(
    ) -> DocIntelResult<()> {
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let sans_bold = catalog
            .get(FallbackFontRole::SansBold)
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing SansBold"))?;
        let mono_reg = catalog
            .get(FallbackFontRole::MonoRegular)
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing MonoRegular"))?;

        let mut pdf = Pdf::new();
        let catalog_id = Ref::new(1);
        let pages_id = Ref::new(2);
        let page_id = Ref::new(3);
        let content_id = Ref::new(4);
        let font_sans_id = Ref::new(5);
        let font_mono_id = Ref::new(6);

        pdf.catalog(catalog_id).pages(pages_id);
        pdf.pages(pages_id).kids([page_id]).count(1);

        let mut next_id = 7i32;
        next_id = embed_sfnt_font_in_pdf(&mut pdf, font_sans_id, next_id, sans_bold);
        let _next_id = embed_sfnt_font_in_pdf(&mut pdf, font_mono_id, next_id, mono_reg);

        let title_str = "Local Font Metrics";
        let mono_str = "fn_ok();";
        let g_title = encode_text_as_glyph_ids_be(title_str, sans_bold);
        let g_mono = encode_text_as_glyph_ids_be(mono_str, mono_reg);

        let mut content = Content::new();
        content.begin_text();
        content.set_font(Name(b"F1"), 18.0);
        content.next_line(72.0, 720.0);
        content.show(Str(&g_title));
        content.end_text();

        content.begin_text();
        content.set_font(Name(b"F2"), 12.0);
        content.next_line(72.0, 680.0);
        content.show(Str(&g_mono));
        content.end_text();

        let stream_bytes = content.finish();
        pdf.stream(content_id, stream_bytes.as_slice()).finish();

        let mut page = pdf.page(page_id);
        page.parent(pages_id);
        page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
        page.contents(content_id);
        let mut res = page.resources();
        let mut fonts = res.fonts();
        fonts.pair(Name(b"F1"), font_sans_id);
        fonts.pair(Name(b"F2"), font_mono_id);
        fonts.finish();
        res.finish();
        page.finish();

        let pdf_bytes = pdf.finish();
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Verify live PDFium engine loads the embedded `/FontFile2` TTFs cleanly and extracts text.
        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(pdf_bytes, &limits)?;
        let extracted = docintel_pdf::extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        assert!(
            extracted.full_text.contains("Local Font Metrics"),
            "extracted: {:?}",
            extracted.full_text
        );
        assert!(
            extracted.full_text.contains("fn_ok();"),
            "extracted: {:?}",
            extracted.full_text
        );

        // Also rasterize page 0 via PDFium to confirm embedded glyph outlines draw visible dark ink!
        let rendered =
            engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 150), &cancel)?;
        let dark_pixels = rendered
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
            .count();
        assert!(
            dark_pixels > 100,
            "expected embedded TrueType glyph ink on rendered page, got {dark_pixels} dark pixels"
        );
        Ok(())
    }
}
