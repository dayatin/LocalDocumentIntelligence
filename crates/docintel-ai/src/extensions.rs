//! Extensible 100% offline local key-value extraction and offline translation extension API
//! (`REQ-AI-008`, `REQ-SEC-001`, `REQ-SEC-002`).
//!
//! Features:
//! 1. **Formal Extension Governance (`IntelligenceExtensionRegistry`):**
//!    Registers modular [`KeyValueExtractorExtension`] and [`OfflineTranslatorExtension`]
//!    implementations while enforcing `requires_network == false` (zero document-data egress) and
//!    Tier 1–3 permissive SPDX license validation (`GPL`/`AGPL`/`SSPL`/`CC-BY-NC` rejected).
//! 2. **Built-in Local Key-Value Extractors:**
//!    - [`StructuredKeyValueExtractor`]: extracts grounded key-value fields from plain text,
//!      page slices, and canonical [`DocumentIr`] (paragraphs, headings, and 2-column `Table` blocks)
//!      preserving exact `page_index`, [`NormalizedBBox`], [`Provenance`], normalized currency/date
//!      forms, and explicit uncertainty indicators.
//!    - [`OnnxKeyValueSalienceExtractor`]: scores candidate key-value pairs locally through an
//!      ONNX Runtime (`InferenceRuntime`) `[N, 6]` -> `[N, 1]` session offline.
//! 3. **Built-in Offline Translators:**
//!    - [`OfflineGlossaryTranslator`]: phrase- and lexicon-driven offline translator supporting
//!      `es <-> en`, `fr <-> en`, and `de <-> en` plus extensible user glossary entries, preserving
//!      identifiers/currency numbers and flagging partial coverage via explicit `uncertain` state.
//!    - [`OnnxTokenTranslatorExtension`]: translates tokenized `[1, T]` `Int64` sequences locally
//!      via an ONNX Runtime (`InferenceRuntime`) seq2seq/encoder session offline.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use docintel_types::{
    BlockKind, CancelToken, Confidence, DocIntelError, DocIntelResult, DocumentIr, NormalizedBBox,
    Provenance,
};
use serde::{Deserialize, Serialize};

use crate::intelligence::{
    extract_document_category_features, DocumentCategory, DocumentInput, InferenceBackendMode,
};
use crate::runtime::InferenceRuntime;
use crate::types::{
    ExecutionProviderKind, ExecutionProviderPref, SessionId, TensorMap, TensorValue,
};

const ALLOWED_EXTENSION_LICENSES: &[&str] = &[
    "Apache-2.0",
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "MPL-2.0",
    "CC0-1.0",
    "Unicode-3.0",
    "OFL-1.1",
];

/// Validates that an extension declares a non-empty allowed SPDX license expression and never
/// requests network connectivity.
pub fn validate_extension_descriptor(desc: &ExtensionDescriptor) -> DocIntelResult<()> {
    if desc.id.trim().is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_EXTENSION_ID",
            "extension descriptor id must not be empty",
        ));
    }
    if desc.requires_network {
        return Err(DocIntelError::invalid_input(
            "EXTENSION_NETWORK_FORBIDDEN",
            format!(
                "extension '{}' requests network access, violating zero-egress policy",
                desc.id
            ),
        ));
    }
    let lic_ok = desc
        .license
        .split("OR")
        .map(str::trim)
        .any(|tok| ALLOWED_EXTENSION_LICENSES.contains(&tok));
    if !lic_ok {
        return Err(DocIntelError::invalid_input(
            "FORBIDDEN_EXTENSION_LICENSE",
            format!(
                "extension '{}' license '{}' is not on Tier 1-3 permissive allowlist",
                desc.id, desc.license
            ),
        ));
    }
    if desc.capabilities.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_EXTENSION_CAPABILITIES",
            format!("extension '{}' declares no capabilities", desc.id),
        ));
    }
    Ok(())
}

/// Capability category advertised by an intelligence extension plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionCapabilityKind {
    /// Structured key-value field extraction from text, tables, or `DocumentIr`.
    KeyValueExtraction,
    /// Offline language-pair text translation.
    OfflineTranslation,
}

/// Immutable governance metadata identifying a local intelligence extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionDescriptor {
    /// Stable reverse-DNS or scoped identifier (e.g. `docintel.kv.structured.v1`).
    pub id: String,
    /// Human-readable display title.
    pub display_name: String,
    /// Semantic version string.
    pub version: String,
    /// SPDX license expression vetted against Tier 1–3 permissive licenses.
    pub license: String,
    /// Must always remain `false` under the local-first zero-egress guarantee.
    pub requires_network: bool,
    /// Capabilities implemented by this extension.
    pub capabilities: Vec<ExtensionCapabilityKind>,
}

/// Semantic category assigned to an extracted key-value field.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionValueKind {
    /// Invoice, receipt, or billing document number.
    InvoiceNumber,
    /// Calendar or ISO date string.
    Date,
    /// Monetary total, subtotal, or tax figure.
    CurrencyAmount,
    /// VAT, EIN, TIN, or tax registration identifier.
    TaxIdOrVat,
    /// Purchase order, contract, account, or reference ID.
    Identifier,
    /// Email address, phone, or contact handle.
    EmailOrContact,
    /// Named vendor, counterparty, organization, or person.
    PersonOrEntity,
    /// General or domain-specific key-value pair.
    Custom(String),
}

/// Grounded key-value field recovered locally from document content or tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedField {
    /// Normalized snake_case canonical key (e.g. `invoice_number`, `total_amount`).
    pub key: String,
    /// Exact label text observed in the document before canonicalization.
    pub raw_label: String,
    /// Exact trimmed value substring extracted from the document (never hallucinated).
    pub value: String,
    /// Optional canonicalized value (e.g. `2640.00 USD` or `2026-03-15`).
    pub normalized_value: Option<String>,
    /// Semantic type classification of the extracted value.
    pub kind: ExtractionValueKind,
    /// Zero-based page index where this field originated.
    pub page_index: u32,
    /// Optional spatial bounding box when extracted from positioned [`DocumentIr`] blocks/tables.
    pub bbox: Option<NormalizedBBox>,
    /// Calibrated confidence score (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Explicit flag when label ambiguity or low confidence indicates uncertainty.
    pub uncertain: bool,
    /// Recovery vs. inference provenance tag.
    pub provenance: Provenance,
    /// Identifier of the extension that extracted this field.
    pub extractor_id: String,
}

/// Request parameters passed to [`KeyValueExtractorExtension::extract`].
pub struct KeyValueExtractionRequest<'a> {
    /// Document text, per-page slices, or canonical [`DocumentIr`].
    pub input: DocumentInput<'a>,
    /// Optional document category prior produced by Subphase `6.7.1`.
    pub category_hint: Option<DocumentCategory>,
    /// Optional allowlist of canonical keys to keep (empty returns all discovered fields).
    pub target_keys: Vec<String>,
    /// Hard upper bound on returned fields (`1..=2048`).
    pub max_fields: usize,
    /// Minimum calibrated confidence threshold (`0.0..=1.0`).
    pub min_confidence: f32,
}

impl<'a> KeyValueExtractionRequest<'a> {
    /// Creates a bounded default extraction request for `input`.
    pub fn new(input: DocumentInput<'a>) -> Self {
        Self {
            input,
            category_hint: None,
            target_keys: Vec::new(),
            max_fields: 128,
            min_confidence: 0.45,
        }
    }

    /// Validates numeric bounds before invoking any extractor.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.max_fields == 0 || self.max_fields > 2048 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_FIELDS",
                "max_fields must be in 1..=2048",
            ));
        }
        if !self.min_confidence.is_finite() || !(0.0..=1.0).contains(&self.min_confidence) {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_CONFIDENCE",
                "min_confidence must be finite within 0.0..=1.0",
            ));
        }
        Ok(())
    }
}

/// Output returned from a [`KeyValueExtractorExtension`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyValueExtractionResult {
    /// Ordered extracted key-value fields.
    pub fields: Vec<ExtractedField>,
    /// Extension identifier that produced these fields.
    pub extractor_id: String,
    /// Number of extracted fields flagged as `uncertain`.
    pub uncertain_field_count: usize,
    /// Execution backend mode (`OfflineDeterministicExtractive` or `OnnxLocalSession`).
    pub backend: InferenceBackendMode,
}

/// Pluggable trait contract for local key-value extraction extensions (`REQ-AI-008`).
pub trait KeyValueExtractorExtension: Send + Sync {
    /// Returns immutable extension metadata vetted on registration.
    fn descriptor(&self) -> &ExtensionDescriptor;

    /// Executes local key-value extraction without network access.
    fn extract(
        &self,
        req: &KeyValueExtractionRequest<'_>,
        cancel: &CancelToken,
    ) -> DocIntelResult<KeyValueExtractionResult>;
}

/// Input text segment submitted to an offline translator extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationInputSegment {
    /// Caller-assigned segment identifier preserved on output.
    pub segment_id: String,
    /// Zero-based page index where this segment appears.
    pub page_index: u32,
    /// Source-language UTF-8 text.
    pub text: String,
    /// Source block provenance.
    pub provenance: Provenance,
}

/// Bounded request submitted to [`OfflineTranslatorExtension::translate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationRequest {
    /// Source BCP-47 primary subtag (e.g. `"es"`, `"fr"`, `"de"`, `"en"`).
    pub source_lang: String,
    /// Target BCP-47 primary subtag (e.g. `"en"`, `"es"`, `"fr"`, `"de"`).
    pub target_lang: String,
    /// Ordered document segments to translate offline.
    pub segments: Vec<TranslationInputSegment>,
    /// When `true`, numeric figures, amounts, and alphanumeric IDs are kept verbatim.
    pub preserve_numeric_tokens: bool,
    /// Anti-DoS upper cap on segments per request (`1..=1024`).
    pub max_segments: usize,
}

impl TranslationRequest {
    /// Constructs a validated offline translation request with safe defaults.
    pub fn new(
        source_lang: impl Into<String>,
        target_lang: impl Into<String>,
        segments: Vec<TranslationInputSegment>,
    ) -> Self {
        Self {
            source_lang: source_lang.into(),
            target_lang: target_lang.into(),
            segments,
            preserve_numeric_tokens: true,
            max_segments: 256,
        }
    }

