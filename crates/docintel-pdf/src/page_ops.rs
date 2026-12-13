//! Pure-Rust (`lopdf`) PDF page extraction, merging, splitting, reordering, deletion,
//! and rotation (`REQ-PDF-004`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use docintel_types::{DocIntelError, DocIntelResult, PageIndex, ResourceLimits};
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::limits_guard::{
    persist_validated_pdf_atomic, read_pdf_file_bounded, validate_pdf_bytes,
};

/// Canonical 90-degree page rotation steps in clockwise degrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfRotation {
    /// 0 degrees (upright).
    Deg0,
    /// 90 degrees clockwise.
    Deg90,
    /// 180 degrees clockwise (upside down).
    Deg180,
    /// 270 degrees clockwise (90 degrees counter-clockwise).
    Deg270,
}

impl PdfRotation {
    /// Parses a signed integer angle (must be a multiple of 90 degrees).
    pub fn from_degrees(degrees: i32) -> DocIntelResult<Self> {
        if degrees % 90 != 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_ROTATION_ANGLE",
                "page rotation must be an exact multiple of 90 degrees",
            ));
        }
        Ok(match degrees.rem_euclid(360) {
            0 => Self::Deg0,
            90 => Self::Deg90,
            180 => Self::Deg180,
            _ => Self::Deg270,
        })
    }

    /// Returns clockwise rotation in canonical degrees (`0`, `90`, `180`, or `270`).
    pub const fn as_degrees(self) -> i64 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }
}

/// Inclusive zero-based page range used for PDF splitting (`start_inclusive..=end_inclusive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfPageRange {
    /// First zero-based page included in the range.
    pub start_inclusive: u32,
    /// Last zero-based page included in the range.
    pub end_inclusive: u32,
}

/// Per-page rotation command applied by [`rotate_pdf_pages`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRotationSpec {
    /// Zero-based page index to update.
    pub page_index: PageIndex,
    /// Angle to apply (`0`, `90`, `180`, `270`).
    pub rotation: PdfRotation,
    /// If `true`, adds `rotation` clockwise on top of existing `/Rotate`; if `false`, sets directly.
    pub relative: bool,
}

/// Extracts an ordered subset of zero-based `pages` from `bytes` into a standalone PDF.
pub fn extract_pages_from_bytes(
    bytes: &[u8],
    pages: &[PageIndex],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    if pages.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_PAGE_SELECTION",
            "page extraction requires at least one page index",
        ));
    }
    let indices: Vec<u32> = pages.iter().map(|p| p.0).collect();
    assemble_pages_from_selections(&[(bytes, &indices)], limits)
}

/// Merges multiple validated PDF byte slices sequentially into a single PDF document.
pub fn merge_pdf_bytes(inputs: &[&[u8]], limits: &ResourceLimits) -> DocIntelResult<Vec<u8>> {
    if inputs.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_MERGE_INPUTS",
            "merging requires at least one PDF document",
        ));
    }

    let mut owned_indices: Vec<Vec<u32>> = Vec::with_capacity(inputs.len());
    for bytes in inputs {
        let count = validate_pdf_bytes(bytes, limits)?;
        owned_indices.push((0..count).collect());
    }

    let selections: Vec<(&[u8], &[u32])> = inputs
        .iter()
        .copied()
        .zip(owned_indices.iter().map(Vec::as_slice))
        .collect();
    assemble_pages_from_selections(&selections, limits)
}

/// Splits a PDF into multiple standalone PDFs according to caller-specified inclusive zero-based ranges.
pub fn split_pdf_by_ranges(
    bytes: &[u8],
    ranges: &[PdfPageRange],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<Vec<u8>>> {
    if ranges.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_SPLIT_RANGES",
            "splitting requires at least one page range",
        ));
    }
    let total_pages = validate_pdf_bytes(bytes, limits)?;
    let mut outputs = Vec::with_capacity(ranges.len());

    for range in ranges {
        if range.start_inclusive > range.end_inclusive || range.end_inclusive >= total_pages {
            return Err(DocIntelError::invalid_input(
                "INVALID_PAGE_RANGE",
                "split page range is inverted or exceeds document page count",
            ));
        }
        let indices: Vec<u32> = (range.start_inclusive..=range.end_inclusive).collect();
        outputs.push(assemble_pages_from_selections(
            &[(bytes, &indices)],
            limits,
        )?);
    }

    Ok(outputs)
}

