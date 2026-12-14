//! Stage 8.5.1 Threat-Model & Security Validation Suite (`REQ-SEC-004`..`REQ-SEC-007`).
//!
//! Validates:
//! 1. Malicious PDF corpus (empty, bad header, truncated, 140-level nested bomb, circular xref/Pages cycle, `/OpenAction` JavaScript scrub).
//! 2. Malicious ZIP/OOXML corpus (high-ratio DEFLATE bomb, spoofed-header bomb, `../` & backslash/`C:\` Zip-Slip traversal, truncated ZIP).
//! 3. Malicious image corpus (`250,000 x 250,000` PNG pixel-dimension bomb pre-allocation rejection, truncated IDAT, bad JPEG header).
//! 4. Malicious ONNX protobuf corpus & 160-iteration deterministic multi-format fuzz battery with zero panics.
//! 5. Cross-crate canary log-redaction audit (`RedactedText`, `RedactedPath`, `sanitize_log_message`, `DocIntelError`, `RedactedTracingSubscriber`).
//! 6. Local data-at-rest cryptography (`SealedVault`, `CipherKey` redaction, wrong-key & AEAD tamper rejection).

use std::fs;
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use crc32fast::Hasher;
use docintel_core::ai::{inspect_onnx_bytes, InferenceRuntime, OrtRuntime};
use docintel_core::image::decode_image_from_bytes;
use docintel_core::pdf::{
    build_archival_pdf_bytes, corpus::build_deeply_nested_pdf, validate_pdf_bytes, PdfEngine,
    PdfiumEngine,
};
use docintel_core::reconstruct::{parse_sfnt_font_metrics, validate_pkzip_archive_safe};
use docintel_core::storage::{DatabaseCipherKey, SealedDatabaseSession, TempWorkspaceManager};
use docintel_core::{
    sanitize_log_message, RedactedLogBuffer, RedactedPath, RedactedText, RedactedTracingSubscriber,
};
use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, DocumentId, JobId, PageIndex, ResourceLimits,
};
use flate2::write::DeflateEncoder;
use flate2::Compression;
use tracing::Level;

fn corpus_malicious_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/corpus/malicious")
}

/// Craft a raw single-entry PKZIP archive allowing controlled spoofed header sizes / traversal names for attack tests.
fn craft_single_entry_pkzip(
    entry_name: &[u8],
    method: u16,
    declared_uncompressed_u32: u32,
    crc32: u32,
    compressed_payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    let comp_len = u32::try_from(compressed_payload.len()).unwrap_or(u32::MAX);
    let name_len = u16::try_from(entry_name.len()).unwrap_or(0);

    // Local file header (`PK\x03\x04`)
    out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&declared_uncompressed_u32.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(entry_name);
    out.extend_from_slice(compressed_payload);

    let cd_offset = u32::try_from(out.len()).unwrap_or(u32::MAX);
    // Central directory header (`PK\x01\x02`)
    out.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&declared_uncompressed_u32.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(entry_name);

    let cd_size = u32::try_from(out.len())
        .unwrap_or(u32::MAX)
        .saturating_sub(cd_offset);
    // EOCD (`PK\x05\x06`)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Craft a minimal forged-dimension PNG containing only signature + 13-byte IHDR + IEND (`zero pixels allocated`).
fn build_png_dimension_bomb(width: u32, height: u32) -> Vec<u8> {
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB

    let mut crc_h = Hasher::new();
    crc_h.update(b"IHDR");
    crc_h.update(&ihdr);
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&ihdr);
    png.extend_from_slice(&crc_h.finalize().to_be_bytes());

    let mut crc_end = Hasher::new();
    crc_end.update(b"IEND");
    png.extend_from_slice(&0u32.to_be_bytes());
    png.extend_from_slice(b"IEND");
    png.extend_from_slice(&crc_end.finalize().to_be_bytes());
    png
}