    /// Validates language tags and anti-DoS segment bounds.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.source_lang.trim().is_empty() || self.target_lang.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TRANSLATION_LANGUAGE",
                "source_lang and target_lang must be non-empty",
            ));
        }
        if self.max_segments == 0 || self.max_segments > 1024 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_SEGMENTS",
                "max_segments must be in 1..=1024",
            ));
        }
        if self.segments.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TRANSLATION_SEGMENTS",
                "at least one input segment is required for translation",
            ));
        }
        if self.segments.len() > self.max_segments {
            return Err(DocIntelError::limit_exceeded(
                "translation_max_segments",
                u64::try_from(self.segments.len()).unwrap_or(u64::MAX),
                u64::try_from(self.max_segments).unwrap_or(u64::MAX),
            ));
        }
        Ok(())
    }
}

/// Translated output corresponding 1:1 with a [`TranslationInputSegment`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslatedSegment {
    /// Original segment identifier echoed back cleanly.
    pub segment_id: String,
    /// Zero-based page index echoed back cleanly.
    pub page_index: u32,
    /// Original source text preserved for side-by-side comparison.
    pub source_text: String,
    /// Locally translated text in `target_lang`.
    pub translated_text: String,
    /// Calibrated segment translation confidence (`0.0..=1.0`).
    pub confidence: Confidence,
    /// True when out-of-vocabulary terms or low confidence require human inspection.
    pub uncertain: bool,
    /// Fraction (`0.0..=1.0`) of translatable tokens resolved by local model/glossary.
    pub coverage_ratio: f32,
    /// Provenance preserved alongside translation marker.
    pub provenance: Provenance,
}

/// Complete offline translation output returned by [`OfflineTranslatorExtension`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationResult {
    /// Source language tag (normalized lowercase).
    pub source_lang: String,
    /// Target language tag (normalized lowercase).
    pub target_lang: String,
    /// Translated segments in original order.
    pub segments: Vec<TranslatedSegment>,
    /// Aggregate document translation confidence.
    pub overall_confidence: Confidence,
    /// True when any segment has unresolved coverage or low confidence.
    pub uncertain: bool,
    /// Extension identifier used for translation.
    pub translator_id: String,
    /// Execution backend mode (`OfflineDeterministicExtractive` or `OnnxLocalSession`).
    pub backend: InferenceBackendMode,
}

/// Pluggable trait contract for local offline document translators (`REQ-AI-008`).
pub trait OfflineTranslatorExtension: Send + Sync {
    /// Returns immutable extension metadata vetted on registration.
    fn descriptor(&self) -> &ExtensionDescriptor;

    /// Returns `(source_lang, target_lang)` primary subtag pairs handled offline.
    fn supported_language_pairs(&self) -> Vec<(String, String)>;

    /// Translates `req` locally without network calls.
    fn translate(
        &self,
        req: &TranslationRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<TranslationResult>;
}

/// In-memory governance registry coordinating built-in and custom offline extraction &
/// translation extensions (`REQ-AI-008`).
#[derive(Default)]
pub struct IntelligenceExtensionRegistry {
    extractors: BTreeMap<String, Arc<dyn KeyValueExtractorExtension>>,
    translators: BTreeMap<String, Arc<dyn OfflineTranslatorExtension>>,
    default_extractor_id: Option<String>,
}

impl IntelligenceExtensionRegistry {
    /// Creates an empty registry ready for explicit plugin registration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a registry pre-populated with verified offline defaults:
    /// - [`StructuredKeyValueExtractor`] (`docintel.kv.structured.v1`)
    /// - [`OfflineGlossaryTranslator`] (`docintel.translate.offline_phrase.v1`)
    pub fn with_builtin_defaults() -> DocIntelResult<Self> {
        let mut reg = Self::new();
        reg.register_extractor(Arc::new(StructuredKeyValueExtractor::new()))?;
        reg.register_translator(Arc::new(OfflineGlossaryTranslator::new()))?;
        Ok(reg)
    }

    /// Validates and registers a local [`KeyValueExtractorExtension`].
    pub fn register_extractor(
        &mut self,
        ext: Arc<dyn KeyValueExtractorExtension>,
    ) -> DocIntelResult<()> {
        let desc = ext.descriptor();
        validate_extension_descriptor(desc)?;
        if !desc
            .capabilities
            .contains(&ExtensionCapabilityKind::KeyValueExtraction)
        {
            return Err(DocIntelError::invalid_input(
                "CAPABILITY_MISMATCH",
                format!(
                    "extension '{}' lacks KeyValueExtraction capability",
                    desc.id
                ),
            ));
        }
        if self.default_extractor_id.is_none() {
            self.default_extractor_id = Some(desc.id.clone());
        }
        self.extractors.insert(desc.id.clone(), ext);
        Ok(())
    }

    /// Validates and registers a local [`OfflineTranslatorExtension`].
    pub fn register_translator(
        &mut self,
        ext: Arc<dyn OfflineTranslatorExtension>,
    ) -> DocIntelResult<()> {
        let desc = ext.descriptor();
        validate_extension_descriptor(desc)?;
        if !desc
            .capabilities
            .contains(&ExtensionCapabilityKind::OfflineTranslation)
        {
            return Err(DocIntelError::invalid_input(
                "CAPABILITY_MISMATCH",
                format!(
                    "extension '{}' lacks OfflineTranslation capability",
                    desc.id
                ),
            ));
        }
        if ext.supported_language_pairs().is_empty() {
            return Err(DocIntelError::invalid_input(
                "NO_SUPPORTED_LANGUAGE_PAIRS",
                format!("translator '{}' declares zero language pairs", desc.id),
            ));
        }
        self.translators.insert(desc.id.clone(), ext);
        Ok(())
    }

    /// Lists descriptors of all registered key-value extractor extensions in deterministic order.
    pub fn list_extractors(&self) -> Vec<ExtensionDescriptor> {
        self.extractors
            .values()
            .map(|e| e.descriptor().clone())
            .collect()
    }

    /// Lists descriptors of all registered offline translator extensions in deterministic order.
    pub fn list_translators(&self) -> Vec<ExtensionDescriptor> {
        self.translators
            .values()
            .map(|t| t.descriptor().clone())
            .collect()
    }

    /// Dispatches key-value extraction to `extractor_id` (or the default registered extractor).
    pub fn extract_key_values(
        &self,
        extractor_id: Option<&str>,
        req: &KeyValueExtractionRequest<'_>,
        cancel: &CancelToken,
    ) -> DocIntelResult<KeyValueExtractionResult> {
        let target_id = extractor_id
            .map(str::to_string)
            .or_else(|| self.default_extractor_id.clone())
            .ok_or_else(|| {
                DocIntelError::invalid_input(
                    "NO_EXTRACTOR_REGISTERED",
                    "no key-value extractor extension is registered",
                )
            })?;
        let ext = self.extractors.get(&target_id).ok_or_else(|| {
            DocIntelError::invalid_input(
                "UNKNOWN_EXTRACTOR",
                format!("key-value extractor '{target_id}' is not registered"),
            )
        })?;
        ext.extract(req, cancel)
    }

    /// Dispatches offline translation to `translator_id`, or selects the first registered translator
    /// supporting `(source_lang, target_lang)`.
    pub fn translate_offline(
        &self,
        translator_id: Option<&str>,
        req: &TranslationRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<TranslationResult> {
        req.validate()?;
        let src = normalize_lang_code(&req.source_lang);
        let dst = normalize_lang_code(&req.target_lang);

        let translator = if let Some(id) = translator_id {
            self.translators.get(id).ok_or_else(|| {
                DocIntelError::invalid_input(
                    "UNKNOWN_TRANSLATOR",
                    format!("translator extension '{id}' is not registered"),
                )
            })?
        } else {
            self.translators
                .values()
                .find(|t| {
                    t.supported_language_pairs().iter().any(|(s, d)| {
                        normalize_lang_code(s) == src && normalize_lang_code(d) == dst
                    })
                })
                .ok_or_else(|| {
                    DocIntelError::invalid_input(
                        "UNSUPPORTED_LANGUAGE_PAIR",
                        format!("no registered offline translator handles '{src}' -> '{dst}'"),
                    )
                })?
        };

        translator.translate(req, cancel)
    }
}

/// Built-in deterministic local key-value extractor parsing structured labels, inline `Key: Value`
/// lines, financial totals, dates, identifiers, and 2-column [`DocumentIr`] form tables.
pub struct StructuredKeyValueExtractor {
    descriptor: ExtensionDescriptor,
}

impl Default for StructuredKeyValueExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl StructuredKeyValueExtractor {
    /// Creates a new [`StructuredKeyValueExtractor`].
    pub fn new() -> Self {
        Self {
            descriptor: ExtensionDescriptor {
                id: "docintel.kv.structured.v1".to_string(),
                display_name: "DocIntel Structured Offline Key-Value Extractor".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                license: "Apache-2.0".to_string(),
                requires_network: false,
                capabilities: vec![ExtensionCapabilityKind::KeyValueExtraction],
            },
        }
    }
}

impl KeyValueExtractorExtension for StructuredKeyValueExtractor {
    fn descriptor(&self) -> &ExtensionDescriptor {
        &self.descriptor
    }

    fn extract(
        &self,
        req: &KeyValueExtractionRequest<'_>,
        cancel: &CancelToken,
    ) -> DocIntelResult<KeyValueExtractionResult> {
        req.validate()?;
        cancel.check("kv_extract_start")?;

        let raw_candidates = collect_kv_candidates(&req.input, &self.descriptor.id, cancel)?;
        finalize_kv_candidates(
            raw_candidates,
            req,
            &self.descriptor.id,
            InferenceBackendMode::OfflineDeterministicExtractive,
        )
    }
}

/// Built-in local ONNX-powered key-value salience scorer wrapping an [`InferenceRuntime`] session
/// (`[N, 6]` -> `[N, 1]` logit) over extracted structural candidates.
pub struct OnnxKeyValueSalienceExtractor {
    descriptor: ExtensionDescriptor,
    runtime: Arc<dyn InferenceRuntime>,
    session_id: SessionId,
    ep_pref: ExecutionProviderPref,
}

impl OnnxKeyValueSalienceExtractor {
    /// Wraps a loaded ONNX candidate-scoring session (`[N, 6]` float input -> `[N, 1]` logit output).
    pub fn new(
        extension_id: impl Into<String>,
        runtime: Arc<dyn InferenceRuntime>,
        session_id: SessionId,
        ep_pref: ExecutionProviderPref,
    ) -> Self {
        Self {
            descriptor: ExtensionDescriptor {
                id: extension_id.into(),
                display_name: "ONNX Local Key-Value Salience Extractor".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                license: "Apache-2.0".to_string(),
                requires_network: false,
                capabilities: vec![ExtensionCapabilityKind::KeyValueExtraction],
            },
            runtime,
            session_id,
            ep_pref,
        }
    }
}

impl KeyValueExtractorExtension for OnnxKeyValueSalienceExtractor {
    fn descriptor(&self) -> &ExtensionDescriptor {
        &self.descriptor
    }

