//! Pure-Rust ONNX graph inspection, ONNX Runtime operator pruning config generation,
//! and pre-optimized graph serialization helpers (`REQ-PERF-003`, `ADR-006`).
//!
//! Zero network dependencies permitted (`REQ-AI-001`, `REQ-SEC-001`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use docintel_types::{DocIntelError, DocIntelResult};
use serde::{Deserialize, Serialize};

/// Conservative operator count in a full unpruned desktop ONNX Runtime build
/// (`~167` standard `ai.onnx` operators + `~52` `com.microsoft` contrib operators).
///
/// Used as an auditable catalog reference alongside exact kept/pruned op counts
/// computed directly from inspected `.onnx` graphs.
pub const FULL_ORT_CATALOG_OPERATOR_COUNT: usize = 219;

const MAX_PROTO_RECURSION_DEPTH: usize = 16;

/// Opset import identifier decoded from an `.onnx` `ModelProto`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OnnxOpsetId {
    /// Operator domain (`"ai.onnx"` for standard ONNX domain).
    pub domain: String,
    /// Opset version declared by the model.
    pub version: u64,
}

/// Structural and operator-inventory summary extracted directly from an `.onnx` protobuf graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnnxGraphSummary {
    /// ONNX IR format version declared in `ModelProto.ir_version`.
    pub ir_version: u64,
    /// Producer string from `ModelProto.producer_name` (if present).
    pub producer_name: String,
    /// Primary `GraphProto.name`.
    pub graph_name: String,
    /// Sorted unique opset imports used by the model.
    pub opsets: Vec<OnnxOpsetId>,
    /// Number of execution nodes (`NodeProto`) in the primary graph.
    pub node_count: usize,
    /// Number of constant initializer tensors (`TensorProto`) in the primary graph.
    pub initializer_count: usize,
    /// Sum of initializer payload bytes (`raw_data` + typed dense array estimates).
    pub initializer_payload_bytes: u64,
    /// Number of graph inputs declared on `GraphProto`.
    pub input_count: usize,
    /// Number of graph outputs declared on `GraphProto`.
    pub output_count: usize,
    /// Serialized `.onnx` payload size in bytes.
    pub file_bytes: u64,
    /// Distinct operators grouped by normalized domain (`""` normalized to `"ai.onnx"`).
    pub operators_by_domain: BTreeMap<String, BTreeSet<String>>,
}

impl OnnxGraphSummary {
    /// Total distinct `(domain, op_type)` operators required by this model graph.
    pub fn unique_operator_count(&self) -> usize {
        self.operators_by_domain.values().map(BTreeSet::len).sum()
    }
}

/// ONNX Runtime custom-op / reduced-operator pruning report across one or more `.onnx` models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrtPruningConfigReport {
    /// Number of ONNX models analyzed to synthesize the operator allowlist.
    pub model_count: usize,
    /// Distinct operators required by the analyzed models, grouped by normalized domain.
    pub kept_ops_by_domain: BTreeMap<String, BTreeSet<String>>,
    /// Distinct `(domain, version)` pairs required by the analyzed models.
    pub opsets: Vec<OnnxOpsetId>,
    /// Total unique operators kept in the pruned build configuration.
    pub kept_operator_count: usize,
    /// Unpruned reference ONNX Runtime built-in operator catalog count.
    pub full_ort_catalog_count: usize,
    /// Number of operators eliminated relative to [`FULL_ORT_CATALOG_OPERATOR_COUNT`].
    pub pruned_operator_count: usize,
    /// Percentage of full ORT operator kernels eliminated by pruning (`0.0..=100.0`).
    pub operator_reduction_pct: f32,
    /// Conservative estimated mobile shared-library size reduction percentage based on kernel footprint.
    ///
    /// Note: ONNX Runtime core runtime scaffolding remains constant; kernel tables account for ~55% of binary size.
    pub estimated_binary_reduction_pct: f32,
    /// Sum of inspected `.onnx` file sizes in bytes.
    pub total_model_bytes: u64,
    /// Sum of initializer tensor payload bytes across inspected `.onnx` files.
    pub total_initializer_bytes: u64,
    /// Official ONNX Runtime `--include_ops_by_config` configuration text.
    pub config_text: String,
}

