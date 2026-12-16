//! Mathematical expression detection, structural script/fraction parsing, ONNX math recognition,
//! and canonical LaTeX reconstruction (`REQ-OCR-006`).

use std::collections::BTreeSet;

use docintel_types::ir::{BlockIr, BlockKind};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, Provenance,
};
use serde::{Deserialize, Serialize};

use crate::types::{OcrLine, OcrWord};

/// Display classification of a recovered mathematical expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FormulaKind {
    /// Standalone display equation (`OcrBlockKind::Formula`).
    Display,
    /// Technical/algebraic expression embedded inline or as a short equation line.
    Inline,
}

/// Configuration controlling mathematical expression detection and LaTeX conversion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MathConfig {
    /// Minimum horizontal overlap ratio required between numerator and denominator (`default 0.35`).
    pub fraction_overlap_min: f32,
    /// Minimum vertical center shift relative to base glyph height for `^`/`_` scripts (`default 0.18`).
    pub script_vertical_offset_ratio: f32,
    /// Maximum height ratio relative to base glyph height for superscript/subscript detection (`default 0.88`).
    pub script_max_height_ratio: f32,
    /// Confidence threshold below which reconstructed formulas are flagged `uncertain` (`default 0.72`).
    pub uncertainty_threshold: f32,
    /// Maximum extracted formulas per page (`default 128`).
    pub max_formulas_per_page: usize,
}

impl Default for MathConfig {
    fn default() -> Self {
        Self {
            fraction_overlap_min: 0.35,
            script_vertical_offset_ratio: 0.18,
            script_max_height_ratio: 0.88,
            uncertainty_threshold: 0.72,
            max_formulas_per_page: 128,
        }
    }
}

impl MathConfig {
    /// Validates caller-supplied math recognition parameters.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.fraction_overlap_min.is_finite()
            || !(0.05..=1.0).contains(&self.fraction_overlap_min)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MATH_FRAC_OVERLAP",
                "fraction_overlap_min must be within 0.05..=1.0",
            ));
        }
        if !self.script_vertical_offset_ratio.is_finite()
            || !(0.05..=0.80).contains(&self.script_vertical_offset_ratio)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MATH_SCRIPT_OFFSET",
                "script_vertical_offset_ratio must be within 0.05..=0.80",
            ));
        }
        if !self.script_max_height_ratio.is_finite()
            || !(0.20..=0.98).contains(&self.script_max_height_ratio)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MATH_SCRIPT_HEIGHT",
                "script_max_height_ratio must be within 0.20..=0.98",
            ));
        }
        if !self.uncertainty_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MATH_UNCERTAINTY",
                "uncertainty_threshold must be within 0.0..=1.0",
            ));
        }
        if self.max_formulas_per_page == 0 || self.max_formulas_per_page > 1_024 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_FORMULAS",
                "max_formulas_per_page must be within 1..=1024",
            ));
        }
        Ok(())
    }
}

/// Recovered mathematical expression with normalized page coordinates, raw tokens, and LaTeX output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedFormula {
    /// Deterministic page-local formula ID (`"eq_0"`).
    pub formula_id: String,
    /// Display vs inline classification.
    pub kind: FormulaKind,
    /// Normalized page coordinates (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Raw OCR surface string prior to LaTeX macro formatting.
    pub raw_text: String,
    /// Normalized LaTeX math string (without outer `$` delimiters).
    pub latex: String,
    /// Calibrated confidence score (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Explicit low-confidence uncertainty flag (`confidence < uncertainty_threshold`).
    pub uncertain: bool,
    /// Provenance marker (`Provenance::RecoveredOcr` vs inferred structural markup).
    pub provenance: Provenance,
}

impl ExtractedFormula {
    /// Converts this extracted formula into a Stage 5 [`BlockIr`] (`BlockKind::Formula`).
    pub fn to_ir_block(&self, reading_order: u32) -> BlockIr {
        BlockIr {
            reading_order,
            bbox: self.bbox,
            confidence: self.confidence,
            provenance: self.provenance,
            kind: BlockKind::Formula {
                latex: self.latex.clone(),
            },
            lines: Vec::new(),
        }
    }
}

/// Result of scanning OCR lines for display/inline mathematical expressions.
#[derive(Debug, Clone, PartialEq)]
pub struct FormulaExtractionResult {
    /// Extracted mathematical formulas ordered top-to-bottom.
    pub formulas: Vec<ExtractedFormula>,
    /// Line indices covered by extracted formulas (used to mark `OcrBlockKind::Formula`).
    pub matched_line_indices: BTreeSet<usize>,
}