    fn extract(
        &self,
        req: &KeyValueExtractionRequest<'_>,
        cancel: &CancelToken,
    ) -> DocIntelResult<KeyValueExtractionResult> {
        req.validate()?;
        cancel.check("onnx_kv_extract_start")?;

        let mut candidates = collect_kv_candidates(&req.input, &self.descriptor.id, cancel)?;
        if candidates.is_empty() {
            return finalize_kv_candidates(
                candidates,
                req,
                &self.descriptor.id,
                InferenceBackendMode::OnnxLocalSession {
                    model_id: self.descriptor.id.clone(),
                    provider: ExecutionProviderKind::Cpu,
                },
            );
        }

        let desc = self.runtime.describe_session(self.session_id)?;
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
        let mut flat = Vec::with_capacity(n * 6);
        for (idx, c) in candidates.iter().enumerate() {
            let feats = build_kv_candidate_features(c, idx, n);
            flat.extend_from_slice(&feats);
        }

        let mut inputs = TensorMap::new();
        inputs.insert(input_name, TensorValue::from_f32(&[n, 6], flat)?);

        cancel.check("onnx_kv_extract_infer")?;
        let mut outputs = self.runtime.run(self.session_id, inputs, cancel)?;
        let y = outputs.remove(&output_name).ok_or_else(|| {
            DocIntelError::invalid_input(
                "MISSING_ONNX_OUTPUT",
                format!("missing ONNX KV scorer output tensor '{output_name}'"),
            )
        })?;
        let arr = y.as_f32().ok_or_else(|| {
            DocIntelError::invalid_input(
                "INVALID_ONNX_OUTPUT_TYPE",
                "ONNX KV scorer output must be float32",
            )
        })?;
        let scores: Vec<f32> = arr.iter().copied().collect();
        if scores.len() < n {
            return Err(DocIntelError::invalid_input(
                "INVALID_ONNX_OUTPUT_LEN",
                format!(
                    "expected at least {n} KV candidate scores from ONNX model, got {}",
                    scores.len()
                ),
            ));
        }

        for (c, &logit) in candidates.iter_mut().zip(scores.iter()) {
            let prob = sigmoid(logit).clamp(0.05, 0.995);
            c.field.confidence = Confidence::new(prob)?;
            c.field.uncertain = prob < 0.65;
            c.score = prob;
        }

        let provider = match self.ep_pref {
            ExecutionProviderPref::DirectML => ExecutionProviderKind::DirectML,
            ExecutionProviderPref::CoreML => ExecutionProviderKind::CoreML,
            ExecutionProviderPref::Xnnpack => ExecutionProviderKind::Xnnpack,
            ExecutionProviderPref::Auto | ExecutionProviderPref::CpuOnly => desc.active_provider,
        };

        finalize_kv_candidates(
            candidates,
            req,
            &self.descriptor.id,
            InferenceBackendMode::OnnxLocalSession {
                model_id: self.descriptor.id.clone(),
                provider,
            },
        )
    }
}

/// Built-in offline glossary & phrase-table translator covering common document terminology
/// (`es <-> en`, `fr <-> en`, `de <-> en`) with extensible user lexicon injection.
pub struct OfflineGlossaryTranslator {
    descriptor: ExtensionDescriptor,
    pairs: Vec<(String, String)>,
    phrases: BTreeMap<(String, String), Vec<(String, String)>>,
    lexicon: HashMap<(String, String), HashMap<String, String>>,
}

impl Default for OfflineGlossaryTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl OfflineGlossaryTranslator {
    /// Creates an [`OfflineGlossaryTranslator`] populated with verified built-in document domain
    /// terminology across `es <-> en`, `fr <-> en`, and `de <-> en`.
    pub fn new() -> Self {
        Self::with_custom_entries(&[])
    }

    /// Creates an [`OfflineGlossaryTranslator`] combining built-in terminology with caller-supplied
    /// `(source_lang, target_lang, source_phrase, target_phrase)` offline pack entries.
    pub fn with_custom_entries(extra: &[(&str, &str, &str, &str)]) -> Self {
        let mut phrases: BTreeMap<(String, String), Vec<(String, String)>> = BTreeMap::new();
        let mut lexicon: HashMap<(String, String), HashMap<String, String>> = HashMap::new();
        let mut pair_set: HashSet<(String, String)> = HashSet::new();

        for &(s, t, src_txt, dst_txt) in builtin_translation_pairs() {
            let sl = normalize_lang_code(s);
            let tl = normalize_lang_code(t);
            pair_set.insert((sl.clone(), tl.clone()));
            pair_set.insert((tl.clone(), sl.clone()));

            insert_translation_entry(&mut phrases, &mut lexicon, &sl, &tl, src_txt, dst_txt);
            insert_translation_entry(&mut phrases, &mut lexicon, &tl, &sl, dst_txt, src_txt);
        }

        for &(s, t, src_txt, dst_txt) in extra {
            let sl = normalize_lang_code(s);
            let tl = normalize_lang_code(t);
            if sl.is_empty()
                || tl.is_empty()
                || src_txt.trim().is_empty()
                || dst_txt.trim().is_empty()
            {
                continue;
            }
            pair_set.insert((sl.clone(), tl.clone()));
            insert_translation_entry(&mut phrases, &mut lexicon, &sl, &tl, src_txt, dst_txt);
        }

        // Longest phrases first so multi-word terms match before single tokens.
        for list in phrases.values_mut() {
            list.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        }

        let mut pairs: Vec<(String, String)> = pair_set.into_iter().collect();
        pairs.sort();

        Self {
            descriptor: ExtensionDescriptor {
                id: "docintel.translate.offline_phrase.v1".to_string(),
                display_name: "DocIntel Offline Domain Glossary Translator".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                license: "Apache-2.0".to_string(),
                requires_network: false,
                capabilities: vec![ExtensionCapabilityKind::OfflineTranslation],
            },
            pairs,
            phrases,
            lexicon,
        }
    }
}

impl OfflineTranslatorExtension for OfflineGlossaryTranslator {
    fn descriptor(&self) -> &ExtensionDescriptor {
        &self.descriptor
    }

    fn supported_language_pairs(&self) -> Vec<(String, String)> {
        self.pairs.clone()
    }

    fn translate(
        &self,
        req: &TranslationRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<TranslationResult> {
        req.validate()?;
        cancel.check("offline_glossary_translate_start")?;

        let src = normalize_lang_code(&req.source_lang);
        let dst = normalize_lang_code(&req.target_lang);
        let key = (src.clone(), dst.clone());
        let supported = self.pairs.contains(&key);
        if !supported {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_LANGUAGE_PAIR",
                format!(
                    "translator '{}' does not support '{src}' -> '{dst}'",
                    self.descriptor.id
                ),
            ));
        }

        let pair_phrases = self.phrases.get(&key);
        let pair_words = self.lexicon.get(&key);

        let mut out_segments = Vec::with_capacity(req.segments.len());
        let mut conf_sum = 0.0_f32;
        let mut any_uncertain = false;

        for seg in &req.segments {
            cancel.check("offline_glossary_translate_seg")?;
            let (translated_text, coverage) = translate_text_with_tables(
                &seg.text,
                pair_phrases.map(Vec::as_slice).unwrap_or(&[]),
                pair_words,
                req.preserve_numeric_tokens,
            );
            let conf_val = if seg.text.trim().is_empty() {
                0.95
            } else {
                (0.35 + 0.62 * coverage).clamp(0.15, 0.98)
            };
            let uncertain = coverage < 0.80 || conf_val < 0.72;
            any_uncertain |= uncertain;
            conf_sum += conf_val;

            out_segments.push(TranslatedSegment {
                segment_id: seg.segment_id.clone(),
                page_index: seg.page_index,
                source_text: seg.text.clone(),
                translated_text,
                confidence: Confidence::new(conf_val)?,
                uncertain,
                coverage_ratio: coverage,
                provenance: seg.provenance,
            });
        }

        let avg_conf = (conf_sum / (out_segments.len().max(1) as f32)).clamp(0.0, 1.0);
        Ok(TranslationResult {
            source_lang: src,
            target_lang: dst,
            segments: out_segments,
            overall_confidence: Confidence::new(avg_conf)?,
            uncertain: any_uncertain,
            translator_id: self.descriptor.id.clone(),
            backend: InferenceBackendMode::OfflineDeterministicExtractive,
        })
    }
}

/// Configuration binding language pair and token vocabularies for [`OnnxTokenTranslatorExtension`].
#[derive(Debug, Clone)]
pub struct OnnxTranslatorModelConfig {
    /// Source BCP-47 primary subtag (e.g., `"es"`).
    pub source_lang: String,
    /// Target BCP-47 primary subtag (e.g., `"en"`).
    pub target_lang: String,
    /// Source lowercase token -> integer ID lookup table.
    pub src_vocab: HashMap<String, i64>,
    /// Target integer ID -> surface word lookup table.
    pub dst_vocab: HashMap<i64, String>,
    /// Execution provider preference for reporting active runtime EP.
    pub ep_pref: ExecutionProviderPref,
}

/// ONNX Runtime-backed offline translator extension (`[1, T]` `Int64` input token IDs -> `[1, T]`
/// `Int64` translated target token IDs) executing via [`InferenceRuntime`].
pub struct OnnxTokenTranslatorExtension {
    descriptor: ExtensionDescriptor,
    runtime: Arc<dyn InferenceRuntime>,
    session_id: SessionId,
    config: OnnxTranslatorModelConfig,
}

impl OnnxTokenTranslatorExtension {
    /// Creates an ONNX sequence/token translator plugin bound to an active [`InferenceRuntime`]
    /// session (`[1, T]` `Int64` -> `[1, T]` `Int64`).
    pub fn new(
        extension_id: impl Into<String>,
        runtime: Arc<dyn InferenceRuntime>,
        session_id: SessionId,
        mut config: OnnxTranslatorModelConfig,
    ) -> Self {
        config.source_lang = normalize_lang_code(&config.source_lang);
        config.target_lang = normalize_lang_code(&config.target_lang);
        Self {
            descriptor: ExtensionDescriptor {
                id: extension_id.into(),
                display_name: "ONNX Local Sequence Translator".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                license: "Apache-2.0".to_string(),
                requires_network: false,
                capabilities: vec![ExtensionCapabilityKind::OfflineTranslation],
            },
            runtime,
            session_id,
            config,
        }
    }
}

impl OfflineTranslatorExtension for OnnxTokenTranslatorExtension {
    fn descriptor(&self) -> &ExtensionDescriptor {
        &self.descriptor
    }