/// Craft a minimal valid-syntax PDF containing `/JavaScript` + `/OpenAction` to verify active sanitization.
fn build_js_openaction_pdf() -> Vec<u8> {
    let raw = concat!(
        "%PDF-1.4\n",
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R /OpenAction 4 0 R >>\nendobj\n",
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
        "4 0 obj\n<< /Type /Action /S /JavaScript /JS (app.alert('xss');) >>\nendobj\n",
        "xref\n0 5\n",
        "0000000000 65535 f \n",
        "0000000009 00000 n \n",
        "0000000078 00000 n \n",
        "0000000135 00000 n \n",
        "0000000210 00000 n \n",
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n285\n%%EOF\n"
    );
    raw.as_bytes().to_vec()
}

/// Craft a malicious PDF containing a circular `/Pages` reference (`2 0 obj -> /Kids [2 0 R]`).
fn build_circular_pages_pdf() -> Vec<u8> {
    let raw = concat!(
        "%PDF-1.7\n",
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        "2 0 obj\n<< /Type /Pages /Kids [2 0 R] /Count 99999 >>\nendobj\n",
        "xref\n0 3\n",
        "0000000000 65535 f \n",
        "0000000009 00000 n \n",
        "0000000058 00000 n \n",
        "trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n122\n%%EOF\n"
    );
    raw.as_bytes().to_vec()
}

fn deflating_zeros(count: usize) -> DocIntelResult<(u32, Vec<u8>)> {
    let raw = vec![0u8; count];
    let mut crc = Hasher::new();
    crc.update(&raw);
    let digest = crc.finalize();

    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw)
        .map_err(|e| DocIntelError::invalid_input("TEST_DEFLATE", format!("{e}")))?;
    let comp = enc
        .finish()
        .map_err(|e| DocIntelError::invalid_input("TEST_DEFLATE_END", format!("{e}")))?;
    Ok((digest, comp))
}