/// Detects mathematical expressions (stacked fractions, superscripts/subscripts, Greek/math symbols,
/// and equations) across ordered OCR lines and converts them cleanly into valid LaTeX.
pub fn extract_formulas_from_lines(
    lines: &[OcrLine],
    config: &MathConfig,
    cancel: &CancelToken,
) -> DocIntelResult<FormulaExtractionResult> {
    cancel.check("math_extract_start")?;
    config.validate()?;
    if lines.is_empty() {
        return Ok(FormulaExtractionResult {
            formulas: Vec::new(),
            matched_line_indices: BTreeSet::new(),
        });
    }

    let mut matched = BTreeSet::new();
    let mut formulas = Vec::new();
    let mut eq_seq = 0usize;

    // Sort candidate line indices top-to-bottom so stacked numerators/bars/denominators pair naturally.
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by(|&a, &b| {
        lines[a]
            .bbox
            .y0
            .total_cmp(&lines[b].bbox.y0)
            .then_with(|| lines[a].bbox.x0.total_cmp(&lines[b].bbox.x0))
    });

    // Pass 1: Detect vertical stacked fractions (`numerator` / `bar` / `denominator`).
    let mut pos = 0usize;
    while pos + 2 < order.len() && formulas.len() < config.max_formulas_per_page {
        cancel.check("math_fractions")?;
        let idx_top = order[pos];
        let idx_mid = order[pos + 1];
        let idx_bot = order[pos + 2];
        if matched.contains(&idx_top) || matched.contains(&idx_mid) || matched.contains(&idx_bot) {
            pos += 1;
            continue;
        }

        let top = &lines[idx_top];
        let mid = &lines[idx_mid];
        let bot = &lines[idx_bot];

        if is_fraction_bar_line(&mid.text)
            && horizontal_overlap_ratio(top.bbox, mid.bbox) >= config.fraction_overlap_min
            && horizontal_overlap_ratio(bot.bbox, mid.bbox) >= config.fraction_overlap_min
            && mid.bbox.y0 >= top.bbox.y0
            && bot.bbox.y0 >= mid.bbox.y0
            && (bot.bbox.y0 - top.bbox.y1) <= (top.bbox.height() + bot.bbox.height()) * 1.5
        {
            let num_tex = line_words_to_latex(top, config);
            let den_tex = line_words_to_latex(bot, config);
            let latex = format!("\\frac{{{num_tex}}}{{{den_tex}}}");
            let raw_text = format!("({})/({})", top.text.trim(), bot.text.trim());
            let bbox = union_boxes(&[top.bbox, mid.bbox, bot.bbox])?;
            let avg_conf = (f64::from(top.confidence.value())
                + f64::from(mid.confidence.value())
                + f64::from(bot.confidence.value()))
                / 3.0;
            let conf = Confidence::new(avg_conf.clamp(0.0, 1.0) as f32)?;
            let uncertain =
                conf.is_uncertain(config.uncertainty_threshold) || top.uncertain || bot.uncertain;

            formulas.push(ExtractedFormula {
                formula_id: format!("eq_{eq_seq}"),
                kind: FormulaKind::Display,
                bbox,
                raw_text,
                latex,
                confidence: conf,
                uncertain,
                provenance: Provenance::RecoveredOcr,
            });
            eq_seq += 1;
            matched.insert(idx_top);
            matched.insert(idx_mid);
            matched.insert(idx_bot);
            pos += 3;
            continue;
        }
        pos += 1;
    }

    // Pass 2: Inspect remaining OCR lines for mathematical equations / technical symbols / scripts.
    for &idx in &order {
        if formulas.len() >= config.max_formulas_per_page {
            break;
        }
        if matched.contains(&idx) {
            continue;
        }
        let line = &lines[idx];
        if !looks_like_math_line(line, config) {
            continue;
        }

        let latex = line_words_to_latex(line, config);
        if latex.is_empty() {
            continue;
        }
        let kind = classify_formula_kind(line);
        let conf = line.confidence;
        let uncertain = line.uncertain || conf.is_uncertain(config.uncertainty_threshold);

        formulas.push(ExtractedFormula {
            formula_id: format!("eq_{eq_seq}"),
            kind,
            bbox: line.bbox,
            raw_text: line.text.trim().to_string(),
            latex,
            confidence: conf,
            uncertain,
            provenance: Provenance::RecoveredOcr,
        });
        eq_seq += 1;
        matched.insert(idx);
    }

    Ok(FormulaExtractionResult {
        formulas,
        matched_line_indices: matched,
    })
}

