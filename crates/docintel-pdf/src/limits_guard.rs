//! Pre-flight malicious PDF and `ResourceLimits` validation using pure-Rust `lopdf`
//! before passing untrusted input to C++ PDFium (`ADR-003`).

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::Path;

use docintel_types::{DocIntelError, DocIntelResult, ResourceLimits};
use lopdf::{Document, Object, ObjectId};
use tempfile::NamedTempFile;

/// Reads a PDF file from `path` after checking file size against `limits.max_pdf_file_bytes`.
pub fn read_pdf_file_bounded(path: &Path, limits: &ResourceLimits) -> DocIntelResult<Vec<u8>> {
    let meta = fs::metadata(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_STAT_{:?}", err.kind()),
    })?;
    if meta.len() > limits.max_pdf_file_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_pdf_file_bytes",
            meta.len(),
            limits.max_pdf_file_bytes,
        ));
    }
    fs::read(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_READ_{:?}", err.kind()),
    })
}

/// Writes arbitrary validated bytes atomically to `dst_path` (temp file + fsync + persist).
pub(crate) fn persist_bytes_atomic(bytes: &[u8], dst_path: &Path) -> DocIntelResult<()> {
    let parent = dst_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_MKDIR_{:?}", err.kind()),
    })?;

    let mut tmp = NamedTempFile::new_in(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_TEMP_CREATE_{:?}", err.kind()),
    })?;
    tmp.write_all(bytes)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_TEMP_WRITE_{:?}", err.kind()),
        })?;
    tmp.as_file()
        .sync_all()
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_TEMP_SYNC_{:?}", err.kind()),
        })?;
    tmp.persist(dst_path)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_PERSIST_{:?}", err.error.kind()),
        })?;
    Ok(())
}

/// Validates `bytes` under `limits` and writes them atomically to `dst_path` (temp file + fsync + persist).
pub fn persist_validated_pdf_atomic(
    bytes: &[u8],
    dst_path: &Path,
    limits: &ResourceLimits,
) -> DocIntelResult<u32> {
    let page_count = validate_pdf_bytes(bytes, limits)?;
    persist_bytes_atomic(bytes, dst_path)?;
    Ok(page_count)
}

/// Validates raw untrusted PDF bytes against `limits` without recursion or C++ FFI exposure.
pub fn validate_pdf_bytes(bytes: &[u8], limits: &ResourceLimits) -> DocIntelResult<u32> {
    if bytes.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_PDF",
            "PDF input is empty",
        ));
    }

    let file_len = u64::try_from(bytes.len()).map_err(|_| {
        DocIntelError::limit_exceeded("max_pdf_file_bytes", u64::MAX, limits.max_pdf_file_bytes)
    })?;
    if file_len > limits.max_pdf_file_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_pdf_file_bytes",
            file_len,
            limits.max_pdf_file_bytes,
        ));
    }

    let header_window = &bytes[..bytes.len().min(1024)];
    if !header_window.windows(5).any(|w| w == b"%PDF-") {
        return Err(DocIntelError::invalid_input(
            "MISSING_PDF_HEADER",
            "input does not contain a valid %PDF- header within first 1024 bytes",
        ));
    }

    let doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF object structure safely",
        )
    })?;

    let page_count = u32::try_from(doc.get_pages().len()).unwrap_or(u32::MAX);
    if page_count == 0 {
        return Err(DocIntelError::invalid_input(
            "PDF_ZERO_PAGES",
            "PDF document contains zero pages",
        ));
    }

    let max_depth = measure_max_object_nesting_depth(&doc, limits.max_pdf_object_nesting_depth)?;
    limits.validate_pdf_limits(file_len, page_count, max_depth)?;

    Ok(page_count)
}

#[derive(Clone, Copy)]
enum NodeState {
    Visiting,
    Done(u32),
}

enum WorkItem<'a> {
    Visit { obj: &'a Object, abs_depth: u32 },
    ExitRef(ObjectId),
}