/// Splits a PDF into fixed-size consecutive chunks of at most `pages_per_chunk` pages.
pub fn split_pdf_into_chunks(
    bytes: &[u8],
    pages_per_chunk: u32,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<Vec<u8>>> {
    if pages_per_chunk == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_CHUNK_SIZE",
            "pages_per_chunk must be non-zero",
        ));
    }
    let total_pages = validate_pdf_bytes(bytes, limits)?;
    let mut ranges = Vec::new();
    let mut start = 0_u32;
    while start < total_pages {
        let end = start
            .saturating_add(pages_per_chunk)
            .saturating_sub(1)
            .min(total_pages - 1);
        ranges.push(PdfPageRange {
            start_inclusive: start,
            end_inclusive: end,
        });
        start = end.saturating_add(1);
    }
    split_pdf_by_ranges(bytes, &ranges, limits)
}

/// Reorders all pages according to an exact permutation `new_order` (zero-based indices).
pub fn reorder_pdf_pages(
    bytes: &[u8],
    new_order: &[PageIndex],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let total_pages = validate_pdf_bytes(bytes, limits)?;
    let expected_len = usize::try_from(total_pages).unwrap_or(usize::MAX);
    if new_order.len() != expected_len {
        return Err(DocIntelError::invalid_input(
            "INVALID_REORDER_LENGTH",
            "new_order length must match exact document page count",
        ));
    }

    let mut seen = vec![false; expected_len];
    let mut indices = Vec::with_capacity(expected_len);
    for idx in new_order {
        let Ok(pos) = usize::try_from(idx.0) else {
            return Err(DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                "page index out of range",
            ));
        };
        if pos >= expected_len || seen[pos] {
            return Err(DocIntelError::invalid_input(
                "INVALID_REORDER_PERMUTATION",
                "new_order must contain each zero-based page index exactly once",
            ));
        }
        seen[pos] = true;
        indices.push(idx.0);
    }

    assemble_pages_from_selections(&[(bytes, &indices)], limits)
}

/// Deletes the specified zero-based `to_delete` pages while keeping remaining pages in order.
pub fn delete_pdf_pages(
    bytes: &[u8],
    to_delete: &[PageIndex],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    if to_delete.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_DELETE_SELECTION",
            "delete_pdf_pages requires at least one page index",
        ));
    }
    let total_pages = validate_pdf_bytes(bytes, limits)?;
    let total_usize = usize::try_from(total_pages).unwrap_or(usize::MAX);
    let mut delete_mask = vec![false; total_usize];

    for idx in to_delete {
        let Ok(pos) = usize::try_from(idx.0) else {
            return Err(DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                "page index out of range",
            ));
        };
        if pos >= total_usize {
            return Err(DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                "requested delete page index does not exist",
            ));
        }
        delete_mask[pos] = true;
    }

    let kept: Vec<u32> = (0..total_pages)
        .filter(|&i| !delete_mask[i as usize])
        .collect();
    if kept.is_empty() {
        return Err(DocIntelError::invalid_input(
            "CANNOT_DELETE_ALL_PAGES",
            "cannot delete every page in a PDF document",
        ));
    }

    assemble_pages_from_selections(&[(bytes, &kept)], limits)
}

