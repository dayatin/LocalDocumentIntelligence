//! Offline OCR language packs, script classification, Unicode/RTL normalization,
//! and multi-script CER/WER accuracy evaluation (`REQ-OCR-002`, `ADR-005`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Canonical writing-system script family routed to script-specialized OCR recognizers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum OcrScriptFamily {
    /// English, Western/Central European Latin alphabets.
    Latin,
    /// Chinese / Japanese Kanji+Kana scripts (`ch`, `zh`, `ja`).
    Cjk,
    /// Russian, Ukrainian, Bulgarian, Serbian Cyrillic alphabets.
    Cyrillic,
    /// Arabic, Persian/Farsi, Urdu right-to-left cursive scripts.
    Arabic,
    /// Hindi, Marathi, Nepali Devanagari abugida script.
    Devanagari,
    /// Korean Hangul script (`ko`).
    Hangul,
    /// Greek alphabet (`el`).
    Greek,
    /// Hebrew right-to-left alphabet (`he`, `iw`).
    Hebrew,
    /// Thai script (`th`).
    Thai,
    /// Mixed or universal multilingual pack fallback.
    Multilingual,
}

impl OcrScriptFamily {
    /// Returns `true` when lines in this script flow right-to-left logically.
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Arabic | Self::Hebrew)
    }

    /// Canonical ONNX recognizer pack family identifier for this script.
    pub const fn default_pack_id(self) -> &'static str {
        match self {
            Self::Latin => "ppocr-v4-en",
            Self::Cjk => "ppocr-v4-ch",
            Self::Cyrillic => "ppocr-v4-cyrillic",
            Self::Arabic => "ppocr-v4-arabic",
            Self::Devanagari => "ppocr-v4-devanagari",
            Self::Hangul => "ppocr-v4-korean",
            Self::Greek => "ppocr-v4-el",
            Self::Hebrew => "ppocr-v4-multi",
            Self::Thai => "ppocr-v4-multi",
            Self::Multilingual => "ppocr-v4-multi",
        }
    }
}

/// Static metadata describing a supported offline language pack (`REQ-OCR-002`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguagePackDescriptor {
    /// Normalized primary ISO-639 code (e.g., `"en"`, `"zh"`, `"ar"`, `"hi"`, `"ru"`).
    pub iso_code: &'static str,
    /// Human-readable language label.
    pub display_name: &'static str,
    /// Writing script family.
    pub script: OcrScriptFamily,
    /// True for right-to-left scripts (`ar`, `fa`, `ur`).
    pub is_rtl: bool,
    /// Recommended PaddleOCR pack identifier.
    pub onnx_pack_id: &'static str,
    /// Corresponding Tesseract `tessdata` language identifier.
    pub tesseract_code: &'static str,
}