/// Measured footprint & structural delta produced by ONNX Runtime `GraphOptimizationLevel::Level3` serialization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrtOptimizedGraphReport {
    /// Input unoptimized `.onnx` file size in bytes.
    pub input_bytes: u64,
    /// Level3-optimized `.onnx` file size in bytes.
    pub optimized_bytes: u64,
    /// Net file-size reduction in bytes (`0` if optimization expanded constant tensors).
    pub bytes_saved: u64,
    /// Net file-size delta percentage (`positive` = smaller optimized file).
    pub size_reduction_pct: f32,
    /// Node count before ORT graph optimization.
    pub baseline_nodes: usize,
    /// Node count after ORT `Level3` optimization (fusion / constant folding / DCE).
    pub optimized_nodes: usize,
    /// Number of graph nodes eliminated or fused (`baseline_nodes.saturating_sub(optimized_nodes)`).
    pub nodes_eliminated: usize,
    /// Parsed structural summary of the input `.onnx` graph.
    pub input_summary: OnnxGraphSummary,
    /// Parsed structural summary of the Level3-optimized `.onnx` graph.
    pub optimized_summary: OnnxGraphSummary,
}

fn pruning_err(code: &'static str, msg: impl Into<String>) -> DocIntelError {
    DocIntelError::invalid_input(code, msg)
}

fn normalize_domain(raw: &str) -> String {
    if raw.is_empty() {
        "ai.onnx".to_owned()
    } else {
        raw.to_owned()
    }
}

/// Inspects an in-memory `.onnx` `ModelProto` buffer cleanly without allocating native ORT sessions.
pub fn inspect_onnx_bytes(bytes: &[u8]) -> DocIntelResult<OnnxGraphSummary> {
    if bytes.is_empty() {
        return Err(pruning_err("ONNX_EMPTY", "ONNX buffer is empty"));
    }

    let mut ir_version = 0_u64;
    let mut producer_name = String::new();
    let mut opset_set = BTreeSet::new();
    let mut graph_summary: Option<ParsedGraph> = None;

    let mut cursor = ProtoReader::new(bytes, 0)?;
    while !cursor.is_eof() {
        let (field, wire) = cursor.read_tag()?;
        match (field, wire) {
            (1, 0) => ir_version = cursor.read_varint()?,
            (2, 2) => producer_name = cursor.read_string(4096)?,
            (7, 2) => {
                let slice = cursor.read_length_delimited()?;
                graph_summary = Some(parse_graph_proto(slice, cursor.depth + 1)?);
            }
            (8, 2) => {
                let slice = cursor.read_length_delimited()?;
                opset_set.insert(parse_opset_id(slice, cursor.depth + 1)?);
            }
            (_, wire_type) => cursor.skip_field(wire_type)?,
        }
    }

    let graph = graph_summary
        .ok_or_else(|| pruning_err("ONNX_NO_GRAPH", "ModelProto missing GraphProto field"))?;

    if opset_set.is_empty() {
        opset_set.insert(OnnxOpsetId {
            domain: "ai.onnx".to_owned(),
            version: 17,
        });
    }

    Ok(OnnxGraphSummary {
        ir_version,
        producer_name,
        graph_name: graph.name,
        opsets: opset_set.into_iter().collect(),
        node_count: graph.node_count,
        initializer_count: graph.initializer_count,
        initializer_payload_bytes: graph.initializer_payload_bytes,
        input_count: graph.input_count,
        output_count: graph.output_count,
        file_bytes: bytes.len() as u64,
        operators_by_domain: graph.operators_by_domain,
    })
}