/// Rotates target pages inside a PDF document (`0`, `90`, `180`, `270` degrees).
pub fn rotate_pdf_pages(
    bytes: &[u8],
    specs: &[PageRotationSpec],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    if specs.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_ROTATION_SPECS",
            "rotate_pdf_pages requires at least one rotation specification",
        ));
    }
    let total_pages = validate_pdf_bytes(bytes, limits)?;
    let mut doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF structure for rotation",
        )
    })?;
    let page_map = doc.get_pages();

    for spec in specs {
        if spec.page_index.0 >= total_pages {
            return Err(DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                "requested rotation page index does not exist",
            ));
        }
        let pdf_page_num = spec.page_index.0.saturating_add(1);
        let page_id = *page_map.get(&pdf_page_num).ok_or_else(|| {
            DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                "page missing in PDF /Pages tree",
            )
        })?;

        let current = if spec.relative {
            read_inherited_integer(&doc, page_id, b"Rotate").unwrap_or(0)
        } else {
            0
        };
        let next = (current + spec.rotation.as_degrees()).rem_euclid(360);
        if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
            page_dict.set(b"Rotate", Object::Integer(next));
        }
    }

    save_and_validate_document(&mut doc, bytes.len(), limits)
}

/// Reads `src_path`, extracts `pages`, and writes atomically to `dst_path`.
pub fn extract_pages_to_file(
    src_path: &Path,
    dst_path: &Path,
    pages: &[PageIndex],
    limits: &ResourceLimits,
) -> DocIntelResult<u32> {
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let out = extract_pages_from_bytes(&bytes, pages, limits)?;
    persist_validated_pdf_atomic(&out, dst_path, limits)
}

/// Merges `src_paths` in order and writes the merged PDF atomically to `dst_path`.
pub fn merge_pdf_files(
    src_paths: &[&Path],
    dst_path: &Path,
    limits: &ResourceLimits,
) -> DocIntelResult<u32> {
    if src_paths.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_MERGE_INPUTS",
            "merging requires at least one file path",
        ));
    }
    let mut buffers = Vec::with_capacity(src_paths.len());
    for path in src_paths {
        buffers.push(read_pdf_file_bounded(path, limits)?);
    }
    let slices: Vec<&[u8]> = buffers.iter().map(Vec::as_slice).collect();
    let merged = merge_pdf_bytes(&slices, limits)?;
    persist_validated_pdf_atomic(&merged, dst_path, limits)
}

