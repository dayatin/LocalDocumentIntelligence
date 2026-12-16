//! Offline local document summarization and document-type classification (`REQ-AI-007`, `REQ-SEC-002`).
//!
//! Supports both:
//! 1. Local ONNX Runtime (`InferenceRuntime`) classification & neural sentence-salience scoring
//!    over verified on-device `.onnx` models.
//! 2. Pure-Rust deterministic extractive TextRank/MMR summarization + structural/lexical
//!    classification when running without optional ONNX weights or on constrained hardware.
//!
//! Zero network calls and zero document-data egress permitted.

use std::collections::{BTreeMap, HashMap, HashSet};

use docintel_types::{
    BlockKind, CancelToken, Confidence, DocIntelError, DocIntelResult, DocumentIr, Provenance,
};
use serde::{Deserialize, Serialize};

use crate::runtime::InferenceRuntime;
use crate::types::{
    ExecutionProviderKind, ExecutionProviderPref, SessionId, TensorMap, TensorValue,
};

/// Document-type classes produced by local offline classification (`REQ-AI-007`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentCategory {
    /// Invoices, purchase orders, receipts, and tax bills.
    InvoiceOrReceipt,
    /// Legal contracts, NDAs, terms, and regulatory agreements.
    ContractOrLegal,
    /// Scientific papers, preprints, theses, and academic articles.
    AcademicOrResearchPaper,
    /// Engineering specs, manuals, architecture docs, and audit reports.
    TechnicalReportOrManual,
    /// Tax/government/onboarding forms and structured applications.
    FormOrApplication,
    /// Balance sheets, ledgers, quarterly statements, and budgets.
    FinancialStatement,
    /// Business letters, memos, notices, and formal correspondence.
    CorrespondenceOrLetter,
    /// Fallback class when cues span multiple genres or document is short/ambiguous.
    GeneralDocument,
}

impl DocumentCategory {
    /// Fixed canonical ordering matching index `0..=7` of local `[1, 8]` ONNX classifiers.
    pub const ALL: [Self; 8] = [
        Self::InvoiceOrReceipt,
        Self::ContractOrLegal,
        Self::AcademicOrResearchPaper,
        Self::TechnicalReportOrManual,
        Self::FormOrApplication,
        Self::FinancialStatement,
        Self::CorrespondenceOrLetter,
        Self::GeneralDocument,
    ];

    /// Stable machine-readable identifier slug.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::InvoiceOrReceipt => "invoice_or_receipt",
            Self::ContractOrLegal => "contract_or_legal",
            Self::AcademicOrResearchPaper => "academic_or_research_paper",
            Self::TechnicalReportOrManual => "technical_report_or_manual",
            Self::FormOrApplication => "form_or_application",
            Self::FinancialStatement => "financial_statement",
            Self::CorrespondenceOrLetter => "correspondence_or_letter",
            Self::GeneralDocument => "general_document",
        }
    }

    /// Human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::InvoiceOrReceipt => "Invoice / Receipt",
            Self::ContractOrLegal => "Contract / Legal",
            Self::AcademicOrResearchPaper => "Academic / Research Paper",
            Self::TechnicalReportOrManual => "Technical Report / Manual",
            Self::FormOrApplication => "Form / Application",
            Self::FinancialStatement => "Financial Statement",
            Self::CorrespondenceOrLetter => "Correspondence / Letter",
            Self::GeneralDocument => "General Document",
        }
    }
}

/// Execution backend that produced a local summarization or classification output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceBackendMode {
    /// Pure-Rust offline statistical / TextRank NLP engine (zero network, zero model weights).
    OfflineDeterministicExtractive,
    /// Local ONNX Runtime neural session executed inside [`InferenceRuntime`].
    OnnxLocalSession {
        /// Logical ONNX model identifier.
        model_id: String,
        /// Hardware or CPU execution provider selected by `docintel-ai`.
        provider: ExecutionProviderKind,
    },
}

/// Calibrated probability score for a candidate [`DocumentCategory`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CategoryScore {
    /// Candidate document class.
    pub category: DocumentCategory,
    /// Softmax probability in `0.0..=1.0`.
    pub probability: f32,
}

/// Local document-type classification output (`REQ-AI-007`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentClassificationResult {
    /// Highest-probability predicted class.
    pub primary_category: DocumentCategory,
    /// Calibrated prediction confidence (`0.0..=1.0`).
    pub confidence: Confidence,
    /// `true` when confidence or class margin indicates ambiguous genre cues.
    pub uncertain: bool,
    /// Ranked category probabilities sorted descending.
    pub top_scores: Vec<CategoryScore>,
    /// Non-sensitive structural/domain cue categories matched (never raw confidential text).
    pub matched_cues: Vec<String>,
    /// Local backend used to generate the classification.
    pub backend: InferenceBackendMode,
}

/// Verbatim, provenance-grounded sentence selected for a document summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummarySentence {
    /// Verbatim extracted sentence text (zero hallucination).
    pub text: String,
    /// Zero-based page index where this sentence appears.
    pub page_index: u32,
    /// Normalized salience score (`0.0..=1.0`).
    pub salience_score: f32,
    /// Recovery vs inference provenance (`RecoveredDirect` / `RecoveredOcr`).
    pub provenance: Provenance,
}

/// Concise local extractive summary with grounded page citations and key phrases (`REQ-AI-007`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentSummaryResult {
    /// Formatted concise summary joined in natural document reading order.
    pub summary_text: String,
    /// Selected grounded sentences with page citations.
    pub sentences: Vec<SummarySentence>,
    /// Top deterministic TF-IDF key phrases/terms summarizing topic vocabulary.
    pub key_phrases: Vec<String>,
    /// Total candidate sentences evaluated across source pages.
    pub source_sentence_count: usize,
    /// Local backend used to score sentences.
    pub backend: InferenceBackendMode,
}

/// Combined local classification + extractive summary report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentIntelligenceReport {
    /// Extractive grounded summary.
    pub summary: DocumentSummaryResult,
    /// Document-type classification result.
    pub classification: DocumentClassificationResult,
}

/// Configuration controlling local summarization length, uncertainty thresholds, and resource caps.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DocumentIntelligenceConfig {
    /// Maximum number of summary sentences selected (`default 3`).
    pub max_summary_sentences: usize,
    /// Approximate upper character budget for [`DocumentSummaryResult::summary_text`] (`default 750`).
    pub max_summary_chars: usize,
    /// Minimum character length for a candidate summary sentence (`default 16`).
    pub min_sentence_chars: usize,
    /// Minimum probability margin (`top1 - top2`) below which `uncertain` is set (`default 0.12`).
    pub uncertainty_margin_threshold: f32,
    /// Hard anti-DoS cap on total input character count (`default 2_000_000`).
    pub max_input_chars: usize,
}