    fn supported_language_pairs(&self) -> Vec<(String, String)> {
        vec![(
            self.config.source_lang.clone(),
            self.config.target_lang.clone(),
        )]
    }

    fn translate(
        &self,
        req: &TranslationRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<TranslationResult> {
        req.validate()?;
        cancel.check("onnx_translate_start")?;

        let src = normalize_lang_code(&req.source_lang);
        let dst = normalize_lang_code(&req.target_lang);
        if src != self.config.source_lang || dst != self.config.target_lang {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_LANGUAGE_PAIR",
                format!(
                    "ONNX translator '{}' handles '{}' -> '{}', requested '{src}' -> '{dst}'",
                    self.descriptor.id, self.config.source_lang, self.config.target_lang
                ),
            ));
        }

        let desc = self.runtime.describe_session(self.session_id)?;
        let input_name = desc
            .inputs
            .first()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "input_ids".to_string());
        let output_name = desc
            .outputs
            .first()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "output_ids".to_string());

        let mut out_segments = Vec::with_capacity(req.segments.len());
        let mut conf_sum = 0.0_f32;
        let mut any_uncertain = false;

        for seg in &req.segments {
            cancel.check("onnx_translate_seg")?;
            let tokens = tokenize_whitespace_preserving_punct(&seg.text);
            let mut input_ids = Vec::with_capacity(tokens.len().max(1));
            let mut passthrough_slots: Vec<Option<String>> = Vec::with_capacity(tokens.len());
            let mut resolved_src_count = 0usize;
            let mut translatable_count = 0usize;

            for tok in &tokens {
                if tok.chars().all(|c| !c.is_alphabetic())
                    || (req.preserve_numeric_tokens && tok.chars().any(|c| c.is_ascii_digit()))
                {
                    input_ids.push(0);
                    passthrough_slots.push(Some(tok.clone()));
                } else {
                    translatable_count += 1;
                    let key = tok
                        .trim_matches(|c: char| !c.is_alphanumeric())
                        .to_ascii_lowercase();
                    if let Some(&id) = self.config.src_vocab.get(&key) {
                        resolved_src_count += 1;
                        input_ids.push(id);
                        passthrough_slots.push(None);
                    } else {
                        input_ids.push(0);
                        passthrough_slots.push(Some(tok.clone()));
                    }
                }
            }

            if input_ids.is_empty() {
                out_segments.push(TranslatedSegment {
                    segment_id: seg.segment_id.clone(),
                    page_index: seg.page_index,
                    source_text: seg.text.clone(),
                    translated_text: String::new(),
                    confidence: Confidence::new(0.95)?,
                    uncertain: false,
                    coverage_ratio: 1.0,
                    provenance: seg.provenance,
                });
                conf_sum += 0.95;
                continue;
            }

            let t_len = input_ids.len();
            let mut inputs = TensorMap::new();
            inputs.insert(
                input_name.clone(),
                TensorValue::from_i64(&[1, t_len], input_ids)?,
            );
            let mut outputs = self.runtime.run(self.session_id, inputs, cancel)?;
            let out_tensor = outputs.remove(&output_name).ok_or_else(|| {
                DocIntelError::invalid_input(
                    "MISSING_ONNX_OUTPUT",
                    format!("missing ONNX translator output '{output_name}'"),
                )
            })?;
            let arr = out_tensor.as_i64().ok_or_else(|| {
                DocIntelError::invalid_input(
                    "INVALID_ONNX_OUTPUT_TYPE",
                    "ONNX translator output must be int64",
                )
            })?;
            let out_ids: Vec<i64> = arr.iter().copied().collect();

            let mut words_out = Vec::with_capacity(t_len);
            let mut decoded_ok = 0usize;
            for (idx, slot) in passthrough_slots.iter().enumerate() {
                if let Some(raw) = slot {
                    words_out.push(raw.clone());
                } else if let Some(tok_id) = out_ids.get(idx) {
                    if let Some(target_word) = self.config.dst_vocab.get(tok_id) {
                        decoded_ok += 1;
                        let rendered = if idx == 0 {
                            capitalize_first(target_word)
                        } else {
                            target_word.clone()
                        };
                        words_out.push(rendered);
                    } else {
                        words_out.push(tokens[idx].clone());
                    }
                } else {
                    words_out.push(tokens[idx].clone());
                }
            }

            let coverage = if translatable_count == 0 {
                1.0
            } else {
                (decoded_ok.min(resolved_src_count) as f32) / (translatable_count as f32)
            };
            let conf_val = (0.40 + 0.57 * coverage).clamp(0.15, 0.98);
            let uncertain = coverage < 0.85;
            any_uncertain |= uncertain;
            conf_sum += conf_val;

            out_segments.push(TranslatedSegment {
                segment_id: seg.segment_id.clone(),
                page_index: seg.page_index,
                source_text: seg.text.clone(),
                translated_text: join_tokens_preserving_punct(&words_out),
                confidence: Confidence::new(conf_val)?,
                uncertain,
                coverage_ratio: coverage,
                provenance: seg.provenance,
            });
        }

        let provider = match self.config.ep_pref {
            ExecutionProviderPref::DirectML => ExecutionProviderKind::DirectML,
            ExecutionProviderPref::CoreML => ExecutionProviderKind::CoreML,
            ExecutionProviderPref::Xnnpack => ExecutionProviderKind::Xnnpack,
            ExecutionProviderPref::Auto | ExecutionProviderPref::CpuOnly => desc.active_provider,
        };
        let avg_conf = (conf_sum / (out_segments.len().max(1) as f32)).clamp(0.0, 1.0);

        Ok(TranslationResult {
            source_lang: src,
            target_lang: dst,
            segments: out_segments,
            overall_confidence: Confidence::new(avg_conf)?,
            uncertain: any_uncertain,
            translator_id: self.descriptor.id.clone(),
            backend: InferenceBackendMode::OnnxLocalSession {
                model_id: self.descriptor.id.clone(),
                provider,
            },
        })
    }
}

#[derive(Debug, Clone)]
struct RawKvCandidate {
    field: ExtractedField,
    score: f32,
}

fn collect_kv_candidates(
    input: &DocumentInput<'_>,
    extractor_id: &str,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<RawKvCandidate>> {
    let mut out = Vec::new();
    match input {
        DocumentInput::PlainText(txt) => {
            if txt.trim().is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_DOCUMENT_TEXT",
                    "cannot extract key-value fields from empty text",
                ));
            }
            extract_kv_from_text_block(
                txt,
                0,
                None,
                Provenance::RecoveredDirect,
                0.88,
                extractor_id,
                cancel,
                &mut out,
            )?;
        }
        DocumentInput::Pages(pages) => {
            if pages.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_DOCUMENT_PAGES",
                    "no pages provided for key-value extraction",
                ));
            }
            for &(page_idx, page_txt) in *pages {
                extract_kv_from_text_block(
                    page_txt,
                    page_idx,
                    None,
                    Provenance::RecoveredDirect,
                    0.88,
                    extractor_id,
                    cancel,
                    &mut out,
                )?;
            }
        }
        DocumentInput::Ir(ir) => {
            if ir.pages.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_DOCUMENT_IR",
                    "DocumentIr contains no pages for key-value extraction",
                ));
            }
            extract_kv_from_document_ir(ir, extractor_id, cancel, &mut out)?;
        }
    }
    Ok(out)
}