/// Splits `src_path` into consecutive `pages_per_chunk` files inside `dst_dir` atomically.
pub fn split_pdf_file_into_chunks(
    src_path: &Path,
    dst_dir: &Path,
    stem: &str,
    pages_per_chunk: u32,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<PathBuf>> {
    ResourceLimits::validate_safe_relative_path(stem)?;
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let parts = split_pdf_into_chunks(&bytes, pages_per_chunk, limits)?;

    let mut paths = Vec::with_capacity(parts.len());
    for (idx, part_bytes) in parts.into_iter().enumerate() {
        let part_path = dst_dir.join(format!("{stem}_part_{:03}.pdf", idx + 1));
        persist_validated_pdf_atomic(&part_bytes, &part_path, limits)?;
        paths.push(part_path);
    }
    Ok(paths)
}

/// Applies `new_order` to `src_path` and writes atomically to `dst_path`.
pub fn reorder_pdf_file(
    src_path: &Path,
    dst_path: &Path,
    new_order: &[PageIndex],
    limits: &ResourceLimits,
) -> DocIntelResult<u32> {
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let out = reorder_pdf_pages(&bytes, new_order, limits)?;
    persist_validated_pdf_atomic(&out, dst_path, limits)
}

/// Deletes `to_delete` pages from `src_path` and writes atomically to `dst_path`.
pub fn delete_pdf_pages_file(
    src_path: &Path,
    dst_path: &Path,
    to_delete: &[PageIndex],
    limits: &ResourceLimits,
) -> DocIntelResult<u32> {
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let out = delete_pdf_pages(&bytes, to_delete, limits)?;
    persist_validated_pdf_atomic(&out, dst_path, limits)
}

/// Rotates target pages in `src_path` and writes atomically to `dst_path`.
pub fn rotate_pdf_pages_file(
    src_path: &Path,
    dst_path: &Path,
    specs: &[PageRotationSpec],
    limits: &ResourceLimits,
) -> DocIntelResult<u32> {
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let out = rotate_pdf_pages(&bytes, specs, limits)?;
    persist_validated_pdf_atomic(&out, dst_path, limits)
}

/// Core page-assembly engine used uniformly across extract, merge, split, reorder, and delete.
///
/// Materializes inherited `/Pages` properties (`/MediaBox`, `/CropBox`, `/Resources`, `/Rotate`)
/// and performs an iterative object-subgraph copy without recursion or dangling `/Parent` pointers.
fn assemble_pages_from_selections(
    selections: &[(&[u8], &[u32])],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let total_out_pages: u64 = selections
        .iter()
        .map(|(_, indices)| u64::try_from(indices.len()).unwrap_or(u64::MAX))
        .sum();
    if total_out_pages == 0 {
        return Err(DocIntelError::invalid_input(
            "EMPTY_PAGE_SELECTION",
            "output PDF must contain at least one page",
        ));
    }
    if total_out_pages > u64::from(limits.max_pdf_pages_per_batch) {
        return Err(DocIntelError::limit_exceeded(
            "max_pdf_pages_per_batch",
            total_out_pages,
            u64::from(limits.max_pdf_pages_per_batch),
        ));
    }

    let mut dst_doc = Document::with_version("1.5");
    let catalog_id = dst_doc.new_object_id();
    let pages_root_id = dst_doc.new_object_id();

    let mut dst_page_kids: Vec<Object> =
        Vec::with_capacity(usize::try_from(total_out_pages).unwrap_or(0));
    let mut approx_input_bytes = 0_usize;
    let mut copied_primary_info = false;

    for (src_bytes, indices) in selections {
        approx_input_bytes = approx_input_bytes.saturating_add(src_bytes.len());
        let src_page_count = validate_pdf_bytes(src_bytes, limits)?;
        let src_doc = Document::load_mem(src_bytes).map_err(|_| {
            DocIntelError::invalid_input(
                "MALFORMED_PDF_STRUCTURE",
                "failed to parse source PDF structure",
            )
        })?;
        let src_pages: BTreeMap<u32, ObjectId> = src_doc.get_pages();

        // Keep an isolated ID remap table per source document so shared Fonts/XObjects copy once.
        let mut src_to_dst: HashMap<ObjectId, ObjectId> = HashMap::new();
        let mut copy_queue: Vec<(ObjectId, ObjectId)> = Vec::new();

        if !copied_primary_info {
            copied_primary_info = true;
            if let Ok(Object::Reference(info_id)) = src_doc.trailer.get(b"Info").cloned() {
                let dst_info_id =
                    alloc_mapped_id(&mut src_to_dst, &mut dst_doc, &mut copy_queue, info_id);
                flush_copy_queue(&src_doc, &mut dst_doc, &mut src_to_dst, &mut copy_queue);
                dst_doc.trailer.set(b"Info", Object::Reference(dst_info_id));
            } else if let Ok(Object::Dictionary(info_dict)) = src_doc.trailer.get(b"Info").cloned()
            {
                let mut cloned_obj = Object::Dictionary(info_dict);
                remap_inline_references(
                    &mut cloned_obj,
                    &mut src_to_dst,
                    &mut dst_doc,
                    &mut copy_queue,
                );
                flush_copy_queue(&src_doc, &mut dst_doc, &mut src_to_dst, &mut copy_queue);
                let dst_info_id = dst_doc.add_object(cloned_obj);
                dst_doc.trailer.set(b"Info", Object::Reference(dst_info_id));
            }
        }

        for &zero_idx in *indices {
            if zero_idx >= src_page_count {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    "selected page index exceeds source page count",
                ));
            }
            let src_page_id = *src_pages
                .get(&(zero_idx.saturating_add(1)))
                .ok_or_else(|| {
                    DocIntelError::invalid_input(
                        "PAGE_INDEX_OUT_OF_RANGE",
                        "selected page missing from source PDF /Pages tree",
                    )
                })?;

            let mut page_dict = src_doc
                .get_dictionary(src_page_id)
                .map_err(|_| {
                    DocIntelError::invalid_input(
                        "MALFORMED_PAGE_OBJECT",
                        "source page object is not a valid PDF dictionary",
                    )
                })?
                .clone();

            materialize_inherited_page_props(&src_doc, src_page_id, &mut page_dict);
            page_dict.set(b"Type", Object::Name(b"Page".to_vec()));
            page_dict.set(b"Parent", Object::Reference(pages_root_id));

            // Always allocate a unique destination page ID so duplicating a page yields distinct /Kids.
            let dst_page_id = dst_doc.new_object_id();
            let mut page_obj = Object::Dictionary(page_dict);
            remap_object_references_skipping_parent(
                &mut page_obj,
                &mut src_to_dst,
                &mut dst_doc,
                &mut copy_queue,
            );
            flush_copy_queue(&src_doc, &mut dst_doc, &mut src_to_dst, &mut copy_queue);

            dst_doc.objects.insert(dst_page_id, page_obj);
            dst_page_kids.push(Object::Reference(dst_page_id));
        }
    }

    let count_i64 = i64::try_from(dst_page_kids.len()).unwrap_or(i64::MAX);
    let mut pages_dict = Dictionary::new();
    pages_dict.set(b"Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set(b"Kids", Object::Array(dst_page_kids));
    pages_dict.set(b"Count", Object::Integer(count_i64));
    dst_doc
        .objects
        .insert(pages_root_id, Object::Dictionary(pages_dict));

    let mut catalog_dict = Dictionary::new();
    catalog_dict.set(b"Type", Object::Name(b"Catalog".to_vec()));
    catalog_dict.set(b"Pages", Object::Reference(pages_root_id));
    dst_doc
        .objects
        .insert(catalog_id, Object::Dictionary(catalog_dict));
    dst_doc.trailer.set(b"Root", Object::Reference(catalog_id));

    save_and_validate_document(&mut dst_doc, approx_input_bytes, limits)
}