impl Default for DocumentIntelligenceConfig {
    fn default() -> Self {
        Self {
            max_summary_sentences: 3,
            max_summary_chars: 750,
            min_sentence_chars: 16,
            uncertainty_margin_threshold: 0.12,
            max_input_chars: 2_000_000,
        }
    }
}

impl DocumentIntelligenceConfig {
    /// Validates summarization and classification configuration bounds.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.max_summary_sentences == 0 || self.max_summary_sentences > 50 {
            return Err(DocIntelError::invalid_input(
                "INVALID_SUMMARY_SENTENCE_COUNT",
                "max_summary_sentences must be in 1..=50",
            ));
        }
        if self.max_summary_chars < 32 {
            return Err(DocIntelError::invalid_input(
                "INVALID_SUMMARY_CHAR_LIMIT",
                "max_summary_chars must be >= 32",
            ));
        }
        if !self.uncertainty_margin_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_margin_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_UNCERTAINTY_THRESHOLD",
                "uncertainty_margin_threshold must be finite in 0.0..=1.0",
            ));
        }
        if self.max_input_chars == 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_INPUT_CHAR_CAP",
                "max_input_chars must be > 0",
            ));
        }
        Ok(())
    }
}

/// Optional loaded ONNX session handles for local neural classification and sentence salience scoring.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnnxDocumentModelsSpec {
    /// Optional loaded `[1, 8]` -> `[1, 8]` classifier session inside [`InferenceRuntime`].
    pub classifier_session: Option<SessionId>,
    /// Optional loaded `[N, 8]` -> `[N, 1]` sentence salience scorer session inside [`InferenceRuntime`].
    pub scorer_session: Option<SessionId>,
    /// Preferred EP identifier recorded when invoking runtime.
    pub ep_pref: ExecutionProviderPref,
}

/// Uniform input wrapper accepting plain text, page slices, or canonical [`DocumentIr`].
pub enum DocumentInput<'a> {
    /// Single raw plain-text document treated as page 0.
    PlainText(&'a str),
    /// Ordered `(page_index, page_text)` slices.
    Pages(&'a [(u32, &'a str)]),
    /// Canonical multi-page provenance-aware [`DocumentIr`].
    Ir(&'a DocumentIr),
}

/// Extracts an 8-dimensional normalized domain/structural feature vector (`[0.0..=1.0]`)
/// consumed symmetrically by both deterministic scoring and local `[1, 8]` ONNX classifiers:
/// - `0`: Invoice / billing / currency density
/// - `1`: Contract / legal obligation density
/// - `2`: Academic / research / citation density
/// - `3`: Technical / architecture / spec / audit density
/// - `4`: Form / checkbox / applicant field density
/// - `5`: Financial statement / balance sheet / ledger density
/// - `6`: Correspondence / salutation / sign-off density
/// - `7`: Structural richness / table & formula ratio
pub fn extract_document_category_features(text: &str, ir_opt: Option<&DocumentIr>) -> [f32; 8] {
    let lower = text.to_ascii_lowercase();
    let tokens = tokenize_ascii(&lower);
    let token_denom = (tokens.len() as f32).sqrt().max(3.0);

    let count_cues = |phrases: &[&str]| -> (f32, usize) {
        let mut hits = 0usize;
        for phrase in phrases {
            if phrase.contains(' ') {
                hits += lower.matches(phrase).count();
            } else {
                hits += tokens.iter().filter(|t| t.as_str() == *phrase).count();
            }
        }
        let norm = ((hits as f32) / token_denom).min(1.0);
        (norm, hits)
    };

    let (inv_s, _) = count_cues(&[
        "invoice",
        "subtotal",
        "total due",
        "amount due",
        "receipt",
        "tax",
        "billing",
        "qty",
        "unit price",
        "remit",
        "purchase order",
        "payment terms",
    ]);
    let (law_s, _) = count_cues(&[
        "agreement",
        "whereas",
        "hereinafter",
        "indemnify",
        "liability",
        "confidential",
        "governing law",
        "termination",
        "party",
        "parties",
        "warranty",
        "jurisdiction",
        "clause",
    ]);
    let (acad_s, _) = count_cues(&[
        "abstract",
        "methodology",
        "experiment",
        "hypothesis",
        "theorem",
        "references",
        "et al",
        "baseline",
        "dataset",
        "evaluation",
        "university",
        "citation",
        "journal",
    ]);
    let (tech_s, _) = count_cues(&[
        "architecture",
        "specification",
        "api",
        "latency",
        "throughput",
        "pipeline",
        "runtime",
        "configuration",
        "interface",
        "module",
        "implementation",
        "benchmark",
        "checksum",
    ]);
    let (form_s, _) = count_cues(&[
        "applicant",
        "application",
        "date of birth",
        "signature",
        "checkbox",
        "social security",
        "postal code",
        "first name",
        "last name",
        "submit",
        "declarant",
        "authorization",
    ]);
    let (fin_s, _) = count_cues(&[
        "balance sheet",
        "income statement",
        "cash flow",
        "assets",
        "liabilities",
        "equity",
        "ebitda",
        "revenue",
        "fiscal year",
        "quarterly",
        "ledger",
        "depreciation",
    ]);
    let (corr_s, _) = count_cues(&[
        "dear",
        "sincerely",
        "regards",
        "best regards",
        "thank you",
        "to whom it may concern",
        "memorandum",
        "subject:",
        "cc:",
        "forwarded",
    ]);

    let currency_hits =
        text.matches('$').count() + text.matches("USD").count() + text.matches("EUR").count();
    let table_or_formula_bonus = ir_opt
        .map(|ir| {
            let total_blocks = ir
                .pages
                .iter()
                .map(|p| p.blocks.len())
                .sum::<usize>()
                .max(1);
            let structured = ir
                .pages
                .iter()
                .flat_map(|p| p.blocks.iter())
                .filter(|b| matches!(b.kind, BlockKind::Table { .. } | BlockKind::Formula { .. }))
                .count();
            (structured as f32) / (total_blocks as f32)
        })
        .unwrap_or(0.0);

    let currency_ratio = ((currency_hits as f32) / token_denom).min(0.6);

    [
        (inv_s + currency_ratio * 0.5).min(1.0),
        law_s,
        acad_s,
        tech_s,
        form_s,
        (fin_s + currency_ratio * 0.35).min(1.0),
        corr_s,
        table_or_formula_bonus.min(1.0),
    ]
}

