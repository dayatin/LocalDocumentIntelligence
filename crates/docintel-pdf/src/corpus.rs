//! Deterministic synthetic PDF fixtures for clean, multi-page, and malicious test cases.

use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str, TextStr};

/// Generates a valid multi-page digital PDF containing embedded metadata, distinct page
/// geometries/content, and visible vector graphics + Type1 Helvetica text for rendering tests.
pub fn build_clean_multipage_pdf(page_count: u32, title: &str, author: &str) -> Vec<u8> {
    build_multipage_pdf_internal(page_count, title, author, false)
}

/// Generates a multi-page PDF with embedded hierarchical outlines / bookmarks pointing to
/// pages `0`, `1` (plus nested sub-section on page `2` when `page_count >= 3`).
pub fn build_outlined_multipage_pdf(page_count: u32, title: &str, author: &str) -> Vec<u8> {
    build_multipage_pdf_internal(page_count.max(3), title, author, true)
}

fn build_multipage_pdf_internal(
    page_count: u32,
    title: &str,
    author: &str,
    include_outlines: bool,
) -> Vec<u8> {
    let count = page_count.max(1);
    let mut pdf = Pdf::new();

    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let font_id = Ref::new(3);
    let info_id = Ref::new(4);

    let mut page_ids = Vec::with_capacity(count as usize);
    let mut next_id = 5_i32;

    if include_outlines {
        let outlines_id = Ref::new(next_id);
        let item1_id = Ref::new(next_id + 1);
        let item2_id = Ref::new(next_id + 2);
        let item2_child_id = Ref::new(next_id + 3);
        next_id += 4;

        pdf.catalog(catalog_id)
            .pages(page_tree_id)
            .outlines(outlines_id);

        for idx in 0..count {
            let page_id = Ref::new(next_id);
            let content_id = Ref::new(next_id + 1);
            next_id += 2;
            page_ids.push(page_id);
            write_sample_page(
                &mut pdf,
                page_tree_id,
                font_id,
                page_id,
                content_id,
                idx,
                count,
            );
        }

        pdf.outline(outlines_id)
            .first(item1_id)
            .last(item2_id)
            .count(3);
        pdf.outline_item(item1_id)
            .title(TextStr("Chapter 1: Overview"))
            .parent(outlines_id)
            .next(item2_id)
            .dest()
            .page(page_ids[0])
            .xyz(0.0, 842.0, None);
        pdf.outline_item(item2_id)
            .title(TextStr("Chapter 2: Analysis"))
            .parent(outlines_id)
            .prev(item1_id)
            .first(item2_child_id)
            .last(item2_child_id)
            .count(1)
            .dest()
            .page(page_ids[1])
            .xyz(0.0, 842.0, None);
        pdf.outline_item(item2_child_id)
            .title(TextStr("2.1 Detailed Results"))
            .parent(item2_id)
            .dest()
            .page(page_ids[2])
            .xyz(0.0, 842.0, None);
    } else {
        pdf.catalog(catalog_id).pages(page_tree_id);
        for idx in 0..count {
            let page_id = Ref::new(next_id);
            let content_id = Ref::new(next_id + 1);
            next_id += 2;
            page_ids.push(page_id);
            write_sample_page(
                &mut pdf,
                page_tree_id,
                font_id,
                page_id,
                content_id,
                idx,
                count,
            );
        }
    }

    pdf.type1_font(font_id).base_font(Name(b"Helvetica"));
    pdf.document_info(info_id)
        .title(TextStr(title))
        .author(TextStr(author))
        .producer(TextStr("DocIntel Synthetic Corpus Generator"));

    pdf.pages(page_tree_id)
        .kids(page_ids)
        .count(i32::try_from(count).unwrap_or(i32::MAX));

    pdf.finish()
}

fn write_sample_page(
    pdf: &mut Pdf,
    page_tree_id: Ref,
    font_id: Ref,
    page_id: Ref,
    content_id: Ref,
    idx: u32,
    count: u32,
) {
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

/// Generates a synthetic 2-page PDF with known ground-truth positioned text lines and an
/// embedded `16x8` raw RGB raster image placed at `(72, 500, 160x80 pt)` on page 0.
pub fn build_text_and_image_pdf() -> Vec<u8> {
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let font_id = Ref::new(3);
    let image_id = Ref::new(4);
    let page0_id = Ref::new(5);
    let content0_id = Ref::new(6);
    let page1_id = Ref::new(7);
    let content1_id = Ref::new(8);

    pdf.catalog(catalog_id).pages(page_tree_id);
    pdf.pages(page_tree_id).kids([page0_id, page1_id]).count(2);
    pdf.type1_font(font_id).base_font(Name(b"Helvetica"));

    // Build deterministic 16x8 RGB24 bitmap: crimson left half, emerald right half.
    let mut rgb_pixels = Vec::with_capacity(16 * 8 * 3);
    for _y in 0..8 {
        for x in 0..16 {
            if x < 8 {
                rgb_pixels.extend_from_slice(&[220, 40, 40]);
            } else {
                rgb_pixels.extend_from_slice(&[40, 180, 70]);
            }
        }
    }
    pdf.image_xobject(image_id, &rgb_pixels)
        .width(16)
        .height(8)
        .color_space_name(Name(b"DeviceRGB"))
        .bits_per_component(8);

    // Page 0: two distinct text lines + embedded ImageXObject Im1 at [72, 500, 232, 580]
    let mut page0 = pdf.page(page0_id);
    page0.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
    page0.parent(page_tree_id);
    page0.contents(content0_id);
    {
        let mut res = page0.resources();
        res.fonts().pair(Name(b"F1"), font_id);
        res.x_objects().pair(Name(b"Im1"), image_id);
    }
    page0.finish();

    let mut content0 = Content::new();
    content0.begin_text();
    content0.set_font(Name(b"F1"), 18.0);
    content0.next_line(72.0, 740.0);
    content0.show(Str(b"DocIntel Invoice #2026-001"));
    content0.end_text();

    content0.begin_text();
    content0.set_font(Name(b"F1"), 12.0);
    content0.next_line(72.0, 690.0);
    content0.show(Str(b"Total: $1,250.00"));
    content0.end_text();

    content0.save_state();
    content0.transform([160.0, 0.0, 0.0, 80.0, 72.0, 500.0]);
    content0.x_object(Name(b"Im1"));
    content0.restore_state();
    let stream0 = content0.finish();
    pdf.stream(content0_id, &stream0);

    // Page 1: text-only page
    let mut page1 = pdf.page(page1_id);
    page1.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
    page1.parent(page_tree_id);
    page1.contents(content1_id);
    page1.resources().fonts().pair(Name(b"F1"), font_id);
    page1.finish();

    let mut content1 = Content::new();
    content1.begin_text();
    content1.set_font(Name(b"F1"), 14.0);
    content1.next_line(72.0, 720.0);
    content1.show(Str(b"Appendix Page Two"));
    content1.end_text();
    let stream1 = content1.finish();
    pdf.stream(content1_id, &stream1);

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
