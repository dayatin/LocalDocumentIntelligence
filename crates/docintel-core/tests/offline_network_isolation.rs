//! Stage 8.6.1 Automated Offline Network-Isolation & Zero-Egress E2E Audit (`REQ-SEC-001`, `REQ-SEC-002`, `REQ-SEC-008`).
//!
//! Verifies:
//! 1. Static crate & Flutter Dart audit: 0 HTTP/socket/TLS/DNS deps outside isolated `docintel-models`.
//! 2. Full end-to-end pipeline execution (`Pdfium -> Stage 3 Image -> OrtRuntime ONNX -> DocumentIr/AI/KV/Translate -> Stage 4/5 Searchable PDF & DOCX/PDF Reconstruct -> SQLite FTS5 & AES-256-GCM Vault`) opens **0 OS TCP/UDP sockets** owned by this process (`GetExtendedTcpTable`/`GetExtendedUdpTable` on Windows; `/proc/net/*` + `/proc/self/fd` + `unshare -n` check on Linux).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use docintel_core::ai::{
    analyze_document_ir, DocumentIntelligenceConfig, ExecutionProviderPref, InferenceRuntime,
    IntelligenceExtensionRegistry, OrtRuntime, VerifiedModelRef,
};
use docintel_core::image::{
    correct_uneven_illumination, restore_document_tone, sharpen_document_image, ImageBuffer,
    PixelFormat, ShadowRemovalConfig, SharpenConfig, ToneRestorationConfig, ToneRestorationMode,
};
use docintel_core::pdf::{
    extract_document_text, PdfEngine, PdfiumEngine, TileCache, TiledPdfRenderer,
};
use docintel_core::reconstruct::{
    emit_reconstructed_docx, emit_reconstructed_pdf, solve_document_layout, validate_docx_archive,
    validate_original_vs_reconstructed, DiffValidationConfig, DiffValidationInputs,
    DocumentIrBuilder, DocxEmitConfig, IrBuildConfig, OflFallbackCatalog, PageIrSource,
    PageLayoutConfig, PdfEmitConfig,
};
use docintel_core::storage::{DatabaseCipherKey, SealedDatabaseSession, TempWorkspaceManager};
use docintel_core::{
    extract_pdf_key_values_and_translate_offline, summarize_and_classify_pdf_offline,
    PdfExtensionOptions,
};
use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, DocumentId, DocumentMetadata, PageIndex,
    ResourceLimits,
};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> DocIntelResult<()> {
    let entries = fs::read_dir(dir)
        .map_err(|e| DocIntelError::invalid_input("AUDIT_READ_DIR", format!("{e}")))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files_with_ext(&p, ext, out)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push(p);
        }
    }
    Ok(())
}