/// Converts a raw Unicode OCR formula line into normalized LaTeX, collapsing superscript/subscript
/// spatial offsets among [`OcrLine::words`] when spatial word coordinates are available.
pub fn line_words_to_latex(line: &OcrLine, config: &MathConfig) -> String {
    if line.words.len() < 2 {
        return unicode_math_to_latex(&line.text);
    }

    let mut words = line.words.clone();
    words.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));

    // Estimate dominant baseline line height from taller body/operator tokens (upper quartile height).
    let mut heights: Vec<f32> = words.iter().map(|w| w.bbox.height().max(0.005)).collect();
    heights.sort_by(f32::total_cmp);
    let base_idx = ((heights.len() * 3) / 4).min(heights.len() - 1);
    let base_h = heights[base_idx];

    let body_cys: Vec<f32> = words
        .iter()
        .filter(|w| w.bbox.height() >= base_h * 0.78)
        .map(|w| (w.bbox.y0 + w.bbox.y1) * 0.5)
        .collect();
    let base_cy = if body_cys.is_empty() {
        (line.bbox.y0 + line.bbox.y1) * 0.5
    } else {
        body_cys.iter().sum::<f32>() / (body_cys.len() as f32)
    };

    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        let tex_tok = unicode_math_to_latex(&w.text);
        if tex_tok.is_empty() {
            continue;
        }
        let cy = (w.bbox.y0 + w.bbox.y1) * 0.5;
        let h = w.bbox.height();

        let prev = i.checked_sub(1).and_then(|pi| words.get(pi));
        let close_to_prev = prev.is_some_and(|p| (w.bbox.x0 - p.bbox.x1) <= base_h * 1.4);
        let is_small = h <= base_h * config.script_max_height_ratio;
        let prev_is_script_base = prev.is_some_and(|p| !is_operator_only(&p.text));

        if close_to_prev && is_small && prev_is_script_base {
            let offset = cy - base_cy;
            if offset < -base_h * config.script_vertical_offset_ratio {
                push_latex_script(&mut out, '^', &tex_tok);
                continue;
            }
            if offset > base_h * config.script_vertical_offset_ratio {
                push_latex_script(&mut out, '_', &tex_tok);
                continue;
            }
        }

        if !out.is_empty() && needs_space_before(&out, &tex_tok) {
            out.push(' ');
        }
        out.push_str(&tex_tok);
    }

    out.trim().to_string()
}

/// Converts a single mathematical text string containing Unicode math operators, Greek letters,
/// and Unicode superscripts/subscripts into standard LaTeX macros.
pub fn unicode_math_to_latex(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let mut out = String::with_capacity(trimmed.len() + 16);
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];

        // Group contiguous Unicode superscript digits/symbols into `^{...}` / `^x`.
        if let Some(sup) = map_unicode_superscript(ch) {
            let mut run = String::new();
            run.push(sup);
            i += 1;
            while i < chars.len() {
                if let Some(next_sup) = map_unicode_superscript(chars[i]) {
                    run.push(next_sup);
                    i += 1;
                } else {
                    break;
                }
            }
            push_latex_script(&mut out, '^', &run);
            continue;
        }

        // Group contiguous Unicode subscript digits/symbols into `_{...}` / `_x`.
        if let Some(sub) = map_unicode_subscript(ch) {
            let mut run = String::new();
            run.push(sub);
            i += 1;
            while i < chars.len() {
                if let Some(next_sub) = map_unicode_subscript(chars[i]) {
                    run.push(next_sub);
                    i += 1;
                } else {
                    break;
                }
            }
            push_latex_script(&mut out, '_', &run);
            continue;
        }

        // Convert `√(expr)` or `√x` -> `\sqrt{expr}` / `\sqrt{x}`.
        if ch == '√' {
            i += 1;
            while i < chars.len() && chars[i] == ' ' {
                i += 1;
            }
            if i < chars.len() && chars[i] == '(' {
                if let Some((inside, next_i)) = extract_paren_group(&chars, i) {
                    let inner_tex = unicode_math_to_latex(&inside);
                    ensure_macro_space(&mut out, "\\sqrt");
                    out.push_str(&format!("\\sqrt{{{inner_tex}}}"));
                    i = next_i;
                    continue;
                }
            } else if i < chars.len() {
                let mut atom = String::new();
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '.') {
                    atom.push(chars[i]);
                    i += 1;
                }
                if !atom.is_empty() {
                    ensure_macro_space(&mut out, "\\sqrt");
                    out.push_str(&format!("\\sqrt{{{atom}}}"));
                    continue;
                }
            }
            ensure_macro_space(&mut out, "\\sqrt");
            out.push_str("\\sqrt");
            continue;
        }

        if let Some(latex_macro) = map_math_symbol_macro(ch) {
            ensure_macro_space(&mut out, latex_macro);
            out.push_str(latex_macro);
            if latex_macro.starts_with('\\')
                && i + 1 < chars.len()
                && chars[i + 1].is_ascii_alphanumeric()
            {
                out.push(' ');
            }
            i += 1;
            continue;
        }

        if ch == ' ' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
        i += 1;
    }

    out.trim().to_string()
}