fn save_and_validate_document(
    doc: &mut Document,
    hint_bytes: usize,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let mut out = Vec::with_capacity(hint_bytes.saturating_add(512));
    doc.save_to(&mut out)
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_SAVE_FAILED".to_string(),
            detail: format!("failed to serialize PDF output: {err}"),
        })?;
    validate_pdf_bytes(&out, limits)?;
    Ok(out)
}

fn read_inherited_integer(doc: &Document, start_page_id: ObjectId, key: &[u8]) -> Option<i64> {
    let mut current_id = Some(start_page_id);
    for _ in 0..64 {
        let id = current_id?;
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(val) = dict.get(key).and_then(Object::as_i64) {
            return Some(val);
        }
        current_id = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    None
}

fn materialize_inherited_page_props(
    src_doc: &Document,
    src_page_id: ObjectId,
    page_dict: &mut Dictionary,
) {
    const INHERITABLE_KEYS: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Resources", b"Rotate"];
    let mut missing: Vec<&[u8]> = INHERITABLE_KEYS
        .iter()
        .copied()
        .filter(|k| !page_dict.has(k))
        .collect();
    if missing.is_empty() {
        return;
    }

    let mut parent_id = src_doc
        .get_dictionary(src_page_id)
        .ok()
        .and_then(|d| d.get(b"Parent").ok())
        .and_then(|o| o.as_reference().ok());

    for _ in 0..64 {
        let Some(pid) = parent_id else {
            break;
        };
        let Ok(pdict) = src_doc.get_dictionary(pid) else {
            break;
        };
        let mut still_missing = Vec::new();
        for key in missing {
            if let Ok(val) = pdict.get(key) {
                page_dict.set(key, val.clone());
            } else {
                still_missing.push(key);
            }
        }
        missing = still_missing;
        if missing.is_empty() {
            break;
        }
        parent_id = pdict
            .get(b"Parent")
            .ok()
            .and_then(|o| o.as_reference().ok());
    }
}

fn alloc_mapped_id(
    src_to_dst: &mut HashMap<ObjectId, ObjectId>,
    dst_doc: &mut Document,
    copy_queue: &mut Vec<(ObjectId, ObjectId)>,
    src_id: ObjectId,
) -> ObjectId {
    if let Some(&dst_id) = src_to_dst.get(&src_id) {
        return dst_id;
    }
    let dst_id = dst_doc.new_object_id();
    src_to_dst.insert(src_id, dst_id);
    copy_queue.push((src_id, dst_id));
    dst_id
}

fn remap_object_references_skipping_parent(
    root_obj: &mut Object,
    src_to_dst: &mut HashMap<ObjectId, ObjectId>,
    dst_doc: &mut Document,
    copy_queue: &mut Vec<(ObjectId, ObjectId)>,
) {
    if let Object::Dictionary(dict) = root_obj {
        for (key, value) in dict.iter_mut() {
            if key.as_slice() == b"Parent" {
                continue;
            }
            remap_inline_references(value, src_to_dst, dst_doc, copy_queue);
        }
    }
}

fn remap_inline_references(
    root: &mut Object,
    src_to_dst: &mut HashMap<ObjectId, ObjectId>,
    dst_doc: &mut Document,
    copy_queue: &mut Vec<(ObjectId, ObjectId)>,
) {
    let mut stack: Vec<&mut Object> = Vec::with_capacity(32);
    stack.push(root);

    while let Some(obj) = stack.pop() {
        match obj {
            Object::Reference(src_id) => {
                *src_id = alloc_mapped_id(src_to_dst, dst_doc, copy_queue, *src_id);
            }
            Object::Array(items) => {
                for item in items.iter_mut() {
                    stack.push(item);
                }
            }
            Object::Dictionary(dict) => {
                for (key, value) in dict.iter_mut() {
                    if key.as_slice() == b"Parent" {
                        continue;
                    }
                    stack.push(value);
                }
            }
            Object::Stream(stream) => {
                for (key, value) in stream.dict.iter_mut() {
                    if key.as_slice() == b"Parent" {
                        continue;
                    }
                    stack.push(value);
                }
            }
            _ => {}
        }
    }
}

fn flush_copy_queue(
    src_doc: &Document,
    dst_doc: &mut Document,
    src_to_dst: &mut HashMap<ObjectId, ObjectId>,
    copy_queue: &mut Vec<(ObjectId, ObjectId)>,
) {
    while let Some((src_id, dst_id)) = copy_queue.pop() {
        let mut cloned = src_doc.get_object(src_id).cloned().unwrap_or(Object::Null);
        remap_inline_references(&mut cloned, src_to_dst, dst_doc, copy_queue);
        dst_doc.objects.insert(dst_id, cloned);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::build_clean_multipage_pdf;
    use crate::engine::{PdfEngine, PdfiumEngine, RenderRequest};
    use docintel_types::CancelToken;

    #[test]
    fn extract_reorder_and_delete_preserve_exact_page_count_order_and_pixels() -> DocIntelResult<()>
    {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        let seed = build_clean_multipage_pdf(4, "Page Ops Source", "DocIntel");
        let src_handle = engine.open_bytes(seed.clone(), &limits)?;
        assert_eq!(engine.page_count(&src_handle)?, 4);

        // Render source pages 0..4 to verify pixel-exact identity after structural ops.
        let mut src_pages_rgba = Vec::new();
        for p in 0..4 {
            src_pages_rgba.push(
                engine
                    .render_page(
                        &src_handle,
                        &RenderRequest::at_dpi(PageIndex(p), 72),
                        &cancel,
                    )?
                    .pixels_rgba,
            );
        }

        // 1. Extract pages [2, 0] -> page 0 matches source 2, page 1 matches source 0
        let extracted = extract_pages_from_bytes(&seed, &[PageIndex(2), PageIndex(0)], &limits)?;
        let ext_handle = engine.open_bytes(extracted, &limits)?;
        assert_eq!(engine.page_count(&ext_handle)?, 2);
        assert_eq!(
            engine
                .render_page(
                    &ext_handle,
                    &RenderRequest::at_dpi(PageIndex(0), 72),
                    &cancel
                )?
                .pixels_rgba,
            src_pages_rgba[2]
        );
        assert_eq!(
            engine
                .render_page(
                    &ext_handle,
                    &RenderRequest::at_dpi(PageIndex(1), 72),
                    &cancel
                )?
                .pixels_rgba,
            src_pages_rgba[0]
        );

        // 2. Reorder reverse [3, 2, 1, 0]
        let reordered = reorder_pdf_pages(
            &seed,
            &[PageIndex(3), PageIndex(2), PageIndex(1), PageIndex(0)],
            &limits,
        )?;
        let re_handle = engine.open_bytes(reordered, &limits)?;
        assert_eq!(engine.page_count(&re_handle)?, 4);
        assert_eq!(
            engine
                .render_page(
                    &re_handle,
                    &RenderRequest::at_dpi(PageIndex(0), 72),
                    &cancel
                )?
                .pixels_rgba,
            src_pages_rgba[3]
        );

        // 3. Delete pages [1, 3] -> leaves [0, 2]
        let deleted = delete_pdf_pages(&seed, &[PageIndex(1), PageIndex(3)], &limits)?;
        let del_handle = engine.open_bytes(deleted, &limits)?;
        assert_eq!(engine.page_count(&del_handle)?, 2);
        assert_eq!(
            engine
                .render_page(
                    &del_handle,
                    &RenderRequest::at_dpi(PageIndex(1), 72),
                    &cancel
                )?
                .pixels_rgba,
            src_pages_rgba[2]
        );

        Ok(())
    }

    #[test]
    fn merge_split_and_rotate_validate_cross_document_content_and_dimensions() -> DocIntelResult<()>
    {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        let doc_a = build_clean_multipage_pdf(2, "Doc Alpha", "Author A");
        let doc_b = build_clean_multipage_pdf(3, "Doc Beta", "Author B");
        let handle_b = engine.open_bytes(doc_b.clone(), &limits)?;
        let b_page2_rgba = engine
            .render_page(&handle_b, &RenderRequest::at_dpi(PageIndex(2), 72), &cancel)?
            .pixels_rgba;

        // 1. Merge Doc A (2p) + Doc B (3p) -> 5 pages, metadata preserved from Doc A, page 4 matches B[2]
        let merged = merge_pdf_bytes(&[&doc_a, &doc_b], &limits)?;
        let merged_handle = engine.open_bytes(merged.clone(), &limits)?;
        assert_eq!(engine.page_count(&merged_handle)?, 5);
        assert_eq!(
            engine.extract_metadata(&merged_handle)?.title.as_deref(),
            Some("Doc Alpha")
        );
        assert_eq!(
            engine
                .render_page(
                    &merged_handle,
                    &RenderRequest::at_dpi(PageIndex(4), 72),
                    &cancel
                )?
                .pixels_rgba,
            b_page2_rgba
        );

        // 2. Split merged 5-page PDF into 2-page chunks -> [2, 2, 1] pages
        let chunks = split_pdf_into_chunks(&merged, 2, &limits)?;
        assert_eq!(chunks.len(), 3);
        let c0 = engine.open_bytes(chunks[0].clone(), &limits)?;
        let c1 = engine.open_bytes(chunks[1].clone(), &limits)?;
        let c2 = engine.open_bytes(chunks[2].clone(), &limits)?;
        assert_eq!(engine.page_count(&c0)?, 2);
        assert_eq!(engine.page_count(&c1)?, 2);
        assert_eq!(engine.page_count(&c2)?, 1);

        // 3. Rotate page 0 by 90 deg -> A4 portrait (595x842) becomes landscape (842x595),
        // then relative +90 -> 180 deg back to portrait (595x842)
        let rot90 = rotate_pdf_pages(
            &doc_a,
            &[PageRotationSpec {
                page_index: PageIndex(0),
                rotation: PdfRotation::from_degrees(90)?,
                relative: false,
            }],
            &limits,
        )?;
        let rot90_h = engine.open_bytes(rot90.clone(), &limits)?;
        let bmp90 =
            engine.render_page(&rot90_h, &RenderRequest::at_dpi(PageIndex(0), 72), &cancel)?;
        assert_eq!(bmp90.width, 842);
        assert_eq!(bmp90.height, 595);

        let rot180 = rotate_pdf_pages(
            &rot90,
            &[PageRotationSpec {
                page_index: PageIndex(0),
                rotation: PdfRotation::from_degrees(-270)?,
                relative: true,
            }],
            &limits,
        )?;
        let rot180_h = engine.open_bytes(rot180, &limits)?;
        let p0_size = rot180_h.page_sizes_pt()[0];
        assert!((p0_size.width_pt - 595.0).abs() < 1.0);
        assert!((p0_size.height_pt - 842.0).abs() < 1.0);

        Ok(())
    }

    #[test]
    fn file_based_atomic_page_ops_and_error_guards_work() -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let tmp = tempfile::Builder::new()
            .prefix("docintel_page_ops_")
            .tempdir()
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TMP_{:?}", err.kind()),
            })?;

        let src_a = tmp.path().join("a.pdf");
        let src_b = tmp.path().join("b.pdf");
        let merged_path = tmp.path().join("merged.pdf");
        let extracted_path = tmp.path().join("extracted.pdf");
        let reordered_path = tmp.path().join("reordered.pdf");
        let deleted_path = tmp.path().join("deleted.pdf");
        let rotated_path = tmp.path().join("rotated.pdf");

        let bytes_a = build_clean_multipage_pdf(2, "File A", "DocIntel");
        let bytes_b = build_clean_multipage_pdf(2, "File B", "DocIntel");
        std::fs::write(&src_a, &bytes_a).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;
        std::fs::write(&src_b, &bytes_b).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;

        assert_eq!(
            merge_pdf_files(&[src_a.as_path(), src_b.as_path()], &merged_path, &limits)?,
            4
        );
        let split_paths =
            split_pdf_file_into_chunks(&merged_path, tmp.path(), "chunk", 2, &limits)?;
        assert_eq!(split_paths.len(), 2);
        assert_eq!(
            extract_pages_to_file(
                &merged_path,
                &extracted_path,
                &[PageIndex(1), PageIndex(3)],
                &limits
            )?,
            2
        );
        assert_eq!(
            reorder_pdf_file(
                &extracted_path,
                &reordered_path,
                &[PageIndex(1), PageIndex(0)],
                &limits
            )?,
            2
        );
        assert_eq!(
            delete_pdf_pages_file(&reordered_path, &deleted_path, &[PageIndex(0)], &limits)?,
            1
        );
        assert_eq!(
            rotate_pdf_pages_file(
                &deleted_path,
                &rotated_path,
                &[PageRotationSpec {
                    page_index: PageIndex(0),
                    rotation: PdfRotation::Deg180,
                    relative: false,
                }],
                &limits,
            )?,
            1
        );
        assert_eq!(
            engine.open(&rotated_path, &limits)?.page_sizes_pt().len(),
            1
        );

        // Negative validation guards
        assert!(matches!(
            PdfRotation::from_degrees(45),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "INVALID_ROTATION_ANGLE"
        ));
        assert!(matches!(
            extract_pages_from_bytes(&bytes_a, &[], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "EMPTY_PAGE_SELECTION"
        ));
        assert!(matches!(
            extract_pages_from_bytes(&bytes_a, &[PageIndex(99)], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "PAGE_INDEX_OUT_OF_RANGE"
        ));
        assert!(matches!(
            merge_pdf_bytes(&[], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "EMPTY_MERGE_INPUTS"
        ));
        assert!(matches!(
            split_pdf_into_chunks(&bytes_a, 0, &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "INVALID_CHUNK_SIZE"
        ));
        assert!(matches!(
            split_pdf_by_ranges(&bytes_a, &[PdfPageRange { start_inclusive: 1, end_inclusive: 0 }], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "INVALID_PAGE_RANGE"
        ));
        assert!(matches!(
            reorder_pdf_pages(&bytes_a, &[PageIndex(0), PageIndex(0)], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "INVALID_REORDER_PERMUTATION"
        ));
        assert!(matches!(
            reorder_pdf_pages(&bytes_a, &[PageIndex(0)], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "INVALID_REORDER_LENGTH"
        ));
        assert!(matches!(
            delete_pdf_pages(&bytes_a, &[PageIndex(0), PageIndex(1)], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "CANNOT_DELETE_ALL_PAGES"
        ));
        assert!(matches!(
            rotate_pdf_pages(&bytes_a, &[], &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "EMPTY_ROTATION_SPECS"
        ));

        Ok(())
    }
}