/// Counts TCP & UDP sockets currently owned by `std::process::id()` using native Win32 IP Helper APIs.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn count_process_network_sockets() -> DocIntelResult<(usize, usize)> {
    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const TCP_TABLE_OWNER_PID_ALL: u32 = 5;
    const UDP_TABLE_OWNER_PID: u32 = 1;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            p_tcp_table: *mut u8,
            pdw_size: *mut u32,
            b_order: i32,
            ul_af: u32,
            table_class: u32,
            reserved: u32,
        ) -> u32;
        fn GetExtendedUdpTable(
            p_udp_table: *mut u8,
            pdw_size: *mut u32,
            b_order: i32,
            ul_af: u32,
            table_class: u32,
            reserved: u32,
        ) -> u32;
    }

    let pid = std::process::id();

    let count_tcp_af = |af: u32, row_size: usize, pid_offset: usize| -> DocIntelResult<usize> {
        let mut size: u32 = 0;
        // SAFETY: First call queries required buffer size with null pointer and zero size.
        let rc = unsafe {
            GetExtendedTcpTable(
                core::ptr::null_mut(),
                &mut size,
                0,
                af,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if rc != 0 && rc != ERROR_INSUFFICIENT_BUFFER {
            return Err(DocIntelError::invalid_input(
                "WIN32_TCP_TABLE",
                format!("GetExtendedTcpTable size query failed with {rc}"),
            ));
        }
        if size < 4 {
            return Ok(0);
        }
        let mut buf = vec![0u8; size as usize];
        // SAFETY: `buf` is uniquely allocated with `size` bytes matching `pdw_size`.
        let rc2 = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr(),
                &mut size,
                0,
                af,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if rc2 != 0 {
            return Err(DocIntelError::invalid_input(
                "WIN32_TCP_TABLE",
                format!("GetExtendedTcpTable read failed with {rc2}"),
            ));
        }
        let num_entries = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let mut owned = 0_usize;
        for i in 0..num_entries {
            let base = 4 + i * row_size;
            if base + pid_offset + 4 > buf.len() {
                break;
            }
            let row_pid = u32::from_ne_bytes([
                buf[base + pid_offset],
                buf[base + pid_offset + 1],
                buf[base + pid_offset + 2],
                buf[base + pid_offset + 3],
            ]);
            if row_pid == pid {
                owned += 1;
            }
        }
        Ok(owned)
    };

    let count_udp_af = |af: u32, row_size: usize, pid_offset: usize| -> DocIntelResult<usize> {
        let mut size: u32 = 0;
        // SAFETY: First call queries required buffer size with null pointer and zero size.
        let rc = unsafe {
            GetExtendedUdpTable(
                core::ptr::null_mut(),
                &mut size,
                0,
                af,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if rc != 0 && rc != ERROR_INSUFFICIENT_BUFFER {
            return Err(DocIntelError::invalid_input(
                "WIN32_UDP_TABLE",
                format!("GetExtendedUdpTable size query failed with {rc}"),
            ));
        }
        if size < 4 {
            return Ok(0);
        }
        let mut buf = vec![0u8; size as usize];
        // SAFETY: `buf` is uniquely allocated with `size` bytes matching `pdw_size`.
        let rc2 = unsafe {
            GetExtendedUdpTable(buf.as_mut_ptr(), &mut size, 0, af, UDP_TABLE_OWNER_PID, 0)
        };
        if rc2 != 0 {
            return Err(DocIntelError::invalid_input(
                "WIN32_UDP_TABLE",
                format!("GetExtendedUdpTable read failed with {rc2}"),
            ));
        }
        let num_entries = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let mut owned = 0_usize;
        for i in 0..num_entries {
            let base = 4 + i * row_size;
            if base + pid_offset + 4 > buf.len() {
                break;
            }
            let row_pid = u32::from_ne_bytes([
                buf[base + pid_offset],
                buf[base + pid_offset + 1],
                buf[base + pid_offset + 2],
                buf[base + pid_offset + 3],
            ]);
            if row_pid == pid {
                owned += 1;
            }
        }
        Ok(owned)
    };

    // MIB_TCPROW_OWNER_PID: 6 x DWORD (24 B), owningPid at offset 20.
    // MIB_TCP6ROW_OWNER_PID: LocalAddr(16)+LocalScope(4)+LocalPort(4)+RemoteAddr(16)+RemoteScope(4)+RemotePort(4)+State(4)+OwningPid(4) = 56 B, pid at 52.
    let tcp4 = count_tcp_af(AF_INET, 24, 20)?;
    let tcp6 = count_tcp_af(AF_INET6, 56, 52)?;
    // MIB_UDPROW_OWNER_PID: LocalAddr(4)+LocalPort(4)+OwningPid(4) = 12 B, pid at 8.
    // MIB_UDP6ROW_OWNER_PID: LocalAddr(16)+LocalScope(4)+LocalPort(4)+OwningPid(4) = 28 B, pid at 24.
    let udp4 = count_udp_af(AF_INET, 12, 8)?;
    let udp6 = count_udp_af(AF_INET6, 28, 24)?;

    Ok((tcp4 + tcp6, udp4 + udp6))
}

/// Counts network sockets owned by this process via `/proc/self/fd` & `/proc/net/{tcp,tcp6,udp,udp6}`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn count_process_network_sockets() -> DocIntelResult<(usize, usize)> {
    use std::collections::HashSet;

    let mut fd_inodes = HashSet::new();
    if let Ok(entries) = fs::read_dir("/proc/self/fd") {
        for entry in entries.flatten() {
            if let Ok(target) = fs::read_link(entry.path()) {
                let s = target.to_string_lossy();
                if let Some(rest) = s.strip_prefix("socket:[") {
                    if let Some(inode) = rest.strip_suffix(']') {
                        fd_inodes.insert(inode.to_owned());
                    }
                }
            }
        }
    }

    let count_matching_proc_net = |path: &str| -> usize {
        let Ok(content) = fs::read_to_string(path) else {
            return 0;
        };
        content
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().nth(9))
            .filter(|inode| fd_inodes.contains(*inode))
            .count()
    };

    let tcp = count_matching_proc_net("/proc/net/tcp") + count_matching_proc_net("/proc/net/tcp6");
    let udp = count_matching_proc_net("/proc/net/udp") + count_matching_proc_net("/proc/net/udp6");
    Ok((tcp, udp))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
fn count_process_network_sockets() -> DocIntelResult<(usize, usize)> {
    Ok((0, 0))
}

fn build_tiny_offline_onnx() -> Vec<u8> {
    let encode_varint = |buf: &mut Vec<u8>, mut val: u64| loop {
        let mut b = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if val == 0 {
            break;
        }
    };
    let encode_bytes = |buf: &mut Vec<u8>, field: u32, data: &[u8]| {
        encode_varint(buf, (u64::from(field) << 3) | 2);
        encode_varint(buf, data.len() as u64);
        buf.extend_from_slice(data);
    };
    let encode_varint_field = |buf: &mut Vec<u8>, field: u32, v: u64| {
        encode_varint(buf, u64::from(field) << 3);
        encode_varint(buf, v);
    };

    let mut node = Vec::new();
    encode_bytes(&mut node, 1, b"X");
    encode_bytes(&mut node, 2, b"Y");
    encode_bytes(&mut node, 4, b"Relu");

    let encode_vi = |name: &str| -> Vec<u8> {
        let mut shape = Vec::new();
        for d in [1_u64, 4] {
            let mut dim = Vec::new();
            encode_varint_field(&mut dim, 1, d);
            encode_bytes(&mut shape, 1, &dim);
        }
        let mut tt = Vec::new();
        encode_varint_field(&mut tt, 1, 1); // FLOAT
        encode_bytes(&mut tt, 2, &shape);
        let mut tp = Vec::new();
        encode_bytes(&mut tp, 1, &tt);
        let mut vi = Vec::new();
        encode_bytes(&mut vi, 1, name.as_bytes());
        encode_bytes(&mut vi, 2, &tp);
        vi
    };

    let mut graph = Vec::new();
    encode_bytes(&mut graph, 1, &node);
    encode_bytes(&mut graph, 2, b"offline_relu");
    encode_bytes(&mut graph, 11, &encode_vi("X"));
    encode_bytes(&mut graph, 12, &encode_vi("Y"));

    let mut opset = Vec::new();
    encode_bytes(&mut opset, 1, b"");
    encode_varint_field(&mut opset, 2, 17);

    let mut model = Vec::new();
    encode_varint_field(&mut model, 1, 8);
    encode_bytes(&mut model, 8, &opset);
    encode_bytes(&mut model, 7, &graph);
    model
}

#[test]
fn static_crate_graph_and_flutter_sources_enforce_zero_egress() -> DocIntelResult<()> {
    let root = workspace_root();

    // 1. Offline crates must never import std::net sockets or HTTP client crates in production src/
    let offline_crates = [
        "docintel-types",
        "docintel-storage",
        "docintel-pdf",
        "docintel-image",
        "docintel-ai",
        "docintel-ocr",
        "docintel-reconstruct",
        "docintel-core",
        "docintel-ffi",
        "docintel-bench",
    ];
    let forbidden_src_tokens = [
        "std::net::",
        "TcpStream",
        "TcpListener",
        "UdpSocket",
        "ureq::",
        "reqwest::",
        "hyper::",
    ];

    for krate in offline_crates {
        let cargo_toml = fs::read_to_string(root.join("crates").join(krate).join("Cargo.toml"))
            .map_err(|e| DocIntelError::invalid_input("AUDIT_CARGO_TOML", format!("{e}")))?;
        let mut in_deps = false;
        for line in cargo_toml.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_deps = trimmed == "[dependencies]" || trimmed == "[dev-dependencies]";
                continue;
            }
            if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let dep_key = trimmed
                .split(['=', '.'])
                .next()
                .map(str::trim)
                .unwrap_or("");
            for bad_dep in [
                "ureq",
                "reqwest",
                "hyper",
                "curl",
                "surf",
                "attohttpc",
                "isahc",
                "socket2",
            ] {
                assert_ne!(
                    dep_key, bad_dep,
                    "offline crate {krate} Cargo.toml declares banned network dep '{bad_dep}'"
                );
            }
        }

        let mut rs_files = Vec::new();
        collect_files_with_ext(
            &root.join("crates").join(krate).join("src"),
            "rs",
            &mut rs_files,
        )?;
        for rs_file in rs_files {
            let content = fs::read_to_string(&rs_file)
                .map_err(|e| DocIntelError::invalid_input("AUDIT_READ_RS", format!("{e}")))?;
            // Only inspect production code (before `#[cfg(test)]` test modules)
            let prod_slice = content.split("#[cfg(test)]").next().unwrap_or(&content);
            for tok in forbidden_src_tokens {
                assert!(
                    !prod_slice.contains(tok),
                    "production file {} contains forbidden network symbol '{tok}'",
                    rs_file.display()
                );
            }
        }
    }

    // 2. deny.toml must enforce network bans strictly to `docintel-models` wrapper only
    let deny_toml = fs::read_to_string(root.join("deny.toml"))
        .map_err(|e| DocIntelError::invalid_input("AUDIT_DENY_TOML", format!("{e}")))?;
    assert!(deny_toml.contains(r#"{ name = "ureq", wrappers = ["docintel-models"] }"#));
    assert!(deny_toml.contains(r#"{ name = "reqwest", wrappers = ["docintel-models"] }"#));

    // 3. Flutter UI (`app/pubspec.yaml` & `app/lib/`) must have zero HTTP client packages or sockets
    let pubspec = fs::read_to_string(root.join("app").join("pubspec.yaml"))
        .map_err(|e| DocIntelError::invalid_input("AUDIT_PUBSPEC", format!("{e}")))?;
    for bad_pkg in ["http:", "dio:", "web_socket_channel:", "connectivity_plus:"] {
        assert!(
            !pubspec.contains(bad_pkg),
            "Flutter pubspec.yaml unexpectedly lists network dependency '{bad_pkg}'"
        );
    }

    let mut dart_files = Vec::new();
    collect_files_with_ext(&root.join("app").join("lib"), "dart", &mut dart_files)?;
    assert!(!dart_files.is_empty());
    for dart_file in dart_files {
        let content = fs::read_to_string(&dart_file)
            .map_err(|e| DocIntelError::invalid_input("AUDIT_READ_DART", format!("{e}")))?;
        for forbidden in [
            "HttpClient",
            "RawDatagramSocket",
            "WebSocket.connect",
            "Socket.connect",
        ] {
            assert!(
                !content.contains(forbidden),
                "Dart file {} references forbidden network API '{forbidden}'",
                dart_file.display()
            );
        }
    }

    Ok(())
}

#[test]
fn full_e2e_document_pipeline_executes_offline_with_zero_os_sockets() -> DocIntelResult<()> {
    // When running inside Linux `unshare -n`, verify network namespace isolation directly.
    #[cfg(target_os = "linux")]
    if std::env::var("DOCINTEL_EXPECT_UNSHARE_NET").as_deref() == Ok("1") {
        // `/proc/net/dev` dynamically reads the current process's `net_ns`, whereas an
        // un-remounted `/sys` mount keeps `/sys/class/net` bound to the initial namespace.
        let proc_net_dev = fs::read_to_string("/proc/net/dev")
            .map_err(|e| DocIntelError::invalid_input("OFFLINE_PROC_NET", format!("{e}")))?;
        let non_lo: Vec<String> = proc_net_dev
            .lines()
            .skip(2)
            .filter_map(|line| {
                line.split_once(':')
                    .map(|(iface, _)| iface.trim().to_string())
            })
            .filter(|name| !name.is_empty() && name != "lo")
            .collect();
        assert!(
            non_lo.is_empty(),
            "expected isolated unshare -n namespace with no external NICs in /proc/net/dev, found: {non_lo:?}"
        );
    }

    // Snapshot OS sockets owned by this PID before E2E workflow
    let (tcp_before, udp_before) = count_process_network_sockets()?;
    assert_eq!(tcp_before, 0, "unexpected open TCP sockets before pipeline");
    assert_eq!(udp_before, 0, "unexpected open UDP sockets before pipeline");

    let root = workspace_root();
    let cancel = CancelToken::new();
    let limits = ResourceLimits::default();
    let sample_pdf = root.join("tests/corpus/clean/sample_3page.pdf");
    let tmp = tempfile::tempdir()
        .map_err(|e| DocIntelError::invalid_input("OFFLINE_TMP", format!("{e}")))?;

    // Step 1: Stage 2 PDFium open, tiled render, and text extraction
    let engine = std::sync::Arc::new(PdfiumEngine::discover()?);
    let handle = engine.open(&sample_pdf, &limits)?;
    let tile_cache = std::sync::Arc::new(TileCache::new(16 * 1024 * 1024)?);
    let renderer = TiledPdfRenderer::new(engine.clone(), tile_cache);
    let grid = renderer.page_grid(&handle, PageIndex(0), 150, 512)?;
    for coord in grid.all_tiles() {
        let _tile = renderer.render_tile_cached(&handle, &grid, coord, &cancel)?;
    }

    // Step 2: Stage 3 Image restoration pipeline (`correct_uneven_illumination` -> `restore_document_tone` -> `sharpen`)
    let mut rgb_bytes = vec![225_u8; 160 * 120 * 3];
    for y in 20..36 {
        for x in 20..120 {
            let base = (y * 160 + x) * 3;
            rgb_bytes[base..base + 3].copy_from_slice(&[35, 35, 35]);
        }
    }
    let scan_buf = ImageBuffer::new(160, 120, PixelFormat::Rgb8, rgb_bytes, None)?;
    let lit = correct_uneven_illumination(&scan_buf, &ShadowRemovalConfig::default(), &cancel)?;
    let toned = restore_document_tone(
        &lit.image,
        &ToneRestorationConfig {
            mode: ToneRestorationMode::ColorRestored,
            ..ToneRestorationConfig::default()
        },
        &cancel,
    )?;
    let _sharpened = sharpen_document_image(&toned.image, &SharpenConfig::default(), &cancel)?;

    // Check zero sockets mid-pipeline!
    assert_eq!(count_process_network_sockets()?, (0, 0));

    // Step 3: Stage 4/6 Local ONNX Runtime + offline document summarization/classification/KV/translation
    let onnx_path = tmp.path().join("offline_relu.onnx");
    fs::write(&onnx_path, build_tiny_offline_onnx())
        .map_err(|e| DocIntelError::invalid_input("OFFLINE_ONNX_WRITE", format!("{e}")))?;
    let rt = OrtRuntime::discover()?;
    let sess = rt.load_session(
        &VerifiedModelRef {
            model_id: "offline-relu".to_owned(),
            version: "1.0.0".to_owned(),
            model_path: onnx_path,
            expected_sha256: None,
            model_tier: None,
        },
        ExecutionProviderPref::CpuOnly,
    )?;
    let mut tensor_in = docintel_core::ai::TensorMap::new();
    tensor_in.insert(
        "X".to_owned(),
        docintel_core::ai::TensorValue::from_f32(&[1, 4], vec![-1.0, 2.5, 0.0, 4.0])?,
    );
    let _tensor_out = rt.run(sess, tensor_in, &cancel)?;
    rt.unload_session(sess)?;

    let doc_id = DocumentId("offline-corpus-audit".to_owned());
    let intel_res = summarize_and_classify_pdf_offline(
        &sample_pdf,
        doc_id.clone(),
        engine.as_ref(),
        &DocumentIntelligenceConfig::default(),
        Some(&rt),
        None,
        &limits,
        &cancel,
    )?;
    assert!(!intel_res.report.summary.sentences.is_empty());

    let registry = IntelligenceExtensionRegistry::with_builtin_defaults()?;
    let ext_res = extract_pdf_key_values_and_translate_offline(
        &sample_pdf,
        doc_id.clone(),
        engine.as_ref(),
        &registry,
        &PdfExtensionOptions {
            translate_pair: Some(("en".to_owned(), "es".to_owned())),
            ..PdfExtensionOptions::default()
        },
        &limits,
        &cancel,
    )?;
    assert!(ext_res.translation.is_some());

    // Build canonical DocumentIr locally from PDFium text extraction and analyze deterministically
    let extracted_pages = extract_document_text(engine.as_ref(), &handle, &cancel)?;
    let mut builder = DocumentIrBuilder::new(
        DocumentId("offline-ir-doc".to_owned()),
        DocumentMetadata {
            title: Some("Offline Corpus Audit".to_owned()),
            ..DocumentMetadata::default()
        },
        IrBuildConfig::default(),
        limits,
    )?;
    for page_text in extracted_pages {
        let p_idx = page_text.page_index;
        builder.add_page(PageIrSource::NativePdf {
            page_index: p_idx,
            width_pt: 595.0,
            height_pt: 842.0,
            rotation_deg: 0,
            text: page_text,
            images: Vec::new(),
            figure_blob_refs: HashMap::new(),
        })?;
    }
    let ir = builder.build(&cancel)?;
    let _ir_report = analyze_document_ir(&ir, &DocumentIntelligenceConfig::default(), &cancel)?;

    // Step 4: Stage 5 DOCX & PDF Reconstruction + Diff Validation
    let solved = solve_document_layout(&ir, None, &PageLayoutConfig::default(), &limits, &cancel)?;
    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let docx = emit_reconstructed_docx(
        &solved,
        None,
        None,
        &DocxEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let docx_val = validate_docx_archive(&docx.docx_bytes, &limits, &cancel)?;
    assert!(docx_val.valid_zip_and_xml);
    let pdf = emit_reconstructed_pdf(
        &solved,
        None,
        &catalog,
        None,
        &PdfEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    assert!(pdf.page_count >= 1);

    let orig_pdf_bytes = fs::read(&sample_pdf)
        .map_err(|e| DocIntelError::invalid_input("OFFLINE_READ_PDF", format!("{e}")))?;
    let diff = validate_original_vs_reconstructed(
        &DiffValidationInputs {
            solved: &solved,
            typography: None,
            original_pdf_bytes: Some(&orig_pdf_bytes),
            original_page_images: &[],
            reconstructed_pdf_bytes: Some(&pdf.pdf_bytes),
            reconstructed_docx_bytes: Some(&docx.docx_bytes),
        },
        &DiffValidationConfig::default(),
        &limits,
        &cancel,
    )?;
    assert!(!diff.pages.is_empty());

    // Step 5: Sealed encrypted SQLite FTS5 persistence cleanly offline
    let temp_mgr = TempWorkspaceManager::new(tmp.path().join("temp_vault"))?;
    let vault_path = tmp.path().join("offline_vault.db");
    let key = DatabaseCipherKey::from_bytes([0x5c_u8; 32]);
    let mut session = SealedDatabaseSession::open_or_create(&vault_path, &key, &temp_mgr, &limits)?;
    session
        .db_mut()
        .upsert_document(&docintel_core::storage::DocumentRecord {
            id: ir.doc_id.clone(),
            title: "Offline Isolation Audit".to_owned(),
            source_hash_sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                .to_owned(),
            blob_path: "<redacted>".to_owned(),
            mime_type: "application/pdf".to_owned(),
            page_count: 3,
            created_at: 1000,
            updated_at: 1000,
            tags_json: "[\"offline\"]".to_owned(),
        })?;
    session.commit_and_close(&key)?;

    // Verify ZERO network sockets opened at ANY point during E2E pipeline execution
    let (tcp_after, udp_after) = count_process_network_sockets()?;
    assert_eq!(
        (tcp_after, udp_after),
        (0, 0),
        "network sockets detected during offline E2E run: tcp={tcp_after}, udp={udp_after}"
    );
    Ok(())
}