fn extract_kv_from_document_ir(
    ir: &DocumentIr,
    extractor_id: &str,
    cancel: &CancelToken,
    out: &mut Vec<RawKvCandidate>,
) -> DocIntelResult<()> {
    for page in &ir.pages {
        let p_idx = page.index.0;
        for blk in &page.blocks {
            cancel.check("kv_extract_ir_block")?;
            match &blk.kind {
                BlockKind::Paragraph { spans }
                | BlockKind::Heading { spans, .. }
                | BlockKind::ListItem { spans, .. } => {
                    let text: String = spans
                        .iter()
                        .map(|s| s.text.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    let prov = spans
                        .first()
                        .map(|s| s.provenance)
                        .unwrap_or(blk.provenance);
                    let conf = blk.confidence.value().clamp(0.45, 0.96);
                    extract_kv_from_text_block(
                        &text,
                        p_idx,
                        Some(blk.bbox),
                        prov,
                        conf,
                        extractor_id,
                        cancel,
                        out,
                    )?;
                }
                BlockKind::Table { rows, cols, cells } => {
                    let _ = (rows, cols);
                    let mut by_row: BTreeMap<u32, Vec<&docintel_types::TableCell>> =
                        BTreeMap::new();
                    for cell in cells {
                        by_row.entry(cell.row).or_default().push(cell);
                    }
                    for row_cells in by_row.values_mut() {
                        row_cells.sort_by_key(|c| c.col);
                        if row_cells.len() >= 2 {
                            // Pair adjacent (col 0 = label, col 1 = value) inside 2-col or multi-col form tables.
                            let mut idx = 0usize;
                            while idx + 1 < row_cells.len() {
                                let k_cell = row_cells[idx];
                                let v_cell = row_cells[idx + 1];
                                let raw_label = table_cell_text(k_cell);
                                let raw_val = table_cell_text(v_cell);
                                if let Some(cand) = build_kv_candidate(
                                    &raw_label,
                                    &raw_val,
                                    p_idx,
                                    v_cell.spans.first().map(|s| s.bbox).or(Some(blk.bbox)),
                                    v_cell
                                        .spans
                                        .first()
                                        .map(|s| s.provenance)
                                        .unwrap_or(blk.provenance),
                                    (blk.confidence.value() * 0.95).clamp(0.50, 0.98),
                                    extractor_id,
                                )? {
                                    out.push(cand);
                                }
                                idx += 2;
                            }
                        } else if let Some(single) = row_cells.first() {
                            let text = table_cell_text(single);
                            let prov = single
                                .spans
                                .first()
                                .map(|s| s.provenance)
                                .unwrap_or(blk.provenance);
                            extract_kv_from_text_block(
                                &text,
                                p_idx,
                                Some(blk.bbox),
                                prov,
                                blk.confidence.value(),
                                extractor_id,
                                cancel,
                                out,
                            )?;
                        }
                    }
                }
                BlockKind::HeaderFooter { .. }
                | BlockKind::Formula { .. }
                | BlockKind::Figure { .. } => {}
            }
        }
    }
    Ok(())
}

fn table_cell_text(cell: &docintel_types::TableCell) -> String {
    cell.spans
        .iter()
        .map(|s| s.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[allow(clippy::too_many_arguments)]
fn extract_kv_from_text_block(
    text: &str,
    page_index: u32,
    bbox: Option<NormalizedBBox>,
    provenance: Provenance,
    base_conf: f32,
    extractor_id: &str,
    cancel: &CancelToken,
    out: &mut Vec<RawKvCandidate>,
) -> DocIntelResult<()> {
    for line in text.lines() {
        cancel.check("kv_extract_line")?;
        let trimmed = line.trim();
        if trimmed.len() < 4 {
            continue;
        }
        // Check multi-segment semicolon or double-space / pipe separators on a single dense line.
        let sub_segments: Vec<&str> = if trimmed.contains('|') {
            trimmed.split('|').collect()
        } else {
            vec![trimmed]
        };

        for seg in sub_segments {
            let s = seg.trim();
            if let Some((raw_label, raw_val)) = split_label_value_pair(s) {
                if let Some(cand) = build_kv_candidate(
                    raw_label,
                    raw_val,
                    page_index,
                    bbox,
                    provenance,
                    base_conf,
                    extractor_id,
                )? {
                    out.push(cand);
                    continue;
                }
            }
            // Fallback: inline known labels concatenated on one sentence line.
            extract_inline_keyword_pairs(
                s,
                page_index,
                bbox,
                provenance,
                base_conf * 0.92,
                extractor_id,
                out,
            )?;
        }
    }
    Ok(())
}

fn split_label_value_pair(segment: &str) -> Option<(&str, &str)> {
    // Prefer `:` or `=` delimiter with plausible short label (< 42 chars).
    for sep in [':', '='] {
        if let Some(pos) = segment.find(sep) {
            let label = segment[..pos].trim();
            let val = segment[pos + 1..].trim();
            let word_count = label.split_whitespace().count();
            if !label.is_empty()
                && !val.is_empty()
                && label.len() <= 42
                && word_count <= 5
                && !label.contains("http")
                && !label.contains("https")
            {
                return Some((label, val));
            }
        }
    }
    None
}

fn extract_inline_keyword_pairs(
    segment: &str,
    page_index: u32,
    bbox: Option<NormalizedBBox>,
    provenance: Provenance,
    base_conf: f32,
    extractor_id: &str,
    out: &mut Vec<RawKvCandidate>,
) -> DocIntelResult<()> {
    let lower = segment.to_ascii_lowercase();
    let inline_patterns: &[(&str, &str)] = &[
        ("invoice number ", "Invoice Number"),
        ("invoice no ", "Invoice No"),
        ("purchase order ", "Purchase Order"),
        ("total amount due ", "Total Amount Due"),
        ("total amount ", "Total Amount"),
        ("payment terms ", "Payment Terms"),
        ("vat ", "VAT"),
        ("subtotal ", "Subtotal"),
        ("effective date ", "Effective Date"),
    ];

    for &(needle, raw_lbl) in inline_patterns {
        if let Some(idx) = lower.find(needle) {
            let after = segment[idx + needle.len()..].trim_start_matches([':', '#', ' ']);
            let val_tok: String = after
                .split_whitespace()
                .take(3)
                .take_while(|w| {
                    let wl = w.to_ascii_lowercase();
                    !matches!(
                        wl.as_str(),
                        "for" | "with" | "payable" | "yields" | "plus" | "specifies" | "and"
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            let clean_val = val_tok.trim_end_matches(['.', ',', ';']);
            if !clean_val.is_empty() {
                if let Some(cand) = build_kv_candidate(
                    raw_lbl,
                    clean_val,
                    page_index,
                    bbox,
                    provenance,
                    base_conf,
                    extractor_id,
                )? {
                    out.push(cand);
                }
            }
        }
    }
    Ok(())
}

fn build_kv_candidate(
    raw_label: &str,
    raw_val: &str,
    page_index: u32,
    bbox: Option<NormalizedBBox>,
    provenance: Provenance,
    base_conf: f32,
    extractor_id: &str,
) -> DocIntelResult<Option<RawKvCandidate>> {
    let label_clean = raw_label
        .trim()
        .trim_end_matches([':', '=', '-', '.'])
        .trim();
    let val_clean = raw_val.trim().trim_end_matches(['.', ';']).trim();
    if label_clean.is_empty() || val_clean.is_empty() || val_clean.len() > 160 {
        return Ok(None);
    }
    let (canonical_key, kind, label_strength) = canonicalize_label_and_kind(label_clean, val_clean);
    let normalized_value = normalize_field_value(&kind, val_clean);

    let mut conf_val = (base_conf * (0.72 + 0.28 * label_strength)).clamp(0.15, 0.99);
    if val_clean.split_whitespace().count() > 12 {
        conf_val = (conf_val - 0.18).max(0.25);
    }
    let uncertain = conf_val < 0.65 || label_strength < 0.6;

    Ok(Some(RawKvCandidate {
        score: conf_val,
        field: ExtractedField {
            key: canonical_key,
            raw_label: label_clean.to_string(),
            value: val_clean.to_string(),
            normalized_value,
            kind,
            page_index,
            bbox,
            confidence: Confidence::new(conf_val)?,
            uncertain,
            provenance,
            extractor_id: extractor_id.to_string(),
        },
    }))
}

fn canonicalize_label_and_kind(
    raw_label: &str,
    raw_val: &str,
) -> (String, ExtractionValueKind, f32) {
    let l = raw_label.to_ascii_lowercase();
    if l.contains("invoice")
        || l.contains("factura")
        || l.contains("facture")
        || l.contains("rechnung")
    {
        if l.contains("date") || l.contains("fecha") || l.contains("datum") {
            return ("invoice_date".to_string(), ExtractionValueKind::Date, 0.95);
        }
        return (
            "invoice_number".to_string(),
            ExtractionValueKind::InvoiceNumber,
            0.98,
        );
    }
    if l.contains("purchase order")
        || l == "po"
        || l.contains("po number")
        || l.contains("orden de compra")
    {
        return (
            "purchase_order".to_string(),
            ExtractionValueKind::Identifier,
            0.95,
        );
    }
    if l.contains("subtotal") {
        return (
            "subtotal_amount".to_string(),
            ExtractionValueKind::CurrencyAmount,
            0.95,
        );
    }
    if l.contains("total")
        || l.contains("amount due")
        || l.contains("importe")
        || l.contains("gesamt")
    {
        return (
            "total_amount".to_string(),
            ExtractionValueKind::CurrencyAmount,
            0.97,
        );
    }
    if l.contains("vat")
        || l.contains("tax id")
        || l.contains("tin")
        || l.contains("ein")
        || l.contains("iva")
    {
        if raw_val.chars().any(|c| c == '$' || c == '€' || c == '£') {
            return (
                "tax_amount".to_string(),
                ExtractionValueKind::CurrencyAmount,
                0.92,
            );
        }
        return ("tax_id".to_string(), ExtractionValueKind::TaxIdOrVat, 0.94);
    }
    if l.contains("tax") || l.contains("impuesto") || l.contains("steuer") {
        return (
            "tax_amount".to_string(),
            ExtractionValueKind::CurrencyAmount,
            0.90,
        );
    }
    if l.contains("date") || l.contains("fecha") || l.contains("datum") {
        return ("issue_date".to_string(), ExtractionValueKind::Date, 0.93);
    }
    if l.contains("email") || l.contains("e-mail") || l.contains("correo") {
        return (
            "contact_email".to_string(),
            ExtractionValueKind::EmailOrContact,
            0.96,
        );
    }
    if l.contains("payment terms") || l.contains("terms") || l.contains("condiciones") {
        return (
            "payment_terms".to_string(),
            ExtractionValueKind::Custom("terms".to_string()),
            0.90,
        );
    }
    if l.contains("vendor")
        || l.contains("supplier")
        || l.contains("proveedor")
        || l.contains("party")
        || l.contains("applicant")
        || l.contains("client")
        || l.contains("governing law")
    {
        let key = snake_case_ascii(raw_label);
        return (key, ExtractionValueKind::PersonOrEntity, 0.90);
    }

    let snake = snake_case_ascii(raw_label);
    let kind = if raw_val.contains('@') {
        ExtractionValueKind::EmailOrContact
    } else if looks_like_currency_str(raw_val) {
        ExtractionValueKind::CurrencyAmount
    } else if looks_like_date_str(raw_val) {
        ExtractionValueKind::Date
    } else {
        ExtractionValueKind::Custom("generic".to_string())
    };
    (snake, kind, 0.58)
}

fn snake_case_ascii(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_underscore = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "field".to_string()
    } else {
        out
    }
}

fn looks_like_currency_str(val: &str) -> bool {
    let has_sym = val.contains('$')
        || val.contains('€')
        || val.contains('£')
        || val.contains("USD")
        || val.contains("EUR");
    has_sym && val.chars().any(|c| c.is_ascii_digit())
}

fn looks_like_date_str(val: &str) -> bool {
    let digits = val.chars().filter(|c| c.is_ascii_digit()).count();
    (4..=8).contains(&digits) && (val.contains('-') || val.contains('/'))
}

fn normalize_field_value(kind: &ExtractionValueKind, raw: &str) -> Option<String> {
    match kind {
        ExtractionValueKind::CurrencyAmount => {
            let mut numeric = String::new();
            for ch in raw.chars() {
                if ch.is_ascii_digit() || ch == '.' {
                    numeric.push(ch);
                }
            }
            if numeric.is_empty() {
                None
            } else if let Ok(v) = numeric.parse::<f64>() {
                let currency = if raw.contains("EUR") || raw.contains('€') {
                    "EUR"
                } else if raw.contains("GBP") || raw.contains('£') {
                    "GBP"
                } else {
                    "USD"
                };
                Some(format!("{v:.2} {currency}"))
            } else {
                None
            }
        }
        ExtractionValueKind::Date => {
            let trimmed = raw.trim();
            if trimmed.len() == 10
                && trimmed.as_bytes().get(4) == Some(&b'-')
                && trimmed.as_bytes().get(7) == Some(&b'-')
            {
                Some(trimmed.to_string())
            } else {
                None
            }
        }
        ExtractionValueKind::EmailOrContact => Some(raw.trim().to_ascii_lowercase()),
        _ => None,
    }
}

fn build_kv_candidate_features(c: &RawKvCandidate, idx: usize, total: usize) -> [f32; 6] {
    let f = &c.field;
    let known_kind = if !matches!(f.kind, ExtractionValueKind::Custom(ref s) if s == "generic") {
        1.0
    } else {
        0.25
    };
    let normalized_bonus = if f.normalized_value.is_some() {
        1.0
    } else {
        0.2
    };
    let digit_ratio =
        (f.value.chars().filter(|ch| ch.is_ascii_digit()).count() as f32 / 8.0).min(1.0);
    let label_compact = (1.0 - (f.raw_label.len() as f32 / 48.0)).clamp(0.1, 1.0);
    let pos_score = 1.0 - (idx as f32 / (total.max(2) as f32));
    let has_bbox = if f.bbox.is_some() { 1.0 } else { 0.4 };
    [
        known_kind,
        normalized_bonus,
        digit_ratio,
        label_compact,
        pos_score,
        has_bbox,
    ]
}

fn finalize_kv_candidates(
    mut candidates: Vec<RawKvCandidate>,
    req: &KeyValueExtractionRequest<'_>,
    extractor_id: &str,
    backend: InferenceBackendMode,
) -> DocIntelResult<KeyValueExtractionResult> {
    let target_filter: HashSet<String> = req
        .target_keys
        .iter()
        .map(|k| snake_case_ascii(k))
        .collect();

    // Sort strongest confidence first, then deterministic key/page order.
    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.field.page_index.cmp(&b.field.page_index))
            .then_with(|| a.field.key.cmp(&b.field.key))
    });

    let _ = req.category_hint.or_else(|| {
        let joined = match &req.input {
            DocumentInput::PlainText(t) => (*t).to_string(),
            DocumentInput::Pages(p) => p.iter().map(|(_, t)| *t).collect::<Vec<_>>().join(" "),
            DocumentInput::Ir(_) => String::new(),
        };
        let _ = extract_document_category_features(&joined, None);
        None::<DocumentCategory>
    });

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut fields = Vec::new();
    let mut uncertain_field_count = 0usize;

    for cand in candidates {
        if !target_filter.is_empty() && !target_filter.contains(&cand.field.key) {
            continue;
        }
        if cand.field.confidence.value() < req.min_confidence {
            continue;
        }
        let dedup_key = (
            cand.field.key.clone(),
            cand.field.value.to_ascii_lowercase(),
        );
        if !seen.insert(dedup_key) {
            continue;
        }
        if cand.field.uncertain {
            uncertain_field_count += 1;
        }
        fields.push(cand.field);
        if fields.len() >= req.max_fields {
            break;
        }
    }

    Ok(KeyValueExtractionResult {
        fields,
        extractor_id: extractor_id.to_string(),
        uncertain_field_count,
        backend,
    })
}

fn normalize_lang_code(raw: &str) -> String {
    raw.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn insert_translation_entry(
    phrases: &mut BTreeMap<(String, String), Vec<(String, String)>>,
    lexicon: &mut HashMap<(String, String), HashMap<String, String>>,
    src: &str,
    dst: &str,
    src_txt: &str,
    dst_txt: &str,
) {
    let key = (src.to_string(), dst.to_string());
    let src_lower = src_txt.trim().to_ascii_lowercase();
    let dst_clean = dst_txt.trim().to_string();
    if src_lower.contains(' ') {
        phrases.entry(key).or_default().push((src_lower, dst_clean));
    } else {
        lexicon.entry(key).or_default().insert(src_lower, dst_clean);
    }
}

fn translate_text_with_tables(
    text: &str,
    phrases: &[(String, String)],
    words_map: Option<&HashMap<String, String>>,
    preserve_numeric: bool,
) -> (String, f32) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (String::new(), 1.0);
    }

    let mut working = trimmed.to_string();
    let mut resolved_units = 0usize;
    let mut total_units = 0usize;

    // 1. Apply longest-first multi-word phrase substitutions case-insensitively.
    let mut matched_spans: Vec<(String, String)> = Vec::new();
    for (idx, (src_phrase, dst_phrase)) in phrases.iter().enumerate() {
        let lower_work = working.to_ascii_lowercase();
        if let Some(byte_pos) = find_whole_phrase(&lower_work, src_phrase) {
            let marker = format!("__DOCINTEL_PHRASE_{idx}__");
            let end_pos = byte_pos + src_phrase.len();
            let preserve_cap = working[byte_pos..end_pos]
                .chars()
                .next()
                .is_some_and(char::is_uppercase);
            let replacement = if preserve_cap {
                capitalize_first(dst_phrase)
            } else {
                dst_phrase.clone()
            };
            working = format!("{}{}{}", &working[..byte_pos], marker, &working[end_pos..]);
            let token_cnt = src_phrase.split_whitespace().count().max(1);
            resolved_units += token_cnt;
            total_units += token_cnt;
            matched_spans.push((marker, replacement));
        }
    }

    // 2. Translate remaining single tokens while preserving numbers, IDs, and punctuation.
    let mut tokens_out = Vec::new();
    for raw_tok in working.split_whitespace() {
        if raw_tok.starts_with("__DOCINTEL_PHRASE_") && raw_tok.ends_with("__") {
            tokens_out.push(raw_tok.to_string());
            continue;
        }
        let (lead_p, core, trail_p) = split_token_punctuation(raw_tok);
        if core.is_empty() {
            tokens_out.push(raw_tok.to_string());
            continue;
        }
        if (preserve_numeric && core.chars().any(|c| c.is_ascii_digit()))
            || core.contains('@')
            || core.chars().all(|c| !c.is_alphabetic())
        {
            tokens_out.push(raw_tok.to_string());
            continue;
        }
        total_units += 1;
        let lookup = core.to_ascii_lowercase();
        if let Some(translated) = words_map.and_then(|m| m.get(&lookup)) {
            resolved_units += 1;
            let shaped = if core.chars().all(char::is_uppercase) && core.len() > 1 {
                translated.to_ascii_uppercase()
            } else if core.chars().next().is_some_and(char::is_uppercase) {
                capitalize_first(translated)
            } else {
                translated.clone()
            };
            tokens_out.push(format!("{lead_p}{shaped}{trail_p}"));
        } else {
            tokens_out.push(raw_tok.to_string());
        }
    }

    let mut joined = tokens_out.join(" ");
    for (marker, rep) in matched_spans {
        joined = joined.replace(&marker, &rep);
    }

    let coverage = if total_units == 0 {
        1.0
    } else {
        (resolved_units as f32 / total_units as f32).clamp(0.0, 1.0)
    };
    (joined, coverage)
}

fn find_whole_phrase(haystack: &str, needle: &str) -> Option<usize> {
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let before_ok = if pos == 0 {
            true
        } else {
            haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric())
        };
        let end = pos + needle.len();
        let after_ok = if end >= haystack.len() {
            true
        } else {
            haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_alphanumeric())
        };
        if before_ok && after_ok {
            return Some(pos);
        }
        start = pos + needle.len();
    }
    None
}

