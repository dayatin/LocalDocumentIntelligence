//! Integration test generating and verifying clean and malicious PDF corpus fixtures.

use std::fs;
use std::path::PathBuf;

use docintel_pdf::corpus::{build_clean_multipage_pdf, build_deeply_nested_pdf};
use docintel_pdf::{PdfEngine, PdfiumEngine, RenderRequest};
use docintel_types::{CancelToken, DocIntelError, PageIndex, ResourceLimits};

fn corpus_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/corpus")
}

#[test]
fn synthetic_corpus_clean_and_malicious_pdfs_validate_against_pdfium_engine() {
    let root = corpus_root();
    let clean_dir = root.join("clean");
    let malicious_dir = root.join("malicious");
    assert!(fs::create_dir_all(&clean_dir).is_ok());
    assert!(fs::create_dir_all(&malicious_dir).is_ok());

    let clean_pdf = clean_dir.join("sample_3page.pdf");
    assert!(fs::write(
        &clean_pdf,
        build_clean_multipage_pdf(3, "Corpus Clean 3-Page", "DocIntel QA"),
    )
    .is_ok());

    let empty_pdf = malicious_dir.join("empty.pdf");
    let bad_header_pdf = malicious_dir.join("bad_header.pdf");
    let truncated_pdf = malicious_dir.join("truncated.pdf");
    let nested_bomb_pdf = malicious_dir.join("nested_bomb.pdf");

    assert!(fs::write(&empty_pdf, b"").is_ok());
    assert!(fs::write(&bad_header_pdf, b"NOT_A_PDF_HEADER").is_ok());
    assert!(fs::write(&truncated_pdf, b"%PDF-1.7\n1 0 obj << /Broken").is_ok());
    assert!(fs::write(&nested_bomb_pdf, build_deeply_nested_pdf(140)).is_ok());

    let engine = PdfiumEngine::discover();
    assert!(engine.is_ok(), "PDFium should load in tests: {engine:?}");
    let Ok(engine) = engine else {
        return;
    };

    let limits = ResourceLimits::mobile_default();
    let handle = engine.open(&clean_pdf, &limits);
    assert!(handle.is_ok());
    if let Ok(h) = handle {
        assert_eq!(engine.page_count(&h), Ok(3));
        let cancel = CancelToken::new();
        let img = engine.render_page(&h, &RenderRequest::at_dpi(PageIndex(2), 150), &cancel);
        assert!(img.is_ok());
        if let Ok(buf) = img {
            assert!(buf.width > 1200);
            assert!(buf.height > 1700);
            assert_eq!(
                buf.pixels_rgba.len(),
                (buf.width as usize) * (buf.height as usize) * 4
            );
        }
    }

    for bad_path in [&empty_pdf, &bad_header_pdf, &truncated_pdf] {
        assert!(
            matches!(
                engine.open(bad_path, &limits),
                Err(DocIntelError::InvalidInput { .. })
            ),
            "expected InvalidInput for {}",
            bad_path.display()
        );
    }
    assert!(matches!(
        engine.open(&nested_bomb_pdf, &limits),
        Err(DocIntelError::ResourceLimitExceeded { .. })
    ));
}