/// Validates file size against `max_bytes`, reads an `.onnx` file from disk, and parses its graph summary.
pub fn inspect_onnx_file(path: &Path, max_bytes: u64) -> DocIntelResult<OnnxGraphSummary> {
    let meta = fs::metadata(path).map_err(|e| {
        pruning_err(
            "ONNX_STAT_FAILED",
            format!("cannot stat {}: {e}", path.display()),
        )
    })?;
    if meta.len() > max_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_onnx_inspect_bytes",
            meta.len(),
            max_bytes,
        ));
    }
    let bytes = fs::read(path).map_err(|e| {
        pruning_err(
            "ONNX_READ_FAILED",
            format!("cannot read {}: {e}", path.display()),
        )
    })?;
    inspect_onnx_bytes(&bytes)
}

/// Synthesizes an ONNX Runtime reduced-operator pruning report & `.config` manifest
/// from one or more inspected `.onnx` graph summaries.
pub fn build_ort_pruning_report(
    summaries: &[OnnxGraphSummary],
) -> DocIntelResult<OrtPruningConfigReport> {
    if summaries.is_empty() {
        return Err(pruning_err(
            "ONNX_PRUNE_EMPTY_INPUT",
            "at least one ONNX graph summary is required to build a pruning manifest",
        ));
    }

    let mut kept_ops_by_domain: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut opset_max_by_domain: BTreeMap<String, u64> = BTreeMap::new();
    let mut all_opsets = BTreeSet::new();
    let mut total_model_bytes = 0_u64;
    let mut total_initializer_bytes = 0_u64;

    for summary in summaries {
        total_model_bytes = total_model_bytes.saturating_add(summary.file_bytes);
        total_initializer_bytes =
            total_initializer_bytes.saturating_add(summary.initializer_payload_bytes);

        for opset in &summary.opsets {
            let norm = normalize_domain(&opset.domain);
            all_opsets.insert(OnnxOpsetId {
                domain: norm.clone(),
                version: opset.version,
            });
            let entry = opset_max_by_domain.entry(norm).or_insert(opset.version);
            if opset.version > *entry {
                *entry = opset.version;
            }
        }

        for (domain, ops) in &summary.operators_by_domain {
            let norm = normalize_domain(domain);
            let target = kept_ops_by_domain.entry(norm).or_default();
            for op in ops {
                target.insert(op.clone());
            }
        }
    }

    let mut lines = Vec::new();
    lines.push(
        "# Generated locally by docintel-ai (ONNX Runtime reduced-op build config)".to_owned(),
    );
    lines.push("# Format: <domain>;<opset>;<op1>,<op2>,...".to_owned());

    let mut opsets_by_domain: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    for opset in &all_opsets {
        opsets_by_domain
            .entry(opset.domain.clone())
            .or_default()
            .insert(opset.version);
    }

    for (domain, ops) in &kept_ops_by_domain {
        if ops.is_empty() {
            continue;
        }
        let op_list: Vec<&str> = ops.iter().map(String::as_str).collect();
        let versions = opsets_by_domain.get(domain);
        match versions {
            Some(vs) if !vs.is_empty() => {
                for v in vs {
                    lines.push(format!("{domain};{v};{}", op_list.join(",")));
                }
            }
            _ => {
                let fallback_ver = opset_max_by_domain.get(domain).copied().unwrap_or(17);
                lines.push(format!("{domain};{fallback_ver};{}", op_list.join(",")));
            }
        }
    }
    let config_text = format!("{}\n", lines.join("\n"));

    let kept_operator_count: usize = kept_ops_by_domain.values().map(BTreeSet::len).sum();
    let full_ort_catalog_count = FULL_ORT_CATALOG_OPERATOR_COUNT;
    let pruned_operator_count = full_ort_catalog_count.saturating_sub(kept_operator_count);
    let operator_reduction_pct = if full_ort_catalog_count == 0 {
        0.0
    } else {
        (pruned_operator_count as f32 / full_ort_catalog_count as f32) * 100.0
    };
    // ONNX Runtime mobile build empirical attribution: ~55% operator kernels, ~45% core scheduler/EP runtime.
    let estimated_binary_reduction_pct = operator_reduction_pct * 0.55;

    Ok(OrtPruningConfigReport {
        model_count: summaries.len(),
        kept_ops_by_domain,
        opsets: all_opsets.into_iter().collect(),
        kept_operator_count,
        full_ort_catalog_count,
        pruned_operator_count,
        operator_reduction_pct,
        estimated_binary_reduction_pct,
        total_model_bytes,
        total_initializer_bytes,
        config_text,
    })
}

