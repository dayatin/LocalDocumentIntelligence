//! Font metrics parser (SFNT/TrueType), typography/style inference, and `OFL-1.1` fallback font
//! bundling & PDF embedding (`REQ-REC-003`, `ADR-008`).
//!
//! Zero network dependencies permitted.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::Path;

use crate::ir_builder::is_figure_caption_text;
use crate::text_blocks::{
    extract_block_ir_plain_text, extract_block_lines, extract_block_plain_text,
    infer_list_nesting_level, is_caption_text, parse_list_marker, FontWeight, SpanWeightHint,
};
use docintel_image::{ImageBuffer, PixelFormat};
use docintel_pdf::ExtractedPageText;
use docintel_types::geometry::PageGeometryTransform;
use docintel_types::ir::{BlockIr, BlockKind, DocumentIr, PageIr, TextSpan};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, Provenance,
    ResourceLimits,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use pdf_writer::types::{FontFlags, UnicodeCmap};
use pdf_writer::{Filter, Finish, Name, Pdf, Rect, Ref, Str};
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
                "Roboto"
            }
            Self::SerifRegular | Self::SerifBold | Self::SerifItalic => "PT Serif",
            Self::MonoRegular | Self::MonoBold => "IBM Plex Mono",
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
            Self::SansRegular => "Roboto-Regular",
            Self::SansBold => "Roboto-Bold",
            Self::SansItalic => "Roboto-Italic",
            Self::SansBoldItalic => "Roboto-BoldItalic",
            Self::SerifRegular => "PTSerif-Regular",
            Self::SerifBold => "PTSerif-Bold",
            Self::SerifItalic => "PTSerif-Italic",
            Self::MonoRegular => "IBMPlexMono-Regular",
            Self::MonoBold => "IBMPlexMono-Bold",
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

    /// Derives a sibling fallback slot inside the same font family matching requested bold/italic flags.
    pub const fn with_style(self, bold: bool, italic: bool) -> Self {
        match self.generic_family() {
            FontGenericFamily::SansSerif => match (bold, italic) {
                (true, true) => Self::SansBoldItalic,
                (true, false) => Self::SansBold,
                (false, true) => Self::SansItalic,
                (false, false) => Self::SansRegular,
            },
            FontGenericFamily::Serif => match (bold, italic) {
                (true, _) => Self::SerifBold,
                (false, true) => Self::SerifItalic,
                (false, false) => Self::SerifRegular,
            },
            FontGenericFamily::Monospace => {
                if bold {
                    Self::MonoBold
                } else {
                    Self::MonoRegular
                }
            }
        }
    }
}

/// Canonical H1–H6 font scale derived cleanly from document `body_pt` (`7.1.1`).
#[must_use]
pub fn heading_font_size_pt(level: u8, body_pt: f32) -> f32 {
    let b = body_pt.clamp(8.0, 48.0);
    match level.clamp(1, 6) {
        1 => (b * 1.82).clamp(18.0, (b * 2.1).max(48.0)),
        2 => (b * 1.41).clamp(14.5, (b * 1.7).max(36.0)),
        3 => (b * 1.18).clamp(12.5, (b * 1.45).max(28.0)),
        4 => (b * 1.05).clamp(11.5, (b * 1.25).max(24.0)),
        5 => (b * 0.96).clamp(10.5, (b * 1.15).max(20.0)),
        _ => (b * 0.88).clamp(9.5, (b * 1.05).max(18.0)),
    }
}

/// Inline styled text fragment emitted identically by PDF and DOCX emitters (`7.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct InlineTextRun {
    /// UTF-8 fragment text preserving separating spaces when adjoining runs differ in style.
    pub text: String,
    /// Bundled fallback font role for this run.
    pub role: FallbackFontRole,
    /// True bold flag.
    pub is_bold: bool,
    /// True italic flag.
    pub is_italic: bool,
    /// Monospace flag.
    pub is_monospace: bool,
    /// Underline emphasis flag (`<u>...</u>` or hyperlinks `12.2.1`).
    pub is_underline: bool,
    /// Normalized sRGB ink color (`0.0..=1.0`).
    pub color_rgb: [f32; 3],
}

/// Resolved presentation attributes (font scale, list hanging marker, nesting level, and styled inline runs) for a block (`7.1.1`, `12.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedBlockPresentation {
    /// Block font size in PDF points.
    pub font_size_pt: f32,
    /// Primary fallback font role for block metrics and wrapping fallback.
    pub base_role: FallbackFontRole,
    /// Optional hanging list prefix (`"•"`, `"1."`, etc.) rendered at left margin before body indent.
    pub list_marker: Option<String>,
    /// Nested list depth (`0..=3`, zero for non-list blocks or top-level lists).
    pub list_level: u8,
    /// True when the block is a detected figure/table caption.
    pub is_caption: bool,
    /// Ordered inline styled runs ready for PDF and OOXML/HTML5 emission.
    pub runs: Vec<InlineTextRun>,
}

/// Canonical font size (pt) and bold weight for a table cell (`24.2.1`):
/// header cells (`row == 0`) lock to `0.95 * page_body_font_pt` (bold), and body cells
/// (`row > 0`) lock to `0.92 * page_body_font_pt` (regular).
#[must_use]
pub fn table_cell_font_style(page_body_font_pt: f32, row: u32) -> (f32, bool) {
    let base = if page_body_font_pt.is_finite() && page_body_font_pt > 1.0 {
        page_body_font_pt
    } else {
        11.0
    };
    if row == 0 {
        ((base * 0.95).clamp(4.0, 72.0), true)
    } else {
        ((base * 0.92).clamp(4.0, 72.0), false)
    }
}

/// Resolves semantic block styling directly from [`BlockIr`] (leveraging atomic [`BlockIr::lines`] and
/// nesting indentation) with exact parity across PDF, DOCX, and HTML5 (`12.2.1`).
#[must_use]
pub fn resolve_block_ir_presentation(
    blk: &BlockIr,
    typo: Option<&ResolvedBlockTypography>,
    col_left_norm: f32,
    body_pt: f32,
) -> ResolvedBlockPresentation {
    let mut pres = resolve_block_presentation_with_text(
        &blk.kind,
        &extract_block_ir_plain_text(blk),
        typo,
        body_pt,
    );
    if matches!(blk.kind, BlockKind::ListItem { .. }) {
        pres.list_level = infer_list_nesting_level(blk, col_left_norm);
    }
    pres
}