/// Classifies plain document text locally using deterministic weighted lexical cues (`REQ-AI-007`).
pub fn classify_document_text(
    text: &str,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentClassificationResult> {
    classify_internal(text, None, cfg, cancel)
}

/// Classifies a canonical [`DocumentIr`] locally incorporating block structure, headings, tables,
/// and mathematical formula density (`REQ-AI-007`).
pub fn classify_document_ir(
    ir: &DocumentIr,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentClassificationResult> {
    let text = ir_to_joined_text(ir);
    classify_internal(&text, Some(ir), cfg, cancel)
}

fn classify_internal(
    text: &str,
    ir_opt: Option<&DocumentIr>,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentClassificationResult> {
    cfg.validate()?;
    cancel.check("classify_start")?;
    validate_text_non_empty_and_bounded(text, cfg.max_input_chars)?;

    let feats = extract_document_category_features(text, ir_opt);
    let logits = [
        feats[0] * 4.5 + feats[7] * 0.4,
        feats[1] * 4.5,
        feats[2] * 4.5 + feats[7] * 0.6,
        feats[3] * 4.2 + feats[7] * 0.5,
        feats[4] * 4.5,
        feats[5] * 4.5 + feats[7] * 0.5,
        feats[6] * 4.4,
        // GeneralDocument baseline prior keeps low-signal text safely falling back here.
        0.75,
    ];
    let matched_cues = describe_matched_feature_cues(&feats);

    build_classification_from_logits(
        &logits,
        cfg.uncertainty_margin_threshold,
        matched_cues,
        InferenceBackendMode::OfflineDeterministicExtractive,
    )
}

/// Classifies a document using a live loaded `[1, 8]` ONNX classifier session inside [`InferenceRuntime`],
/// encoding the same normalized 8-feature document signature (`REQ-AI-007`, `REQ-SEC-002`).
pub fn classify_document_with_onnx(
    runtime: &dyn InferenceRuntime,
    session_id: SessionId,
    text: &str,
    ir_opt: Option<&DocumentIr>,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentClassificationResult> {
    cfg.validate()?;
    cancel.check("onnx_classify_start")?;
    validate_text_non_empty_and_bounded(text, cfg.max_input_chars)?;

    let desc = runtime.describe_session(session_id)?;
    let input_name = desc
        .inputs
        .first()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "X".to_string());
    let output_name = desc
        .outputs
        .first()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "Y".to_string());

    let feats = extract_document_category_features(text, ir_opt);
    let mut inputs = TensorMap::new();
    inputs.insert(input_name, TensorValue::from_f32(&[1, 8], feats.to_vec())?);

    let outputs = runtime.run(session_id, inputs, cancel)?;
    let out_arr = outputs
        .get(&output_name)
        .and_then(TensorValue::as_f32)
        .ok_or_else(|| DocIntelError::EngineFailure {
            subsystem: "ai".to_string(),
            code: "ONNX_CLASSIFIER_OUTPUT_MISSING".to_string(),
            detail: format!("classifier output tensor '{output_name}' missing or non-f32"),
        })?;

    let logits: Vec<f32> = out_arr.iter().copied().collect();
    if logits.len() != DocumentCategory::ALL.len() || logits.iter().any(|v| !v.is_finite()) {
        return Err(DocIntelError::EngineFailure {
            subsystem: "ai".to_string(),
            code: "ONNX_CLASSIFIER_SHAPE_MISMATCH".to_string(),
            detail: format!("expected 8 finite category logits, got {}", logits.len()),
        });
    }

    let matched_cues = describe_matched_feature_cues(&feats);
    build_classification_from_logits(
        &logits,
        cfg.uncertainty_margin_threshold,
        matched_cues,
        InferenceBackendMode::OnnxLocalSession {
            model_id: desc.model_id,
            provider: desc.active_provider,
        },
    )
}

/// Summarizes ordered `(page_index, text)` pages using deterministic offline TextRank + MMR
/// extractive ranking grounded cleanly in source page indices (`REQ-AI-007`).
pub fn summarize_document_pages(
    pages: &[(u32, &str)],
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentSummaryResult> {
    cfg.validate()?;
    cancel.check("summarize_pages_start")?;
    let total_chars: usize = pages.iter().map(|(_, t)| t.len()).sum();
    if total_chars == 0 || pages.iter().all(|(_, t)| t.trim().is_empty()) {
        return Err(DocIntelError::invalid_input(
            "EMPTY_DOCUMENT_TEXT",
            "cannot summarize empty document text",
        ));
    }
    if total_chars > cfg.max_input_chars {
        return Err(DocIntelError::limit_exceeded(
            "max_intelligence_input_chars",
            total_chars as u64,
            cfg.max_input_chars as u64,
        ));
    }

    let mut candidates = Vec::new();
    for &(page_idx, page_text) in pages {
        cancel.check("summarize_split_page")?;
        for sent in split_sentences_with_min_len(page_text, cfg.min_sentence_chars) {
            candidates.push(SentenceCandidate {
                text: sent,
                page_index: page_idx,
                provenance: Provenance::RecoveredDirect,
                is_heading: false,
            });
        }
    }
    if candidates.is_empty() {
        for &(page_idx, page_text) in pages {
            let trimmed = page_text.trim();
            if !trimmed.is_empty() {
                candidates.push(SentenceCandidate {
                    text: trimmed.to_string(),
                    page_index: page_idx,
                    provenance: Provenance::RecoveredDirect,
                    is_heading: false,
                });
            }
        }
    }

    rank_and_format_textrank_summary(
        &candidates,
        cfg,
        InferenceBackendMode::OfflineDeterministicExtractive,
        cancel,
    )
}

/// Summarizes a canonical [`DocumentIr`], skipping running headers/footers and preserving
/// block-level provenance (`RecoveredDirect` / `RecoveredOcr`) and `page_index` citations.
pub fn summarize_document_ir(
    ir: &DocumentIr,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentSummaryResult> {
    cfg.validate()?;
    cancel.check("summarize_ir_start")?;

    let mut candidates = Vec::new();
    let mut total_chars = 0usize;

    for page in &ir.pages {
        cancel.check("summarize_ir_page")?;
        for block in &page.blocks {
            let (is_heading, spans_opt) = match &block.kind {
                BlockKind::Heading { spans, .. } => (true, Some(spans.as_slice())),
                BlockKind::Paragraph { spans } | BlockKind::ListItem { spans, .. } => {
                    (false, Some(spans.as_slice()))
                }
                BlockKind::HeaderFooter { .. }
                | BlockKind::Table { .. }
                | BlockKind::Formula { .. }
                | BlockKind::Figure { .. } => (false, None),
            };

            if let Some(spans) = spans_opt {
                let block_text = spans
                    .iter()
                    .map(|s| s.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                total_chars = total_chars.saturating_add(block_text.len());
                if total_chars > cfg.max_input_chars {
                    return Err(DocIntelError::limit_exceeded(
                        "max_intelligence_input_chars",
                        total_chars as u64,
                        cfg.max_input_chars as u64,
                    ));
                }
                let prov = spans
                    .first()
                    .map(|s| s.provenance)
                    .unwrap_or(Provenance::RecoveredDirect);
                let min_len = if is_heading {
                    8
                } else {
                    cfg.min_sentence_chars
                };
                for sent in split_sentences_with_min_len(&block_text, min_len) {
                    candidates.push(SentenceCandidate {
                        text: sent,
                        page_index: page.index.0,
                        provenance: prov,
                        is_heading,
                    });
                }
            }
        }
    }

    if candidates.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_DOCUMENT_IR_TEXT",
            "DocumentIr contains no textual blocks to summarize",
        ));
    }

    rank_and_format_textrank_summary(
        &candidates,
        cfg,
        InferenceBackendMode::OfflineDeterministicExtractive,
        cancel,
    )
}

/// Scores grounded sentences using a loaded ONNX sentence-salience model (`[N, 8]` -> `[N, 1]`)
/// inside [`InferenceRuntime`] while guaranteeing verbatim non-hallucinatory extraction.
pub fn score_sentences_with_onnx(
    runtime: &dyn InferenceRuntime,
    session_id: SessionId,
    candidates_by_page: &[(u32, &str)],
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentSummaryResult> {
    cfg.validate()?;
    cancel.check("onnx_score_sentences_start")?;
    let mut candidates = Vec::new();
    for &(page_idx, text) in candidates_by_page {
        for sent in split_sentences_with_min_len(text, cfg.min_sentence_chars) {
            candidates.push(SentenceCandidate {
                text: sent,
                page_index: page_idx,
                provenance: Provenance::RecoveredDirect,
                is_heading: false,
            });
        }
    }
    if candidates.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_DOCUMENT_TEXT",
            "no valid sentences found for ONNX salience scoring",
        ));
    }

    let desc = runtime.describe_session(session_id)?;
    let input_name = desc
        .inputs
        .first()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "X".to_string());
    let output_name = desc
        .outputs
        .first()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "Y".to_string());

    let n = candidates.len();
    let mut feat_flat = Vec::with_capacity(n * 8);
    let total_docs_text: String = candidates
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let doc_lower = total_docs_text.to_ascii_lowercase();
    let doc_tokens = tokenize_ascii(&doc_lower);
    let doc_tf = term_frequencies(&doc_tokens);

    for (idx, c) in candidates.iter().enumerate() {
        let lower = c.text.to_ascii_lowercase();
        let toks = tokenize_ascii(&lower);
        let len_score = ((c.text.len() as f32) / 140.0).min(1.0);
        let pos_score = 1.0 - (idx as f32 / (n.max(2) as f32));
        let numeric_density =
            (c.text.chars().filter(|ch| ch.is_ascii_digit()).count() as f32 / 12.0).min(1.0);
        let unique_ratio = if toks.is_empty() {
            0.0
        } else {
            let uniq: HashSet<&str> = toks.iter().map(String::as_str).collect();
            (uniq.len() as f32) / (toks.len() as f32)
        };
        let centrality = toks
            .iter()
            .filter_map(|t| doc_tf.get(t).copied())
            .sum::<usize>() as f32
            / ((toks.len() * 4).max(1) as f32);
        let cue = extract_document_category_features(&c.text, None);
        feat_flat.extend_from_slice(&[
            len_score,
            pos_score,
            centrality.min(1.0),
            unique_ratio,
            numeric_density,
            cue[0].max(cue[2]),
            cue[1].max(cue[3]),
            if c.is_heading { 1.0 } else { 0.0 },
        ]);
    }

    let mut inputs = TensorMap::new();
    inputs.insert(input_name, TensorValue::from_f32(&[n, 8], feat_flat)?);
    let outputs = runtime.run(session_id, inputs, cancel)?;
    let out_arr = outputs
        .get(&output_name)
        .and_then(TensorValue::as_f32)
        .ok_or_else(|| DocIntelError::EngineFailure {
            subsystem: "ai".to_string(),
            code: "ONNX_SCORER_OUTPUT_MISSING".to_string(),
            detail: format!("sentence scorer output '{output_name}' missing or non-f32"),
        })?;
    let raw_scores: Vec<f32> = out_arr.iter().copied().collect();
    if raw_scores.len() != n || raw_scores.iter().any(|s| !s.is_finite()) {
        return Err(DocIntelError::EngineFailure {
            subsystem: "ai".to_string(),
            code: "ONNX_SCORER_SHAPE_MISMATCH".to_string(),
            detail: format!(
                "expected {n} finite sentence scores, got {}",
                raw_scores.len()
            ),
        });
    }

    format_scored_summary(
        &candidates,
        &raw_scores,
        cfg,
        InferenceBackendMode::OnnxLocalSession {
            model_id: desc.model_id,
            provider: desc.active_provider,
        },
    )
}