/// Checks whether a line looks like a display or inline mathematical expression.
pub fn looks_like_math_line(line: &OcrLine, config: &MathConfig) -> bool {
    let trimmed = line.text.trim();
    if trimmed.is_empty() || is_fraction_bar_line(trimmed) {
        return false;
    }

    let has_math_unicode = trimmed.chars().any(|c| {
        map_math_symbol_macro(c).is_some()
            || map_unicode_superscript(c).is_some()
            || map_unicode_subscript(c).is_some()
            || c == '√'
    });
    if has_math_unicode {
        return true;
    }

    // Also recognize explicit LaTeX macro tokens (e.g., from an ONNX `MathRecognition` model).
    if trimmed.contains("\\frac")
        || trimmed.contains("\\sum")
        || trimmed.contains("\\int")
        || trimmed.contains("\\sqrt")
        || trimmed.contains("\\alpha")
        || trimmed.contains("\\pi")
        || trimmed.contains('^')
    {
        return true;
    }

    // Recognize compact symbolic equations such as `E = mc^2`, `f(x) = a + b`, or spatial super/subscripts.
    let has_eq = trimmed.contains('=');
    let has_op = trimmed.contains('+') || trimmed.contains('*') || trimmed.contains('/');
    let words = trimmed.split_whitespace().count();
    if has_eq && has_op && words <= 14 {
        return true;
    }

    has_spatial_scripts(&line.words, line.bbox, config) && (has_eq || has_op || words <= 6)
}

fn has_spatial_scripts(words: &[OcrWord], line_bbox: NormalizedBBox, config: &MathConfig) -> bool {
    if words.len() < 2 {
        return false;
    }
    let mut heights: Vec<f32> = words.iter().map(|w| w.bbox.height().max(0.005)).collect();
    heights.sort_by(f32::total_cmp);
    let base_h = heights[(heights.len() * 3) / 4];
    let base_cy = (line_bbox.y0 + line_bbox.y1) * 0.5;

    for i in 1..words.len() {
        let prev = &words[i - 1];
        let curr = &words[i];
        let close = (curr.bbox.x0 - prev.bbox.x1) <= base_h * 1.4;
        let small = curr.bbox.height() <= base_h * config.script_max_height_ratio;
        let cy = (curr.bbox.y0 + curr.bbox.y1) * 0.5;
        if close && small && (cy - base_cy).abs() > base_h * config.script_vertical_offset_ratio {
            return true;
        }
    }
    false
}

fn classify_formula_kind(line: &OcrLine) -> FormulaKind {
    let words = line.text.split_whitespace().count();
    let centered = (line.bbox.x0 + line.bbox.x1) * 0.5;
    let is_centered_short =
        line.bbox.x0 >= 0.14 && (0.35..=0.72).contains(&centered) && words <= 12;
    let has_display_op =
        line.text.contains('∑') || line.text.contains('∫') || line.text.contains("\\frac");
    if is_centered_short || has_display_op {
        FormulaKind::Display
    } else {
        FormulaKind::Inline
    }
}

fn is_fraction_bar_line(text: &str) -> bool {
    let t = text.trim();
    if t.len() < 2 {
        return false;
    }
    t.chars()
        .all(|c| matches!(c, '-' | '_' | '─' | '━' | '—' | '–'))
}