const BUILTIN_LANGUAGE_PACKS: &[LanguagePackDescriptor] = &[
    LanguagePackDescriptor {
        iso_code: "en",
        display_name: "English",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-en",
        tesseract_code: "eng",
    },
    LanguagePackDescriptor {
        iso_code: "fr",
        display_name: "French",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "fra",
    },
    LanguagePackDescriptor {
        iso_code: "de",
        display_name: "German",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "deu",
    },
    LanguagePackDescriptor {
        iso_code: "es",
        display_name: "Spanish",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "spa",
    },
    LanguagePackDescriptor {
        iso_code: "zh",
        display_name: "Chinese (Simplified/Traditional)",
        script: OcrScriptFamily::Cjk,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-ch",
        tesseract_code: "chi_sim",
    },
    LanguagePackDescriptor {
        iso_code: "ja",
        display_name: "Japanese",
        script: OcrScriptFamily::Cjk,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-japan",
        tesseract_code: "jpn",
    },
    LanguagePackDescriptor {
        iso_code: "ko",
        display_name: "Korean",
        script: OcrScriptFamily::Hangul,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-korean",
        tesseract_code: "kor",
    },
    LanguagePackDescriptor {
        iso_code: "ru",
        display_name: "Russian",
        script: OcrScriptFamily::Cyrillic,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-cyrillic",
        tesseract_code: "rus",
    },
    LanguagePackDescriptor {
        iso_code: "uk",
        display_name: "Ukrainian",
        script: OcrScriptFamily::Cyrillic,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-cyrillic",
        tesseract_code: "ukr",
    },
    LanguagePackDescriptor {
        iso_code: "ar",
        display_name: "Arabic",
        script: OcrScriptFamily::Arabic,
        is_rtl: true,
        onnx_pack_id: "ppocr-v4-arabic",
        tesseract_code: "ara",
    },
    LanguagePackDescriptor {
        iso_code: "fa",
        display_name: "Persian (Farsi)",
        script: OcrScriptFamily::Arabic,
        is_rtl: true,
        onnx_pack_id: "ppocr-v4-arabic",
        tesseract_code: "fas",
    },
    LanguagePackDescriptor {
        iso_code: "ur",
        display_name: "Urdu",
        script: OcrScriptFamily::Arabic,
        is_rtl: true,
        onnx_pack_id: "ppocr-v4-arabic",
        tesseract_code: "urd",
    },
    LanguagePackDescriptor {
        iso_code: "hi",
        display_name: "Hindi",
        script: OcrScriptFamily::Devanagari,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-devanagari",
        tesseract_code: "hin",
    },
    LanguagePackDescriptor {
        iso_code: "mr",
        display_name: "Marathi",
        script: OcrScriptFamily::Devanagari,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-devanagari",
        tesseract_code: "mar",
    },
    LanguagePackDescriptor {
        iso_code: "ne",
        display_name: "Nepali",
        script: OcrScriptFamily::Devanagari,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-devanagari",
        tesseract_code: "nep",
    },
    LanguagePackDescriptor {
        iso_code: "it",
        display_name: "Italian",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "ita",
    },
    LanguagePackDescriptor {
        iso_code: "pt",
        display_name: "Portuguese",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "por",
    },
    LanguagePackDescriptor {
        iso_code: "nl",
        display_name: "Dutch",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "nld",
    },
    LanguagePackDescriptor {
        iso_code: "pl",
        display_name: "Polish",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "pol",
    },
    LanguagePackDescriptor {
        iso_code: "tr",
        display_name: "Turkish",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "tur",
    },
    LanguagePackDescriptor {
        iso_code: "vi",
        display_name: "Vietnamese",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "vie",
    },
    LanguagePackDescriptor {
        iso_code: "id",
        display_name: "Indonesian",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "ind",
    },
    LanguagePackDescriptor {
        iso_code: "sv",
        display_name: "Swedish",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "swe",
    },
    LanguagePackDescriptor {
        iso_code: "cs",
        display_name: "Czech",
        script: OcrScriptFamily::Latin,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-latin",
        tesseract_code: "ces",
    },
    LanguagePackDescriptor {
        iso_code: "bg",
        display_name: "Bulgarian",
        script: OcrScriptFamily::Cyrillic,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-cyrillic",
        tesseract_code: "bul",
    },
    LanguagePackDescriptor {
        iso_code: "sr",
        display_name: "Serbian",
        script: OcrScriptFamily::Cyrillic,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-cyrillic",
        tesseract_code: "srp",
    },
    LanguagePackDescriptor {
        iso_code: "el",
        display_name: "Greek",
        script: OcrScriptFamily::Greek,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-el",
        tesseract_code: "ell",
    },
    LanguagePackDescriptor {
        iso_code: "he",
        display_name: "Hebrew",
        script: OcrScriptFamily::Hebrew,
        is_rtl: true,
        onnx_pack_id: "ppocr-v4-multi",
        tesseract_code: "heb",
    },
    LanguagePackDescriptor {
        iso_code: "th",
        display_name: "Thai",
        script: OcrScriptFamily::Thai,
        is_rtl: false,
        onnx_pack_id: "ppocr-v4-multi",
        tesseract_code: "tha",
    },
];

/// Returns all built-in offline language pack descriptors across Latin and non-Latin scripts.
pub fn builtin_language_packs() -> &'static [LanguagePackDescriptor] {
    BUILTIN_LANGUAGE_PACKS
}

/// Resolves a BCP-47 / ISO-639 tag (e.g., `"en-US"`, `"zh-Hans"`, `"ar"`) to a descriptor.
pub fn lookup_language_descriptor(tag: &str) -> Option<&'static LanguagePackDescriptor> {
    let base = normalize_lang_subtag(tag);
    let mapped = match base.as_str() {
        "ch" => "zh",
        "jp" => "ja",
        "latin" => "fr",
        "cyrillic" => "ru",
        "arabic" => "ar",
        "devanagari" => "hi",
        other => other,
    };
    BUILTIN_LANGUAGE_PACKS.iter().find(|d| d.iso_code == mapped)
}