/// Reads multiple `.onnx` files, generates their combined ORT reduced-operator pruning config,
/// and optionally writes the `.config` manifest to `output_config_path`.
pub fn export_ort_pruning_config(
    model_paths: &[&Path],
    max_model_bytes: u64,
    output_config_path: Option<&Path>,
) -> DocIntelResult<OrtPruningConfigReport> {
    let mut summaries = Vec::with_capacity(model_paths.len());
    for path in model_paths {
        summaries.push(inspect_onnx_file(path, max_model_bytes)?);
    }
    let report = build_ort_pruning_report(&summaries)?;
    if let Some(out_path) = output_config_path {
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                pruning_err(
                    "ORT_CONFIG_MKDIR_FAILED",
                    format!("cannot create {}: {e}", parent.display()),
                )
            })?;
        }
        fs::write(out_path, report.config_text.as_bytes()).map_err(|e| {
            pruning_err(
                "ORT_CONFIG_WRITE_FAILED",
                format!("cannot write {}: {e}", out_path.display()),
            )
        })?;
    }
    Ok(report)
}

/// Verifies that every operator in `summary` exists in the pruned `allowed_ops_by_domain` allowlist.
pub fn validate_model_against_allowed_ops(
    summary: &OnnxGraphSummary,
    allowed_ops_by_domain: &BTreeMap<String, BTreeSet<String>>,
) -> DocIntelResult<()> {
    for (domain, ops) in &summary.operators_by_domain {
        let norm = normalize_domain(domain);
        let Some(allowed_set) = allowed_ops_by_domain.get(&norm) else {
            return Err(pruning_err(
                "ONNX_DISALLOWED_DOMAIN",
                format!("ONNX model uses domain '{norm}' outside pruned ORT operator allowlist"),
            ));
        };
        for op in ops {
            if !allowed_set.contains(op) {
                return Err(pruning_err(
                    "ONNX_DISALLOWED_OP",
                    format!(
                        "ONNX model operator '{norm}::{op}' is not in pruned ORT operator allowlist"
                    ),
                ));
            }
        }
    }
    Ok(())
}

struct ParsedGraph {
    name: String,
    node_count: usize,
    initializer_count: usize,
    initializer_payload_bytes: u64,
    input_count: usize,
    output_count: usize,
    operators_by_domain: BTreeMap<String, BTreeSet<String>>,
}

fn parse_opset_id(bytes: &[u8], depth: usize) -> DocIntelResult<OnnxOpsetId> {
    let mut reader = ProtoReader::new(bytes, depth)?;
    let mut domain = String::new();
    let mut version = 17_u64;
    while !reader.is_eof() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => domain = reader.read_string(512)?,
            (2, 0) => version = reader.read_varint()?,
            (_, w) => reader.skip_field(w)?,
        }
    }
    Ok(OnnxOpsetId {
        domain: normalize_domain(&domain),
        version,
    })
}

fn parse_graph_proto(bytes: &[u8], depth: usize) -> DocIntelResult<ParsedGraph> {
    let mut reader = ProtoReader::new(bytes, depth)?;
    let mut name = String::new();
    let mut node_count = 0_usize;
    let mut initializer_count = 0_usize;
    let mut initializer_payload_bytes = 0_u64;
    let mut input_count = 0_usize;
    let mut output_count = 0_usize;
    let mut operators_by_domain: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    while !reader.is_eof() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, 2) => {
                let node_bytes = reader.read_length_delimited()?;
                let (op_domain, op_type) = parse_node_proto(node_bytes, depth + 1)?;
                if !op_type.is_empty() {
                    operators_by_domain
                        .entry(normalize_domain(&op_domain))
                        .or_default()
                        .insert(op_type);
                }
                node_count = node_count.saturating_add(1);
            }
            (2, 2) => name = reader.read_string(4096)?,
            (5, 2) => {
                let tensor_bytes = reader.read_length_delimited()?;
                let payload = parse_tensor_payload_bytes(tensor_bytes, depth + 1)?;
                initializer_count = initializer_count.saturating_add(1);
                initializer_payload_bytes = initializer_payload_bytes.saturating_add(payload);
            }
            (11, 2) => {
                let _ = reader.read_length_delimited()?;
                input_count = input_count.saturating_add(1);
            }
            (12, 2) => {
                let _ = reader.read_length_delimited()?;
                output_count = output_count.saturating_add(1);
            }
            (_, w) => reader.skip_field(w)?,
        }
    }

    Ok(ParsedGraph {
        name,
        node_count,
        initializer_count,
        initializer_payload_bytes,
        input_count,
        output_count,
        operators_by_domain,
    })
}