fn horizontal_overlap_ratio(a: NormalizedBBox, b: NormalizedBBox) -> f32 {
    let inter = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let min_w = a.width().min(b.width()).max(1e-5);
    inter / min_w
}

fn union_boxes(boxes: &[NormalizedBBox]) -> DocIntelResult<NormalizedBBox> {
    let mut x0 = 1.0f32;
    let mut y0 = 1.0f32;
    let mut x1 = 0.0f32;
    let mut y1 = 0.0f32;
    for b in boxes {
        x0 = x0.min(b.x0);
        y0 = y0.min(b.y0);
        x1 = x1.max(b.x1);
        y1 = y1.max(b.y1);
    }
    NormalizedBBox::new(x0, y0, x1, y1)
}

fn push_latex_script(out: &mut String, op: char, token: &str) {
    out.push(op);
    if token.chars().count() == 1 {
        out.push_str(token);
    } else {
        out.push('{');
        out.push_str(token);
        out.push('}');
    }
}

fn is_operator_only(tok: &str) -> bool {
    let t = tok.trim();
    matches!(
        t,
        "=" | "+" | "-" | "*" | "/" | "|" | "∥" | "·" | "×" | "," | "(" | "[" | "{"
    )
}

fn is_function_call_prefix(existing: &str) -> bool {
    let trimmed = existing.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    // Single-letter math function name (`P`, `f`, `g`, `Q`) at start or after delimiter/operator,
    // or standard math operator macro (`\Pr`, `\sin`, `\cos`, `\log`, `\exp`, `\det`).
    let last_token = trimmed
        .rsplit(|c: char| {
            c.is_whitespace()
                || matches!(c, '=' | '+' | '-' | '*' | '/' | '|' | '(' | '[' | '{' | ',')
        })
        .next()
        .unwrap_or("");
    (last_token.len() == 1 && last_token.chars().all(|c| c.is_ascii_alphabetic()))
        || matches!(
            last_token,
            "\\Pr" | "\\sin" | "\\cos" | "\\tan" | "\\log" | "\\ln" | "\\exp" | "\\det" | "Pr"
        )
}

fn needs_space_before(existing: &str, next_tok: &str) -> bool {
    if existing.ends_with(' ')
        || existing.ends_with('(')
        || existing.ends_with('[')
        || existing.ends_with('{')
    {
        return false;
    }
    if matches!(next_tok, ")" | "]" | "}" | "," | ";" | ":") {
        return false;
    }
    if next_tok.starts_with('(') && is_function_call_prefix(existing) {
        return false;
    }
    true
}

fn ensure_macro_space(out: &mut String, macro_str: &str) {
    if out.is_empty() || out.ends_with(' ') || out.ends_with('{') || out.ends_with('(') {
        return;
    }
    if macro_str.starts_with('\\')
        && out
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '}' || c == ')')
    {
        out.push(' ');
    }
}

fn extract_paren_group(chars: &[char], open_idx: usize) -> Option<(String, usize)> {
    if chars.get(open_idx) != Some(&'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut inner = String::new();
    for (idx, &ch) in chars.iter().enumerate().skip(open_idx) {
        if ch == '(' {
            depth += 1;
            if depth > 1 {
                inner.push(ch);
            }
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some((inner, idx + 1));
            }
            inner.push(ch);
        } else {
            inner.push(ch);
        }
    }
    None
}

const fn map_unicode_superscript(c: char) -> Option<char> {
    match c {
        '⁰' => Some('0'),
        '¹' => Some('1'),
        '²' => Some('2'),
        '³' => Some('3'),
        '⁴' => Some('4'),
        '⁵' => Some('5'),
        '⁶' => Some('6'),
        '⁷' => Some('7'),
        '⁸' => Some('8'),
        '⁹' => Some('9'),
        '⁺' => Some('+'),
        '⁻' => Some('-'),
        'ⁿ' => Some('n'),
        'ⁱ' => Some('i'),
        _ => None,
    }
}

const fn map_unicode_subscript(c: char) -> Option<char> {
    match c {
        '₀' => Some('0'),
        '₁' => Some('1'),
        '₂' => Some('2'),
        '₃' => Some('3'),
        '₄' => Some('4'),
        '₅' => Some('5'),
        '₆' => Some('6'),
        '₇' => Some('7'),
        '₈' => Some('8'),
        '₉' => Some('9'),
        '₊' => Some('+'),
        '₋' => Some('-'),
        'ᵢ' => Some('i'),
        'ₙ' => Some('n'),
        _ => None,
    }
}