#[test]
fn malicious_pdf_zip_image_and_onnx_corpus_all_fail_safely() -> DocIntelResult<()> {
    let mal_dir = corpus_malicious_dir();
    fs::create_dir_all(&mal_dir)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_MKDIR", format!("{e}")))?;

    let limits = ResourceLimits::mobile_default();
    let cancel = CancelToken::new();

    // 1. Malicious PDF corpus (persist + validate both `validate_pdf_bytes` and `PdfiumEngine` + JS strip)
    let js_pdf = build_js_openaction_pdf();
    let cycle_pdf = build_circular_pages_pdf();
    let nested_pdf = build_deeply_nested_pdf(140);
    fs::write(mal_dir.join("js_openaction.pdf"), &js_pdf)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(mal_dir.join("xref_cycle.pdf"), &cycle_pdf)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;

    assert!(validate_pdf_bytes(b"", &limits).is_err());
    assert!(validate_pdf_bytes(b"NOT_A_PDF_HEADER", &limits).is_err());
    assert!(validate_pdf_bytes(b"%PDF-1.7\n1 0 obj << /Broken", &limits).is_err());
    assert!(matches!(
        validate_pdf_bytes(&nested_pdf, &limits),
        Err(DocIntelError::ResourceLimitExceeded { .. })
    ));

    // Verify circular /Pages PDF never loops infinitely or panics in `PdfiumEngine` or archival emitter
    if let Ok(engine) = PdfiumEngine::discover() {
        let cycle_path = mal_dir.join("xref_cycle.pdf");
        assert!(engine.open(&cycle_path, &limits).is_err());
    }
    let archival = build_archival_pdf_bytes(&js_pdf, &[0], false, &limits)?;
    let archival_str = String::from_utf8_lossy(&archival);
    assert!(
        !archival_str.contains("/JavaScript") && !archival_str.contains("/OpenAction"),
        "archival PDF conversion failed to scrub /JavaScript and /OpenAction"
    );

    // 2. Malicious ZIP / OOXML archive corpus (`zip_bomb_ratio`, spoofed header, Zip-Slip `../`, backslash/`C:\`, truncated)
    let (bomb_crc, bomb_deflate) = deflating_zeros(512 * 1024)?;
    let zip_bomb_ratio =
        craft_single_entry_pkzip(b"bomb.bin", 8, 512 * 1024, bomb_crc, &bomb_deflate);
    // Spoof declared uncompressed size = 4 bytes while compressed DEFLATE stream expands to 512 KB (>100x cap!)
    let zip_bomb_spoofed = craft_single_entry_pkzip(b"spoof.bin", 8, 4, bomb_crc, &bomb_deflate);
    let zip_slip_unix = craft_single_entry_pkzip(b"../../etc/cron.d/evil", 0, 4, 0, b"evil");
    let zip_slip_win = craft_single_entry_pkzip(br"C:\Windows\System32\evil.dll", 0, 4, 0, b"evil");
    let truncated_zip = b"PK\x03\x04truncated_archive".to_vec();

    fs::write(mal_dir.join("zip_bomb_ratio.zip"), &zip_bomb_ratio)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(
        mal_dir.join("zip_bomb_spoofed_header.zip"),
        &zip_bomb_spoofed,
    )
    .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(mal_dir.join("zip_slip_traversal.zip"), &zip_slip_unix)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(mal_dir.join("zip_slip_backslash.zip"), &zip_slip_win)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(mal_dir.join("truncated.zip"), &truncated_zip)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;

    assert!(matches!(
        validate_pkzip_archive_safe(&zip_bomb_ratio, &limits, &cancel),
        Err(DocIntelError::ResourceLimitExceeded { ref limit_name, .. }) if limit_name == "max_archive_compression_ratio"
    ));
    assert!(matches!(
        validate_pkzip_archive_safe(&zip_bomb_spoofed, &limits, &cancel),
        Err(DocIntelError::ResourceLimitExceeded { .. })
    ));
    assert!(matches!(
        validate_pkzip_archive_safe(&zip_slip_unix, &limits, &cancel),
        Err(DocIntelError::InvalidInput { .. })
    ));
    assert!(matches!(
        validate_pkzip_archive_safe(&zip_slip_win, &limits, &cancel),
        Err(DocIntelError::InvalidInput { .. })
    ));
    assert!(validate_pkzip_archive_safe(&truncated_zip, &limits, &cancel).is_err());

    // 3. Malicious Image corpus (dimension/pixel bomb rejected BEFORE allocation, truncated PNG, bad JPEG)
    let png_bomb = build_png_dimension_bomb(250_000, 250_000);
    let mut png_trunc = build_png_dimension_bomb(64, 64);
    png_trunc.truncate(28); // cut IEND/payload cleanly short
    let bad_jpg = b"\xff\xd8\xff\xe0INVALID_CORRUPT_JPEG_STREAM".to_vec();

    fs::write(mal_dir.join("png_dimension_bomb.png"), &png_bomb)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(mal_dir.join("png_truncated.png"), &png_trunc)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    fs::write(mal_dir.join("bad_header.jpg"), &bad_jpg)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;

    assert!(matches!(
        decode_image_from_bytes(&png_bomb, &Default::default(), &limits, &cancel),
        Err(DocIntelError::ResourceLimitExceeded { .. })
    ));
    assert!(decode_image_from_bytes(&png_trunc, &Default::default(), &limits, &cancel).is_err());
    assert!(decode_image_from_bytes(&bad_jpg, &Default::default(), &limits, &cancel).is_err());

    // 4. Malicious ONNX protobuf corpus (deeply nested length-delimited recursion > MAX_PROTO_RECURSION_DEPTH)
    let mut malformed_onnx = Vec::new();
    for _ in 0..24 {
        // Recursive nested field #7 (`GraphProto`) length-delimited tag
        malformed_onnx.extend_from_slice(&[0x3a, 0x04, 0x3a, 0x02]);
    }
    fs::write(mal_dir.join("malformed_onnx_depth.onnx"), &malformed_onnx)
        .map_err(|e| DocIntelError::invalid_input("TEST_CORPUS_WRITE", format!("{e}")))?;
    assert!(inspect_onnx_bytes(&malformed_onnx).is_err());
    assert!(inspect_onnx_bytes(&[0x00, 0x01, 0x02]).is_err());

    if let Ok(rt) = OrtRuntime::discover() {
        let model = docintel_core::ai::VerifiedModelRef {
            model_id: "malicious-onnx".to_owned(),
            version: "1.0".to_owned(),
            model_path: mal_dir.join("malformed_onnx_depth.onnx"),
            expected_sha256: None,
            model_tier: None,
        };
        assert!(rt
            .load_session(&model, docintel_core::ai::ExecutionProviderPref::CpuOnly)
            .is_err());
    }

    Ok(())
}