/// Maps requested language tags into Tesseract `+`-joined `tessdata` codes (`"eng+ara"`).
pub fn resolve_tesseract_lang_arg(languages: &[String]) -> String {
    let mut codes = Vec::new();
    for lang in languages {
        let code = lookup_language_descriptor(lang)
            .map(|d| d.tesseract_code)
            .unwrap_or("eng");
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    if codes.is_empty() {
        "eng".to_string()
    } else {
        codes.join("+")
    }
}

/// Determines primary [`OcrScriptFamily`] from caller language preferences.
pub fn primary_script_for_languages(languages: &[String]) -> OcrScriptFamily {
    let mut scripts = Vec::new();
    for lang in languages {
        let script = lookup_language_descriptor(lang)
            .map(|d| d.script)
            .unwrap_or(OcrScriptFamily::Latin);
        if !scripts.contains(&script) {
            scripts.push(script);
        }
    }
    match scripts.len() {
        0 => OcrScriptFamily::Latin,
        1 => scripts[0],
        _ if scripts.contains(&OcrScriptFamily::Cjk)
            && scripts.len() == 2
            && scripts.contains(&OcrScriptFamily::Latin) =>
        {
            OcrScriptFamily::Cjk
        }
        _ => OcrScriptFamily::Multilingual,
    }
}

/// Returns per-script character counts observed across Unicode codepoints in `text` (`v1.2-1.3.1`).
pub fn detect_script_distribution(text: &str) -> BTreeMap<OcrScriptFamily, usize> {
    let mut counts: BTreeMap<OcrScriptFamily, usize> = BTreeMap::new();
    for ch in text.chars() {
        let cp = ch as u32;
        let family = if (0x0600..=0x06FF).contains(&cp)
            || (0x0750..=0x077F).contains(&cp)
            || (0x08A0..=0x08FF).contains(&cp)
        {
            Some(OcrScriptFamily::Arabic)
        } else if (0x0590..=0x05FF).contains(&cp) {
            Some(OcrScriptFamily::Hebrew)
        } else if (0x0370..=0x03FF).contains(&cp) || (0x1F00..=0x1FFF).contains(&cp) {
            Some(OcrScriptFamily::Greek)
        } else if (0x0E00..=0x0E7F).contains(&cp) {
            Some(OcrScriptFamily::Thai)
        } else if (0x0400..=0x04FF).contains(&cp) || (0x0500..=0x052F).contains(&cp) {
            Some(OcrScriptFamily::Cyrillic)
        } else if (0x0900..=0x097F).contains(&cp) {
            Some(OcrScriptFamily::Devanagari)
        } else if (0x4E00..=0x9FFF).contains(&cp)
            || (0x3400..=0x4DBF).contains(&cp)
            || (0x3040..=0x30FF).contains(&cp)
        {
            Some(OcrScriptFamily::Cjk)
        } else if (0xAC00..=0xD7AF).contains(&cp) || (0x1100..=0x11FF).contains(&cp) {
            Some(OcrScriptFamily::Hangul)
        } else if ch.is_alphabetic() {
            Some(OcrScriptFamily::Latin)
        } else {
            None
        };
        if let Some(script) = family {
            *counts.entry(script).or_insert(0) += 1;
        }
    }
    counts
}

/// Classifies the dominant script observed across Unicode codepoints in recognized text.
pub fn detect_dominant_script(text: &str) -> OcrScriptFamily {
    detect_script_distribution(text)
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .map(|(script, _)| script)
        .unwrap_or(OcrScriptFamily::Latin)
}

/// Normalizes recognized OCR strings: strips disallowed control glyphs/U+FFFD while preserving
/// Unicode combining marks (Devanagari/Arabic/Latin accents), collapses redundant spaces, and
/// restores missing ASCII punctuation spacing (`,`, `;`, `:`, sentence-ending `.`) safely.
pub fn normalize_ocr_unicode(text: &str, _script: OcrScriptFamily) -> String {
    let mut lines_out = Vec::new();
    for raw_line in text.lines() {
        let cleaned: String = raw_line
            .chars()
            .filter(|&c| c != '\u{FFFD}' && (!c.is_control() || c == '\t'))
            .collect();
        let normalized_ws = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !normalized_ws.is_empty() {
            lines_out.push(normalize_punctuation_spacing(&normalized_ws));
        }
    }
    lines_out.join("\n")
}

/// Inserts missing spaces after `,`, `;`, `:`, or sentence-ending `.` without corrupting
/// numeric decimals (`1.1`), thousands separators (`1,000`), URLs (`https://`), math ratios
/// (`a:b`, `P(Y | X)`), symbols, or initialisms (`e.g.`).
pub fn normalize_punctuation_spacing(line: &str) -> String {
    if line.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(line.len().saturating_add(4));

    for i in 0..n {
        let c = chars[i];
        out.push(c);
        let Some(&next) = chars.get(i + 1) else {
            continue;
        };
        let next2 = chars.get(i + 2).copied();
        let prev = i.checked_sub(1).and_then(|j| chars.get(j).copied());
        let prev2 = i.checked_sub(2).and_then(|j| chars.get(j).copied());

        match c {
            '•' => {
                // Restore space after a leading bullet symbol (`•Logistic` -> `• Logistic`)
                // without touching infix middle dots.
                if i == 0 && (next.is_alphabetic() || next.is_ascii_digit()) {
                    out.push(' ');
                }
            }
            ',' | ';' => {
                // Preserve compact math tuple notation like `P(x,y)` when single-char tokens are
                // inside parentheses, while restoring missing space in prose (`Formally,they`).
                let compact_math_tuple = prev.is_some_and(|p| p.is_ascii_alphabetic())
                    && !prev2.is_some_and(|p| p.is_ascii_alphabetic())
                    && next.is_ascii_alphabetic()
                    && !next2.is_some_and(|n2| n2.is_ascii_alphabetic())
                    && i >= 2
                    && chars[..i].contains(&'(')
                    && chars[i + 1..].contains(&')');
                if next.is_ascii_alphabetic() && !compact_math_tuple {
                    out.push(' ');
                }
            }
            ':' => {
                let not_scheme = !(next == '/' && next2 == Some('/'));
                let word_stem_left = prev.is_some_and(|p| p.is_ascii_alphabetic())
                    && prev2.is_some_and(|p| p.is_ascii_alphabetic());
                let word_right =
                    next.is_ascii_alphabetic() && next2.is_some_and(|n2| n2.is_ascii_alphabetic());
                let ratio_or_slice =
                    prev.is_some_and(|p| p.is_ascii_alphabetic()) && !word_stem_left && !word_right;
                let left_ok = prev.is_some_and(|p| p.is_ascii_alphabetic() || p == ')');
                if not_scheme && left_ok && next.is_ascii_alphabetic() && !ratio_or_slice {
                    out.push(' ');
                }
            }
            '.' => {
                let word_stem = prev.is_some_and(|p| p.is_ascii_lowercase())
                    && prev2.is_some_and(|p| p.is_ascii_lowercase());
                let new_sentence =
                    next.is_ascii_uppercase() && next2.is_some_and(|n2| n2.is_ascii_lowercase());
                if word_stem && new_sentence {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
    out
}

/// Converts visual left-to-right scanned RTL token order (common in horizontal CTC decoders
/// scanning Arabic glyphs left→right) into logical reading order while keeping embedded LTR runs
/// (such as Western digits `2026` or acronyms `PDF`) in correct forward sequence.
pub fn reorder_visual_rtl_line_to_logical(visual_line: &str) -> String {
    let tokens: Vec<&str> = visual_line.split_whitespace().collect();
    if tokens.is_empty() {
        return String::new();
    }

    let is_rtl_token = |t: &str| {
        t.chars().any(|c| {
            let cp = c as u32;
            (0x0590..=0x05FF).contains(&cp)
                || (0x0600..=0x06FF).contains(&cp)
                || (0x0750..=0x077F).contains(&cp)
                || (0x08A0..=0x08FF).contains(&cp)
        })
    };

    // Reverse whole token stream cleanly, reversing internal Arabic characters when visual scan decoded RTL chars backwards.
    let mut logical_tokens: Vec<String> = Vec::with_capacity(tokens.len());
    for &tok in tokens.iter().rev() {
        if is_rtl_token(tok) {
            logical_tokens.push(tok.chars().rev().collect());
        } else {
            logical_tokens.push(tok.to_string());
        }
    }
    logical_tokens.join(" ")
}

/// Computes exact Unicode scalar Character Error Rate (`edits / max(ref_len, 1)`).
pub fn character_error_rate(reference: &str, hypothesis: &str) -> f64 {
    let ref_chars: Vec<char> = reference.chars().collect();
    let hyp_chars: Vec<char> = hypothesis.chars().collect();
    if ref_chars.is_empty() {
        return if hyp_chars.is_empty() { 0.0 } else { 1.0 };
    }
    let dist = levenshtein_slice(&ref_chars, &hyp_chars);
    (dist as f64) / (ref_chars.len() as f64)
}

/// Computes whitespace-tokenized Word Error Rate (`word_edits / max(ref_words, 1)`).
pub fn word_error_rate(reference: &str, hypothesis: &str) -> f64 {
    let ref_words: Vec<&str> = reference.split_whitespace().collect();
    let hyp_words: Vec<&str> = hypothesis.split_whitespace().collect();
    if ref_words.is_empty() {
        return if hyp_words.is_empty() { 0.0 } else { 1.0 };
    }
    let dist = levenshtein_slice(&ref_words, &hyp_words);
    (dist as f64) / (ref_words.len() as f64)
}

/// Ground-truth vs recognized hypothesis pair for multilingual evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultilingualEvalSample {
    /// Sample script classification.
    pub script: OcrScriptFamily,
    /// Ground-truth UTF-8 reference string.
    pub reference: String,
    /// OCR output hypothesis string.
    pub hypothesis: String,
}

/// Aggregated multilingual CER/WER benchmark report.
#[derive(Debug, Clone, PartialEq)]
pub struct MultilingualAccuracyReport {
    /// Total evaluated samples.
    pub sample_count: usize,
    /// Overall mean Character Error Rate (`0.0` = perfect).
    pub mean_cer: f64,
    /// Overall mean Word Error Rate.
    pub mean_wer: f64,
    /// Per-script mean CER breakdown.
    pub per_script_cer: BTreeMap<OcrScriptFamily, f64>,
}

/// Evaluates CER and WER across a slice of multilingual ground-truth/hypothesis pairs.
pub fn evaluate_multilingual_accuracy(
    samples: &[MultilingualEvalSample],
) -> MultilingualAccuracyReport {
    if samples.is_empty() {
        return MultilingualAccuracyReport {
            sample_count: 0,
            mean_cer: 0.0,
            mean_wer: 0.0,
            per_script_cer: BTreeMap::new(),
        };
    }

    let mut total_cer = 0.0f64;
    let mut total_wer = 0.0f64;
    let mut by_script: BTreeMap<OcrScriptFamily, (f64, usize)> = BTreeMap::new();

    for sample in samples {
        let cer = character_error_rate(&sample.reference, &sample.hypothesis);
        let wer = word_error_rate(&sample.reference, &sample.hypothesis);
        total_cer += cer;
        total_wer += wer;
        let entry = by_script.entry(sample.script).or_insert((0.0, 0));
        entry.0 += cer;
        entry.1 += 1;
    }

    let per_script_cer = by_script
        .into_iter()
        .map(|(k, (sum, n))| (k, sum / (n as f64)))
        .collect();

    let n = samples.len() as f64;
    MultilingualAccuracyReport {
        sample_count: samples.len(),
        mean_cer: total_cer / n,
        mean_wer: total_wer / n,
        per_script_cer,
    }
}

fn normalize_lang_subtag(tag: &str) -> String {
    let trimmed = tag.trim().to_ascii_lowercase();
    trimmed.split(['-', '_']).next().unwrap_or("").to_string()
}

fn levenshtein_slice<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let n = b.len();
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];

    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let del = prev[j + 1] + 1;
            let ins = curr[j] + 1;
            let sub = prev[j] + cost;
            curr[j + 1] = del.min(ins).min(sub);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_spacing_restores_prose_without_corrupting_numbers_or_urls() {
        assert_eq!(
            normalize_punctuation_spacing("input features.Formally,they learn P(Y | X),where Y"),
            "input features. Formally, they learn P(Y | X), where Y"
        );
        assert_eq!(
            normalize_punctuation_spacing("Neural networks:These models cost $1,000 in v1.1 (e.g. https://docintel.local:8080/a.html)."),
            "Neural networks: These models cost $1,000 in v1.1 (e.g. https://docintel.local:8080/a.html)."
        );
        assert_eq!(
            normalize_ocr_unicode(
                "•Logistic regression: P(Y | X) ≤ 0.5, a:b ∈ ℝ ± 1",
                OcrScriptFamily::Latin
            ),
            "• Logistic regression: P(Y | X) ≤ 0.5, a:b ∈ ℝ ± 1"
        );
        assert_eq!(
            normalize_ocr_unicode("f(x,y) = ∑ x_i → y", OcrScriptFamily::Latin),
            "f(x,y) = ∑ x_i → y"
        );
    }
}