/// Resolves per-atomic-line styled inline runs when [`BlockIr::lines`] is populated, preserving
/// original line breaks alongside lead-in bold, italic caption/math, `<u>` underline, and inline code (`13.1.1`).
#[must_use]
pub fn resolve_block_ir_line_runs(
    blk: &BlockIr,
    pres: &ResolvedBlockPresentation,
) -> Option<Vec<Vec<InlineTextRun>>> {
    if blk.lines.is_empty() {
        return None;
    }
    if !matches!(
        blk.kind,
        BlockKind::Heading { .. }
            | BlockKind::Paragraph { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::HeaderFooter { .. }
    ) {
        return None;
    }
    let ink_body = pres
        .runs
        .first()
        .map(|r| r.color_rgb)
        .unwrap_or([0.08, 0.10, 0.14]);
    let mut out = Vec::with_capacity(blk.lines.len());
    let mut bold_words_from_pres = Vec::new();
    {
        let mut wi = 0usize;
        for r in &pres.runs {
            for _w in r.text.split_whitespace() {
                if r.is_bold {
                    bold_words_from_pres.push(wi);
                }
                wi += 1;
            }
        }
    }
    let mut line_word_offset = 0usize;
    for (idx, line) in blk.lines.iter().enumerate() {
        let raw = line.plain_text();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_runs = match &blk.kind {
            BlockKind::Heading { level, .. } => {
                let heading_is_bold = pres.runs.first().map(|r| r.is_bold).unwrap_or(true);
                let italic_h6 = *level >= 6 || pres.base_role.is_italic();
                let h_role = pres.base_role.with_style(heading_is_bold, italic_h6);
                vec![InlineTextRun {
                    text: trimmed.to_string(),
                    role: h_role,
                    is_bold: heading_is_bold,
                    is_italic: italic_h6,
                    is_monospace: h_role.generic_family() == FontGenericFamily::Monospace,
                    is_underline: false,
                    color_rgb: ink_body,
                }]
            }
            BlockKind::ListItem { .. } => {
                let base_line_runs = if idx == 0 {
                    let body_txt = parse_list_marker(trimmed)
                        .map(|m| m.content_text)
                        .unwrap_or_else(|| trimmed.to_string());
                    split_lead_in_and_math_runs(&body_txt, pres.base_role, ink_body)
                } else {
                    split_prose_inline_runs(trimmed, pres.base_role, ink_body)
                };
                if bold_words_from_pres.is_empty() {
                    base_line_runs
                } else {
                    apply_bold_word_indices_to_runs(
                        base_line_runs,
                        &bold_words_from_pres,
                        line_word_offset,
                    )
                }
            }
            BlockKind::Paragraph { .. } => {
                if pres.is_caption {
                    if idx == 0 {
                        split_caption_runs(trimmed, pres.base_role, ink_body)
                    } else {
                        vec![InlineTextRun {
                            text: trimmed.to_string(),
                            role: pres.base_role.with_style(false, true),
                            is_bold: false,
                            is_italic: true,
                            is_monospace: false,
                            is_underline: false,
                            color_rgb: ink_body,
                        }]
                    }
                } else {
                    let base_line_runs = split_prose_inline_runs(trimmed, pres.base_role, ink_body);
                    if bold_words_from_pres.is_empty() {
                        base_line_runs
                    } else {
                        apply_bold_word_indices_to_runs(
                            base_line_runs,
                            &bold_words_from_pres,
                            line_word_offset,
                        )
                    }
                }
            }
            BlockKind::HeaderFooter { .. } => {
                split_margin_bar_runs(trimmed, pres.base_role, ink_body)
            }
            _ => Vec::new(),
        };
        if !line_runs.is_empty() {
            let mut counted = 0usize;
            for r in &line_runs {
                counted += r.text.split_whitespace().count();
            }
            line_word_offset += counted;
            out.push(line_runs);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Resolves semantic block styling (`H1..H6` scale, list hanging marker + bold lead-ins,
/// italicized captions, inline math/monospace/underline expressions, and slate running headers/footers) (`7.1.1`).
#[must_use]
pub fn resolve_block_presentation(
    kind: &BlockKind,
    typo: Option<&ResolvedBlockTypography>,
    body_pt: f32,
) -> ResolvedBlockPresentation {
    resolve_block_presentation_with_text(kind, &extract_block_plain_text(kind), typo, body_pt)
}

fn resolve_block_presentation_with_text(
    kind: &BlockKind,
    plain_override: &str,
    typo: Option<&ResolvedBlockTypography>,
    body_pt: f32,
) -> ResolvedBlockPresentation {
    const INK_BODY: [f32; 3] = [0.08, 0.10, 0.14];
    const INK_HEADING: [f32; 3] = [0.05, 0.08, 0.14];
    const INK_CAPTION: [f32; 3] = [0.20, 0.25, 0.35];
    const INK_MARGIN: [f32; 3] = [0.28, 0.33, 0.42];

    let default_role = match kind {
        BlockKind::Heading { level, .. } if *level >= 6 => FallbackFontRole::SansBoldItalic,
        BlockKind::Heading { .. } => FallbackFontRole::SansBold,
        BlockKind::Formula { .. } => FallbackFontRole::MonoRegular,
        _ => FallbackFontRole::SansRegular,
    };
    let mut base_role = typo
        .map(|t| t.block_style.fallback_role)
        .unwrap_or(default_role);
    let body_base = body_pt.clamp(8.0, 48.0);
    let min_sub_pt = (body_base * 0.65).clamp(5.5, 8.2);
    let max_sub_pt = (body_base * 0.89).max(min_sub_pt);

    match kind {
        BlockKind::Heading { level, .. } => {
            let lvl = (*level).clamp(1, 6);
            let italic_h6 = lvl >= 6;
            let guarded_heading = typo.is_some_and(|t| {
                !t.block_style.is_bold && (t.block_style.font_size_pt - body_base).abs() <= 0.5
            });
            let heading_is_bold = !guarded_heading;
            base_role = base_role.with_style(heading_is_bold, italic_h6 || base_role.is_italic());
            let scale_pt = heading_font_size_pt(lvl, body_base);
            let tier_floor = if lvl <= 3 {
                scale_pt.max(body_base * 1.16)
            } else {
                scale_pt
            };
            let font_size_pt = if guarded_heading {
                typo.map(|t| t.block_style.font_size_pt)
                    .unwrap_or(body_base)
            } else {
                typo.map(|t| t.block_style.font_size_pt)
                    .map(|sz| {
                        if lvl <= 3 {
                            sz.max(tier_floor)
                        } else {
                            scale_pt
                        }
                    })
                    .unwrap_or(tier_floor)
            };
            let text = if plain_override.is_empty() {
                extract_block_plain_text(kind)
            } else {
                plain_override.to_string()
            };
            let runs = if text.trim().is_empty() {
                Vec::new()
            } else {
                vec![InlineTextRun {
                    text,
                    role: base_role,
                    is_bold: heading_is_bold,
                    is_italic: italic_h6 || base_role.is_italic(),
                    is_monospace: base_role.generic_family() == FontGenericFamily::Monospace,
                    is_underline: false,
                    color_rgb: if guarded_heading {
                        INK_BODY
                    } else {
                        INK_HEADING
                    },
                }]
            };
            ResolvedBlockPresentation {
                font_size_pt,
                base_role,
                list_marker: None,
                list_level: 0,
                is_caption: false,
                runs,
            }
        }
        BlockKind::ListItem { ordered, .. } => {
            let plain = if plain_override.is_empty() {
                extract_block_plain_text(kind)
            } else {
                plain_override.to_string()
            };
            let parsed = parse_list_marker(&plain);
            let list_level = parsed.as_ref().map(|m| m.depth.min(3)).unwrap_or(0);
            let marker = parsed
                .as_ref()
                .map(|m| m.marker.clone())
                .unwrap_or_else(|| {
                    if *ordered {
                        "1.".to_string()
                    } else {
                        "•".to_string()
                    }
                });
            let raw_content = parsed
                .map(|m| m.content_text)
                .unwrap_or_else(|| plain.trim().to_string());
            // Strip up to 2 stray OCR bullet-confusion leading punctuation chars (`:`, `;`, `.`, `-`, `·`) after list marker.
            let mut stripped_slice = raw_content.trim_start();
            for _ in 0..2 {
                if let Some(ch) = stripped_slice.chars().next() {
                    if matches!(ch, ':' | ';' | '.' | '-' | '·') {
                        let cand = stripped_slice[ch.len_utf8()..].trim_start();
                        if !cand.is_empty()
                            && cand.chars().next().is_some_and(|c| c.is_alphanumeric())
                        {
                            stripped_slice = cand;
                            continue;
                        }
                    }
                }
                break;
            }
            let content = if stripped_slice.is_empty() {
                raw_content
            } else {
                stripped_slice.to_string()
            };
            let body_role = base_role.with_style(false, base_role.is_italic());
            let font_size_pt = typo
                .map(|t| t.block_style.font_size_pt)
                .unwrap_or(body_base);
            let bold_indices: &[usize] =
                typo.map(|t| t.bold_word_indices.as_slice()).unwrap_or(&[]);
            let mut runs = split_lead_in_and_math_runs(&content, body_role, INK_BODY);
            if !bold_indices.is_empty() {
                runs = apply_bold_word_indices_to_runs(runs, bold_indices, 0);
            }
            ResolvedBlockPresentation {
                font_size_pt,
                base_role: body_role,
                list_marker: Some(marker),
                list_level,
                is_caption: false,
                runs,
            }
        }
        BlockKind::Paragraph { .. } => {
            let plain = if plain_override.is_empty() {
                extract_block_plain_text(kind)
            } else {
                plain_override.to_string()
            };
            if is_caption_text(&plain) || is_figure_caption_text(&plain) {
                let caption_pt = typo
                    .map(|t| t.block_style.font_size_pt)
                    .unwrap_or(body_base * 0.86)
                    .clamp(min_sub_pt, max_sub_pt);
                let runs = split_caption_runs(&plain, base_role, INK_CAPTION);
                return ResolvedBlockPresentation {
                    font_size_pt: caption_pt,
                    base_role: base_role.with_style(false, true),
                    list_marker: None,
                    list_level: 0,
                    is_caption: true,
                    runs,
                };
            }
            let font_size_pt = typo
                .map(|t| t.block_style.font_size_pt)
                .unwrap_or(body_base);
            let bold_indices: &[usize] =
                typo.map(|t| t.bold_word_indices.as_slice()).unwrap_or(&[]);
            let mut runs = split_prose_inline_runs(&plain, base_role, INK_BODY);
            if !bold_indices.is_empty() {
                runs = apply_bold_word_indices_to_runs(runs, bold_indices, 0);
            }
            ResolvedBlockPresentation {
                font_size_pt,
                base_role,
                list_marker: None,
                list_level: 0,
                is_caption: false,
                runs,
            }
        }
        BlockKind::HeaderFooter { .. } => {
            let plain = if plain_override.is_empty() {
                extract_block_plain_text(kind)
            } else {
                plain_override.to_string()
            };
            let font_size_pt = typo
                .map(|t| t.block_style.font_size_pt)
                .unwrap_or(body_base * 0.85)
                .clamp(min_sub_pt, max_sub_pt);
            let runs = split_margin_bar_runs(&plain, base_role, INK_MARGIN);
            ResolvedBlockPresentation {
                font_size_pt,
                base_role,
                list_marker: None,
                list_level: 0,
                is_caption: false,
                runs,
            }
        }
        BlockKind::Formula { latex } => ResolvedBlockPresentation {
            font_size_pt: typo
                .map(|t| t.block_style.font_size_pt)
                .unwrap_or(body_base),
            base_role: FallbackFontRole::MonoRegular,
            list_marker: None,
            list_level: 0,
            is_caption: false,
            runs: if latex.trim().is_empty() {
                Vec::new()
            } else {
                vec![InlineTextRun {
                    text: latex.clone(),
                    role: FallbackFontRole::MonoRegular,
                    is_bold: false,
                    is_italic: true,
                    is_monospace: true,
                    is_underline: false,
                    color_rgb: INK_BODY,
                }]
            },
        },
        _ => {
            let plain = extract_block_plain_text(kind);
            let font_size_pt = typo
                .map(|t| t.block_style.font_size_pt)
                .unwrap_or(body_base);
            let runs = if plain.trim().is_empty() {
                Vec::new()
            } else {
                vec![InlineTextRun {
                    text: plain,
                    role: base_role,
                    is_bold: base_role.is_bold(),
                    is_italic: base_role.is_italic(),
                    is_monospace: base_role.generic_family() == FontGenericFamily::Monospace,
                    is_underline: false,
                    color_rgb: INK_BODY,
                }]
            };
            ResolvedBlockPresentation {
                font_size_pt,
                base_role,
                list_marker: None,
                list_level: 0,
                is_caption: false,
                runs,
            }
        }
    }
}

fn split_lead_in_and_math_runs(
    content: &str,
    body_role: FallbackFontRole,
    color_rgb: [f32; 3],
) -> Vec<InlineTextRun> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(colon_idx) = trimmed.find(':') {
        let prefix = &trimmed[..=colon_idx];
        let label = prefix.trim_end_matches(':').trim();
        let word_count = label.split_whitespace().count();
        let rest = &trimmed[colon_idx + 1..];
        let rest_starts_prose = rest.starts_with(' ') && !rest.trim().is_empty();
        if (1..=7).contains(&word_count)
            && label.len() <= 54
            && label.chars().any(|c| c.is_alphabetic())
            && !label.contains('.')
            && !label.contains("http")
            && rest_starts_prose
        {
            let bold_role = body_role.with_style(true, false);
            let mut out = vec![InlineTextRun {
                text: prefix.to_string(),
                role: bold_role,
                is_bold: true,
                is_italic: false,
                is_monospace: bold_role.generic_family() == FontGenericFamily::Monospace,
                is_underline: false,
                color_rgb,
            }];
            out.extend(split_prose_inline_runs(rest, body_role, color_rgb));
            return out;
        }
    }
    split_prose_inline_runs(trimmed, body_role, color_rgb)
}

fn split_caption_runs(
    text: &str,
    base_role: FallbackFontRole,
    color_rgb: [f32; 3],
) -> Vec<InlineTextRun> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(sep_idx) = trimmed.find([':', '—', '–']) {
        let sep_ch = trimmed[sep_idx..].chars().next().unwrap_or(':');
        let split_at = sep_idx + sep_ch.len_utf8();
        let prefix = &trimmed[..split_at];
        let body = &trimmed[split_at..];
        if !prefix.trim().is_empty() && !body.trim().is_empty() {
            return vec![
                InlineTextRun {
                    text: prefix.to_string(),
                    role: base_role.with_style(true, false),
                    is_bold: true,
                    is_italic: false,
                    is_monospace: false,
                    is_underline: false,
                    color_rgb,
                },
                InlineTextRun {
                    text: body.to_string(),
                    role: base_role.with_style(false, true),
                    is_bold: false,
                    is_italic: true,
                    is_monospace: false,
                    is_underline: false,
                    color_rgb,
                },
            ];
        }
    }
    vec![InlineTextRun {
        text: trimmed.to_string(),
        role: base_role.with_style(false, true),
        is_bold: false,
        is_italic: true,
        is_monospace: false,
        is_underline: false,
        color_rgb,
    }]
}

fn split_margin_bar_runs(
    text: &str,
    base_role: FallbackFontRole,
    color_rgb: [f32; 3],
) -> Vec<InlineTextRun> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(bar_idx) = trimmed.find('|') {
        let left = trimmed[..bar_idx].trim();
        let right = trimmed[bar_idx + 1..].trim();
        if !left.is_empty()
            && left.len() <= 6
            && left.chars().all(|c| c.is_ascii_digit())
            && !right.is_empty()
        {
            return vec![
                InlineTextRun {
                    text: format!("{left} | "),
                    role: base_role.with_style(true, false),
                    is_bold: true,
                    is_italic: false,
                    is_monospace: false,
                    is_underline: false,
                    color_rgb,
                },
                InlineTextRun {
                    text: right.to_string(),
                    role: base_role.with_style(false, false),
                    is_bold: false,
                    is_italic: false,
                    is_monospace: false,
                    is_underline: false,
                    color_rgb,
                },
            ];
        }
    }
    vec![InlineTextRun {
        text: trimmed.to_string(),
        role: base_role,
        is_bold: base_role.is_bold(),
        is_italic: base_role.is_italic(),
        is_monospace: false,
        is_underline: false,
        color_rgb,
    }]
}

/// Highlights inline conditional/function notation (`P(Y | X)`), monospace code/identifiers
/// (`` `fn()` ``, `snake_case`), explicit underline (`<u>...</u>` or URLs), and explicit bold/callout
/// spans cleanly inside prose without corrupting whitespace or normal text (`7.1.1`, `12.2.1`).
fn split_prose_inline_runs(
    text: &str,
    base_role: FallbackFontRole,
    color_rgb: [f32; 3],
) -> Vec<InlineTextRun> {
    if text.is_empty() {
        return Vec::new();
    }
    if base_role.is_italic() || base_role.generic_family() == FontGenericFamily::Monospace {
        return vec![InlineTextRun {
            text: text.to_string(),
            role: base_role,
            is_bold: base_role.is_bold(),
            is_italic: base_role.is_italic(),
            is_monospace: base_role.generic_family() == FontGenericFamily::Monospace,
            is_underline: false,
            color_rgb,
        }];
    }

    let push_plain = |out: &mut Vec<InlineTextRun>, slice: &str| {
        if slice.is_empty() {
            return;
        }
        out.push(InlineTextRun {
            text: slice.to_string(),
            role: base_role,
            is_bold: base_role.is_bold(),
            is_italic: false,
            is_monospace: false,
            is_underline: false,
            color_rgb,
        });
    };

    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let mut i = 0usize;

    // Optional bold callout keyword at paragraph start (e.g. `Note: ...`, `Warning: ...`).
    if let Some(colon_pos) = text.find(": ") {
        let prefix = &text[..=colon_pos];
        let trimmed_kw = prefix.trim_start().trim_end_matches(':');
        if matches!(
            trimmed_kw,
            "Note" | "Tip" | "Warning" | "Important" | "Caution" | "Example"
        ) {
            out.push(InlineTextRun {
                text: prefix.to_string(),
                role: base_role.with_style(true, false),
                is_bold: true,
                is_italic: false,
                is_monospace: false,
                is_underline: false,
                color_rgb,
            });
            cursor = colon_pos + 1;
            i = cursor;
        }
    }

    while i < bytes.len() {
        let ch = bytes[i];
        let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'(';

        // 1. Explicit HTML underline tags `<u>...</u>`.
        if text[i..].starts_with("<u>") {
            if let Some(end_rel) = text[i + 3..].find("</u>") {
                let inner = &text[i + 3..i + 3 + end_rel];
                if !inner.is_empty() {
                    push_plain(&mut out, &text[cursor..i]);
                    out.push(InlineTextRun {
                        text: inner.to_string(),
                        role: base_role,
                        is_bold: base_role.is_bold(),
                        is_italic: false,
                        is_monospace: false,
                        is_underline: true,
                        color_rgb,
                    });
                    cursor = i + 3 + end_rel + 4;
                    i = cursor;
                    continue;
                }
            }
        }

        // 2. Backtick inline code span `` `token` ``.
        if ch == b'`' {
            if let Some(end_rel) = text[i + 1..].find('`') {
                let inner = &text[i + 1..i + 1 + end_rel];
                if !inner.is_empty() && inner.len() <= 64 {
                    push_plain(&mut out, &text[cursor..i]);
                    out.push(InlineTextRun {
                        text: inner.to_string(),
                        role: FallbackFontRole::MonoRegular,
                        is_bold: false,
                        is_italic: false,
                        is_monospace: true,
                        is_underline: false,
                        color_rgb,
                    });
                    cursor = i + 1 + end_rel + 1;
                    i = cursor;
                    continue;
                }
            }
        }

        // 3. Explicit HTTP/HTTPS hyperlink -> underline emphasis cleanly preserving literal URL.
        if prev_ok && (text[i..].starts_with("https://") || text[i..].starts_with("http://")) {
            let rest = &text[i..];
            let end_rel = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | ','))
                .unwrap_or(rest.len());
            let clean_end = if end_rel > 8 && rest[..end_rel].ends_with('.') {
                end_rel - 1
            } else {
                end_rel
            };
            if clean_end > 8 {
                push_plain(&mut out, &text[cursor..i]);
                out.push(InlineTextRun {
                    text: text[i..i + clean_end].to_string(),
                    role: FallbackFontRole::MonoRegular,
                    is_bold: false,
                    is_italic: false,
                    is_monospace: false,
                    is_underline: true,
                    color_rgb,
                });
                cursor = i + clean_end;
                i = cursor;
                continue;
            }
        }

        // 4. Inline math conditional/function notation like `P(Y | X)` or `f(x, y)`.
        if i + 3 < bytes.len() && ch.is_ascii_alphabetic() && prev_ok && bytes[i + 1] == b'(' {
            if let Some(close_rel) = text[i + 2..].find(')') {
                let close_idx = i + 2 + close_rel;
                let inner = &text[i + 2..close_idx];
                let mathy = !inner.is_empty()
                    && inner.len() <= 16
                    && (inner.contains('|')
                        || inner.contains(',')
                        || (inner.len() <= 2 && inner.chars().all(|c| c.is_ascii_alphabetic())));
                if mathy {
                    push_plain(&mut out, &text[cursor..i]);
                    let italic_role = base_role.with_style(base_role.is_bold(), true);
                    out.push(InlineTextRun {
                        text: text[i..=close_idx].to_string(),
                        role: italic_role,
                        is_bold: base_role.is_bold(),
                        is_italic: true,
                        is_monospace: false,
                        is_underline: false,
                        color_rgb,
                    });
                    cursor = close_idx + 1;
                    i = cursor;
                    continue;
                }
            }
        }

        // Advance cleanly to the next UTF-8 character boundary.
        let step = text[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }

    push_plain(&mut out, &text[cursor..]);
    out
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
    /// Initializes a deterministic, offline, Tier-1 licensed fallback font catalog across all roles
    /// using real bundled `Apache-2.0` (`Roboto`) and `OFL-1.1` (`PT Serif`, `IBM Plex Mono`) TTF outlines.
    pub fn with_builtin_ofl_fallbacks() -> DocIntelResult<Self> {
        let mut fonts = BTreeMap::new();
        for role in FallbackFontRole::ALL {
            let bytes = builtin_fallback_font_bytes(role).to_vec();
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

fn default_horizontal_scale_pct() -> f32 {
    100.0
}

fn default_line_height_multiplier() -> f32 {
    1.20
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
    /// Recommended single-line height in PDF points from bound fallback font metrics or source line pitch.
    pub recommended_line_height_pt: f32,
    /// Subtle character spacing (`Tc`, in PDF points) for coordinate-exact line fit (`13.1.1`).
    #[serde(default)]
    pub character_spacing_pt: f32,
    /// Horizontal glyph scaling (`Tz`, in percent `90.0..=100.0`) preventing overflow/wrapping drift (`13.1.1`, `16.1.2`).
    #[serde(default = "default_horizontal_scale_pct")]
    pub horizontal_scale_pct: f32,
    /// Resolved line-height multiplier (`recommended_line_height_pt / block_style.font_size_pt`).
    #[serde(default = "default_line_height_multiplier")]
    pub line_height_multiplier: f32,
    /// Word indices (`0..`) within the block recovered as `FontWeight::Bold` (`> 1.25x` page median ink density, `16.2.1`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bold_word_indices: Vec<usize>,
}

/// Page median foreground ink-density multiplier threshold marking a span/word as bold (`16.2.1`).
pub const SPAN_BOLD_INK_RATIO: f32 = 1.25;

fn apply_bold_word_indices_to_runs(
    runs: Vec<InlineTextRun>,
    bold_word_indices: &[usize],
    word_offset: usize,
) -> Vec<InlineTextRun> {
    if bold_word_indices.is_empty() || runs.is_empty() {
        return runs;
    }
    let mut out: Vec<InlineTextRun> = Vec::with_capacity(runs.len());
    let mut w_idx = word_offset;

    for r in runs {
        if r.is_bold || r.is_monospace {
            let count = r.text.split_whitespace().count();
            w_idx += count;
            out.push(r);
            continue;
        }
        let s = r.text.as_str();
        let bytes = s.as_bytes();
        let mut pos = 0usize;
        let mut slice_start = 0usize;
        let mut active_bold: Option<bool> = None;

        while pos < bytes.len() {
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let w_start = pos;
            while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            let word_is_bold = bold_word_indices.contains(&w_idx);
            w_idx += 1;

            match active_bold {
                None => {
                    active_bold = Some(word_is_bold);
                }
                Some(prev_b) if prev_b != word_is_bold => {
                    let seg = &s[slice_start..w_start];
                    if !seg.is_empty() {
                        out.push(InlineTextRun {
                            text: seg.to_string(),
                            role: r.role.with_style(prev_b, r.is_italic),
                            is_bold: prev_b,
                            is_italic: r.is_italic,
                            is_monospace: r.is_monospace,
                            is_underline: r.is_underline,
                            color_rgb: r.color_rgb,
                        });
                    }
                    slice_start = w_start;
                    active_bold = Some(word_is_bold);
                }
                Some(_) => {}
            }
        }
        if slice_start < s.len() {
            let tail_bold = active_bold.unwrap_or(r.is_bold);
            out.push(InlineTextRun {
                text: s[slice_start..].to_string(),
                role: r.role.with_style(tail_bold, r.is_italic),
                is_bold: tail_bold,
                is_italic: r.is_italic,
                is_monospace: r.is_monospace,
                is_underline: r.is_underline,
                color_rgb: r.color_rgb,
            });
        }
    }
    out
}

#[inline]
fn image_luma_at(img: &ImageBuffer, x: usize, y: usize) -> f32 {
    let w = img.width as usize;
    let idx = y * w + x;
    match img.format {
        PixelFormat::Gray8 => f32::from(img.data.get(idx).copied().unwrap_or(255)),
        PixelFormat::Rgb8 => {
            let off = idx * 3;
            let r = f32::from(img.data.get(off).copied().unwrap_or(255));
            let g = f32::from(img.data.get(off + 1).copied().unwrap_or(255));
            let b = f32::from(img.data.get(off + 2).copied().unwrap_or(255));
            0.299 * r + 0.587 * g + 0.114 * b
        }
        PixelFormat::Rgba8 => {
            let off = idx * 4;
            let r = f32::from(img.data.get(off).copied().unwrap_or(255));
            let g = f32::from(img.data.get(off + 1).copied().unwrap_or(255));
            let b = f32::from(img.data.get(off + 2).copied().unwrap_or(255));
            let a = f32::from(img.data.get(off + 3).copied().unwrap_or(255)) / 255.0;
            (0.299 * r + 0.587 * g + 0.114 * b) * a + 255.0 * (1.0 - a)
        }
    }
}

/// Measures local-background-normalized foreground stroke ink density for one span/word box
/// (`bbox`), using perimeter paper luminance (`75th` percentile ring) so dark shadow patches never
/// trigger false bold (`16.2.1`). Returns `Some((ink_density, local_bg_luma, is_shadow_compensated))`.
#[must_use]
pub fn measure_span_foreground_ink_density(
    img: &ImageBuffer,
    bbox: &NormalizedBBox,
) -> Option<(f32, f32, bool)> {
    let iw = img.width as usize;
    let ih = img.height as usize;
    if iw < 8 || ih < 8 {
        return None;
    }

    let px0 = ((bbox.x0 * (iw as f32)).floor() as usize).min(iw.saturating_sub(1));
    let py0 = ((bbox.y0 * (ih as f32)).floor() as usize).min(ih.saturating_sub(1));
    let px1 = ((bbox.x1 * (iw as f32)).ceil() as usize).clamp(px0 + 1, iw);
    let py1 = ((bbox.y1 * (ih as f32)).ceil() as usize).clamp(py0 + 1, ih);
    let bw = px1 - px0;
    let bh = py1 - py0;
    if bw < 3 || bh < 3 {
        return None;
    }

    let pad = (bh / 3).clamp(3, 10);
    let rx0 = px0.saturating_sub(pad);
    let ry0 = py0.saturating_sub(pad);
    let rx1 = (px1 + pad).min(iw);
    let ry1 = (py1 + pad).min(ih);

    let mut ring_lumas = Vec::new();
    for y in ry0..ry1 {
        for x in rx0..rx1 {
            if x < px0 || x >= px1 || y < py0 || y >= py1 {
                ring_lumas.push(image_luma_at(img, x, y));
            }
        }
    }
    if ring_lumas.is_empty() {
        for y in py0..py1 {
            for x in px0..px1 {
                ring_lumas.push(image_luma_at(img, x, y));
            }
        }
    }
    ring_lumas.sort_by(f32::total_cmp);
    let p75_idx = ((ring_lumas.len().saturating_sub(1)) * 3) / 4;
    let local_bg_luma = ring_lumas.get(p75_idx).copied().unwrap_or(255.0);
    let is_shadow_compensated = local_bg_luma < 225.0;
    let contrast_thresh = (local_bg_luma * 0.16).clamp(18.0, 48.0);

    let mut fg_count = 0usize;
    let mut min_ix = px1;
    let mut max_ix = px0;
    let mut min_iy = py1;
    let mut max_iy = py0;
    for y in py0..py1 {
        for x in px0..px1 {
            let luma = image_luma_at(img, x, y);
            if (local_bg_luma - luma) >= contrast_thresh {
                fg_count += 1;
                min_ix = min_ix.min(x);
                max_ix = max_ix.max(x);
                min_iy = min_iy.min(y);
                max_iy = max_iy.max(y);
            }
        }
    }
    if fg_count < 4 || max_ix <= min_ix || max_iy <= min_iy {
        return None;
    }

    // Normalize foreground ink against the word's horizontal ink span times the FULL
    // line-box height `bh` (NOT per-word tight ink height `max_iy - min_iy`), so short
    // x-height-only stop-words ("on", "an", "as", "can", "be") without ascenders/descenders
    // do not get artificially inflated density above regular words with tall ascenders.
    let norm_area = ((max_ix - min_ix + 1) * bh).max(1);
    let density = (fg_count as f32) / (norm_area as f32);
    // Reject solid dark smudges (> 0.78 fill) or blank paper dust (< 0.03).
    if !(0.03..=0.78).contains(&density) {
        return None;
    }
    Some((density, local_bg_luma, is_shadow_compensated))
}

fn is_standalone_list_bullet(tok: &str) -> bool {
    matches!(tok.trim(), "•" | "-" | "*" | "–" | "·" | "◦" | "▪")
}

fn word_boxes_for_span(sp: &TextSpan) -> Vec<(String, NormalizedBBox)> {
    let trimmed = sp.text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = trimmed
        .split_whitespace()
        .filter(|w| !is_standalone_list_bullet(w))
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    if words.len() == 1 {
        return vec![(words[0].to_string(), sp.bbox)];
    }

    let span_w = sp.bbox.width().max(1e-4);
    let total_chars: usize = words
        .iter()
        .map(|w| w.chars().count().max(1) + 1)
        .sum::<usize>()
        .saturating_sub(1)
        .max(1);
    let mut out = Vec::with_capacity(words.len());
    let mut cur_ch = 0usize;
    for w in words {
        let w_len = w.chars().count().max(1);
        let f0 = (cur_ch as f32) / (total_chars as f32);
        let f1 = ((cur_ch + w_len) as f32) / (total_chars as f32);
        let wx0 = (sp.bbox.x0 + span_w * f0).clamp(0.0, 0.998);
        let wx1 = (sp.bbox.x0 + span_w * f1).clamp(wx0 + 0.001, 1.0);
        if let Ok(wb) = NormalizedBBox::new(wx0, sp.bbox.y0, wx1, sp.bbox.y1) {
            out.push((w.to_string(), wb));
        }
        cur_ch += w_len + 1;
    }
    out
}

/// Computes foreground ink density per word/span across one page against local overlapping
/// `15%`-height horizontal band medians (`step = 7.5%`, `>= 5` spans per band else global median),
/// classifying `ratio >= 1.38` as `FontWeight::Bold` and rejecting accidental whole-paragraph
/// bolding when `>= 85%` of words in a `>= 25`-word paragraph trigger simultaneously (`16.2.1`, `26.1.1`).
#[must_use]
pub fn recover_page_span_bold_weights(
    page: &PageIr,
    page_image: &ImageBuffer,
    gt_opt: Option<&PageGeometryTransform>,
) -> Vec<SpanWeightHint> {
    struct RawSample {
        reading_order: u32,
        word_index: usize,
        block_word_count: usize,
        has_leadin_colon: bool,
        cy: f32,
        text: String,
        ink_density: f32,
        local_bg_luma: f32,
        is_shadow_compensated: bool,
        is_body_cluster: bool,
        is_heading: bool,
        is_paragraph: bool,
    }

    let mut samples = Vec::new();
    let mut body_densities = Vec::new();
    let mut all_densities = Vec::new();

    for blk in &page.blocks {
        let is_paragraph = matches!(blk.kind, BlockKind::Paragraph { .. });
        let is_heading = matches!(blk.kind, BlockKind::Heading { .. });
        let is_body_cluster = matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
        );
        let is_text =
            is_body_cluster || is_heading || matches!(blk.kind, BlockKind::HeaderFooter { .. });
        if !is_text {
            continue;
        }

        let source_spans: Vec<&TextSpan> = if !blk.lines.is_empty() {
            blk.lines.iter().flat_map(|l| l.spans.iter()).collect()
        } else {
            block_spans(blk).iter().collect()
        };

        let mut block_words: Vec<(String, NormalizedBBox)> = Vec::new();
        for sp in source_spans {
            block_words.extend(word_boxes_for_span(sp));
        }
        let block_word_count = block_words.len();
        let leadin_colon_pos = block_words
            .iter()
            .take(6)
            .position(|(w, _)| w.ends_with(':') && w.len() > 1);

        for (word_index, (word_txt, wb)) in block_words.into_iter().enumerate() {
            let non_ws_chars = word_txt.chars().filter(|c| !c.is_whitespace()).count();
            if non_ws_chars >= 2 {
                let sample_wb = match gt_opt {
                    Some(gt) => PageGeometryTransform::map_bbox_with_matrix(
                        wb,
                        &gt.post_deskew_to_crop_norm,
                    )
                    .unwrap_or(wb),
                    None => wb,
                };
                if let Some((density, local_bg_luma, is_shadow)) =
                    measure_span_foreground_ink_density(page_image, &sample_wb)
                {
                    if is_body_cluster {
                        body_densities.push(density);
                    }
                    all_densities.push(density);
                    let cy = (sample_wb.y0 + sample_wb.y1) * 0.5;
                    samples.push(RawSample {
                        reading_order: blk.reading_order,
                        word_index,
                        block_word_count,
                        has_leadin_colon: leadin_colon_pos.is_some_and(|p| word_index <= p),
                        cy,
                        text: word_txt,
                        ink_density: density,
                        local_bg_luma,
                        is_shadow_compensated: is_shadow,
                        is_body_cluster,
                        is_heading,
                        is_paragraph,
                    });
                }
            }
        }
    }

    let mut median_pool = if !body_densities.is_empty() {
        body_densities
    } else {
        all_densities
    };
    let Some(global_median) = median_f32(&mut median_pool) else {
        return Vec::new();
    };
    let safe_global_med = global_median.max(0.01);

    // Partition page vertically into overlapping `15%`-height horizontal bands (`step = 7.5%`).
    const BAND_HEIGHT: f32 = 0.15;
    const BAND_STEP: f32 = 0.075;
    const MIN_BAND_SPANS: usize = 5;
    let mut bands: Vec<(f32, f32, f32, f32)> = Vec::new();
    let mut band_start = 0.0f32;
    while band_start < 1.0 - 1e-4 {
        let band_end = (band_start + BAND_HEIGHT).min(1.0);
        let mut band_body: Vec<f32> = Vec::new();
        let mut band_all: Vec<f32> = Vec::new();
        for s in &samples {
            if s.cy >= band_start - 1e-4 && s.cy <= band_end + 1e-4 {
                band_all.push(s.ink_density);
                if s.is_body_cluster {
                    band_body.push(s.ink_density);
                }
            }
        }
        let local_med = if band_body.len() >= MIN_BAND_SPANS {
            median_f32(&mut band_body).unwrap_or(safe_global_med)
        } else if band_all.len() >= MIN_BAND_SPANS {
            median_f32(&mut band_all).unwrap_or(safe_global_med)
        } else {
            safe_global_med
        }
        .max(0.01);
        bands.push((
            band_start,
            band_end,
            (band_start + band_end) * 0.5,
            local_med,
        ));
        if band_end >= 1.0 - 1e-4 {
            break;
        }
        band_start += BAND_STEP;
    }

    let resolve_local_band_median = |cy: f32| -> f32 {
        bands
            .iter()
            .filter(|&&(y0, y1, _, _)| cy >= y0 - 1e-4 && cy <= y1 + 1e-4)
            .min_by(|a, b| (a.2 - cy).abs().total_cmp(&(b.2 - cy).abs()))
            .map(|b| b.3)
            .unwrap_or(safe_global_med)
    };

    let mut hints: Vec<SpanWeightHint> = samples
        .into_iter()
        .map(|s| {
            let local_band_med = resolve_local_band_median(s.cy);
            let ratio = s.ink_density / local_band_med;
            // Compare against local `band_median_ink`: keep stricter `1.48x` for mid-paragraph prose
            // (`>= 10` words without a `"Term:"` lead-in) and `1.38x` for unattributed short/footer
            // blocks, while recovering real `Heading` and `"Term:"` lead-in bold spans at `>= 1.25x`.
            let trig = if s.is_body_cluster && s.block_word_count >= 10 && !s.has_leadin_colon {
                ratio >= 1.48
            } else if s.is_heading || (s.is_body_cluster && s.has_leadin_colon) {
                ratio >= 1.25
            } else {
                ratio >= 1.38
            };
            let weight = if trig {
                FontWeight::Bold
            } else {
                FontWeight::Regular
            };
            (
                s.is_paragraph,
                s.block_word_count,
                SpanWeightHint {
                    page_index: page.index,
                    block_reading_order: s.reading_order,
                    word_index: s.word_index,
                    text: s.text,
                    ink_density: s.ink_density,
                    ratio_to_page_median: ratio,
                    weight,
                    local_bg_luma: s.local_bg_luma,
                    is_shadow_compensated: s.is_shadow_compensated,
                },
            )
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(_, _, h)| h)
        .collect();

    // Explicitly reject whole-paragraph bolding if `>= 85%` of words in a `>= 25`-word
    // paragraph trigger bold simultaneously (`26.1.1`).
    let mut para_stats: HashMap<u32, (usize, usize)> = HashMap::new();
    let para_orders: std::collections::HashSet<u32> = page
        .blocks
        .iter()
        .filter(|b| matches!(b.kind, BlockKind::Paragraph { .. }))
        .filter(|b| {
            let wc: usize = b
                .lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .chain(block_spans(b))
                .map(|sp| word_boxes_for_span(sp).len())
                .sum();
            wc >= 25
        })
        .map(|b| b.reading_order)
        .collect();

    for h in &hints {
        if para_orders.contains(&h.block_reading_order) {
            let entry = para_stats.entry(h.block_reading_order).or_insert((0, 0));
            entry.0 += 1;
            if h.weight == FontWeight::Bold {
                entry.1 += 1;
            }
        }
    }
    for h in &mut hints {
        if let Some(&(sampled_cnt, bold_cnt)) = para_stats.get(&h.block_reading_order) {
            if sampled_cnt > 0 && bold_cnt * 100 >= sampled_cnt * 85 {
                h.weight = FontWeight::Regular;
            }
        }
    }

    hints
}

/// Estimates document typography alongside per-word/span foreground ink-density bold recovery on
/// page rasters (`> 1.25x` page median = `FontWeight::Bold`), ensuring section headings and lead-ins
/// bold accurately without turning shadowed body text bold (`16.2.1`).
pub fn estimate_document_typography_with_rasters(
    doc: &DocumentIr,
    native_pages: &[ExtractedPageText],
    page_rasters: &[(PageIndex, &ImageBuffer, Option<&PageGeometryTransform>)],
    catalog: &OflFallbackCatalog,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentTypographyMap> {
    let mut map = estimate_document_typography(doc, native_pages, catalog, cancel)?;
    if page_rasters.is_empty() {
        return Ok(map);
    }

    let raster_by_page: HashMap<u32, (&ImageBuffer, Option<&PageGeometryTransform>)> = page_rasters
        .iter()
        .map(|(pi, img, gt_opt)| (pi.0, (*img, *gt_opt)))
        .collect();

    for page in &doc.pages {
        let Some(&(img, gt_opt)) = raster_by_page.get(&page.index.0) else {
            continue;
        };
        let hints = recover_page_span_bold_weights(page, img, gt_opt);
        let mut bold_by_block: HashMap<u32, Vec<usize>> = HashMap::new();
        for h in hints {
            if h.weight == FontWeight::Bold {
                bold_by_block
                    .entry(h.block_reading_order)
                    .or_default()
                    .push(h.word_index);
            }
        }
        for bt in &mut map.blocks {
            if bt.page_index == page.index {
                if let Some(mut indices) = bold_by_block.remove(&bt.reading_order) {
                    indices.sort_unstable();
                    indices.dedup();
                    if let Some(blk) = page
                        .blocks
                        .iter()
                        .find(|b| b.reading_order == bt.reading_order)
                    {
                        filter_coherent_block_bold_indices(blk, &mut indices);
                    }
                    bt.bold_word_indices = indices;
                }
            }
        }
    }

    Ok(map)
}

/// Suppresses isolated 1-word false-positive bold spikes on lowercase function/stop-words
/// inside body `Paragraph` and `ListItem` prose (after any bold lead-in prefix) while
/// preserving real bold headings, bold bullet lead-ins (`"Logistic regression:"`), and
/// contiguous multi-word bold phrases.
fn filter_coherent_block_bold_indices(blk: &BlockIr, indices: &mut Vec<usize>) {
    if indices.is_empty()
        || !matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
        )
    {
        return;
    }
    let source_spans: Vec<&TextSpan> = if !blk.lines.is_empty() {
        blk.lines.iter().flat_map(|l| l.spans.iter()).collect()
    } else {
        block_spans(blk).iter().collect()
    };
    let mut words: Vec<String> = Vec::new();
    for sp in source_spans {
        for (w, _) in word_boxes_for_span(sp) {
            words.push(w);
        }
    }
    if words.len() < 4 {
        return;
    }

    // Identify optional definition lead-in prefix (`"Term ...:"` within first 6 words).
    let leadin_colon_idx = words
        .iter()
        .take(6)
        .position(|w| w.ends_with(':') && w.len() > 1);

    let orig_set: std::collections::HashSet<usize> = indices.iter().copied().collect();
    let is_stopword = |w: &str| -> bool {
        let clean = w.trim_matches(|c: char| !c.is_alphabetic());
        if clean.is_empty() {
            return true;
        }
        // Only suppress lowercase function/stop-words; keep capitalized terms intact.
        if clean.chars().next().is_some_and(char::is_uppercase) {
            return false;
        }
        matches!(
            clean,
            "a" | "an"
                | "as"
                | "at"
                | "be"
                | "by"
                | "in"
                | "is"
                | "it"
                | "of"
                | "on"
                | "or"
                | "to"
                | "and"
                | "are"
                | "can"
                | "for"
                | "its"
                | "the"
                | "use"
                | "based"
                | "from"
                | "into"
                | "such"
                | "that"
                | "this"
                | "with"
        )
    };

    indices.retain(|&idx| {
        if let Some(c_idx) = leadin_colon_idx {
            if idx <= c_idx {
                return true;
            }
        }
        let has_bold_neighbor =
            (idx > 0 && orig_set.contains(&(idx - 1))) || orig_set.contains(&(idx + 1));
        if has_bold_neighbor {
            // Even in a 2-word pair like "can be" or "based on", suppress if BOTH words are stop-words.
            let cur_sw = words.get(idx).is_some_and(|w| is_stopword(w));
            if !cur_sw {
                return true;
            }
            let prev_non_sw = idx > 0
                && orig_set.contains(&(idx - 1))
                && words.get(idx - 1).is_some_and(|w| !is_stopword(w));
            let next_non_sw = orig_set.contains(&(idx + 1))
                && words.get(idx + 1).is_some_and(|w| !is_stopword(w));
            return prev_non_sw || next_non_sw;
        }
        // Isolated single bold word in middle of a long regular paragraph -> suppress stop-words
        // and short lowercase words (real inline emphasis in body prose is either a bold lead-in,
        // a capitalized term, or >= 2 adjacent bold words).
        words
            .get(idx)
            .is_some_and(|w| !is_stopword(w) && w.chars().next().is_some_and(char::is_uppercase))
    });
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

    let fallback_doc_body_pt = estimate_doc_body_pt(doc, &native_by_page);
    let mut page_quants: Vec<(f32, f32)> = Vec::with_capacity(doc.pages.len());
    let mut body_pts_across_pages = Vec::new();
    for page in &doc.pages {
        let native_page = native_by_page.get(&page.index.0).copied();
        let (p_body, p_med_line) =
            estimate_page_body_quantization(page, native_page, fallback_doc_body_pt);
        page_quants.push((p_body, p_med_line));
        body_pts_across_pages.push(p_body);
    }
    let body_font_size_pt = median_f32(&mut body_pts_across_pages).unwrap_or(fallback_doc_body_pt);

    let mut blocks = Vec::new();
    let mut stats = TypographyStats::default();
    let mut used_roles = Vec::new();

    for (page, &(page_body_pt, page_median_line_pt)) in doc.pages.iter().zip(&page_quants) {
        cancel.check("typography_estimate_page")?;
        let native_page = native_by_page.get(&page.index.0).copied();

        for (blk_idx, blk) in page.blocks.iter().enumerate() {
            let guarded_false_heading = is_guarded_false_heading(Some(page), Some(blk_idx), blk);
            let block_style = resolve_block_style(
                blk,
                page.height_pt,
                page_body_pt,
                page_median_line_pt,
                native_page,
                guarded_false_heading,
            )?;
            let plain_text = extract_block_ir_plain_text(blk);
            let asset = catalog.resolve_for_style(&block_style);
            let (measured_w, base_line_h) = match asset {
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
            let (line_h, character_spacing_pt, horizontal_scale_pct) = estimate_block_line_geometry(
                blk,
                page.width_pt,
                page.height_pt,
                block_style.font_size_pt,
                base_line_h,
                asset,
            );
            let line_height_multiplier =
                (line_h / block_style.font_size_pt.max(1.0)).clamp(1.05, 1.85);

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
                character_spacing_pt,
                horizontal_scale_pct,
                line_height_multiplier,
                bold_word_indices: Vec::new(),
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

fn typography_page_median_line_gap(page: &PageIr) -> f32 {
    let mut boxes: Vec<docintel_types::NormalizedBBox> = Vec::new();
    for blk in &page.blocks {
        if !matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. } | BlockKind::Heading { .. }
        ) {
            continue;
        }
        if !blk.lines.is_empty() {
            for tl in &blk.lines {
                boxes.push(tl.bbox);
            }
        } else {
            boxes.push(blk.bbox);
        }
    }
    boxes.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let mut gaps: Vec<f32> = Vec::new();
    for pair in boxes.windows(2) {
        let g = pair[1].y0 - pair[0].y1;
        if g > 0.0005 && g < 0.045 {
            gaps.push(g);
        }
    }
    if gaps.is_empty() {
        return 0.012;
    }
    gaps.sort_by(f32::total_cmp);
    gaps[(gaps.len() - 1) / 2].clamp(0.005, 0.025)
}

fn is_guarded_false_heading(page: Option<&PageIr>, idx: Option<usize>, blk: &BlockIr) -> bool {
    if !matches!(blk.kind, BlockKind::Heading { .. })
        || blk.provenance == Provenance::RecoveredDirect
    {
        return false;
    }
    if blk.confidence.value() < 0.80
        || blk.lines.iter().any(|l| {
            l.confidence.value() < 0.80
                || l.spans
                    .iter()
                    .any(|s| s.confidence.value() < 0.80 || s.is_handwritten)
        })
        || block_spans(blk)
            .iter()
            .any(|s| s.confidence.value() < 0.80 || s.is_handwritten)
    {
        return true;
    }
    let plain = extract_block_ir_plain_text(blk);
    if parse_list_marker(&plain).is_some() {
        return true;
    }
    if let (Some(p), Some(i)) = (page, idx) {
        if i > 0 && i + 1 < p.blocks.len() {
            let prev = &p.blocks[i - 1];
            let next = &p.blocks[i + 1];
            if matches!(prev.kind, BlockKind::ListItem { .. })
                && matches!(next.kind, BlockKind::ListItem { .. })
                && (prev.bbox.x0 - next.bbox.x0).abs() <= 0.045
            {
                return true;
            }
        }
        if let Some(next) = p.blocks.get(i + 1) {
            if matches!(next.kind, BlockKind::ListItem { .. }) {
                let med_gap = typography_page_median_line_gap(p);
                let v_gap = next.bbox.y0 - blk.bbox.y1;
                if next.bbox.y0 >= blk.bbox.y0 - 0.004
                    && v_gap <= (1.5 * med_gap).max(0.012)
                    && (blk.bbox.x0 - next.bbox.x0).abs() < 0.025
                {
                    return true;
                }
            }
        }
    }
    false
}

fn resolve_block_style(
    blk: &BlockIr,
    page_height_pt: f32,
    page_body_font_size_pt: f32,
    page_median_line_pt: f32,
    native_page: Option<&ExtractedPageText>,
    guarded_false_heading: bool,
) -> DocIntelResult<FontStyleSpec> {
    // 0. Lock table blocks uniformly to `0.92 * page_body_font_size_pt` regular (`24.2.1`) so
    //    tall/short cell boxes or mixed native spans never cause per-cell font-size drift.
    if matches!(blk.kind, BlockKind::Table { .. }) {
        let (cell_pt, _) = table_cell_font_style(page_body_font_size_pt, 1);
        let fallback_role = FallbackFontRole::select(FontGenericFamily::SansSerif, false, false);
        let spans = block_spans(blk);
        let conf_val = if spans.is_empty() {
            blk.confidence.value() * 0.92
        } else {
            let sum: f32 = spans.iter().map(|s| s.confidence.value()).sum();
            ((sum / spans.len() as f32) * 0.92).clamp(0.05, 0.96)
        };
        return Ok(FontStyleSpec {
            source_font_name: None,
            normalized_family: fallback_role.canonical_family_name().to_string(),
            generic_family: FontGenericFamily::SansSerif,
            font_size_pt: cell_pt,
            weight_class: 400,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            style_provenance: Provenance::InferredTypography,
            confidence: Confidence::new(conf_val)?,
            fallback_role,
        });
    }

    // 1. Check matching native PDF span metadata when block or child spans trace to RecoveredDirect.
    if let Some(np) = native_page {
        if let Some(best_native) = find_best_matching_native_span(blk, np) {
            let sz = best_native.font_size_pt.unwrap_or_else(|| {
                estimate_block_size_pt(
                    blk,
                    page_height_pt,
                    page_body_font_size_pt,
                    page_median_line_pt,
                    guarded_false_heading,
                )
            });
            return parse_pdf_font_descriptor(
                best_native.font_name.as_deref(),
                sz,
                best_native.is_bold,
                best_native.is_italic,
            );
        }
    }

    // 2. Pure geometric / semantic OCR style estimation (`Provenance::InferredTypography`).
    let size_pt = estimate_block_size_pt(
        blk,
        page_height_pt,
        page_body_font_size_pt,
        page_median_line_pt,
        guarded_false_heading,
    );
    let is_formula = matches!(blk.kind, BlockKind::Formula { .. });
    let text = crate::text_blocks::extract_block_plain_text(&blk.kind);
    let looks_code = looks_like_monospace_text(&text);

    let generic_family = if is_formula || looks_code {
        FontGenericFamily::Monospace
    } else {
        FontGenericFamily::SansSerif
    };

    let (is_bold, weight_class) = if guarded_false_heading {
        (false, 400)
    } else {
        match &blk.kind {
            BlockKind::Heading { level, .. } => {
                if *level <= 3 {
                    (true, 700)
                } else {
                    (true, 600)
                }
            }
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. } => (false, 400),
            _ => {
                let scaled_bold = size_pt >= page_body_font_size_pt * 1.18;
                (scaled_bold, if scaled_bold { 700 } else { 400 })
            }
        }
    };

    let is_italic = matches!(blk.kind, BlockKind::Formula { .. })
        || (matches!(blk.kind, BlockKind::HeaderFooter { .. })
            && size_pt < page_body_font_size_pt * 0.92);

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

fn estimate_block_line_geometry(
    blk: &BlockIr,
    page_width_pt: f32,
    page_height_pt: f32,
    font_size_pt: f32,
    base_line_h_pt: f32,
    asset: Option<&FallbackFontAsset>,
) -> (f32, f32, f32) {
    let min_lh = (font_size_pt * 1.05).max(base_line_h_pt * 0.92);
    let max_lh = (font_size_pt * 1.75).max(base_line_h_pt * 1.35);

    if blk.lines.is_empty() {
        return (base_line_h_pt.clamp(min_lh, max_lh), 0.0, 100.0);
    }

    // Recover vertical baseline-to-baseline pitch across sequential atomic TextLines.
    let mut pitches = Vec::new();
    for pair in blk.lines.windows(2) {
        let b0 = if pair[0].baseline_y > 0.0 {
            pair[0].baseline_y
        } else {
            pair[0].bbox.y1
        };
        let b1 = if pair[1].baseline_y > 0.0 {
            pair[1].baseline_y
        } else {
            pair[1].bbox.y1
        };
        let dy_pt = (b1 - b0) * page_height_pt;
        if dy_pt >= font_size_pt * 0.95 && dy_pt <= font_size_pt * 2.60 {
            pitches.push(dy_pt);
        }
    }
    let rec_lh = if pitches.is_empty() {
        base_line_h_pt.clamp(min_lh, max_lh)
    } else {
        pitches.sort_by(f32::total_cmp);
        pitches[(pitches.len() - 1) / 2].clamp(min_lh, max_lh)
    };

    // Estimate width ratio (source TextLine box width / measured fallback font advance width)
    // to derive tight Tz (90%..=100%) and micro Tc compression without expanding or clipping.
    let mut ratios = Vec::new();
    let mut delta_per_char = Vec::new();
    for line in &blk.lines {
        let line_txt = line.plain_text();
        let trimmed = line_txt.trim();
        let n_chars = trimmed.chars().count();
        if n_chars < 6 {
            continue;
        }
        let box_w_pt = line.bbox.width() * page_width_pt;
        if box_w_pt <= 8.0 {
            continue;
        }
        let meas_w_pt = match asset {
            Some(a) => a.metrics.measure_text_width_pt(trimmed, font_size_pt),
            None => (n_chars as f32) * 0.55 * font_size_pt,
        };
        if meas_w_pt <= 8.0 {
            continue;
        }
        let ratio = box_w_pt / meas_w_pt;
        if (0.85..=1.18).contains(&ratio) {
            ratios.push(ratio);
            if n_chars > 1 {
                delta_per_char.push((box_w_pt - meas_w_pt) / ((n_chars - 1) as f32));
            }
        }
    }

    if ratios.is_empty() {
        return (rec_lh, 0.0, 100.0);
    }

    ratios.sort_by(f32::total_cmp);
    let median_ratio = ratios[(ratios.len() - 1) / 2];
    let tz_pct = if median_ratio < 0.995 {
        (median_ratio * 100.0).clamp(90.0, 100.0)
    } else {
        100.0
    };
    let tc_pt = if delta_per_char.is_empty() || (tz_pct - 100.0).abs() < 0.5 {
        0.0
    } else {
        delta_per_char.sort_by(f32::total_cmp);
        let raw_tc = delta_per_char[(delta_per_char.len() - 1) / 2];
        raw_tc.clamp(-0.20, 0.0)
    };

    (rec_lh, tc_pt, tz_pct)
}

const OCR_CAP_TO_LINE_RATIO: f32 = 0.72;

fn median_f32(vals: &mut [f32]) -> Option<f32> {
    if vals.is_empty() {
        return None;
    }
    vals.sort_by(f32::total_cmp);
    Some(vals[(vals.len() - 1) / 2])
}

fn page_height_scale(height_pt: f32) -> f32 {
    let h = height_pt.max(120.0);
    if (700.0..=1050.0).contains(&h) {
        1.0
    } else {
        (h / 842.0).clamp(0.70, 5.0)
    }
}

fn collect_block_line_heights_pt(blk: &BlockIr, page_height_pt: f32) -> Vec<f32> {
    let mut line_pts = Vec::new();
    if !blk.lines.is_empty() {
        for line in &blk.lines {
            let h_pt = line.bbox.height() * page_height_pt;
            if h_pt.is_finite() && h_pt > 2.0 {
                line_pts.push(h_pt);
            }
        }
    } else {
        for spans in extract_block_lines(blk) {
            if spans.is_empty() {
                continue;
            }
            let max_span_h = spans
                .iter()
                .map(|s| s.bbox.height() * page_height_pt)
                .fold(0.0_f32, f32::max);
            if max_span_h.is_finite() && max_span_h > 2.0 {
                line_pts.push(max_span_h);
            }
        }
    }
    line_pts
}

fn is_caption_block(blk: &BlockIr) -> bool {
    let plain = extract_block_ir_plain_text(blk);
    is_caption_text(&plain) || is_figure_caption_text(&plain)
}

fn is_small_bottom_footnote_block(
    blk: &BlockIr,
    page_height_pt: f32,
    prelim_median_line_pt: f32,
) -> Option<f32> {
    if !matches!(blk.kind, BlockKind::Paragraph { .. }) || blk.bbox.y0 < 0.86 {
        return None;
    }
    let mut line_pts = collect_block_line_heights_pt(blk, page_height_pt);
    let blk_med = median_f32(&mut line_pts)?;
    if blk_med < prelim_median_line_pt * 0.78 {
        Some(blk_med)
    } else {
        None
    }
}

/// Computes `(page_body_pt, page_median_line_pt)` for one page from the median line height of
/// non-caption, non-footnote `Paragraph` and `ListItem` lines (`pt = 0.72 * median_line_pt`) (`16.1.1`).
fn estimate_page_body_quantization(
    page: &PageIr,
    native_page: Option<&ExtractedPageText>,
    fallback_body_pt: f32,
) -> (f32, f32) {
    let page_scale = page_height_scale(page.height_pt);
    let min_pt = (6.0 * page_scale).max(5.0);
    let max_pt = (22.0 * page_scale).max(22.0);

    // Prefer native PDF body font size when the page contains recovered direct body spans.
    if let Some(np) = native_page {
        let mut native_body_pts = Vec::new();
        for blk in &page.blocks {
            if matches!(
                blk.kind,
                BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
            ) && !is_caption_block(blk)
                && (blk.provenance == Provenance::RecoveredDirect
                    || block_spans(blk)
                        .iter()
                        .any(|s| s.provenance == Provenance::RecoveredDirect))
            {
                if let Some(sp) = find_best_matching_native_span(blk, np) {
                    if let Some(pt) = sp.font_size_pt {
                        if pt.is_finite() && (min_pt..=max_pt).contains(&pt) {
                            native_body_pts.push(pt);
                        }
                    }
                }
            }
        }
        if let Some(med_pt) = median_f32(&mut native_body_pts) {
            return (med_pt, med_pt / OCR_CAP_TO_LINE_RATIO);
        }
    }

    let mut raw_body_lines = Vec::new();
    for blk in &page.blocks {
        if matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
        ) && !is_caption_block(blk)
        {
            raw_body_lines.extend(collect_block_line_heights_pt(blk, page.height_pt));
        }
    }
    let Some(prelim_med) = median_f32(&mut raw_body_lines) else {
        return (fallback_body_pt, fallback_body_pt / OCR_CAP_TO_LINE_RATIO);
    };

    // Exclude intentional small bottom footnotes from skewing the page body median cluster.
    let mut filtered_body_lines = Vec::new();
    for blk in &page.blocks {
        if matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
        ) && !is_caption_block(blk)
            && is_small_bottom_footnote_block(blk, page.height_pt, prelim_med).is_none()
        {
            filtered_body_lines.extend(collect_block_line_heights_pt(blk, page.height_pt));
        }
    }

    let median_line_pt = median_f32(&mut filtered_body_lines).unwrap_or(prelim_med);
    let body_pt = (OCR_CAP_TO_LINE_RATIO * median_line_pt).clamp(min_pt, max_pt);
    (body_pt, median_line_pt)
}

fn estimate_doc_body_pt(
    doc: &DocumentIr,
    native_by_page: &HashMap<u32, &ExtractedPageText>,
) -> f32 {
    let med_h = if doc.pages.is_empty() {
        842.0
    } else {
        let mut phs: Vec<f32> = doc.pages.iter().map(|p| p.height_pt.max(120.0)).collect();
        median_f32(&mut phs).unwrap_or(842.0)
    };
    let page_scale = page_height_scale(med_h);
    let min_pt = (6.0 * page_scale).max(5.0);
    let max_pt = (22.0 * page_scale).max(22.0);
    let default_pt = (11.0 * page_scale).clamp(min_pt, max_pt);

    let mut heights = Vec::new();
    for page in &doc.pages {
        for blk in &page.blocks {
            if matches!(
                blk.kind,
                BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
            ) && !is_caption_block(blk)
            {
                heights.extend(collect_block_line_heights_pt(blk, page.height_pt));
            }
        }
    }
    if let Some(med_line) = median_f32(&mut heights) {
        return (OCR_CAP_TO_LINE_RATIO * med_line).clamp(min_pt, max_pt);
    }

    let mut pts = Vec::new();
    for np in native_by_page.values() {
        for s in &np.spans {
            if let Some(pt) = s.font_size_pt {
                if pt.is_finite() && (min_pt..=max_pt).contains(&pt) {
                    pts.push(pt);
                }
            }
        }
    }
    median_f32(&mut pts).unwrap_or(default_pt)
}

fn estimate_block_size_pt(
    blk: &BlockIr,
    page_height_pt: f32,
    page_body_pt: f32,
    page_median_line_pt: f32,
    guarded_false_heading: bool,
) -> f32 {
    if guarded_false_heading {
        return page_body_pt;
    }
    let page_scale = (page_height_pt.max(120.0) / 842.0).clamp(0.70, 5.0);
    let min_pt = (6.0 * page_scale).max(5.0);
    let max_pt = (96.0 * page_scale).max(96.0);

    if matches!(
        blk.kind,
        BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
    ) {
        if is_caption_block(blk) {
            let mut raw = collect_block_line_heights_pt(blk, page_height_pt);
            return median_f32(&mut raw)
                .map(|m| {
                    (OCR_CAP_TO_LINE_RATIO * m).clamp(min_pt, (page_body_pt * 0.89).max(min_pt))
                })
                .unwrap_or_else(|| (page_body_pt * 0.86).clamp(min_pt, max_pt));
        }
        if let Some(fn_line_pt) =
            is_small_bottom_footnote_block(blk, page_height_pt, page_median_line_pt)
        {
            return (OCR_CAP_TO_LINE_RATIO * fn_line_pt)
                .clamp(min_pt, (page_body_pt * 0.88).max(min_pt));
        }
        // Page-wide body quantization (`16.1.1`): lock every non-caption/non-footnote body
        // paragraph and list item on the page to the single `0.72 * median_line_pt` size.
        return page_body_pt;
    }

    let mut raw_lines = collect_block_line_heights_pt(blk, page_height_pt);
    let raw_med_pt =
        median_f32(&mut raw_lines).map(|m| (OCR_CAP_TO_LINE_RATIO * m).clamp(min_pt, max_pt));
    match &blk.kind {
        BlockKind::Heading { level, .. } => {
            let scale_pt = heading_font_size_pt(*level, page_body_pt);
            let floor_pt = if *level <= 3 {
                scale_pt.max(page_body_pt * 1.16)
            } else {
                scale_pt
            };
            // Cap heading font size to a sane typographic ceiling relative to `page_body_pt`
            // so a tall merged OCR bounding box can never explode to 40pt+ and clip off-page.
            let ceil_mult = match *level {
                1 => 2.25,
                2 => 1.75,
                3 => 1.45,
                _ => 1.30,
            };
            let ceil_pt = (page_body_pt * ceil_mult).max(floor_pt).min(max_pt);
            raw_med_pt
                .map(|raw_pt| raw_pt.clamp(floor_pt, ceil_pt).clamp(min_pt, max_pt))
                .unwrap_or_else(|| floor_pt.clamp(min_pt, max_pt))
        }
        BlockKind::Table { .. } => table_cell_font_style(page_body_pt, 1)
            .0
            .clamp(min_pt, max_pt),
        BlockKind::HeaderFooter { .. } => {
            let max_hf = (page_body_pt * 0.89).max(min_pt);
            raw_med_pt
                .unwrap_or_else(|| (page_body_pt * 0.85).clamp(min_pt, max_hf))
                .clamp(min_pt, max_hf)
        }
        _ => raw_med_pt
            .map(|raw_pt| {
                if (raw_pt - page_body_pt).abs() / page_body_pt.max(1.0) <= 0.08 {
                    page_body_pt
                } else {
                    raw_pt
                }
            })
            .unwrap_or(page_body_pt),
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
            FontGenericFamily::SansSerif => "Roboto".to_string(),
            FontGenericFamily::Serif => "PT Serif".to_string(),
            FontGenericFamily::Monospace => "IBM Plex Mono".to_string(),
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
    if trimmed.is_empty() || trimmed.contains('`') {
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
// ============================================================================
// Bundled Real Apache-2.0 / OFL-1.1 TrueType Fonts & PDF Type0 Embedder
// ============================================================================

/// Returns the bundled static TrueType (`.ttf`) font bytes for `role`.
///
/// Embedded fonts: Google `Roboto` (`Apache-2.0`), ParaType `PT Serif` (`OFL-1.1`),
/// and `IBM Plex Mono` (`OFL-1.1`) stored under `crates/docintel-reconstruct/assets/fonts/`.
pub fn builtin_fallback_font_bytes(role: FallbackFontRole) -> &'static [u8] {
    match role {
        FallbackFontRole::SansRegular => include_bytes!("../assets/fonts/Roboto-Regular.ttf"),
        FallbackFontRole::SansBold => include_bytes!("../assets/fonts/Roboto-Bold.ttf"),
        FallbackFontRole::SansItalic => include_bytes!("../assets/fonts/Roboto-Italic.ttf"),
        FallbackFontRole::SansBoldItalic => {
            include_bytes!("../assets/fonts/Roboto-BoldItalic.ttf")
        }
        FallbackFontRole::SerifRegular => include_bytes!("../assets/fonts/PTSerif-Regular.ttf"),
        FallbackFontRole::SerifBold => include_bytes!("../assets/fonts/PTSerif-Bold.ttf"),
        FallbackFontRole::SerifItalic => include_bytes!("../assets/fonts/PTSerif-Italic.ttf"),
        FallbackFontRole::MonoRegular => {
            include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf")
        }
        FallbackFontRole::MonoBold => include_bytes!("../assets/fonts/IBMPlexMono-Bold.ttf"),
    }
}

fn compress_sfnt_stream(raw: &[u8]) -> Option<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).ok()?;
    enc.finish().ok()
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

    let compressed = compress_sfnt_stream(&asset.bytes);
    let mut fstream = if let Some(ref zbytes) = compressed {
        let mut s = pdf.stream(stream_id, zbytes);
        s.filter(Filter::FlateDecode);
        s
    } else {
        pdf.stream(stream_id, &asset.bytes)
    };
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
    let mut seen_gids = std::collections::HashSet::with_capacity(asset.metrics.cmap.len());
    for (&cp, &gid) in &asset.metrics.cmap {
        if let Some(ch) = char::from_u32(cp).filter(|&c| !c.is_control()) {
            // Preserve the lowest canonical Unicode scalar when multiple compatibility
            // codepoints (e.g. U+0020 vs U+00A0, U+03A9 vs U+2126) share one glyph ID.
            if seen_gids.insert(gid) {
                uni_cmap.pair(gid, ch);
            }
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
                        lines: Vec::new(),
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
                        lines: Vec::new(),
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
                        lines: Vec::new(),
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
        assert_eq!(sans_reg.spdx_license, "Apache-2.0");
        assert!(!sans_reg.metrics.is_bold);
        assert!(!sans_reg.metrics.is_italic);
        assert!(!sans_reg.metrics.is_fixed_pitch);
        assert!(sans_reg.metrics.num_glyphs > 200);
        // Proportional sans gives narrower advance for `'i'` than `'M'`.
        assert!(
            sans_reg.metrics.measure_text_width_pt("iii", 12.0)
                < sans_reg.metrics.measure_text_width_pt("MMM", 12.0)
        );

        let serif_reg = catalog
            .get(FallbackFontRole::SerifRegular)
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing SerifRegular"))?;
        assert_eq!(serif_reg.spdx_license, "OFL-1.1");
        assert!(!serif_reg.metrics.is_fixed_pitch);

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
        let base_bytes = builtin_fallback_font_bytes(FallbackFontRole::MonoRegular);
        let unlicensed_bytes = strip_ofl_license_strings_for_test(base_bytes);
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

        // Also rasterize page 0 via PDFium to confirm real readable TrueType glyph outlines
        // draw dark strokes with crisp internal white apertures (never solid black rectangles >0.70 fill!).
        let rendered =
            engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 150), &cancel)?;
        let w = rendered.width as usize;
        let top_band_end = ((rendered.height as f32) * 0.25) as usize;
        let mut band_dark = 0usize;
        let mut band_light = 0usize;
        let mut row_has_ink = false;
        let mut min_x = w;
        let mut max_x = 0usize;
        let mut min_y = top_band_end;
        let mut max_y = 0usize;
        for y in 0..top_band_end {
            for x in 0..w {
                let off = (y * w + x) * 4;
                let lum = u16::from(rendered.pixels_rgba[off])
                    + u16::from(rendered.pixels_rgba[off + 1])
                    + u16::from(rendered.pixels_rgba[off + 2]);
                if lum < 600 {
                    band_dark += 1;
                    row_has_ink = true;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                } else {
                    band_light += 1;
                }
            }
        }
        assert!(row_has_ink && band_dark > 100 && band_light > 100);
        let tight_area = ((max_x - min_x + 1) * (max_y - min_y + 1)).max(1);
        let ink_fill_ratio = (band_dark as f32) / (tight_area as f32);
        assert!(
            (0.05..=0.55).contains(&ink_fill_ratio),
            "glyph ink fill ratio {ink_fill_ratio:.3} looks like solid block rectangles instead of real outlines!"
        );
        Ok(())
    }

    #[test]
    fn resolves_underline_monospace_callout_math_and_list_levels_with_ocr_noise_guard_12_2_1(
    ) -> DocIntelResult<()> {
        let b_list = NormalizedBBox::new(0.145, 0.30, 0.85, 0.34)?;
        let conf = Confidence::new(0.96)?;
        let sp_list = TextSpan {
            text: "1.1. Nested step: Call `solve()` for P(Y | X) at https://doc.local and <u>must hold</u>.".to_string(),
            bbox: b_list,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let blk_list = BlockIr {
            reading_order: 0,
            bbox: b_list,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::ListItem {
                ordered: true,
                spans: vec![sp_list.clone()],
            },
            lines: vec![docintel_types::ir::TextLine::new(
                b_list,
                0,
                conf,
                vec![sp_list],
            )],
        };

        let pres = resolve_block_ir_presentation(&blk_list, None, 0.10, 11.0);
        assert_eq!(pres.list_level, 1);
        assert!(pres
            .runs
            .iter()
            .any(|r| r.is_bold && r.text == "Nested step:"));
        assert!(pres
            .runs
            .iter()
            .any(|r| r.is_monospace && r.text == "solve()"));
        assert!(pres
            .runs
            .iter()
            .any(|r| r.is_italic && r.text == "P(Y | X)"));
        assert!(pres
            .runs
            .iter()
            .any(|r| r.is_underline && r.text == "https://doc.local"));
        assert!(pres
            .runs
            .iter()
            .any(|r| r.is_underline && r.text == "must hold"));

        // Verify noisy/scanned plain paragraph is NOT falsely promoted to whole-block bold or italic.
        let b_para = NormalizedBBox::new(0.10, 0.42, 0.88, 0.48)?;
        let p_conf = Confidence::new(0.88)?;
        let sp_para = TextSpan {
            text: "Plain scanned paragraph with Note: highlight only on prefix.".to_string(),
            bbox: b_para,
            confidence: p_conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let noisy_para = BlockIr {
            reading_order: 1,
            bbox: b_para,
            confidence: p_conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![sp_para.clone()],
            },
            lines: vec![docintel_types::ir::TextLine::new(
                b_para,
                1,
                p_conf,
                vec![sp_para],
            )],
        };
        let p_pres = resolve_block_ir_presentation(&noisy_para, None, 0.10, 11.0);
        assert!(
            p_pres
                .runs
                .iter()
                .any(|r| !r.is_bold && !r.is_italic && r.text.contains("Plain scanned paragraph")),
            "OCR prose must stay non-bold/non-italic by default: {:?}",
            p_pres.runs
        );
        Ok(())
    }

    #[test]
    fn recovers_page_scale_font_size_line_pitch_and_tz_horizontal_scaling_13_1_1(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;

        // Two atomic TextLines on a 1600x2000pt camera scan with distinct vertical line pitch.
        let b_blk = NormalizedBBox::new(0.10, 0.20, 0.42, 0.27)?;
        let l0_b = NormalizedBBox::new(0.10, 0.20, 0.42, 0.218)?;
        let l1_b = NormalizedBBox::new(0.10, 0.228, 0.42, 0.246)?;
        let t0 = "Dense calibrated OCR text line fitted neatly to source geometry";
        let t1 = "Second calibrated OCR line sharing source line spacing rhythm";
        let s0 = TextSpan {
            text: t0.to_string(),
            bbox: l0_b,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let s1 = TextSpan {
            text: t1.to_string(),
            bbox: l1_b,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let mut line0 = docintel_types::ir::TextLine::new(l0_b, 0, conf, vec![s0.clone()]);
        line0.baseline_y = 0.218;
        let mut line1 = docintel_types::ir::TextLine::new(l1_b, 1, conf, vec![s1.clone()]);
        line1.baseline_y = 0.246;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-13-1-1".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 1600.0,
                height_pt: 2000.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: b_blk,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![s0, s1],
                    },
                    lines: vec![line0, line1],
                }],
            }],
        };

        let map = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let bt = &map.blocks[0];
        // Page-scale body pt on 2000pt tall page exceeds standard A4 22pt clamp!
        assert!(
            map.body_font_size_pt > 25.0,
            "expected page-scale body pt > 25 on 2000pt scan, got {}",
            map.body_font_size_pt
        );
        assert!(
            bt.recommended_line_height_pt > bt.block_style.font_size_pt * 1.15,
            "expected recovered line height pitch, got {}",
            bt.recommended_line_height_pt
        );
        assert!(
            (92.0..=105.0).contains(&bt.horizontal_scale_pct),
            "Tz must stay bounded in 92..=105%, got {}",
            bt.horizontal_scale_pct
        );
        Ok(())
    }

    #[test]
    fn stage_16_1_1_page_wide_body_font_quantization_locks_paragraphs_and_bullets_to_zero_stddev(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;
        let page_h = 842.0_f32;

        let mk_line = |txt: &str,
                       y0: f32,
                       line_h_pt: f32,
                       ord: u32|
         -> DocIntelResult<(
            TextSpan,
            docintel_types::ir::TextLine,
            NormalizedBBox,
        )> {
            let h_norm = line_h_pt / page_h;
            let bbox = NormalizedBBox::new(0.10, y0, 0.88, (y0 + h_norm).min(0.99))?;
            let span = TextSpan {
                text: txt.to_string(),
                bbox,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            };
            let mut tl = docintel_types::ir::TextLine::new(bbox, ord, conf, vec![span.clone()]);
            tl.baseline_y = (y0 + h_norm).min(0.99);
            Ok((span, tl, bbox))
        };

        // Mix body Paragraphs & ListItems with large +/-35% DBNet height jitter (`11pt..21pt`),
        // plus an explicit Figure caption and an intentional small bottom footnote (`8.5pt` line).
        let (s_cap, l_cap, b_cap) = mk_line(
            "Figure 1.1: The relationship between AI and ML",
            0.34,
            11.0,
            0,
        )?;
        let (s_h2, l_h2, b_h2) = mk_line("Discriminative", 0.39, 20.0, 1)?;
        let (s_p1, l_p1, b_p1) = mk_line(
            "Discriminative models classify data based on input features.",
            0.44,
            12.0,
            2,
        )?;
        let (s_p2, l_p2, b_p2) = mk_line(
            "Common algorithms for developing discriminative models include:",
            0.50,
            18.5,
            3,
        )?;
        let (s_li1, l_li1, b_li1) = mk_line(
            "• Logistic regression: A linear binary classification model.",
            0.55,
            15.0,
            4,
        )?;
        let (s_li2, l_li2, b_li2) = mk_line(
            "• Support vector machines (SVMs): Max-margin classifiers.",
            0.60,
            21.0,
            5,
        )?;
        let (s_li3, l_li3, b_li3) = mk_line(
            "• Neural networks: Multi-layer non-linear learners.",
            0.66,
            13.5,
            6,
        )?;
        let (s_fn, l_fn, b_fn) = mk_line(
            "1 Footnote: See Chapter 2 for kernel regularizer details.",
            0.90,
            9.5,
            7,
        )?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-16-1-1".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: page_h,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: b_cap,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![s_cap] },
                        lines: vec![l_cap],
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b_h2,
                        confidence: conf,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Heading {
                            level: 2,
                            spans: vec![s_h2],
                        },
                        lines: vec![l_h2],
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b_p1,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![s_p1] },
                        lines: vec![l_p1],
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_p2,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![s_p2] },
                        lines: vec![l_p2],
                    },
                    BlockIr {
                        reading_order: 4,
                        bbox: b_li1,
                        confidence: conf,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![s_li1],
                        },
                        lines: vec![l_li1],
                    },
                    BlockIr {
                        reading_order: 5,
                        bbox: b_li2,
                        confidence: conf,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![s_li2],
                        },
                        lines: vec![l_li2],
                    },
                    BlockIr {
                        reading_order: 6,
                        bbox: b_li3,
                        confidence: conf,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![s_li3],
                        },
                        lines: vec![l_li3],
                    },
                    BlockIr {
                        reading_order: 7,
                        bbox: b_fn,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![s_fn] },
                        lines: vec![l_fn],
                    },
                ],
            }],
        };

        let map = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        // Median of body/list cluster [12.0, 13.5, 15.0, 18.5, 21.0] = 15.0 -> 0.72 * 15.0 = 10.8 pt!
        assert!(
            (map.body_font_size_pt - 10.8).abs() < 0.05,
            "expected quantized 0.72 * 15.0 = 10.8 pt, got {}",
            map.body_font_size_pt
        );

        // Body paragraphs (orders 2, 3) & all 3 bullets (orders 4, 5, 6) must have 0.0 pt std-dev!
        let body_and_bullet_pts: Vec<f32> = map
            .blocks
            .iter()
            .filter(|b| (2..=6).contains(&b.reading_order))
            .map(|b| b.block_style.font_size_pt)
            .collect();
        assert_eq!(body_and_bullet_pts.len(), 5);
        let mean = body_and_bullet_pts.iter().sum::<f32>() / (body_and_bullet_pts.len() as f32);
        let variance = body_and_bullet_pts
            .iter()
            .map(|pt| (pt - mean) * (pt - mean))
            .sum::<f32>()
            / (body_and_bullet_pts.len() as f32);
        let stddev = variance.sqrt();
        assert_eq!(
            stddev, 0.0,
            "expected 0.0 pt font-size std-dev across body paragraphs & bullets, got {stddev} ({body_and_bullet_pts:?})"
        );

        // Caption (0) and intentional bottom footnote (7) must remain strictly smaller than body!
        let cap_pt = map.blocks[0].block_style.font_size_pt;
        let footnote_pt = map.blocks[7].block_style.font_size_pt;
        assert!(
            cap_pt < map.body_font_size_pt * 0.90,
            "expected caption < 0.90 * body_pt ({}), got {cap_pt}",
            map.body_font_size_pt
        );
        assert!(
            footnote_pt < map.body_font_size_pt * 0.90,
            "expected small bottom footnote < 0.90 * body_pt ({}), got {footnote_pt}",
            map.body_font_size_pt
        );
        Ok(())
    }

    #[test]
    fn stage_16_1_2_allows_heading_above_115_caption_footer_below_090_and_90_100_tz_bounds(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;
        let page_h = 842.0_f32;

        let mk_line = |txt: &str,
                       x0: f32,
                       y0: f32,
                       x1: f32,
                       line_h_pt: f32,
                       ord: u32|
         -> DocIntelResult<(
            TextSpan,
            docintel_types::ir::TextLine,
            NormalizedBBox,
        )> {
            let b = NormalizedBBox::new(x0, y0, x1, (y0 + line_h_pt / page_h).min(0.99))?;
            let s = TextSpan {
                text: txt.to_string(),
                bbox: b,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            };
            let mut l = docintel_types::ir::TextLine::new(b, ord, conf, vec![s.clone()]);
            l.baseline_y = b.y1;
            Ok((s, l, b))
        };

        let (s_h2, l_h2, b_h2) = mk_line("Discriminative", 0.12, 0.36, 0.32, 16.0, 0)?;
        let (s_cap, l_cap, b_cap) = mk_line(
            "Figure 1.1: The relationship between AI and ML",
            0.22,
            0.31,
            0.78,
            16.0,
            0,
        )?;
        let (s_p1, l_p1, b_p1) = mk_line(
            "Discriminative models classify data by learning the differences between classes based on features.",
            0.12,
            0.41,
            0.60,
            15.0,
            0,
        )?;
        let (s_li, l_li, b_li) = mk_line(
            "• Logistic regression: A linear model predicting outcome probability.",
            0.14,
            0.55,
            0.85,
            15.0,
            0,
        )?;
        let (s_ft, l_ft, b_ft) = mk_line(
            "2 | Chapter 1: Introduction and Overview",
            0.12,
            0.94,
            0.55,
            16.0,
            0,
        )?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-16-1-2".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: page_h,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: b_cap,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![s_cap] },
                        lines: vec![l_cap],
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b_h2,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 3,
                            spans: vec![s_h2],
                        },
                        lines: vec![l_h2],
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b_p1,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![s_p1] },
                        lines: vec![l_p1],
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_li,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![s_li],
                        },
                        lines: vec![l_li],
                    },
                    BlockIr {
                        reading_order: 4,
                        bbox: b_ft,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::HeaderFooter {
                            is_header: false,
                            spans: vec![s_ft],
                        },
                        lines: vec![l_ft],
                    },
                ],
            }],
        };

        let map = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let body = map.body_font_size_pt;
        let cap_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[0],
            Some(&map.blocks[0]),
            0.12,
            body,
        );
        let h_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[1],
            Some(&map.blocks[1]),
            0.12,
            body,
        );
        let ft_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[4],
            Some(&map.blocks[4]),
            0.12,
            body,
        );

        assert!(
            h_pres.font_size_pt > body * 1.15
                && map.blocks[1].block_style.font_size_pt > body * 1.15,
            "Heading H3 must exceed 1.15x body_pt ({body}): block={} pres={}",
            map.blocks[1].block_style.font_size_pt,
            h_pres.font_size_pt
        );
        assert!(
            cap_pres.font_size_pt < body * 0.90
                && map.blocks[0].block_style.font_size_pt < body * 0.90,
            "Caption must be < 0.90x body_pt ({body}): block={} pres={}",
            map.blocks[0].block_style.font_size_pt,
            cap_pres.font_size_pt
        );
        assert!(
            ft_pres.font_size_pt < body * 0.90
                && map.blocks[4].block_style.font_size_pt < body * 0.90,
            "Footer must be < 0.90x body_pt ({body}): block={} pres={}",
            map.blocks[4].block_style.font_size_pt,
            ft_pres.font_size_pt
        );
        for bt in &map.blocks {
            assert!(
                (90.0..=100.0).contains(&bt.horizontal_scale_pct),
                "Tz horizontal scale must stay in 90%..=100%, got {}",
                bt.horizontal_scale_pct
            );
        }
        Ok(())
    }

    #[test]
    fn stage_16_2_1_span_ink_density_recovers_bold_leadins_and_heading_without_shadow_false_bold(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;
        let img_w = 595u32;
        let img_h = 842u32;
        let mut rgb = vec![252u8; (img_w * img_h * 3) as usize];

        // Paint a dark uneven cast shadow across the lower-third paragraph region (`y = 0.72..0.90`)
        // to ensure local background normalization prevents false bold on shadowed body prose.
        for y in ((0.72 * img_h as f32) as u32)..((0.90 * img_h as f32) as u32) {
            for x in 0..img_w {
                let off = ((y * img_w + x) * 3) as usize;
                rgb[off] = 128;
                rgb[off + 1] = 126;
                rgb[off + 2] = 124;
            }
        }

        // Paint synthetic glyph stroke patterns inside word bounding boxes:
        // regular words (`~21%` ink density), bold words (`~44%` ink density, > 1.25x median).
        let mut paint_strokes = |bbox: &NormalizedBBox, bold: bool, bg: u8| {
            let x0 = (bbox.x0 * img_w as f32).round() as u32 + 2;
            let x1 = ((bbox.x1 * img_w as f32).round() as u32).saturating_sub(2);
            let y0 = (bbox.y0 * img_h as f32).round() as u32 + 2;
            let y1 = ((bbox.y1 * img_h as f32).round() as u32).saturating_sub(2);
            let stroke_w = if bold { 3 } else { 1 };
            let stride_x = 6u32;
            let ink = bg.saturating_sub(110).max(18);
            for y in y0..y1 {
                for x in x0..x1 {
                    let rx = (x - x0) % stride_x;
                    let ry = y - y0;
                    let draw_v = rx < stroke_w;
                    let draw_h = (ry == 0 || ry + 1 == y1 - y0 || (bold && ry == (y1 - y0) / 2))
                        && rx < stride_x - 1;
                    if draw_v || draw_h {
                        let off = ((y * img_w + x) * 3) as usize;
                        rgb[off] = ink;
                        rgb[off + 1] = ink;
                        rgb[off + 2] = ink;
                    }
                }
            }
        };

        let page_idx = PageIndex(0);
        let span = |txt: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: txt.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        let s_hd = span("Discriminative", 0.10, 0.14, 0.30, 0.17)?;
        paint_strokes(&s_hd.bbox, true, 252);

        let s_li_lead1 = span("Logistic regression:", 0.12, 0.25, 0.34, 0.275)?;
        let s_li_body1 = span(
            "A linear model for classification.",
            0.35,
            0.25,
            0.80,
            0.275,
        )?;
        paint_strokes(&s_li_lead1.bbox, true, 252);
        paint_strokes(&s_li_body1.bbox, false, 252);

        let s_li_lead2 = span("Neural networks:", 0.12, 0.32, 0.32, 0.345)?;
        let s_li_body2 = span(
            "These models stack interconnected layers.",
            0.33,
            0.32,
            0.82,
            0.345,
        )?;
        paint_strokes(&s_li_lead2.bbox, true, 252);
        paint_strokes(&s_li_body2.bbox, false, 252);

        // Plain body paragraph sitting directly inside the dark cast shadow (`bg=128`):
        let s_shadow_body = span(
            "Standard shadowed body prose stays regular weight.",
            0.10,
            0.76,
            0.84,
            0.785,
        )?;
        paint_strokes(&s_shadow_body.bbox, false, 126);

        let mk_block =
            |order: u32, kind: BlockKind, spans: &[TextSpan]| -> DocIntelResult<BlockIr> {
                let mut x0 = 1.0f32;
                let mut y0 = 1.0f32;
                let mut x1 = 0.0f32;
                let mut y1 = 0.0f32;
                for s in spans {
                    x0 = x0.min(s.bbox.x0);
                    y0 = y0.min(s.bbox.y0);
                    x1 = x1.max(s.bbox.x1);
                    y1 = y1.max(s.bbox.y1);
                }
                let b = NormalizedBBox::new(x0, y0, x1, y1)?;
                Ok(BlockIr {
                    reading_order: order,
                    bbox: b,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind,
                    lines: vec![docintel_types::ir::TextLine::new(
                        b,
                        0,
                        conf,
                        spans.to_vec(),
                    )],
                })
            };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-16-2-1".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: page_idx,
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_block(
                        0,
                        BlockKind::Heading {
                            level: 2,
                            spans: vec![s_hd.clone()],
                        },
                        &[s_hd],
                    )?,
                    mk_block(
                        1,
                        BlockKind::ListItem {
                            ordered: false,
                            spans: vec![s_li_lead1.clone(), s_li_body1.clone()],
                        },
                        &[s_li_lead1, s_li_body1],
                    )?,
                    mk_block(
                        2,
                        BlockKind::Paragraph {
                            spans: vec![s_li_lead2.clone(), s_li_body2.clone()],
                        },
                        &[s_li_lead2, s_li_body2],
                    )?,
                    mk_block(
                        3,
                        BlockKind::Paragraph {
                            spans: vec![s_shadow_body.clone()],
                        },
                        &[s_shadow_body],
                    )?,
                ],
            }],
        };

        let img_buf = ImageBuffer::new(img_w, img_h, PixelFormat::Rgb8, rgb, None)?;
        let weights = recover_page_span_bold_weights(&doc.pages[0], &img_buf, None);
        // Verify span-level recovery classified bold lead-in words vs regular tail + shadowed body!
        let nn_words: Vec<_> = weights
            .iter()
            .filter(|w| w.block_reading_order == 2)
            .collect();
        assert!(
            nn_words
                .iter()
                .filter(|w| w.text == "Neural" || w.text == "networks:")
                .all(|w| w.weight == FontWeight::Bold && w.ratio_to_page_median > 1.25),
            "Neural networks: lead-in spans must be > 1.25x median -> Bold: {nn_words:?}"
        );
        assert!(
            nn_words
                .iter()
                .filter(|w| w.text == "These" || w.text == "layers.")
                .all(|w| w.weight == FontWeight::Regular),
            "tail body words must stay Regular rather than inheriting block-level bold: {nn_words:?}"
        );
        assert!(
            weights
                .iter()
                .filter(|w| w.block_reading_order == 3)
                .all(|w| w.is_shadow_compensated && w.weight == FontWeight::Regular),
            "shadowed body prose must normalize local background and stay Regular!"
        );

        let typo_map = estimate_document_typography_with_rasters(
            &doc,
            &[],
            &[(page_idx, &img_buf, None)],
            &catalog,
            &cancel,
        )?;
        let hd_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[0],
            Some(&typo_map.blocks[0]),
            0.10,
            typo_map.body_font_size_pt,
        );
        let lr_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[1],
            Some(&typo_map.blocks[1]),
            0.10,
            typo_map.body_font_size_pt,
        );
        let nn_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[2],
            Some(&typo_map.blocks[2]),
            0.10,
            typo_map.body_font_size_pt,
        );
        let sh_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[3],
            Some(&typo_map.blocks[3]),
            0.10,
            typo_map.body_font_size_pt,
        );

        assert!(hd_pres.runs.iter().all(|r| r.is_bold));
        assert!(lr_pres
            .runs
            .iter()
            .any(|r| r.is_bold && r.text.contains("Logistic regression:")));
        assert!(lr_pres
            .runs
            .iter()
            .any(|r| !r.is_bold && r.text.contains("A linear model")));
        assert!(nn_pres
            .runs
            .iter()
            .any(|r| r.is_bold && r.text.contains("Neural networks:")));
        assert!(nn_pres
            .runs
            .iter()
            .any(|r| !r.is_bold && r.text.contains("These models")));
        assert!(
            sh_pres.runs.iter().all(|r| !r.is_bold),
            "shadowed body prose runs must all be Regular: {:?}",
            sh_pres.runs
        );
        Ok(())
    }

    #[test]
    fn stage_19_2_1_typography_guards_uncertain_low_conf_and_list_sandwiched_headings(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let hi = Confidence::new(0.95)?;
        let low = Confidence::new(0.65)?;
        let mk_span = |t: &str, bb: NormalizedBBox, c: Confidence| TextSpan {
            text: t.to_string(),
            bbox: bb,
            confidence: c,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let b0 = NormalizedBBox::new(0.10, 0.10, 0.85, 0.118)?;
        let b1 = NormalizedBBox::new(0.14, 0.20, 0.65, 0.220)?;
        let b2 = NormalizedBBox::new(0.14, 0.24, 0.65, 0.285)?;
        let b3 = NormalizedBBox::new(0.14, 0.30, 0.65, 0.320)?;
        let doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-19-2-1-guard".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: b0,
                        confidence: hi,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span("Regular body sentence on page.", b0, hi)],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b1,
                        confidence: hi,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![mk_span("• Decision trees: Trees", b1, hi)],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b2,
                        confidence: low,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Heading {
                            level: 2,
                            spans: vec![mk_span("Kne -p meric tt csi ple aed", b2, low)],
                        },
                        lines: vec![docintel_types::ir::TextLine {
                            spans: vec![mk_span("Kne -p meric tt csi ple aed", b2, low)],
                            bbox: b2,
                            baseline_y: b2.y1,
                            indent_x0: b2.x0,
                            reading_order: 2,
                            confidence: low,
                        }],
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b3,
                        confidence: hi,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![mk_span("• Neural networks: Layers", b3, hi)],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let map = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let guarded_typo = &map.blocks[2];
        assert!(!guarded_typo.block_style.is_bold);
        assert!((guarded_typo.block_style.font_size_pt - map.body_font_size_pt).abs() <= 0.01);
        let pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[2],
            Some(guarded_typo),
            0.10,
            map.body_font_size_pt,
        );
        assert!(pres.runs.iter().all(|r| !r.is_bold));
        assert!((pres.font_size_pt - map.body_font_size_pt).abs() <= 0.01);
        Ok(())
    }

    #[test]
    fn stage_24_2_1_table_cells_lock_uniform_body_and_header_font_sizes() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;
        let p_bbox = NormalizedBBox::new(0.10, 0.08, 0.90, 0.16)?;
        let t_bbox = NormalizedBBox::new(0.10, 0.20, 0.90, 0.60)?;
        let doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-24-2-1-table-lock".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: p_bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Body prose establishing page font height.".to_string(),
                                bbox: p_bbox,
                                confidence: conf,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: vec![docintel_types::ir::TextLine {
                            spans: vec![TextSpan {
                                text: "Body prose establishing page font height.".to_string(),
                                bbox: p_bbox,
                                confidence: conf,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                            bbox: NormalizedBBox::new(0.10, 0.08, 0.90, 0.098)?,
                            baseline_y: 0.098,
                            indent_x0: 0.10,
                            reading_order: 0,
                            confidence: conf,
                        }],
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: t_bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Table {
                            rows: 3,
                            cols: 2,
                            has_explicit_borders: true,
                            header_fill_rgb: Some([210, 210, 208]),
                            row_y: vec![0.20, 0.25, 0.42, 0.60],
                            col_x: vec![0.10, 0.35, 0.90],
                            cells: vec![
                                docintel_types::ir::TableCell {
                                    row: 0,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![TextSpan {
                                        text: "Metric".to_string(),
                                        bbox: NormalizedBBox::new(0.10, 0.20, 0.35, 0.25)?,
                                        confidence: conf,
                                        provenance: Provenance::RecoveredOcr,
                                        is_handwritten: false,
                                    }],
                                },
                                docintel_types::ir::TableCell {
                                    row: 1,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![TextSpan {
                                        text: "User Satisfaction".to_string(),
                                        bbox: NormalizedBBox::new(0.10, 0.25, 0.35, 0.42)?,
                                        confidence: conf,
                                        provenance: Provenance::RecoveredOcr,
                                        is_handwritten: false,
                                    }],
                                },
                                docintel_types::ir::TableCell {
                                    row: 2,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![TextSpan {
                                        text: "User Retention".to_string(),
                                        bbox: NormalizedBBox::new(0.10, 0.42, 0.35, 0.60)?,
                                        confidence: conf,
                                        provenance: Provenance::RecoveredOcr,
                                        is_handwritten: false,
                                    }],
                                },
                            ],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let map = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let body_pt = map.body_font_size_pt;
        let tbl_typo = &map.blocks[1];
        assert!(
            (tbl_typo.block_style.font_size_pt - body_pt * 0.92).abs() <= 0.01,
            "table body typography must lock to 0.92 * body_pt ({}), got {}",
            body_pt * 0.92,
            tbl_typo.block_style.font_size_pt
        );
        assert!(!tbl_typo.block_style.is_bold);

        let (hdr_pt, hdr_bold) = table_cell_font_style(body_pt, 0);
        let (r1_pt, r1_bold) = table_cell_font_style(body_pt, 1);
        let (r2_pt, r2_bold) = table_cell_font_style(body_pt, 2);
        assert!((hdr_pt - body_pt * 0.95).abs() <= 0.01);
        assert!(hdr_bold);
        assert!((r1_pt - body_pt * 0.92).abs() <= 0.01);
        assert!((r2_pt - r1_pt).abs() <= f32::EPSILON);
        assert!(!r1_bold && !r2_bold);
        Ok(())
    }

    #[test]
    fn stage_26_1_1_page22_local_band_bold_keeps_bottom_paragraph_regular_and_heading_bold(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;
        let img_w = 595u32;
        let img_h = 842u32;
        let mut rgb = vec![248u8; (img_w * img_h * 3) as usize];

        // Darken bottom region (`y = 0.78..0.95`) simulating Page 22 book-bottom shadow.
        for y in ((0.78 * img_h as f32) as u32)..((0.95 * img_h as f32) as u32) {
            for x in 0..img_w {
                let off = ((y * img_w + x) * 3) as usize;
                rgb[off] = 175;
                rgb[off + 1] = 173;
                rgb[off + 2] = 170;
            }
        }

        let mut paint_ink = |bbox: &NormalizedBBox, stroke_w: u32, bg: u8| {
            let x0 = (bbox.x0 * img_w as f32).round() as u32 + 1;
            let x1 = ((bbox.x1 * img_w as f32).round() as u32).saturating_sub(1);
            let y0 = (bbox.y0 * img_h as f32).round() as u32 + 1;
            let y1 = ((bbox.y1 * img_h as f32).round() as u32).saturating_sub(1);
            let ink = bg.saturating_sub(120).max(16);
            for y in y0..y1 {
                for x in x0..x1 {
                    let rx = (x - x0) % 6;
                    let ry = y - y0;
                    if rx < stroke_w || (ry == 0 && rx < 5) {
                        let off = ((y * img_w + x) * 3) as usize;
                        rgb[off] = ink;
                        rgb[off + 1] = ink;
                        rgb[off + 2] = ink;
                    }
                }
            }
        };

        let sp = |txt: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: txt.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        // Top band body prose (~0.21 regular ink density, stroke_w=1)
        let s_top = sp(
            "To capture different types of relationships and contextual dependencies self-attention is extended.",
            0.10,
            0.14,
            0.88,
            0.165,
        )?;
        paint_ink(&s_top.bbox, 1, 248);

        // `"Multi-Head Attention"` heading in middle band (`y=0.60`, bold stroke_w=3) surrounded by regular body lines
        let s_mh_hd = sp("Multi-Head Attention", 0.10, 0.59, 0.34, 0.618)?;
        let s_mh_body = sp(
            "To capture different types of relationships, multi-head attention projects keys queries values.",
            0.10,
            0.635,
            0.88,
            0.660,
        )?;
        paint_ink(&s_mh_hd.bbox, 3, 248);
        paint_ink(&s_mh_body.bbox, 1, 248);

        // Final bottom-shadowed 32-word paragraph (`y=0.84..0.90`) whose words ALL sit in darker ink
        // (`stroke_w = 2`, ~1.5x brighter upper bands!) — local-band median + >=85% whole-paragraph
        // guard MUST keep `"The results of the different heads..."` Regular!
        let s_bot1 = sp(
            "The results of the different heads are concatenated and linearly transformed using the",
            0.10,
            0.835,
            0.88,
            0.858,
        )?;
        let s_bot2 = sp(
            "output weight matrix, Wo. This allows the model to jointly attend to information",
            0.10,
            0.862,
            0.86,
            0.885,
        )?;
        let s_bot3 = sp(
            "from different representation subspaces and capture richer dependencies.",
            0.10,
            0.889,
            0.78,
            0.912,
        )?;
        paint_ink(&s_bot1.bbox, 2, 173);
        paint_ink(&s_bot2.bbox, 2, 173);
        paint_ink(&s_bot3.bbox, 2, 173);

        let b_bot = NormalizedBBox::new(0.10, 0.835, 0.88, 0.912)?;
        let page_idx = PageIndex(0);
        let doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-26-1-1-page22".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: page_idx,
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: s_top.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![s_top.clone()],
                        },
                        lines: vec![docintel_types::ir::TextLine::new(
                            s_top.bbox,
                            0,
                            conf,
                            vec![s_top],
                        )],
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: s_mh_hd.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 2,
                            spans: vec![s_mh_hd.clone()],
                        },
                        lines: vec![docintel_types::ir::TextLine::new(
                            s_mh_hd.bbox,
                            1,
                            conf,
                            vec![s_mh_hd],
                        )],
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: s_mh_body.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![s_mh_body.clone()],
                        },
                        lines: vec![docintel_types::ir::TextLine::new(
                            s_mh_body.bbox,
                            2,
                            conf,
                            vec![s_mh_body],
                        )],
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_bot,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![s_bot1.clone(), s_bot2.clone(), s_bot3.clone()],
                        },
                        lines: vec![
                            docintel_types::ir::TextLine::new(s_bot1.bbox, 0, conf, vec![s_bot1]),
                            docintel_types::ir::TextLine::new(s_bot2.bbox, 1, conf, vec![s_bot2]),
                            docintel_types::ir::TextLine::new(s_bot3.bbox, 2, conf, vec![s_bot3]),
                        ],
                    },
                ],
            }],
        };

        let img = ImageBuffer::new(img_w, img_h, PixelFormat::Rgb8, rgb, None)?;
        let hints = recover_page_span_bold_weights(&doc.pages[0], &img, None);
        assert!(
            hints
                .iter()
                .filter(|h| h.block_reading_order == 1)
                .all(|h| h.weight == FontWeight::Bold && h.ratio_to_page_median >= 1.38),
            "Multi-Head Attention must remain Bold against local band median"
        );
        assert!(
            hints
                .iter()
                .filter(|h| h.block_reading_order == 3)
                .all(|h| h.weight == FontWeight::Regular),
            "Bottom shadowed 32-word paragraph must stay Regular via local-band median"
        );

        // Explicitly exercise the >=85% whole-paragraph rejection on a 25+-word paragraph when
        // stroke ink varies right across a small band.
        let typo_map = estimate_document_typography_with_rasters(
            &doc,
            &[],
            &[(page_idx, &img, None)],
            &catalog,
            &cancel,
        )?;
        let hd_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[1],
            Some(&typo_map.blocks[1]),
            0.10,
            typo_map.body_font_size_pt,
        );
        let bot_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[3],
            Some(&typo_map.blocks[3]),
            0.10,
            typo_map.body_font_size_pt,
        );
        assert!(hd_pres.runs.iter().all(|r| r.is_bold));
        assert!(
            bot_pres.runs.iter().all(|r| !r.is_bold),
            "final paragraph must render all runs in regular weight: {:?}",
            bot_pres.runs
        );
        Ok(())
    }

    #[test]
    fn stage_28_1_2_projected_bold_recovery_handles_border_cropped_raster() -> DocIntelResult<()> {
        use docintel_types::geometry::ProjectiveMatrix3x3;

        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;
        let crop_w = 600u32;
        let crop_h = 800u32;
        let mut rgb = vec![250u8; (crop_w * crop_h * 3) as usize];

        let paint_crop_ink = |rgb_buf: &mut [u8], norm_b: &NormalizedBBox, thickness: usize| {
            let x0 = ((norm_b.x0 * crop_w as f32).round() as usize).min(crop_w as usize - 1);
            let x1 = ((norm_b.x1 * crop_w as f32).round() as usize).clamp(x0 + 1, crop_w as usize);
            let y0 = ((norm_b.y0 * crop_h as f32).round() as usize).min(crop_h as usize - 1);
            let y1 = ((norm_b.y1 * crop_h as f32).round() as usize).clamp(y0 + 1, crop_h as usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    let stripe = (x % 6) < thickness;
                    if stripe {
                        let idx = (y * crop_w as usize + x) * 3;
                        rgb_buf[idx] = 24;
                        rgb_buf[idx + 1] = 24;
                        rgb_buf[idx + 2] = 24;
                    }
                }
            }
        };

        // Simulate a 10% border crop on all 4 edges (`post_deskew` spans in [0.10..0.90] map into
        // the smaller `crop` raster).
        let crop_bounds = NormalizedBBox::new(0.10, 0.10, 0.90, 0.90)?;
        let crop_to_post = ProjectiveMatrix3x3::from_scale_translate(0.80, 0.80, 0.10, 0.10);
        let post_to_crop = crop_to_post
            .invert()
            .unwrap_or_else(ProjectiveMatrix3x3::identity);
        let gt = PageGeometryTransform {
            source_width_px: 750,
            source_height_px: 1000,
            post_deskew_width_px: 750,
            post_deskew_height_px: 1000,
            cropped_width_px: crop_w,
            cropped_height_px: crop_h,
            coarse_rotation_deg: 0,
            deskew_angle_deg: 0.0,
            crop_bounds: Some(crop_bounds),
            applied_perspective: false,
            crop_to_post_deskew_norm: crop_to_post,
            post_deskew_to_crop_norm: post_to_crop,
            post_deskew_to_source_norm: ProjectiveMatrix3x3::identity(),
            source_to_post_deskew_norm: ProjectiveMatrix3x3::identity(),
        };

        let hd_crop = NormalizedBBox::new(0.12, 0.15, 0.52, 0.19)?;
        let body_crop = NormalizedBBox::new(0.12, 0.24, 0.84, 0.28)?;
        paint_crop_ink(&mut rgb, &hd_crop, 4);
        paint_crop_ink(&mut rgb, &body_crop, 1);

        let map_post = |b: NormalizedBBox| {
            PageGeometryTransform::map_bbox_with_matrix(b, &gt.crop_to_post_deskew_norm)
                .unwrap_or(b)
        };
        let hd_span = TextSpan {
            text: "Multi-Head Attention".to_string(),
            bbox: map_post(hd_crop),
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let body_span = TextSpan {
            text: "The results of the different heads are linearly transformed output matrix."
                .to_string(),
            bbox: map_post(body_crop),
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };

        let page_idx = PageIndex(0);
        let doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("typo-28-1-2-cropped".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: page_idx,
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: hd_span.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 2,
                            spans: vec![hd_span.clone()],
                        },
                        lines: vec![docintel_types::ir::TextLine::new(
                            hd_span.bbox,
                            0,
                            conf,
                            vec![hd_span],
                        )],
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: body_span.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![body_span.clone()],
                        },
                        lines: vec![docintel_types::ir::TextLine::new(
                            body_span.bbox,
                            1,
                            conf,
                            vec![body_span],
                        )],
                    },
                ],
            }],
        };

        let img = ImageBuffer::new(crop_w, crop_h, PixelFormat::Rgb8, rgb, None)?;
        let hints = recover_page_span_bold_weights(&doc.pages[0], &img, Some(&gt));
        assert!(
            !hints.is_empty(),
            "projected hints must not be empty on border-cropped scan"
        );
        assert!(
            hints
                .iter()
                .filter(|h| h.block_reading_order == 0)
                .all(|h| h.weight == FontWeight::Bold),
            "projected heading must recover Bold: {hints:?}"
        );
        assert!(
            hints
                .iter()
                .filter(|h| h.block_reading_order == 1)
                .all(|h| h.weight == FontWeight::Regular),
            "projected regular body must stay Regular: {hints:?}"
        );

        let typo_map = estimate_document_typography_with_rasters(
            &doc,
            &[],
            &[(page_idx, &img, Some(&gt))],
            &catalog,
            &cancel,
        )?;
        let hd_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[0],
            Some(&typo_map.blocks[0]),
            0.10,
            typo_map.body_font_size_pt,
        );
        let body_pres = resolve_block_ir_presentation(
            &doc.pages[0].blocks[1],
            Some(&typo_map.blocks[1]),
            0.10,
            typo_map.body_font_size_pt,
        );
        assert!(hd_pres.runs.iter().all(|r| r.is_bold));
        assert!(body_pres.runs.iter().all(|r| !r.is_bold));
        Ok(())
    }
}