const fn map_math_symbol_macro(c: char) -> Option<&'static str> {
    match c {
        'α' => Some("\\alpha"),
        'β' => Some("\\beta"),
        'γ' => Some("\\gamma"),
        'δ' => Some("\\delta"),
        'Δ' => Some("\\Delta"),
        'ε' | 'ϵ' => Some("\\epsilon"),
        'ζ' => Some("\\zeta"),
        'η' => Some("\\eta"),
        'θ' => Some("\\theta"),
        'Θ' => Some("\\Theta"),
        'κ' => Some("\\kappa"),
        'λ' => Some("\\lambda"),
        'Λ' => Some("\\Lambda"),
        'μ' => Some("\\mu"),
        'ν' => Some("\\nu"),
        'ξ' => Some("\\xi"),
        'π' => Some("\\pi"),
        'Π' => Some("\\Pi"),
        'ρ' => Some("\\rho"),
        'σ' => Some("\\sigma"),
        'Σ' => Some("\\Sigma"),
        'τ' => Some("\\tau"),
        'φ' | 'ϕ' => Some("\\phi"),
        'Φ' => Some("\\Phi"),
        'ψ' => Some("\\psi"),
        'Ψ' => Some("\\Psi"),
        'ω' => Some("\\omega"),
        'Ω' => Some("\\Omega"),
        '∑' => Some("\\sum"),
        '∏' => Some("\\prod"),
        '∫' => Some("\\int"),
        '∬' => Some("\\iint"),
        '∮' => Some("\\oint"),
        '∂' => Some("\\partial"),
        '∇' => Some("\\nabla"),
        '∞' => Some("\\infty"),
        '±' => Some("\\pm"),
        '∓' => Some("\\mp"),
        '×' => Some("\\times"),
        '÷' => Some("\\div"),
        '·' | '⋅' => Some("\\cdot"),
        '≈' => Some("\\approx"),
        '≠' => Some("\\neq"),
        '≤' => Some("\\leq"),
        '≥' => Some("\\geq"),
        '≪' => Some("\\ll"),
        '≫' => Some("\\gg"),
        '≡' => Some("\\equiv"),
        '∝' => Some("\\propto"),
        '∈' => Some("\\in"),
        '∉' => Some("\\notin"),
        '⊂' => Some("\\subset"),
        '⊆' => Some("\\subseteq"),
        '∪' => Some("\\cup"),
        '∩' => Some("\\cap"),
        '∀' => Some("\\forall"),
        '∃' => Some("\\exists"),
        '⇒' => Some("\\Rightarrow"),
        '→' => Some("\\to"),
        '↔' => Some("\\leftrightarrow"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_word(
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        conf: f32,
    ) -> DocIntelResult<OcrWord> {
        Ok(OcrWord {
            text: text.to_string(),
            bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
            confidence: Confidence::new(conf)?,
            uncertain: conf < 0.72,
            handwriting_suspected: false,
            provenance: Provenance::RecoveredOcr,
        })
    }

    fn mk_line(words: Vec<OcrWord>) -> DocIntelResult<OcrLine> {
        let mut x0 = 1.0f32;
        let mut y0 = 1.0f32;
        let mut x1 = 0.0f32;
        let mut y1 = 0.0f32;
        let mut parts = Vec::new();
        for w in &words {
            x0 = x0.min(w.bbox.x0);
            y0 = y0.min(w.bbox.y0);
            x1 = x1.max(w.bbox.x1);
            y1 = y1.max(w.bbox.y1);
            parts.push(w.text.as_str());
        }
        Ok(OcrLine {
            text: parts.join(" "),
            words,
            bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
            confidence: Confidence::new(0.95)?,
            reading_order: 0,
            uncertain: false,
        })
    }

    #[test]
    fn stacked_fraction_scripts_greek_operators_and_latex_macros_reconstruct_cleanly(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();

        // Line 0..2: stacked fraction `(a² + b²) / (2πr)` separated by `-----` vinculum bar
        let num = mk_line(vec![
            mk_word("a²", 0.36, 0.12, 0.42, 0.16, 0.96)?,
            mk_word("+", 0.43, 0.12, 0.46, 0.16, 0.97)?,
            mk_word("b²", 0.47, 0.12, 0.53, 0.16, 0.95)?,
        ])?;
        let bar = mk_line(vec![mk_word("────────", 0.34, 0.17, 0.56, 0.178, 0.98)?])?;
        let den = mk_line(vec![mk_word("2πr", 0.41, 0.185, 0.49, 0.225, 0.94)?])?;

        // Line 3: Spatial super/subscript expression: x_i^2 + √(y + 1) ≤ ∞
        let eq_spatial = mk_line(vec![
            mk_word("x", 0.22, 0.32, 0.26, 0.37, 0.96)?,
            mk_word("i", 0.262, 0.355, 0.28, 0.382, 0.93)?, // subscript (cy = 0.368 vs 0.345)
            mk_word("2", 0.282, 0.305, 0.30, 0.332, 0.94)?, // superscript (cy = 0.318)
            mk_word("+", 0.32, 0.32, 0.35, 0.37, 0.98)?,
            mk_word("√(y+1)", 0.36, 0.32, 0.48, 0.37, 0.92)?,
            mk_word("≤", 0.50, 0.32, 0.53, 0.37, 0.97)?,
            mk_word("∞", 0.55, 0.32, 0.59, 0.37, 0.96)?,
        ])?;

        // Line 4: Plain prose sentence must NOT trigger false-positive formula extraction.
        let prose = mk_line(vec![mk_word(
            "Standard summary paragraph text.",
            0.10,
            0.48,
            0.80,
            0.51,
            0.97,
        )?])?;

        let mut low_conf_eq = mk_line(vec![mk_word(
            "∑ αᵢ ≈ ∫ β dt",
            0.25,
            0.60,
            0.60,
            0.65,
            0.58,
        )?])?;
        low_conf_eq.confidence = Confidence::new(0.58)?;
        low_conf_eq.uncertain = true;

        let res = extract_formulas_from_lines(
            &[num, bar, den, eq_spatial, prose, low_conf_eq],
            &MathConfig::default(),
            &cancel,
        )?;
        assert_eq!(res.formulas.len(), 3);
        assert_eq!(res.matched_line_indices, BTreeSet::from([0, 1, 2, 3, 5]));

        assert_eq!(res.formulas[0].kind, FormulaKind::Display);
        assert_eq!(res.formulas[0].latex, "\\frac{a^2 + b^2}{2 \\pi r}");
        assert!(!res.formulas[0].uncertain);

        assert_eq!(res.formulas[1].latex, "x_i^2 + \\sqrt{y+1} \\leq \\infty");

        assert_eq!(
            res.formulas[2].latex,
            "\\sum \\alpha_i \\approx \\int \\beta dt"
        );
        assert!(res.formulas[2].uncertain);

        let ir = res.formulas[0].to_ir_block(0);
        assert_eq!(
            ir.kind,
            BlockKind::Formula {
                latex: "\\frac{a^2 + b^2}{2 \\pi r}".to_string()
            }
        );

        let invalid = MathConfig {
            fraction_overlap_min: 1.5,
            ..MathConfig::default()
        };
        assert!(extract_formulas_from_lines(&[], &invalid, &cancel).is_err());

        let canceled = CancelToken::new();
        canceled.cancel();
        assert!(extract_formulas_from_lines(&[], &MathConfig::default(), &canceled).is_err());
        Ok(())
    }

    #[test]
    fn inline_conditional_probability_preserves_spacing_without_splitting_function_paren(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let line = mk_line(vec![
            mk_word("P", 0.12, 0.40, 0.14, 0.43, 0.96)?,
            mk_word("(Y", 0.142, 0.40, 0.18, 0.43, 0.96)?,
            mk_word("|", 0.185, 0.40, 0.195, 0.43, 0.95)?,
            mk_word("X)", 0.20, 0.40, 0.23, 0.43, 0.96)?,
            mk_word("=", 0.24, 0.40, 0.26, 0.43, 0.97)?,
            mk_word("f", 0.27, 0.40, 0.285, 0.43, 0.96)?,
            mk_word("(x)", 0.287, 0.40, 0.33, 0.43, 0.96)?,
            mk_word("+", 0.34, 0.40, 0.36, 0.43, 0.97)?,
            mk_word("0.5", 0.37, 0.40, 0.42, 0.43, 0.97)?,
        ])?;
        let res = extract_formulas_from_lines(&[line], &MathConfig::default(), &cancel)?;
        assert_eq!(res.formulas.len(), 1);
        assert_eq!(res.formulas[0].latex, "P(Y | X) = f(x) + 0.5");
        Ok(())
    }
}