/// Computes maximum combined container and indirect-reference nesting depth across all
/// PDF objects in O(V + E) time without recursion (cycle-safe and DAG-bomb-safe).
fn measure_max_object_nesting_depth(doc: &Document, max_allowed: u32) -> DocIntelResult<u32> {
    let mut max_seen = 0_u32;
    let mut state_map: HashMap<ObjectId, NodeState> = HashMap::with_capacity(doc.objects.len());
    let mut active_refs: Vec<(ObjectId, u32, u32)> = Vec::with_capacity(64);
    let mut work: Vec<WorkItem<'_>> = Vec::with_capacity(64);

    for (&root_id, root_obj) in &doc.objects {
        if matches!(state_map.get(&root_id), Some(NodeState::Done(_))) {
            continue;
        }
        active_refs.clear();
        work.clear();

        state_map.insert(root_id, NodeState::Visiting);
        active_refs.push((root_id, 1, 1));
        work.push(WorkItem::ExitRef(root_id));
        work.push(WorkItem::Visit {
            obj: root_obj,
            abs_depth: 1,
        });

        while let Some(item) = work.pop() {
            match item {
                WorkItem::ExitRef(id) => {
                    if let Some((popped_id, enter_abs, max_abs)) = active_refs.pop() {
                        debug_assert_eq!(popped_id, id);
                        let sub_h = max_abs.saturating_sub(enter_abs).saturating_add(1);
                        state_map.insert(id, NodeState::Done(sub_h));
                        if let Some(parent) = active_refs.last_mut() {
                            parent.2 = parent.2.max(max_abs);
                        }
                    }
                }
                WorkItem::Visit { obj, abs_depth } => {
                    max_seen = max_seen.max(abs_depth);
                    if let Some(top) = active_refs.last_mut() {
                        top.2 = top.2.max(abs_depth);
                    }
                    if abs_depth > max_allowed {
                        return Err(DocIntelError::limit_exceeded(
                            "max_pdf_object_nesting_depth",
                            u64::from(abs_depth),
                            u64::from(max_allowed),
                        ));
                    }

                    match obj {
                        Object::Array(items) => {
                            for child in items {
                                work.push(WorkItem::Visit {
                                    obj: child,
                                    abs_depth: abs_depth.saturating_add(1),
                                });
                            }
                        }
                        Object::Dictionary(dict) => {
                            let is_outline_item = dict.has(b"Title")
                                && (dict.has(b"Parent") || dict.has(b"Dest") || dict.has(b"A"));
                            for (key, value) in dict.iter() {
                                let is_outline_sibling = is_outline_item
                                    && matches!(
                                        key.as_slice(),
                                        b"Next" | b"Prev" | b"Parent" | b"Last"
                                    );
                                let next_depth = if is_outline_sibling {
                                    abs_depth
                                } else {
                                    abs_depth.saturating_add(1)
                                };
                                work.push(WorkItem::Visit {
                                    obj: value,
                                    abs_depth: next_depth,
                                });
                            }
                        }
                        Object::Stream(stream) => {
                            for (_, value) in stream.dict.iter() {
                                work.push(WorkItem::Visit {
                                    obj: value,
                                    abs_depth: abs_depth.saturating_add(1),
                                });
                            }
                        }
                        Object::Reference(target_id) => match state_map.get(target_id).copied() {
                            Some(NodeState::Visiting) => {
                                // Normal PDF cross-reference cycle (e.g. Page <-> Pages); ignore back-edge.
                            }
                            Some(NodeState::Done(sub_h)) => {
                                let reached = abs_depth.saturating_add(sub_h.saturating_sub(1));
                                max_seen = max_seen.max(reached);
                                if let Some(top) = active_refs.last_mut() {
                                    top.2 = top.2.max(reached);
                                }
                                if reached > max_allowed {
                                    return Err(DocIntelError::limit_exceeded(
                                        "max_pdf_object_nesting_depth",
                                        u64::from(reached),
                                        u64::from(max_allowed),
                                    ));
                                }
                            }
                            None => {
                                if let Some(target_obj) = doc.objects.get(target_id) {
                                    state_map.insert(*target_id, NodeState::Visiting);
                                    active_refs.push((*target_id, abs_depth, abs_depth));
                                    work.push(WorkItem::ExitRef(*target_id));
                                    work.push(WorkItem::Visit {
                                        obj: target_obj,
                                        abs_depth,
                                    });
                                }
                            }
                        },
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(max_seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::{build_clean_multipage_pdf, build_deeply_nested_pdf};

    #[test]
    fn rejects_empty_garbage_oversized_and_deeply_nested_pdfs() {
        let limits = ResourceLimits::mobile_default();

        assert!(matches!(
            validate_pdf_bytes(b"", &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "EMPTY_PDF"
        ));
        assert!(matches!(
            validate_pdf_bytes(b"not a pdf at all", &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "MISSING_PDF_HEADER"
        ));
        assert!(matches!(
            validate_pdf_bytes(b"%PDF-1.7\n%%truncated-garbage", &limits),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "MALFORMED_PDF_STRUCTURE"
        ));

        let clean = build_clean_multipage_pdf(3, "Unit Test PDF", "DocIntel");
        assert_eq!(validate_pdf_bytes(&clean, &limits), Ok(3));

        // Exceed page limit
        let mut tight_pages = limits;
        tight_pages.max_pdf_pages_per_batch = 2;
        assert!(matches!(
            validate_pdf_bytes(&clean, &tight_pages),
            Err(DocIntelError::ResourceLimitExceeded { limit_name, .. }) if limit_name == "max_pdf_pages_per_batch"
        ));

        // Exceed nesting depth limit (> 128)
        let nested_bomb = build_deeply_nested_pdf(140);
        assert!(matches!(
            validate_pdf_bytes(&nested_bomb, &limits),
            Err(DocIntelError::ResourceLimitExceeded { limit_name, .. }) if limit_name == "max_pdf_object_nesting_depth"
        ));

        // Valid multi-page PDF with 200 `/Outlines` siblings linked via `/Next`/`/Prev`
        // must pass `validate_pdf_bytes` cleanly without exceeding `max_pdf_object_nesting_depth`.
        let many_outlines = build_multipage_pdf_with_flat_outlines(200);
        assert_eq!(validate_pdf_bytes(&many_outlines, &limits), Ok(200));
    }

    fn build_multipage_pdf_with_flat_outlines(page_count: usize) -> Vec<u8> {
        use pdf_writer::{Finish, Pdf, Rect, Ref, TextStr};

        let mut pdf = Pdf::new();
        let catalog_id = Ref::new(1);
        let page_tree_id = Ref::new(2);
        let outlines_id = Ref::new(3);
        let mut next_id = 4i32;

        let mut page_ids = Vec::with_capacity(page_count);
        for _ in 0..page_count {
            let pid = Ref::new(next_id);
            next_id += 1;
            let mut page = pdf.page(pid);
            page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
            page.parent(page_tree_id);
            page.finish();
            page_ids.push(pid);
        }

        let item_ids: Vec<Ref> = (0..page_count)
            .map(|_| {
                let r = Ref::new(next_id);
                next_id += 1;
                r
            })
            .collect();

        pdf.catalog(catalog_id)
            .pages(page_tree_id)
            .outlines(outlines_id);
        pdf.pages(page_tree_id)
            .kids(page_ids.iter().copied())
            .count(i32::try_from(page_count).unwrap_or(0));
        pdf.outline(outlines_id)
            .first(item_ids[0])
            .last(item_ids[item_ids.len() - 1])
            .count(i32::try_from(page_count).unwrap_or(0));

        for i in 0..page_count {
            let mut item = pdf.outline_item(item_ids[i]);
            item.title(TextStr(&format!("Section {}", i + 1)));
            item.parent(outlines_id);
            if i > 0 {
                item.prev(item_ids[i - 1]);
            }
            if i + 1 < page_count {
                item.next(item_ids[i + 1]);
            }
            item.dest().page(page_ids[i]).xyz(0.0, 842.0, None);
        }

        pdf.finish()
    }
}