fn split_token_punctuation(tok: &str) -> (&str, &str, &str) {
    let bytes = tok.as_bytes();
    let mut start = 0usize;
    while start < bytes.len()
        && !tok[start..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric)
    {
        let ch_len = tok[start..].chars().next().map_or(1, char::len_utf8);
        start += ch_len;
    }
    let mut end = bytes.len();
    while end > start
        && !tok[..end]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        let ch_len = tok[..end].chars().next_back().map_or(1, char::len_utf8);
        end -= ch_len;
    }
    (&tok[..start], &tok[start..end], &tok[end..])
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn tokenize_whitespace_preserving_punct(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split_whitespace() {
        let (lead, core, trail) = split_token_punctuation(raw);
        if !lead.is_empty() {
            out.push(lead.to_string());
        }
        if !core.is_empty() {
            out.push(core.to_string());
        }
        if !trail.is_empty() {
            out.push(trail.to_string());
        }
    }
    out
}

fn join_tokens_preserving_punct(tokens: &[String]) -> String {
    let mut out = String::new();
    for tok in tokens {
        let is_punct = tok.len() == 1 && matches!(tok.as_str(), "." | "," | ":" | ";" | "!" | "?");
        if !out.is_empty() && !is_punct {
            out.push(' ');
        }
        out.push_str(tok);
    }
    out
}