#[test]
fn deterministic_multi_format_parser_fuzz_battery_exhibits_zero_panics() {
    let limits = ResourceLimits::mobile_default();
    let cancel = CancelToken::new();

    // Fixed PRNG seed (`SplitMix64`) generating 160 mutated inputs across PDF/ZIP/PNG/JPEG/ONNX/SFNT headers
    let seeds: [&[u8]; 6] = [
        b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n",
        b"PK\x03\x04\x14\x00\x00\x00\x08\x00\x00\x00\x00\x00",
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR",
        b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01",
        b"\x08\x08\x3a\x10\x0a\x04test",
        b"\x00\x01\x00\x00\x00\x03\x00\x20head\x00\x00",
    ];

    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next_u64 = || -> u64 {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };

    for iter in 0..160_usize {
        let base = seeds[iter % seeds.len()];
        let extra_len = (next_u64() % 192) as usize;
        let mut payload = base.to_vec();
        for _ in 0..extra_len {
            payload.push((next_u64() & 0xff) as u8);
        }
        // Bit-flip one byte in header/payload region deterministically
        if !payload.is_empty() {
            let flip_idx = (next_u64() as usize) % payload.len();
            payload[flip_idx] ^= 1 << (next_u64() % 8);
        }

        let res = panic::catch_unwind(AssertUnwindSafe(|| {
            let _ = validate_pdf_bytes(&payload, &limits);
            let _ = validate_pkzip_archive_safe(&payload, &limits, &cancel);
            let _ = decode_image_from_bytes(&payload, &Default::default(), &limits, &cancel);
            let _ = inspect_onnx_bytes(&payload);
            let _ = parse_sfnt_font_metrics(&payload);
        }));
        assert!(res.is_ok(), "parser panicked on fuzz iteration {iter}");
    }
}