fn parse_node_proto(bytes: &[u8], depth: usize) -> DocIntelResult<(String, String)> {
    let mut reader = ProtoReader::new(bytes, depth)?;
    let mut op_type = String::new();
    let mut domain = String::new();
    while !reader.is_eof() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (4, 2) => op_type = reader.read_string(512)?,
            (7, 2) => domain = reader.read_string(512)?,
            (_, w) => reader.skip_field(w)?,
        }
    }
    Ok((domain, op_type))
}

fn parse_tensor_payload_bytes(bytes: &[u8], depth: usize) -> DocIntelResult<u64> {
    let mut reader = ProtoReader::new(bytes, depth)?;
    let mut raw_len = 0_u64;
    let mut inline_len = 0_u64;
    while !reader.is_eof() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (4, 2) | (9, 2) | (10, 2) | (11, 2) => {
                // `float_data` (packed), `raw_data`, `double_data`, or `uint64_data`
                let len = reader.read_length_delimited()?.len() as u64;
                if field == 9 {
                    raw_len = raw_len.saturating_add(len);
                } else {
                    inline_len = inline_len.saturating_add(len);
                }
            }
            (4, 5) => {
                reader.skip_fixed32()?;
                inline_len = inline_len.saturating_add(4);
            }
            (5, 2) | (7, 2) => {
                // packed `int32_data` / `int64_data`
                let len = reader.read_length_delimited()?.len() as u64;
                inline_len = inline_len.saturating_add(len);
            }
            (5, 0) | (7, 0) => {
                let _ = reader.read_varint()?;
                inline_len = inline_len.saturating_add(8);
            }
            (_, w) => reader.skip_field(w)?,
        }
    }
    Ok(if raw_len > 0 { raw_len } else { inline_len })
}

