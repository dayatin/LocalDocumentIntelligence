//! Deterministic synthetic PDF fixtures for clean, multi-page, and malicious test cases.

use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str, TextStr};

/// Generates a valid multi-page digital PDF containing embedded metadata, distinct page
/// geometries/content, and visible vector graphics + Type1 Helvetica text for rendering tests.
pub fn build_clean_multipage_pdf(page_count: u32, title: &str, author: &str) -> Vec<u8> {
    let count = page_count.max(1);
    let mut pdf = Pdf::new();

    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let font_id = Ref::new(3);
    let info_id = Ref::new(4);

    let mut page_ids = Vec::with_capacity(count as usize);
    let mut next_id = 5_i32;

    pdf.catalog(catalog_id).pages(page_tree_id);
    pdf.type1_font(font_id).base_font(Name(b"Helvetica"));
    pdf.document_info(info_id)
        .title(TextStr(title))
        .author(TextStr(author))
        .producer(TextStr("DocIntel Synthetic Corpus Generator"));

    for idx in 0..count {
        let page_id = Ref::new(next_id);
        let content_id = Ref::new(next_id + 1);
        next_id += 2;
        page_ids.push(page_id);

        let mut page = pdf.page(page_id);
        page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
        page.parent(page_tree_id);
        page.contents(content_id);
        page.resources().fonts().pair(Name(b"F1"), font_id);
        page.finish();

        // Draw a distinct colored accent rectangle and label text per page so rendered bitmaps differ.
        let mut content = Content::new();
        let shade = ((idx % 5) as f32) * 0.15;
        content.set_fill_rgb(0.1 + shade, 0.3, 0.6);
        content.rect(48.0, 700.0 - (idx as f32 * 18.0), 499.0, 64.0);
        content.fill_nonzero();

        content.begin_text();
        content.set_font(Name(b"F1"), 20.0);
        content.set_fill_rgb(0.05, 0.05, 0.05);
        content.next_line(60.0, 620.0);
        let label = format!("DocIntel Test Page {} of {}", idx + 1, count);
        content.show(Str(label.as_bytes()));
        content.end_text();

        let stream_bytes = content.finish();
        pdf.stream(content_id, &stream_bytes);
    }

    pdf.pages(page_tree_id)
        .kids(page_ids)
        .count(i32::try_from(count).unwrap_or(i32::MAX));

    pdf.finish()
}

/// Generates a synthetic valid-header PDF containing a deeply nested object reference chain
/// (`depth` indirect levels) to test `ResourceLimits::max_pdf_object_nesting_depth` anti-DoS defenses
/// without relying on parser-specific stack limits.
pub fn build_deeply_nested_pdf(depth: usize) -> Vec<u8> {
    let chain_len = depth.max(2);
    let mut pdf = Pdf::new();

    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let page_id = Ref::new(3);

    pdf.catalog(catalog_id).pages(page_tree_id);
    pdf.pages(page_tree_id).kids([page_id]).count(1);
    let mut page = pdf.page(page_id);
    page.media_box(Rect::new(0.0, 0.0, 200.0, 200.0));
    page.parent(page_tree_id);
    page.finish();

    for idx in 0..chain_len {
        let obj_id = Ref::new(4 + i32::try_from(idx).unwrap_or(i32::MAX - 10));
        if idx + 1 < chain_len {
            let next_id = Ref::new(5 + i32::try_from(idx).unwrap_or(i32::MAX - 10));
            pdf.indirect(obj_id).dict().pair(Name(b"Next"), next_id);
        } else {
            pdf.indirect(obj_id).dict().pair(Name(b"Leaf"), 0_i32);
        }
    }

    pdf.finish()
}