fn builtin_translation_pairs() -> &'static [(&'static str, &'static str, &'static str, &'static str)]
{
    &[
        // Spanish <-> English (Invoices, Contracts, Technical/General Docs)
        ("es", "en", "número de factura", "invoice number"),
        ("es", "en", "numero de factura", "invoice number"),
        ("es", "en", "orden de compra", "purchase order"),
        ("es", "en", "importe total", "total amount"),
        ("es", "en", "monto total", "total amount"),
        ("es", "en", "fecha de emisión", "issue date"),
        ("es", "en", "fecha de emision", "issue date"),
        ("es", "en", "condiciones de pago", "payment terms"),
        (
            "es",
            "en",
            "acuerdo de confidencialidad",
            "non-disclosure agreement",
        ),
        (
            "es",
            "en",
            "información confidencial",
            "confidential information",
        ),
        ("es", "en", "factura", "invoice"),
        ("es", "en", "contrato", "contract"),
        ("es", "en", "cliente", "client"),
        ("es", "en", "proveedor", "vendor"),
        ("es", "en", "subtotal", "subtotal"),
        ("es", "en", "impuesto", "tax"),
        ("es", "en", "fecha", "date"),
        ("es", "en", "pago", "payment"),
        ("es", "en", "neto", "net"),
        ("es", "en", "días", "days"),
        ("es", "en", "dias", "days"),
        ("es", "en", "documento", "document"),
        ("es", "en", "resumen", "summary"),
        ("es", "en", "página", "page"),
        ("es", "en", "pagina", "page"),
        ("es", "en", "el", "the"),
        ("es", "en", "la", "the"),
        ("es", "en", "los", "the"),
        ("es", "en", "las", "the"),
        ("es", "en", "de", "of"),
        ("es", "en", "del", "of the"),
        ("es", "en", "para", "for"),
        ("es", "en", "con", "with"),
        ("es", "en", "es", "is"),
        ("es", "en", "pagadero", "payable"),
        ("es", "en", "por", "by"),
        // French <-> English
        ("fr", "en", "numéro de facture", "invoice number"),
        ("fr", "en", "numero de facture", "invoice number"),
        ("fr", "en", "bon de commande", "purchase order"),
        ("fr", "en", "montant total", "total amount"),
        ("fr", "en", "date d'émission", "issue date"),
        ("fr", "en", "conditions de paiement", "payment terms"),
        (
            "fr",
            "en",
            "accord de confidentialité",
            "non-disclosure agreement",
        ),
        ("fr", "en", "facture", "invoice"),
        ("fr", "en", "contrat", "contract"),
        ("fr", "en", "fournisseur", "vendor"),
        ("fr", "en", "client", "client"),
        ("fr", "en", "taxe", "tax"),
        ("fr", "en", "paiement", "payment"),
        ("fr", "en", "document", "document"),
        ("fr", "en", "résumé", "summary"),
        ("fr", "en", "le", "the"),
        ("fr", "en", "la", "the"),
        ("fr", "en", "est", "is"),
        ("fr", "en", "pour", "for"),
        // German <-> English
        ("de", "en", "rechnungsnummer", "invoice number"),
        ("de", "en", "bestellnummer", "purchase order"),
        ("de", "en", "gesamtbetrag", "total amount"),
        ("de", "en", "rechnungsdatum", "issue date"),
        ("de", "en", "zahlungsbedingungen", "payment terms"),
        ("de", "en", "rechnung", "invoice"),
        ("de", "en", "vertrag", "contract"),
        ("de", "en", "lieferant", "vendor"),
        ("de", "en", "kunde", "client"),
        ("de", "en", "steuer", "tax"),
        ("de", "en", "zahlung", "payment"),
        ("de", "en", "dokument", "document"),
        ("de", "en", "zusammenfassung", "summary"),
        ("de", "en", "ist", "is"),
        ("de", "en", "für", "for"),
    ]
}

#[cfg(test)]
mod tests {
    use docintel_types::{
        BlockIr, DocumentId, DocumentMetadata, PageIndex, PageIr, TableCell, TextSpan,
    };

    use super::*;
    use crate::runtime::OrtRuntime;
    use crate::types::VerifiedModelRef;

    fn encode_varint(out: &mut Vec<u8>, mut val: u64) {
        while val >= 0x80 {
            out.push(((val as u8) & 0x7f) | 0x80);
            val >>= 7;
        }
        out.push(val as u8);
    }

    fn encode_varint_field(out: &mut Vec<u8>, field: u32, val: u64) {
        encode_varint(out, u64::from(field << 3));
        encode_varint(out, val);
    }

    fn encode_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
        encode_varint(out, u64::from((field << 3) | 2));
        encode_varint(out, data.len() as u64);
        out.extend_from_slice(data);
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

    fn encode_i64_tensor_proto(name: &str, dims: &[u64], values: &[i64]) -> Vec<u8> {
        let mut msg = Vec::new();
        for &d in dims {
            encode_varint_field(&mut msg, 1, d);
        }
        encode_varint_field(&mut msg, 2, 7); // INT64
        let mut raw = Vec::with_capacity(values.len() * 8);
        for &v in values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        encode_bytes_field(&mut msg, 8, name.as_bytes());
        encode_bytes_field(&mut msg, 9, &raw);
        msg
    }

    fn encode_value_info_2d(name: &str, elem_type: u64, cols: Option<u64>) -> Vec<u8> {
        let mut d0 = Vec::new();
        encode_bytes_field(&mut d0, 2, b"N");
        let mut d1 = Vec::new();
        match cols {
            Some(c) => encode_varint_field(&mut d1, 1, c),
            None => encode_bytes_field(&mut d1, 2, b"T"),
        }
        let mut shape = Vec::new();
        encode_bytes_field(&mut shape, 1, &d0);
        encode_bytes_field(&mut shape, 1, &d1);

        let mut tt = Vec::new();
        encode_varint_field(&mut tt, 1, elem_type);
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

    fn build_kv_salience_onnx() -> Vec<u8> {
        let mm = encode_node(&["X", "W"], &["M"], "MatMul");
        let add = encode_node(&["M", "B"], &["Y"], "Add");
        let w = encode_f32_tensor_proto("W", &[6, 1], &[1.2, 0.8, 0.4, 0.3, 0.2, 0.5]);
        let b = encode_f32_tensor_proto("B", &[1], &[0.1]);
        let x_vi = encode_value_info_2d("X", 1, Some(6));
        let y_vi = encode_value_info_2d("Y", 1, Some(1));

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &mm);
        encode_bytes_field(&mut graph, 1, &add);
        encode_bytes_field(&mut graph, 2, b"docintel_kv_salience");
        encode_bytes_field(&mut graph, 5, &w);
        encode_bytes_field(&mut graph, 5, &b);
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

    fn build_token_translator_onnx(offset: i64) -> Vec<u8> {
        // Y = input_ids + offset (int64 scalar constant initializer broadcast across [1, T])
        let add = encode_node(&["input_ids", "OFFSET"], &["output_ids"], "Add");
        let off = encode_i64_tensor_proto("OFFSET", &[1], &[offset]);
        let x_vi = encode_value_info_2d("input_ids", 7, None);
        let y_vi = encode_value_info_2d("output_ids", 7, None);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &add);
        encode_bytes_field(&mut graph, 2, b"docintel_seq_translate");
        encode_bytes_field(&mut graph, 5, &off);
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

    struct DummyCustomExtractor {
        desc: ExtensionDescriptor,
    }

    impl KeyValueExtractorExtension for DummyCustomExtractor {
        fn descriptor(&self) -> &ExtensionDescriptor {
            &self.desc
        }

        fn extract(
            &self,
            req: &KeyValueExtractionRequest<'_>,
            cancel: &CancelToken,
        ) -> DocIntelResult<KeyValueExtractionResult> {
            req.validate()?;
            cancel.check("custom_ext")?;
            let text = match req.input {
                DocumentInput::PlainText(t) => t,
                _ => "",
            };
            let mut fields = Vec::new();
            if let Some(rest) = text.split("CONTRACT_CODE=").nth(1) {
                let code = rest.split_whitespace().next().unwrap_or("");
                if !code.is_empty() {
                    fields.push(ExtractedField {
                        key: "contract_code".to_string(),
                        raw_label: "CONTRACT_CODE".to_string(),
                        value: code.to_string(),
                        normalized_value: None,
                        kind: ExtractionValueKind::Identifier,
                        page_index: 0,
                        bbox: None,
                        confidence: Confidence::new(0.99)?,
                        uncertain: false,
                        provenance: Provenance::RecoveredDirect,
                        extractor_id: self.desc.id.clone(),
                    });
                }
            }
            Ok(KeyValueExtractionResult {
                fields,
                extractor_id: self.desc.id.clone(),
                uncertain_field_count: 0,
                backend: InferenceBackendMode::OfflineDeterministicExtractive,
            })
        }
    }

    #[test]
    fn extension_registry_enforces_offline_license_and_custom_extension_contract(
    ) -> DocIntelResult<()> {
        let mut reg = IntelligenceExtensionRegistry::with_builtin_defaults()?;
        assert!(!reg.list_extractors().is_empty());
        assert!(!reg.list_translators().is_empty());

        // Reject extension requesting network access.
        let rogue_net = Arc::new(DummyCustomExtractor {
            desc: ExtensionDescriptor {
                id: "rogue.net.kv".to_string(),
                display_name: "Rogue".to_string(),
                version: "0.1.0".to_string(),
                license: "MIT".to_string(),
                requires_network: true,
                capabilities: vec![ExtensionCapabilityKind::KeyValueExtraction],
            },
        });
        assert!(reg.register_extractor(rogue_net).is_err());

        // Reject GPL/CC-BY-NC licensed extension.
        let bad_lic = Arc::new(DummyCustomExtractor {
            desc: ExtensionDescriptor {
                id: "gpl.kv".to_string(),
                display_name: "Copyleft".to_string(),
                version: "0.1.0".to_string(),
                license: "AGPL-3.0".to_string(),
                requires_network: false,
                capabilities: vec![ExtensionCapabilityKind::KeyValueExtraction],
            },
        });
        assert!(reg.register_extractor(bad_lic).is_err());

        // Accept compliant MIT offline third-party extractor & execute it.
        let custom_ok = Arc::new(DummyCustomExtractor {
            desc: ExtensionDescriptor {
                id: "partner.contract.kv.v1".to_string(),
                display_name: "Partner Contract KV".to_string(),
                version: "1.0.0".to_string(),
                license: "MIT".to_string(),
                requires_network: false,
                capabilities: vec![ExtensionCapabilityKind::KeyValueExtraction],
            },
        });
        reg.register_extractor(custom_ok)?;
        let res = reg.extract_key_values(
            Some("partner.contract.kv.v1"),
            &KeyValueExtractionRequest::new(DocumentInput::PlainText(
                "Header CONTRACT_CODE=NDA-9941-X signed offline.",
            )),
            &CancelToken::new(),
        )?;
        assert_eq!(res.fields.len(), 1);
        assert_eq!(res.fields[0].key, "contract_code");
        assert_eq!(res.fields[0].value, "NDA-9941-X");
        Ok(())
    }

    #[test]
    fn structured_kv_extractor_recovers_invoice_contract_and_ir_table_fields() -> DocIntelResult<()>
    {
        let reg = IntelligenceExtensionRegistry::with_builtin_defaults()?;
        let cancel = CancelToken::new();

        let invoice_text = "\
Invoice Number: INV-2026-8841
Purchase Order: PO-44021
Issue Date: 2026-04-12
Vendor: Acme Local Paper Co.
Contact Email: Billing@AcmePaper.org
VAT Tax ID: EU99412008
Subtotal: $2,100.00
Total Amount Due: $2,352.00
Payment Terms: Net 30";

        let inv_res = reg.extract_key_values(
            None,
            &KeyValueExtractionRequest::new(DocumentInput::PlainText(invoice_text)),
            &cancel,
        )?;
        let keys: HashMap<String, &ExtractedField> =
            inv_res.fields.iter().map(|f| (f.key.clone(), f)).collect();
        assert_eq!(keys["invoice_number"].value, "INV-2026-8841");
        assert_eq!(keys["purchase_order"].value, "PO-44021");
        assert_eq!(
            keys["issue_date"].normalized_value.as_deref(),
            Some("2026-04-12")
        );
        assert_eq!(
            keys["total_amount"].normalized_value.as_deref(),
            Some("2352.00 USD")
        );
        assert_eq!(
            keys["contact_email"].normalized_value.as_deref(),
            Some("billing@acmepaper.org")
        );

        // Verify target_keys filter
        let mut filtered_req =
            KeyValueExtractionRequest::new(DocumentInput::PlainText(invoice_text));
        filtered_req.target_keys = vec!["invoice_number".to_string(), "total_amount".to_string()];
        let filtered = reg.extract_key_values(None, &filtered_req, &cancel)?;
        assert_eq!(filtered.fields.len(), 2);

        // Verify DocumentIr 2-column form Table extraction preserves bbox + RecoveredOcr provenance.
        let tbl_bbox = NormalizedBBox::new(0.1, 0.2, 0.9, 0.6)?;
        let cell_bbox = NormalizedBBox::new(0.45, 0.22, 0.85, 0.30)?;
        let conf = Confidence::new(0.91)?;
        let mk_span = |txt: &str, prov: Provenance| TextSpan {
            text: txt.to_string(),
            bbox: cell_bbox,
            confidence: conf,
            provenance: prov,
            is_handwritten: false,
        };
        let ir = DocumentIr {
            schema_version: 1,
            doc_id: DocumentId("ir-kv-form".to_string()),
            metadata: DocumentMetadata {
                title: Some("Tax Declaration".to_string()),
                author: None,
                language: Some("en".to_string()),
            },
            pages: vec![PageIr {
                index: PageIndex(1),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: tbl_bbox,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Table {
                        rows: 2,
                        cols: 2,
                        cells: vec![
                            TableCell {
                                row: 0,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![mk_span("Invoice Number", Provenance::RecoveredOcr)],
                            },
                            TableCell {
                                row: 0,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![mk_span("INV-OCR-77", Provenance::RecoveredOcr)],
                            },
                            TableCell {
                                row: 1,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![mk_span("Total Amount", Provenance::RecoveredOcr)],
                            },
                            TableCell {
                                row: 1,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![mk_span("EUR 890.50", Provenance::RecoveredOcr)],
                            },
                        ],
                    },
                }],
            }],
        };