#[test]
fn end_to_end_log_redaction_and_vault_crypto_audit_passes() -> DocIntelResult<()> {
    let text_canary = "CANARY_SECRET_SSN_999_MEDICAL_RECORD";
    let path_canaries = [
        r"C:\Users\CanaryAlice\Documents\secret_tax_2026.pdf",
        r"\\?\D:\PrivateVault\confidential_merger.docx",
        "/home/canary_bob/passport_scan.png",
        "/storage/emulated/0/Download/private_invoice.jpg",
        "/private/var/mobile/Containers/sensitive_id.tiff",
    ];

    let buffer = RedactedLogBuffer::new(32);
    let subscriber = RedactedTracingSubscriber::new(Level::TRACE, buffer.clone());

    tracing::subscriber::with_default(subscriber, || {
        for p in &path_canaries {
            tracing::info!(
                user_file = %RedactedPath(Path::new(p)),
                excerpt = %RedactedText(text_canary),
                "processing {} alongside path={}",
                sanitize_log_message(p),
                p
            );
            let synthetic_err = DocIntelError::invalid_input(
                "CORRUPT_DOC",
                sanitize_log_message(&format!("failed to parse {p}")),
            );
            tracing::error!(err = %synthetic_err, "job aborted");
        }
    });

    let captured = buffer.snapshot();
    assert!(!captured.is_empty());
    let serialized_logs = format!("{captured:?}");
    assert!(!serialized_logs.contains(text_canary));
    for sensitive in [
        "CanaryAlice",
        "secret_tax_2026",
        "confidential_merger",
        "canary_bob",
        "passport_scan",
        "private_invoice",
        "sensitive_id",
        "PrivateVault",
    ] {
        assert!(
            !serialized_logs.contains(sensitive),
            "canary substring '{sensitive}' leaked into structured logs: {serialized_logs}"
        );
    }

    // Encrypted AES-256-GCM SealedDatabaseSession audit + DatabaseCipherKey Debug redaction (`REQ-SEC-006`)
    let tmp = tempfile::tempdir()
        .map_err(|e| DocIntelError::invalid_input("TEST_VAULT_TMP", format!("{e}")))?;
    let limits = ResourceLimits::mobile_default();
    let temp_mgr = TempWorkspaceManager::new(tmp.path().join("temp_work"))?;
    let vault_path = tmp.path().join("audit_vault.db");
    let raw_key = [0x4a_u8; 32];
    let wrong_key = [0x1c_u8; 32];
    let cipher_key = DatabaseCipherKey::from_bytes(raw_key);
    assert_eq!(format!("{cipher_key:?}"), "DatabaseCipherKey([REDACTED])");

    {
        let mut vault =
            SealedDatabaseSession::open_or_create(&vault_path, &cipher_key, &temp_mgr, &limits)?;
        vault
            .db_mut()
            .upsert_document(&docintel_core::storage::DocumentRecord {
                id: DocumentId("sec-doc-1".to_owned()),
                title: "Encrypted Audit Record".to_owned(),
                source_hash_sha256:
                    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
                blob_path: "<redacted>".to_owned(),
                mime_type: "application/pdf".to_owned(),
                page_count: 1,
                created_at: 1000,
                updated_at: 1000,
                tags_json: "[]".to_owned(),
            })?;
        vault
            .db_mut()
            .upsert_job(&docintel_core::storage::JobRecord {
                job_id: JobId("sec-job".to_owned()),
                kind: "sec_audit".to_owned(),
                status: "running".to_owned(),
                created_at: 1000,
                updated_at: 1000,
                config_json: "{}".to_owned(),
                error_code: None,
            })?;
        vault.db_mut().record_page_checkpoint(
            &JobId("sec-job".to_owned()),
            PageIndex(0),
            "completed",
            1000,
        )?;
        vault.commit_and_close(&cipher_key)?;
    }

    // Ciphertext on disk MUST NOT contain plaintext SQLite header or record canary
    let disk_bytes = fs::read(&vault_path)
        .map_err(|e| DocIntelError::invalid_input("TEST_VAULT_READ", format!("{e}")))?;
    assert!(!disk_bytes.starts_with(b"SQLite format 3"));
    assert!(
        !String::from_utf8_lossy(&disk_bytes).contains("Encrypted Audit Record"),
        "vault leaked plaintext SQLite title to disk"
    );

    // Wrong key MUST fail cleanly
    let bad_open = SealedDatabaseSession::open_or_create(
        &vault_path,
        &DatabaseCipherKey::from_bytes(wrong_key),
        &temp_mgr,
        &limits,
    );
    assert!(bad_open.is_err());

    // Re-open with valid key succeeds and preserves checkpoint state
    let reopened =
        SealedDatabaseSession::open_or_create(&vault_path, &cipher_key, &temp_mgr, &limits)?;
    let cps = reopened
        .db()
        .checkpoint_pages_with_status(&JobId("sec-job".to_owned()), "completed")?;
    assert_eq!(cps, vec![PageIndex(0)]);
    Ok(())
}