/// Runs both offline summarization and classification on plain text (`REQ-AI-007`).
pub fn analyze_document_text(
    text: &str,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentIntelligenceReport> {
    let classification = classify_document_text(text, cfg, cancel)?;
    let pages = [(0u32, text)];
    let summary = summarize_document_pages(&pages, cfg, cancel)?;
    Ok(DocumentIntelligenceReport {
        summary,
        classification,
    })
}

/// Runs both offline summarization and classification on a canonical [`DocumentIr`] (`REQ-AI-007`).
pub fn analyze_document_ir(
    ir: &DocumentIr,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentIntelligenceReport> {
    let classification = classify_document_ir(ir, cfg, cancel)?;
    let summary = summarize_document_ir(ir, cfg, cancel)?;
    Ok(DocumentIntelligenceReport {
        summary,
        classification,
    })
}

/// Unified local entrypoint routing to ONNX sessions in [`InferenceRuntime`] when configured and
/// falling back cleanly to deterministic pure-Rust extractive NLP otherwise (`REQ-AI-007`, `REQ-SEC-002`).
pub fn analyze_document_with_runtime(
    runtime: &dyn InferenceRuntime,
    models: &OnnxDocumentModelsSpec,
    input: DocumentInput<'_>,
    cfg: &DocumentIntelligenceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentIntelligenceReport> {
    cfg.validate()?;
    cancel.check("analyze_runtime_start")?;

    let (joined_text, owned_pages, ir_opt): (String, Vec<(u32, String)>, Option<&DocumentIr>) =
        match input {
            DocumentInput::PlainText(s) => (s.to_string(), vec![(0u32, s.to_string())], None),
            DocumentInput::Pages(pages) => {
                let joined = pages
                    .iter()
                    .map(|(_, t)| *t)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let owned = pages.iter().map(|&(p, t)| (p, t.to_string())).collect();
                (joined, owned, None)
            }
            DocumentInput::Ir(ir) => {
                let mut per_page = Vec::with_capacity(ir.pages.len());
                for p in &ir.pages {
                    let pt = page_ir_to_text(p);
                    if !pt.trim().is_empty() {
                        per_page.push((p.index.0, pt));
                    }
                }
                let joined = per_page
                    .iter()
                    .map(|(_, t)| t.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                (joined, per_page, Some(ir))
            }
        };

    let classification = match models.classifier_session {
        Some(sid) => classify_document_with_onnx(runtime, sid, &joined_text, ir_opt, cfg, cancel)?,
        None => classify_internal(&joined_text, ir_opt, cfg, cancel)?,
    };

    let page_refs: Vec<(u32, &str)> = owned_pages.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let summary = match models.scorer_session {
        Some(sid) => score_sentences_with_onnx(runtime, sid, &page_refs, cfg, cancel)?,
        None => match ir_opt {
            Some(ir) => summarize_document_ir(ir, cfg, cancel)?,
            None => summarize_document_pages(&page_refs, cfg, cancel)?,
        },
    };

    Ok(DocumentIntelligenceReport {
        summary,
        classification,
    })
}

#[derive(Debug, Clone)]
struct SentenceCandidate {
    text: String,
    page_index: u32,
    provenance: Provenance,
    is_heading: bool,
}

fn rank_and_format_textrank_summary(
    candidates: &[SentenceCandidate],
    cfg: &DocumentIntelligenceConfig,
    backend: InferenceBackendMode,
    cancel: &CancelToken,
) -> DocIntelResult<DocumentSummaryResult> {
    let n = candidates.len();
    let sent_tokens: Vec<Vec<String>> = candidates
        .iter()
        .map(|c| filter_stopwords(tokenize_ascii(&c.text.to_ascii_lowercase())))
        .collect();

    // Build document-frequency table across all candidate sentences for TF-IDF similarity.
    let mut df: HashMap<&str, usize> = HashMap::new();
    for toks in &sent_tokens {
        let uniq: HashSet<&str> = toks.iter().map(String::as_str).collect();
        for term in uniq {
            *df.entry(term).or_insert(0) += 1;
        }
    }

    let tf_idf_vecs: Vec<HashMap<&str, f32>> = sent_tokens
        .iter()
        .map(|toks| {
            let mut weights: HashMap<&str, f32> = HashMap::new();
            for t in toks {
                *weights.entry(t.as_str()).or_insert(0.0) += 1.0;
            }
            for (term, tf) in &mut weights {
                let doc_freq = *df.get(term).unwrap_or(&1) as f32;
                let idf = ((1.0 + n as f32) / (1.0 + doc_freq)).ln() + 1.0;
                *tf *= idf;
            }
            weights
        })
        .collect();

    // Sentence-to-sentence cosine similarity matrix for iterative TextRank power iteration.
    let mut sim = vec![vec![0.0f32; n]; n];
    for i in 0..n {
        cancel.check("textrank_matrix_row")?;
        for j in (i + 1)..n {
            let c = cosine_sim_sparse(&tf_idf_vecs[i], &tf_idf_vecs[j]);
            sim[i][j] = c;
            sim[j][i] = c;
        }
    }

    let mut ranks = vec![1.0f32 / (n.max(1) as f32); n];
    let damping = 0.85f32;
    for _ in 0..20 {
        let mut next = vec![(1.0 - damping) / (n.max(1) as f32); n];
        for i in 0..n {
            let row_sum: f32 = sim[i].iter().sum();
            if row_sum > 1e-6 {
                let share = damping * ranks[i] / row_sum;
                for j in 0..n {
                    next[j] += sim[i][j] * share;
                }
            }
        }
        ranks = next;
    }

    // Add gentle lead-position + non-heading informational density priors so short docs rank cleanly.
    for (idx, c) in candidates.iter().enumerate() {
        let lead_bonus = if idx < 2 { 0.12 } else { 0.0 };
        let heading_penalty = if c.is_heading { 0.6 } else { 1.0 };
        ranks[idx] = (ranks[idx] + lead_bonus) * heading_penalty;
    }

    format_scored_summary_with_mmr(candidates, &ranks, &tf_idf_vecs, cfg, backend)
}

fn format_scored_summary(
    candidates: &[SentenceCandidate],
    raw_scores: &[f32],
    cfg: &DocumentIntelligenceConfig,
    backend: InferenceBackendMode,
) -> DocIntelResult<DocumentSummaryResult> {
    let sent_tokens: Vec<Vec<String>> = candidates
        .iter()
        .map(|c| filter_stopwords(tokenize_ascii(&c.text.to_ascii_lowercase())))
        .collect();
    let tf_vecs: Vec<HashMap<&str, f32>> = sent_tokens
        .iter()
        .map(|toks| {
            let mut m = HashMap::new();
            for t in toks {
                *m.entry(t.as_str()).or_insert(0.0) += 1.0;
            }
            m
        })
        .collect();
    format_scored_summary_with_mmr(candidates, raw_scores, &tf_vecs, cfg, backend)
}

fn format_scored_summary_with_mmr(
    candidates: &[SentenceCandidate],
    scores: &[f32],
    vecs: &[HashMap<&str, f32>],
    cfg: &DocumentIntelligenceConfig,
    backend: InferenceBackendMode,
) -> DocIntelResult<DocumentSummaryResult> {
    let n = candidates.len();
    let max_score = scores.iter().copied().fold(0.0f32, f32::max).max(1e-6);

    // Greedy Maximal Marginal Relevance (MMR) selection minimizing redundant near-duplicate lines.
    let mut selected_indices: Vec<usize> = Vec::new();
    let mut used = vec![false; n];
    let mut char_budget_used = 0usize;

    let target_k = cfg.max_summary_sentences.min(n);
    for _ in 0..target_k {
        let mut best_idx: Option<usize> = None;
        let mut best_mmr = f32::NEG_INFINITY;

        for i in 0..n {
            if used[i] {
                continue;
            }
            let norm_rel = (scores[i] / max_score).clamp(0.0, 1.0);
            let max_dup = selected_indices
                .iter()
                .map(|&j| cosine_sim_sparse(&vecs[i], &vecs[j]))
                .fold(0.0f32, f32::max);
            let mmr = 0.72 * norm_rel - 0.28 * max_dup;
            if mmr > best_mmr {
                best_mmr = mmr;
                best_idx = Some(i);
            }
        }

        let Some(chosen) = best_idx else {
            break;
        };
        let next_chars = char_budget_used + candidates[chosen].text.len();
        if !selected_indices.is_empty() && next_chars > cfg.max_summary_chars {
            break;
        }
        used[chosen] = true;
        selected_indices.push(chosen);
        char_budget_used = next_chars + 1;
    }

    // Preserve natural reading order so the summary flows coherently.
    selected_indices.sort_unstable();
    let sentences: Vec<SummarySentence> = selected_indices
        .iter()
        .map(|&idx| SummarySentence {
            text: candidates[idx].text.clone(),
            page_index: candidates[idx].page_index,
            salience_score: (scores[idx] / max_score).clamp(0.0, 1.0),
            provenance: candidates[idx].provenance,
        })
        .collect();

    let summary_text = sentences
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let key_phrases = extract_top_key_phrases(candidates, 6);

    Ok(DocumentSummaryResult {
        summary_text,
        sentences,
        key_phrases,
        source_sentence_count: n,
        backend,
    })
}

fn build_classification_from_logits(
    logits: &[f32],
    margin_threshold: f32,
    matched_cues: Vec<String>,
    backend: InferenceBackendMode,
) -> DocIntelResult<DocumentClassificationResult> {
    let max_logit = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut exp_sum = 0.0f32;
    let exps: Vec<f32> = logits
        .iter()
        .map(|&l| {
            let e = (l - max_logit).exp();
            exp_sum += e;
            e
        })
        .collect();
    let denom = exp_sum.max(1e-9);

    let mut top_scores: Vec<CategoryScore> = DocumentCategory::ALL
        .iter()
        .enumerate()
        .map(|(idx, &cat)| CategoryScore {
            category: cat,
            probability: (exps[idx] / denom).clamp(0.0, 1.0),
        })
        .collect();
    top_scores.sort_by(|a, b| b.probability.total_cmp(&a.probability));

    let primary = top_scores[0].category;
    let top_prob = top_scores[0].probability;
    let second_prob = top_scores.get(1).map(|s| s.probability).unwrap_or(0.0);
    let margin = (top_prob - second_prob).max(0.0);
    let uncertain = margin < margin_threshold
        || top_prob < 0.32
        || primary == DocumentCategory::GeneralDocument;

    Ok(DocumentClassificationResult {
        primary_category: primary,
        confidence: Confidence::new(top_prob)?,
        uncertain,
        top_scores,
        matched_cues,
        backend,
    })
}

fn describe_matched_feature_cues(feats: &[f32; 8]) -> Vec<String> {
    const NAMES: [&str; 8] = [
        "billing_currency",
        "legal_clauses",
        "academic_citations",
        "technical_specs",
        "form_fields",
        "financial_ledger",
        "correspondence_headers",
        "structured_tables_formulas",
    ];
    NAMES
        .iter()
        .enumerate()
        .filter(|(idx, _)| feats[*idx] >= 0.08)
        .map(|(_, name)| (*name).to_string())
        .collect()
}

fn extract_top_key_phrases(candidates: &[SentenceCandidate], k: usize) -> Vec<String> {
    let mut tf: BTreeMap<String, usize> = BTreeMap::new();
    for c in candidates {
        let filtered = filter_stopwords(tokenize_ascii(&c.text.to_ascii_lowercase()));
        for tok in filtered {
            if tok.len() >= 3 {
                *tf.entry(tok).or_insert(0) += 1;
            }
        }
    }
    let mut sorted: Vec<(String, usize)> = tf.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sorted.into_iter().take(k).map(|(w, _)| w).collect()
}

fn cosine_sim_sparse(a: &HashMap<&str, f32>, b: &HashMap<&str, f32>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut norm_a = 0.0f32;
    let mut norm_b = 0.0f32;
    for (&k, &va) in a {
        norm_a += va * va;
        if let Some(&vb) = b.get(k) {
            dot += va * vb;
        }
    }
    for &vb in b.values() {
        norm_b += vb * vb;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom <= 1e-6 {
        0.0
    } else {
        (dot / denom).clamp(0.0, 1.0)
    }
}

fn split_sentences_with_min_len(text: &str, min_chars: usize) -> Vec<String> {
    let mut results = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();

    for i in 0..n {
        let ch = chars[i];
        if matches!(ch, '\r' | '\n') {
            current.push(' ');
        } else {
            current.push(ch);
        }

        let is_boundary = matches!(ch, '.' | '!' | '?');
        let next_is_space_or_end = i + 1 == n || chars[i + 1].is_whitespace();
        let prev_is_digit = i > 0 && chars[i - 1].is_ascii_digit();
        let next_is_digit = i + 1 < n && chars[i + 1].is_ascii_digit();

        if is_boundary && next_is_space_or_end && !(prev_is_digit && next_is_digit) {
            let cleaned = normalize_whitespace(&current);
            if cleaned.len() >= min_chars {
                results.push(cleaned);
            }
            current.clear();
        }
    }

    let trailing = normalize_whitespace(&current);
    if trailing.len() >= min_chars {
        results.push(trailing);
    }
    results
}

fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tokenize_ascii(lower: &str) -> Vec<String> {
    lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| s.len() >= 2)
        .map(str::to_string)
        .collect()
}

fn filter_stopwords(tokens: Vec<String>) -> Vec<String> {
    tokens
        .into_iter()
        .filter(|t| {
            !matches!(
                t.as_str(),
                "the"
                    | "and"
                    | "for"
                    | "that"
                    | "with"
                    | "this"
                    | "from"
                    | "are"
                    | "was"
                    | "were"
                    | "will"
                    | "shall"
                    | "have"
                    | "has"
                    | "not"
                    | "but"
                    | "into"
                    | "all"
                    | "any"
            )
        })
        .collect()
}

fn term_frequencies(tokens: &[String]) -> HashMap<&String, usize> {
    let mut map = HashMap::new();
    for t in tokens {
        *map.entry(t).or_insert(0) += 1;
    }
    map
}

fn validate_text_non_empty_and_bounded(text: &str, max_chars: usize) -> DocIntelResult<()> {
    if text.trim().is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_DOCUMENT_TEXT",
            "cannot classify or summarize blank document text",
        ));
    }
    if text.len() > max_chars {
        return Err(DocIntelError::limit_exceeded(
            "max_intelligence_input_chars",
            text.len() as u64,
            max_chars as u64,
        ));
    }
    Ok(())
}

fn ir_to_joined_text(ir: &DocumentIr) -> String {
    ir.pages
        .iter()
        .map(page_ir_to_text)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn page_ir_to_text(page: &docintel_types::PageIr) -> String {
    page.blocks
        .iter()
        .filter_map(|b| match &b.kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. } => {
                let s = spans
                    .iter()
                    .map(|sp| sp.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                (!s.is_empty()).then_some(s)
            }
            BlockKind::Table { cells, .. } => {
                let s = cells
                    .iter()
                    .flat_map(|c| c.spans.iter())
                    .map(|sp| sp.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                (!s.is_empty()).then_some(s)
            }
            BlockKind::Formula { latex } => (!latex.trim().is_empty()).then(|| latex.clone()),
            BlockKind::HeaderFooter { .. } | BlockKind::Figure { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::OrtRuntime;
    use crate::types::{ModelTierPref, VerifiedModelRef};
    use docintel_types::{
        BlockIr, DocumentId, DocumentMetadata, NormalizedBBox, PageIndex, PageIr, TextSpan,
    };
    use tempfile::tempdir;

    // Deterministic ONNX protobuf encoder for `[1, 8]` / `[N, 8]` MatMul -> Add models.
    fn encode_varint(buf: &mut Vec<u8>, mut val: u64) {
        loop {
            let b = (val & 0x7f) as u8;
            val >>= 7;
            if val == 0 {
                buf.push(b);
                break;
            }
            buf.push(b | 0x80);
        }
    }

    fn encode_bytes_field(buf: &mut Vec<u8>, field: u32, bytes: &[u8]) {
        encode_varint(buf, u64::from((field << 3) | 2));
        encode_varint(buf, bytes.len() as u64);
        buf.extend_from_slice(bytes);
    }

    fn encode_varint_field(buf: &mut Vec<u8>, field: u32, val: u64) {
        encode_varint(buf, u64::from(field << 3));
        encode_varint(buf, val);
    }

    fn encode_f32_tensor_proto(name: &str, dims: &[u64], values: &[f32]) -> Vec<u8> {
        let mut msg = Vec::new();
        for &d in dims {
            encode_varint_field(&mut msg, 1, d);
        }
        encode_varint_field(&mut msg, 2, 1); // FLOAT
        let mut raw = Vec::with_capacity(values.len() * 4);
        for &v in values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        encode_bytes_field(&mut msg, 8, name.as_bytes());
        encode_bytes_field(&mut msg, 9, &raw);
        msg
    }

    fn encode_value_info_dynamic_batch(name: &str, cols: u64) -> Vec<u8> {
        let mut batch_dim = Vec::new();
        encode_bytes_field(&mut batch_dim, 2, b"N");
        let mut col_dim = Vec::new();
        encode_varint_field(&mut col_dim, 1, cols);

        let mut shape = Vec::new();
        encode_bytes_field(&mut shape, 1, &batch_dim);
        encode_bytes_field(&mut shape, 1, &col_dim);

        let mut tt = Vec::new();
        encode_varint_field(&mut tt, 1, 1);
        encode_bytes_field(&mut tt, 2, &shape);

        let mut tp = Vec::new();
        encode_bytes_field(&mut tp, 1, &tt);

        let mut vi = Vec::new();
        encode_bytes_field(&mut vi, 1, name.as_bytes());
        encode_bytes_field(&mut vi, 2, &tp);
        vi
    }

    fn encode_node(inputs: &[&str], outputs: &[&str], op: &str) -> Vec<u8> {
        let mut node = Vec::new();
        for &i in inputs {
            encode_bytes_field(&mut node, 1, i.as_bytes());
        }
        for &o in outputs {
            encode_bytes_field(&mut node, 2, o.as_bytes());
        }
        encode_bytes_field(&mut node, 4, op.as_bytes());
        node
    }

    fn build_linear_onnx(
        w_dims: &[u64],
        w: &[f32],
        b_dims: &[u64],
        b: &[f32],
        out_cols: u64,
    ) -> Vec<u8> {
        let mm = encode_node(&["X", "W"], &["M"], "MatMul");
        let add = encode_node(&["M", "B"], &["Y"], "Add");
        let w_init = encode_f32_tensor_proto("W", w_dims, w);
        let b_init = encode_f32_tensor_proto("B", b_dims, b);
        let x_vi = encode_value_info_dynamic_batch("X", 8);
        let y_vi = encode_value_info_dynamic_batch("Y", out_cols);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &mm);
        encode_bytes_field(&mut graph, 1, &add);
        encode_bytes_field(&mut graph, 2, b"docintel_linear_nlp");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 5, &b_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 8, &opset);
        encode_bytes_field(&mut model, 7, &graph);
        model
    }

    #[test]
    fn offline_classifier_and_extractive_summarizer_validate_across_document_genres(
    ) -> DocIntelResult<()> {
        let cfg = DocumentIntelligenceConfig::default();
        let cancel = CancelToken::new();

        let invoice_doc = "\
            INVOICE #INV-2026-8841. Billing Date: 2026-12-01. Payment Terms: Net 30.\n\
            Itemized software license subtotal USD 4,200.00 plus tax USD 336.00.\n\
            Total amount due: USD 4,536.00. Please remit payment to account ending in 9012.";
        let inv_res = analyze_document_text(invoice_doc, &cfg, &cancel)?;
        assert_eq!(
            inv_res.classification.primary_category,
            DocumentCategory::InvoiceOrReceipt
        );
        assert!(!inv_res.classification.uncertain);
        assert!(!inv_res.summary.sentences.is_empty());

        let legal_doc = "\
            MASTER NON-DISCLOSURE AGREEMENT. Whereas the disclosing party shares confidential designs.\n\
            Hereinafter, the receiving party agrees to indemnify against unauthorized disclosure.\n\
            This agreement is governed by applicable jurisdiction law and remains binding upon termination.";
        let law_res = analyze_document_text(legal_doc, &cfg, &cancel)?;
        assert_eq!(
            law_res.classification.primary_category,
            DocumentCategory::ContractOrLegal
        );

        let academic_doc = "\
            Abstract: We evaluate local neural quantization methods on a multilingual corpus.\n\
            Our methodology compares baseline models against pruned transformers et al across datasets.\n\
            References and experimental ablation methodology confirm zero-egress throughput gains.";
        let acad_res = analyze_document_text(academic_doc, &cfg, &cancel)?;
        assert_eq!(
            acad_res.classification.primary_category,
            DocumentCategory::AcademicOrResearchPaper
        );

        // Multi-page DocumentIr with headers/footers excluded and grounded page citations preserved.
        let bbox = NormalizedBBox::new(0.1, 0.1, 0.9, 0.2)?;
        let conf = Confidence::new(0.95)?;
        let make_span = |txt: &str, prov: Provenance| TextSpan {
            text: txt.to_string(),
            bbox,
            confidence: conf,
            provenance: prov,
            is_handwritten: false,
        };
        let ir = DocumentIr {
            schema_version: 1,
            doc_id: DocumentId("doc-tech-spec".to_string()),
            metadata: DocumentMetadata {
                title: Some("System Architecture Spec".to_string()),
                author: None,
                language: Some("en".to_string()),
            },
            pages: vec![
                PageIr {
                    index: PageIndex(0),
                    width_pt: 595.0,
                    height_pt: 842.0,
                    rotation_deg: 0,
                    blocks: vec![
                        BlockIr {
                            reading_order: 0,
                            bbox,
                            confidence: conf,
                            provenance: Provenance::InferredLayout,
                            kind: BlockKind::HeaderFooter {
                                is_header: true,
                                spans: vec![make_span(
                                    "CONFIDENTIAL RUNNING HEADER IGNORE ME.",
                                    Provenance::InferredLayout,
                                )],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 1,
                            bbox,
                            confidence: conf,
                            provenance: Provenance::RecoveredDirect,
                            kind: BlockKind::Paragraph {
                                spans: vec![make_span(
                                    "The runtime pipeline executes offline ONNX model inference with deterministic latency benchmarks.",
                                    Provenance::RecoveredDirect,
                                )],
                            },
                            lines: Vec::new(),
                        },
                    ],
                },
                PageIr {
                    index: PageIndex(1),
                    width_pt: 595.0,
                    height_pt: 842.0,
                    rotation_deg: 0,
                    blocks: vec![BlockIr {
                        reading_order: 0,
                        bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![make_span(
                                "Each architecture module verifies SHA-256 checksums across configuration interfaces cleanly.",
                                Provenance::RecoveredOcr,
                            )],
                        },
                        lines: Vec::new(),
                    }],
                },
            ],
        };

        let ir_report = analyze_document_ir(&ir, &cfg, &cancel)?;
        assert_eq!(
            ir_report.classification.primary_category,
            DocumentCategory::TechnicalReportOrManual
        );
        assert!(!ir_report
            .summary
            .summary_text
            .contains("CONFIDENTIAL RUNNING HEADER"));
        assert!(ir_report
            .summary
            .sentences
            .iter()
            .any(|s| s.page_index == 1));
        assert!(ir_report
            .summary
            .sentences
            .iter()
            .any(|s| s.provenance == Provenance::RecoveredOcr));

        // Ambiguous short note sets `uncertain = true` and blank input errors cleanly.
        let short_res = classify_document_text("Meeting tomorrow at noon.", &cfg, &cancel)?;
        assert!(short_res.uncertain);
        assert!(classify_document_text("   ", &cfg, &cancel).is_err());
        cancel.cancel();
        assert!(analyze_document_text("Valid technical spec sentence.", &cfg, &cancel).is_err());

        Ok(())
    }

    #[test]
    fn onnx_local_classifier_and_sentence_scorer_execute_100_percent_offline() -> DocIntelResult<()>
    {
        let runtime = OrtRuntime::discover()?;
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure { code: "TMP".into() })?;

        // Build real opset-17 `[1, 8]` linear classifier with identity-scaled diagonal weights `[8, 8]`.
        let mut cls_w = vec![0.0f32; 64];
        for i in 0..8 {
            cls_w[i * 8 + i] = 5.0;
        }
        let cls_bytes = build_linear_onnx(&[8, 8], &cls_w, &[8], &[0.0; 8], 8);
        let cls_path = dir.path().join("doc_classifier.onnx");
        std::fs::write(&cls_path, &cls_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;

        // Build real opset-17 `[N, 8] -> [N, 1]` sentence salience scorer prioritizing centrality + domain cues.
        let score_w = vec![0.3, 0.2, 1.5, 0.2, 0.4, 2.0, 1.0, -0.5];
        let score_bytes = build_linear_onnx(&[8, 1], &score_w, &[1], &[0.1], 1);
        let score_path = dir.path().join("sentence_scorer.onnx");
        std::fs::write(&score_path, &score_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE".into(),
        })?;

        let cls_sid = runtime.load_session(
            &VerifiedModelRef {
                model_id: "doc-cls-tiny".to_string(),
                version: "1.0.0".to_string(),
                model_path: cls_path,
                expected_sha256: None,
                model_tier: Some(ModelTierPref::Tiny),
            },
            ExecutionProviderPref::Auto,
        )?;
        let score_sid = runtime.load_session(
            &VerifiedModelRef {
                model_id: "sent-scorer-tiny".to_string(),
                version: "1.0.0".to_string(),
                model_path: score_path,
                expected_sha256: None,
                model_tier: Some(ModelTierPref::Tiny),
            },
            ExecutionProviderPref::Auto,
        )?;

        let doc = "\
            Financial quarterly statement notes.\n\
            Balance sheet revenue reached USD 850000 with reduced liabilities across fiscal year operations.\n\
            Short trailing note here.";
        let cfg = DocumentIntelligenceConfig {
            max_summary_sentences: 1,
            ..DocumentIntelligenceConfig::default()
        };
        let cancel = CancelToken::new();
        let report = analyze_document_with_runtime(
            &runtime,
            &OnnxDocumentModelsSpec {
                classifier_session: Some(cls_sid),
                scorer_session: Some(score_sid),
                ep_pref: ExecutionProviderPref::Auto,
            },
            DocumentInput::PlainText(doc),
            &cfg,
            &cancel,
        )?;

        assert_eq!(
            report.classification.primary_category,
            DocumentCategory::FinancialStatement
        );
        assert!(matches!(
            report.classification.backend,
            InferenceBackendMode::OnnxLocalSession { ref model_id, .. } if model_id == "doc-cls-tiny"
        ));
        assert!(matches!(
            report.summary.backend,
            InferenceBackendMode::OnnxLocalSession { ref model_id, .. } if model_id == "sent-scorer-tiny"
        ));
        assert!(report
            .summary
            .summary_text
            .contains("Balance sheet revenue"));

        runtime.unload_session(cls_sid)?;
        runtime.unload_session(score_sid)?;
        Ok(())
    }
}