        let ir_res = reg.extract_key_values(
            None,
            &KeyValueExtractionRequest::new(DocumentInput::Ir(&ir)),
            &cancel,
        )?;
        assert_eq!(ir_res.fields.len(), 2);
        let ir_inv = ir_res
            .fields
            .iter()
            .find(|f| f.key == "invoice_number")
            .ok_or_else(|| DocIntelError::invalid_input("MISSING", "missing ir invoice_number"))?;
        assert_eq!(ir_inv.page_index, 1);
        assert_eq!(ir_inv.bbox, Some(cell_bbox));
        assert_eq!(ir_inv.provenance, Provenance::RecoveredOcr);

        let ir_tot = ir_res
            .fields
            .iter()
            .find(|f| f.key == "total_amount")
            .ok_or_else(|| DocIntelError::invalid_input("MISSING", "missing ir total_amount"))?;
        assert_eq!(ir_tot.normalized_value.as_deref(), Some("890.50 EUR"));

        // Verify cancellation
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(reg
            .extract_key_values(
                None,
                &KeyValueExtractionRequest::new(DocumentInput::PlainText(invoice_text)),
                &cancelled,
            )
            .is_err());

        Ok(())
    }

    #[test]
    fn offline_translator_translates_multilingual_documents_preserving_numbers_and_uncertainty(
    ) -> DocIntelResult<()> {
        let reg = IntelligenceExtensionRegistry::with_builtin_defaults()?;
        let cancel = CancelToken::new();

        // 1. Clean Spanish invoice segments -> English preserving numbers & currency symbols
        let req_es = TranslationRequest::new(
            "es",
            "en",
            vec![
                TranslationInputSegment {
                    segment_id: "s0".to_string(),
                    page_index: 0,
                    text: "Número de factura: INV-9001 Importe total: $1,250.00".to_string(),
                    provenance: Provenance::RecoveredDirect,
                },
                TranslationInputSegment {
                    segment_id: "s1".to_string(),
                    page_index: 0,
                    text: "Condiciones de pago: Neto 30 días".to_string(),
                    provenance: Provenance::RecoveredDirect,
                },
            ],
        );
        let res_es = reg.translate_offline(None, &req_es, &cancel)?;
        assert_eq!(res_es.segments.len(), 2);
        let t0 = res_es.segments[0].translated_text.to_ascii_lowercase();
        let t1 = res_es.segments[1].translated_text.to_ascii_lowercase();
        assert!(t0.contains("invoice number"));
        assert!(t0.contains("inv-9001"));
        assert!(t0.contains("total amount"));
        assert!(t0.contains("$1,250.00"));
        assert!(t1.contains("payment terms"));
        assert!(t1.contains("net 30 days"));
        assert!(!res_es.uncertain);

        // 2. Partial out-of-vocabulary German input must flag explicit uncertainty rather than hallucinate
        let req_de = TranslationRequest::new(
            "de",
            "en",
            vec![TranslationInputSegment {
                segment_id: "s_de".to_string(),
                page_index: 0,
                text: "Rechnung für Sondermaschinenbaukomponente".to_string(),
                provenance: Provenance::RecoveredOcr,
            }],
        );
        let res_de = reg.translate_offline(None, &req_de, &cancel)?;
        assert!(res_de.segments[0].translated_text.contains("Invoice"));
        assert!(res_de.uncertain);
        assert!(res_de.segments[0].uncertain);

        // 3. Unsupported pair fails deterministically
        let bad_pair = TranslationRequest::new(
            "ja",
            "pt",
            vec![TranslationInputSegment {
                segment_id: "x".to_string(),
                page_index: 0,
                text: "test".to_string(),
                provenance: Provenance::RecoveredDirect,
            }],
        );
        assert!(reg.translate_offline(None, &bad_pair, &cancel).is_err());

        Ok(())
    }

    #[test]
    fn onnx_kv_extractor_and_onnx_translator_execute_live_offline_ort_sessions(
    ) -> DocIntelResult<()> {
        let mut reg = IntelligenceExtensionRegistry::new();
        let ort = Arc::new(OrtRuntime::discover()?);
        let cancel = CancelToken::new();

        // 1. Live opset-17 KV Salience ONNX graph ([N, 6] -> [N, 1])
        let tmp = tempfile::tempdir()
            .map_err(|e| DocIntelError::invalid_input("TMPDIR", format!("{e}")))?;
        let kv_model_path = tmp.path().join("kv_salience.onnx");
        std::fs::write(&kv_model_path, build_kv_salience_onnx())
            .map_err(|e| DocIntelError::invalid_input("WRITE_KV_ONNX", format!("{e}")))?;

        let kv_meta = VerifiedModelRef {
            model_id: "kv_salience_v1".to_string(),
            version: "1.0.0".to_string(),
            model_path: kv_model_path,
            expected_sha256: None,
            model_tier: None,
        };
        let kv_sid = ort.load_session(&kv_meta, ExecutionProviderPref::CpuOnly)?;
        let kv_ext = Arc::new(OnnxKeyValueSalienceExtractor::new(
            "docintel.kv.onnx_salience.test",
            Arc::clone(&ort) as Arc<dyn InferenceRuntime>,
            kv_sid,
            ExecutionProviderPref::CpuOnly,
        ));
        reg.register_extractor(kv_ext)?;

        let kv_out = reg.extract_key_values(
            None,
            &KeyValueExtractionRequest::new(DocumentInput::PlainText(
                "Invoice Number: INV-77\nTotal Amount: $550.00",
            )),
            &cancel,
        )?;
        assert_eq!(kv_out.fields.len(), 2);
        assert!(matches!(
            kv_out.backend,
            InferenceBackendMode::OnnxLocalSession { .. }
        ));
        assert!(kv_out.fields[0].confidence.value() > 0.70);

        // 2. Live opset-17 Int64 Seq2Seq Token Translator ONNX graph ([1, T] + 100 -> [1, T])
        let tr_model_path = tmp.path().join("seq_translate.onnx");
        std::fs::write(&tr_model_path, build_token_translator_onnx(100))
            .map_err(|e| DocIntelError::invalid_input("WRITE_TR_ONNX", format!("{e}")))?;
        let tr_meta = VerifiedModelRef {
            model_id: "seq_translate_es_en".to_string(),
            version: "1.0.0".to_string(),
            model_path: tr_model_path,
            expected_sha256: None,
            model_tier: None,
        };
        let tr_sid = ort.load_session(&tr_meta, ExecutionProviderPref::CpuOnly)?;

        let src_vocab = HashMap::from([
            ("factura".to_string(), 1_i64),
            ("documento".to_string(), 2_i64),
        ]);
        let dst_vocab = HashMap::from([
            (101_i64, "invoice".to_string()),
            (102_i64, "document".to_string()),
        ]);
        let tr_ext = Arc::new(OnnxTokenTranslatorExtension::new(
            "docintel.translate.onnx_seq.test",
            Arc::clone(&ort) as Arc<dyn InferenceRuntime>,
            tr_sid,
            OnnxTranslatorModelConfig {
                source_lang: "es".to_string(),
                target_lang: "en".to_string(),
                src_vocab,
                dst_vocab,
                ep_pref: ExecutionProviderPref::CpuOnly,
            },
        ));
        reg.register_translator(tr_ext)?;

        let tr_out = reg.translate_offline(
            None,
            &TranslationRequest::new(
                "es",
                "en",
                vec![TranslationInputSegment {
                    segment_id: "seg_onnx".to_string(),
                    page_index: 0,
                    text: "Factura documento 2026.".to_string(),
                    provenance: Provenance::RecoveredDirect,
                }],
            ),
            &cancel,
        )?;
        assert!(matches!(
            tr_out.backend,
            InferenceBackendMode::OnnxLocalSession { .. }
        ));
        assert_eq!(tr_out.segments[0].translated_text, "Invoice document 2026.");
        assert!(!tr_out.uncertain);

        Ok(())
    }
}