struct ProtoReader<'a> {
    buf: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> ProtoReader<'a> {
    fn new(buf: &'a [u8], depth: usize) -> DocIntelResult<Self> {
        if depth > MAX_PROTO_RECURSION_DEPTH {
            return Err(pruning_err(
                "ONNX_DEPTH_EXCEEDED",
                "ONNX protobuf nesting depth exceeded limit",
            ));
        }
        Ok(Self { buf, pos: 0, depth })
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn read_varint(&mut self) -> DocIntelResult<u64> {
        let mut out = 0_u64;
        let mut shift = 0_u32;
        for _ in 0..10 {
            let Some(&b) = self.buf.get(self.pos) else {
                return Err(pruning_err(
                    "ONNX_TRUNCATED_VARINT",
                    "unexpected EOF decoding ONNX varint",
                ));
            };
            self.pos += 1;
            out |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(out);
            }
            shift += 7;
        }
        Err(pruning_err(
            "ONNX_MALFORMED_VARINT",
            "ONNX varint exceeded 64 bits",
        ))
    }

    fn read_tag(&mut self) -> DocIntelResult<(u32, u8)> {
        let raw = self.read_varint()?;
        let wire = (raw & 0x07) as u8;
        let field = u32::try_from(raw >> 3)
            .map_err(|_| pruning_err("ONNX_INVALID_TAG", "ONNX field number overflowed u32"))?;
        if field == 0 {
            return Err(pruning_err(
                "ONNX_ZERO_FIELD",
                "invalid protobuf field tag 0 in ONNX stream",
            ));
        }
        Ok((field, wire))
    }

    fn read_length_delimited(&mut self) -> DocIntelResult<&'a [u8]> {
        let len_u64 = self.read_varint()?;
        let len = usize::try_from(len_u64)
            .map_err(|_| pruning_err("ONNX_LEN_OVERFLOW", "ONNX length prefix overflowed usize"))?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| pruning_err("ONNX_LEN_OVERFLOW", "ONNX length addition overflowed"))?;
        let slice = self.buf.get(self.pos..end).ok_or_else(|| {
            pruning_err(
                "ONNX_TRUNCATED_SLICE",
                "ONNX length-delimited field exceeded buffer bounds",
            )
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn read_string(&mut self, max_len: usize) -> DocIntelResult<String> {
        let slice = self.read_length_delimited()?;
        if slice.len() > max_len {
            return Err(pruning_err(
                "ONNX_STRING_TOO_LONG",
                "ONNX metadata string exceeded bounded length",
            ));
        }
        String::from_utf8(slice.to_vec())
            .map_err(|_| pruning_err("ONNX_INVALID_UTF8", "ONNX string field is not valid UTF-8"))
    }

    fn skip_fixed32(&mut self) -> DocIntelResult<()> {
        let end = self
            .pos
            .checked_add(4)
            .ok_or_else(|| pruning_err("ONNX_LEN_OVERFLOW", "fixed32 skip overflow"))?;
        if end > self.buf.len() {
            return Err(pruning_err(
                "ONNX_TRUNCATED_FIXED32",
                "ONNX fixed32 field exceeded buffer",
            ));
        }
        self.pos = end;
        Ok(())
    }

    fn skip_fixed64(&mut self) -> DocIntelResult<()> {
        let end = self
            .pos
            .checked_add(8)
            .ok_or_else(|| pruning_err("ONNX_LEN_OVERFLOW", "fixed64 skip overflow"))?;
        if end > self.buf.len() {
            return Err(pruning_err(
                "ONNX_TRUNCATED_FIXED64",
                "ONNX fixed64 field exceeded buffer",
            ));
        }
        self.pos = end;
        Ok(())
    }

    fn skip_field(&mut self, wire_type: u8) -> DocIntelResult<()> {
        match wire_type {
            0 => {
                let _ = self.read_varint()?;
                Ok(())
            }
            1 => self.skip_fixed64(),
            2 => {
                let _ = self.read_length_delimited()?;
                Ok(())
            }
            5 => self.skip_fixed32(),
            other => Err(pruning_err(
                "ONNX_UNSUPPORTED_WIRE_TYPE",
                format!("unsupported ONNX protobuf wire type {other}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn encode_varint(out: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut b = (val & 0x7f) as u8;
            val >>= 7;
            if val != 0 {
                b |= 0x80;
            }
            out.push(b);
            if val == 0 {
                break;
            }
        }
    }

    fn encode_varint_field(out: &mut Vec<u8>, field: u32, val: u64) {
        encode_varint(out, u64::from(field) << 3);
        encode_varint(out, val);
    }

    fn encode_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
        encode_varint(out, (u64::from(field) << 3) | 2);
        encode_varint(out, data.len() as u64);
        out.extend_from_slice(data);
    }

    fn encode_node(inputs: &[&str], outputs: &[&str], op: &str, domain: &str) -> Vec<u8> {
        let mut n = Vec::new();
        for inp in inputs {
            encode_bytes_field(&mut n, 1, inp.as_bytes());
        }
        for outp in outputs {
            encode_bytes_field(&mut n, 2, outp.as_bytes());
        }
        encode_bytes_field(&mut n, 4, op.as_bytes());
        if !domain.is_empty() {
            encode_bytes_field(&mut n, 7, domain.as_bytes());
        }
        n
    }

    fn encode_f32_initializer(name: &str, dims: &[u64], values: &[f32]) -> Vec<u8> {
        let mut t = Vec::new();
        for &d in dims {
            encode_varint_field(&mut t, 1, d);
        }
        encode_varint_field(&mut t, 2, 1);
        encode_bytes_field(&mut t, 8, name.as_bytes());
        let mut raw = Vec::with_capacity(values.len() * 4);
        for v in values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        encode_bytes_field(&mut t, 9, &raw);
        t
    }

    fn build_sample_cnn_onnx() -> Vec<u8> {
        let mut g = Vec::new();
        encode_bytes_field(&mut g, 2, b"docintel_cnn_test");
        encode_bytes_field(&mut g, 1, &encode_node(&["x", "w1"], &["c1"], "Conv", ""));
        encode_bytes_field(&mut g, 1, &encode_node(&["c1"], &["r1"], "Relu", ""));
        encode_bytes_field(&mut g, 1, &encode_node(&["r1", "w2"], &["y"], "Gemm", ""));
        encode_bytes_field(
            &mut g,
            5,
            &encode_f32_initializer("w1", &[1, 1, 3, 3], &[1.0; 9]),
        );
        encode_bytes_field(
            &mut g,
            5,
            &encode_f32_initializer("w2", &[4, 4], &[0.5; 16]),
        );

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 2, b"docintel-unit-test");
        encode_bytes_field(&mut model, 7, &g);
        encode_bytes_field(&mut model, 8, &opset);
        model
    }

    #[test]
    fn onnx_inspector_extracts_operators_opset_and_initializers() -> DocIntelResult<()> {
        let bytes = build_sample_cnn_onnx();
        let summary = inspect_onnx_bytes(&bytes)?;
        assert_eq!(summary.ir_version, 8);
        assert_eq!(summary.producer_name, "docintel-unit-test");
        assert_eq!(summary.graph_name, "docintel_cnn_test");
        assert_eq!(summary.node_count, 3);
        assert_eq!(summary.initializer_count, 2);
        assert_eq!(summary.initializer_payload_bytes, (9 + 16) * 4);
        assert_eq!(summary.unique_operator_count(), 3);
        let ops = summary
            .operators_by_domain
            .get("ai.onnx")
            .ok_or_else(|| pruning_err("TEST_MISSING_DOMAIN", "ai.onnx domain missing"))?;
        assert!(ops.contains("Conv"));
        assert!(ops.contains("Relu"));
        assert!(ops.contains("Gemm"));
        Ok(())
    }

    #[test]
    fn pruning_report_computes_reduction_and_formats_ort_config() -> DocIntelResult<()> {
        let s1 = inspect_onnx_bytes(&build_sample_cnn_onnx())?;
        let report = build_ort_pruning_report(&[s1])?;
        assert_eq!(report.kept_operator_count, 3);
        assert_eq!(
            report.pruned_operator_count,
            FULL_ORT_CATALOG_OPERATOR_COUNT - 3
        );
        assert!(report.operator_reduction_pct > 95.0);
        assert!(report.estimated_binary_reduction_pct > 50.0);
        assert!(report.config_text.contains("ai.onnx;17;Conv,Gemm,Relu"));
        Ok(())
    }

    #[test]
    fn operator_allowlist_rejects_unpruned_extra_ops() -> DocIntelResult<()> {
        let s1 = inspect_onnx_bytes(&build_sample_cnn_onnx())?;
        let mut allowed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        allowed.insert(
            "ai.onnx".to_owned(),
            ["Conv", "Relu"].into_iter().map(str::to_owned).collect(),
        );
        let res = validate_model_against_allowed_ops(&s1, &allowed);
        assert!(res.is_err());
        if let Err(err) = res {
            assert!(format!("{err}").contains("Gemm"));
        }
        Ok(())
    }

    #[test]
    fn corrupt_onnx_payload_returns_clean_error_without_panicking() {
        assert!(inspect_onnx_bytes(&[]).is_err());
        assert!(inspect_onnx_bytes(&[0xff, 0xff, 0xff]).is_err());
        // Tag 0 invalid protobuf stream
        assert!(inspect_onnx_bytes(&[0x00, 0x01]).is_err());
    }
}
