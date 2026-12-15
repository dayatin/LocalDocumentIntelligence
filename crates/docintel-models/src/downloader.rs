//! Opt-in resumable HTTPS model downloader isolated strictly inside `docintel-models` (`REQ-AI-005`).
//!
//! Enforces Offline Lock (`offline_lock_enabled`), explicit opt-in consent
//! (`user_opt_in_confirmed`), HTTPS scheme checks, `.part` HTTP Range (`206 Partial Content`)
//! resume semantics, bounded artifact sizes, and SHA-256 staging verification before promotion.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::Agent;

use crate::registry::LocalModelCatalog;
use crate::types::{
    validate_download_url, DownloadPolicy, DownloadProgress, InstallSource, InstalledModelRecord,
    ModelFileEntry, ModelPackageManifest,
};

const DOWNLOAD_CHUNK_BYTES: usize = 32 * 1024;
const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;

/// Zero-document-access, opt-in HTTPS model & language-pack downloader backed by `ureq`.
pub struct OptInHttpsDownloader {
    agent: Agent,
}

impl OptInHttpsDownloader {
    /// Constructs a new [`OptInHttpsDownloader`] using OS native TLS verification and configured timeouts.
    pub fn new(policy: &DownloadPolicy) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = ureq::config::Config::builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_millis(
                policy.connect_timeout_ms.max(500),
            )))
            .timeout_recv_body(Some(Duration::from_millis(
                policy.read_timeout_ms.max(1000),
            )))
            .build();
        Self {
            agent: Agent::new_with_config(config),
        }
    }

    /// Validates that `policy` and `url` permit a user-initiated remote download BEFORE opening any socket.
    pub fn ensure_download_permitted(url: &str, policy: &DownloadPolicy) -> DocIntelResult<()> {
        if policy.offline_lock_enabled {
            return Err(DocIntelError::invalid_input(
                "OFFLINE_LOCK_ACTIVE",
                "Offline Lock is enabled; optional model downloads are blocked",
            ));
        }
        if !policy.user_opt_in_confirmed {
            return Err(DocIntelError::invalid_input(
                "DOWNLOAD_OPT_IN_REQUIRED",
                "remote model downloads require explicit user opt-in confirmation",
            ));
        }
        validate_download_url(url, policy.require_https)
    }

    /// Fetches a signed/checksummed `manifest.json` from `manifest_url`, resumably downloads every
    /// declared file into persistent staging (`<root>/staging/<package_id>-<version>/`), verifies
    /// SHA-256 digests, and atomically promotes the package into `catalog`.
    pub fn download_manifest_and_package(
        &self,
        catalog: &LocalModelCatalog,
        manifest_url: &str,
        policy: &DownloadPolicy,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(DownloadProgress),
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("https_manifest_fetch_start")?;
        Self::ensure_download_permitted(manifest_url, policy)?;

        let manifest_json = self.fetch_manifest_json(manifest_url, policy, cancel)?;
        let mut manifest = ModelPackageManifest::from_json_str(&manifest_json)?;

        // Resolve relative artifact URLs or require explicit download URLs.
        for file in &mut manifest.files {
            if file.download_url.is_none() {
                file.download_url = Some(resolve_sibling_url(manifest_url, &file.relative_path)?);
            }
        }
        manifest.validate(policy.require_https, policy.max_artifact_bytes)?;

        self.download_package_from_manifest(catalog, &manifest, policy, cancel, on_progress)
    }

    /// Downloads (or resumes from `.part` staging files) all files declared in `manifest`, verifies
    /// SHA-256 checksums, and promotes into `catalog`.
    pub fn download_package_from_manifest(
        &self,
        catalog: &LocalModelCatalog,
        manifest: &ModelPackageManifest,
        policy: &DownloadPolicy,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(DownloadProgress),
    ) -> DocIntelResult<InstalledModelRecord> {
        cancel.check("https_package_start")?;
        manifest.validate(policy.require_https, policy.max_artifact_bytes)?;

        if policy.offline_lock_enabled {
            return Err(DocIntelError::invalid_input(
                "OFFLINE_LOCK_ACTIVE",
                "Offline Lock is enabled; optional model downloads are blocked",
            ));
        }
        if !policy.user_opt_in_confirmed {
            return Err(DocIntelError::invalid_input(
                "DOWNLOAD_OPT_IN_REQUIRED",
                "remote model downloads require explicit user opt-in confirmation",
            ));
        }
        let _ = catalog.verify_manifest_signature(manifest, policy.require_signed_manifest)?;

        let pkg_stage_dir = catalog
            .staging_root()
            .join(format!("{}-{}", manifest.package_id, manifest.version));
        fs::create_dir_all(&pkg_stage_dir).map_err(|_| DocIntelError::IoFailure {
            code: "DOWNLOAD_STAGE_MKDIR".to_string(),
        })?;

        for entry in &manifest.files {
            cancel.check("https_artifact_loop")?;
            let url = entry.download_url.as_deref().ok_or_else(|| {
                DocIntelError::invalid_input(
                    "MISSING_DOWNLOAD_URL",
                    format!(
                        "manifest file '{}' has no download_url",
                        entry.relative_path
                    ),
                )
            })?;
            self.download_entry_resumable(
                &manifest.package_id,
                &pkg_stage_dir,
                entry,
                url,
                policy,
                cancel,
                on_progress,
            )?;
        }

        let record = catalog.install_from_staged_dir(
            manifest,
            &pkg_stage_dir,
            InstallSource::OptInHttpsDownload,
            policy.require_signed_manifest,
            cancel,
        )?;

        // Clean persistent staging directory after successful atomic promotion.
        let _ = fs::remove_dir_all(&pkg_stage_dir);
        Ok(record)
    }

    fn fetch_manifest_json(
        &self,
        manifest_url: &str,
        policy: &DownloadPolicy,
        cancel: &CancelToken,
    ) -> DocIntelResult<String> {
        Self::ensure_download_permitted(manifest_url, policy)?;
        cancel.check("https_manifest_connect")?;

        let mut resp =
            self.agent
                .get(manifest_url)
                .call()
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "models".to_string(),
                    code: "HTTPS_MANIFEST_FAILED".to_string(),
                    detail: format!("failed fetching manifest: {err}"),
                })?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "HTTPS_MANIFEST_STATUS".to_string(),
                detail: format!("manifest fetch returned HTTP {status}"),
            });
        }

        let mut buf = Vec::new();
        let mut reader = resp
            .body_mut()
            .as_reader()
            .take((MAX_MANIFEST_BYTES + 1) as u64);
        reader
            .read_to_end(&mut buf)
            .map_err(|err| DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "HTTPS_MANIFEST_READ".to_string(),
                detail: err.to_string(),
            })?;
        if buf.len() > MAX_MANIFEST_BYTES {
            return Err(DocIntelError::limit_exceeded(
                "max_manifest_bytes",
                buf.len() as u64,
                MAX_MANIFEST_BYTES as u64,
            ));
        }
        String::from_utf8(buf).map_err(|_| {
            DocIntelError::invalid_input(
                "INVALID_MANIFEST_UTF8",
                "remote model manifest is not valid UTF-8",
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn download_entry_resumable(
        &self,
        package_id: &str,
        stage_dir: &Path,
        entry: &ModelFileEntry,
        url: &str,
        policy: &DownloadPolicy,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(DownloadProgress),
    ) -> DocIntelResult<()> {
        Self::ensure_download_permitted(url, policy)?;
        let final_path = stage_dir.join(&entry.relative_path);
        if final_path.is_file() {
            if let Ok(existing_len) = crate::types::sha256_file_streaming(
                package_id,
                &final_path,
                &entry.sha256,
                policy.max_artifact_bytes,
            ) {
                if existing_len == entry.size_bytes {
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&final_path);
        }

        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).map_err(|_| DocIntelError::IoFailure {
                code: "DOWNLOAD_PARENT_MKDIR".to_string(),
            })?;
        }
        let part_path = part_file_path(&final_path);
        let mut existing_bytes = fs::metadata(&part_path)
            .map(|m| if m.is_file() { m.len() } else { 0 })
            .unwrap_or(0);

        if existing_bytes > entry.size_bytes || existing_bytes > policy.max_artifact_bytes {
            let _ = fs::remove_file(&part_path);
            existing_bytes = 0;
        }

        if existing_bytes == entry.size_bytes {
            on_progress(DownloadProgress {
                package_id: package_id.to_string(),
                file_rel_path: entry.relative_path.clone(),
                bytes_downloaded: existing_bytes,
                total_bytes: Some(entry.size_bytes),
                resumed_from_bytes: existing_bytes,
            });
            fs::rename(&part_path, &final_path).map_err(|_| DocIntelError::IoFailure {
                code: "DOWNLOAD_PART_PROMOTE".to_string(),
            })?;
            return Ok(());
        }

        cancel.check("https_connect")?;
        let mut req = self.agent.get(url);
        if existing_bytes > 0 {
            req = req.header("Range", &format!("bytes={existing_bytes}-"));
        }

        let mut resp = req.call().map_err(|err| DocIntelError::EngineFailure {
            subsystem: "models".to_string(),
            code: "HTTPS_DOWNLOAD_CONNECT".to_string(),
            detail: format!("model download connection error: {err}"),
        })?;

        let status = resp.status().as_u16();
        let (mut writer, mut total_written, resumed_from_bytes) = match status {
            206 => {
                // Verify Content-Range acknowledges our requested byte offset before appending.
                let valid_range = resp
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|cr| parse_content_range_start(cr) == Some(existing_bytes));
                if !valid_range {
                    return Err(DocIntelError::EngineFailure {
                        subsystem: "models".to_string(),
                        code: "HTTPS_RANGE_MISMATCH".to_string(),
                        detail: "HTTP 206 Content-Range offset mismatch".to_string(),
                    });
                }
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&part_path)
                    .map_err(|_| DocIntelError::IoFailure {
                        code: "DOWNLOAD_PART_APPEND".to_string(),
                    })?;
                (file, existing_bytes, existing_bytes)
            }
            200 => {
                let file = File::create(&part_path).map_err(|_| DocIntelError::IoFailure {
                    code: "DOWNLOAD_PART_CREATE".to_string(),
                })?;
                (file, 0u64, 0u64)
            }
            416 => {
                return Err(DocIntelError::EngineFailure {
                    subsystem: "models".to_string(),
                    code: "HTTPS_RANGE_UNSATISFIABLE".to_string(),
                    detail: "server returned 416 Range Not Satisfiable".to_string(),
                });
            }
            other => {
                return Err(DocIntelError::EngineFailure {
                    subsystem: "models".to_string(),
                    code: "HTTPS_DOWNLOAD_STATUS".to_string(),
                    detail: format!("remote server returned HTTP {other}"),
                });
            }
        };

        let mut chunk = [0u8; DOWNLOAD_CHUNK_BYTES];
        let mut body_reader = resp.body_mut().as_reader();

        loop {
            if let Err(err) = cancel.check("https_download_chunk") {
                let _ = writer.flush();
                let _ = writer.sync_all();
                return Err(err);
            }
            let n = match body_reader.read(&mut chunk) {
                Ok(n) => n,
                Err(err) => {
                    let _ = writer.flush();
                    let _ = writer.sync_all();
                    return Err(DocIntelError::EngineFailure {
                        subsystem: "models".to_string(),
                        code: "HTTPS_STREAM_INTERRUPTED".to_string(),
                        detail: err.to_string(),
                    });
                }
            };
            if n == 0 {
                break;
            }
            let next_total = total_written.saturating_add(n as u64);
            if next_total > policy.max_artifact_bytes || next_total > entry.size_bytes {
                return Err(DocIntelError::limit_exceeded(
                    "max_model_artifact_bytes",
                    next_total,
                    entry.size_bytes.min(policy.max_artifact_bytes),
                ));
            }
            writer
                .write_all(&chunk[..n])
                .map_err(|_| DocIntelError::IoFailure {
                    code: "DOWNLOAD_PART_WRITE".to_string(),
                })?;
            total_written = next_total;
            on_progress(DownloadProgress {
                package_id: package_id.to_string(),
                file_rel_path: entry.relative_path.clone(),
                bytes_downloaded: total_written,
                total_bytes: Some(entry.size_bytes),
                resumed_from_bytes,
            });
        }

        writer.sync_all().map_err(|_| DocIntelError::IoFailure {
            code: "DOWNLOAD_PART_SYNC".to_string(),
        })?;
        drop(writer);

        if total_written != entry.size_bytes {
            // Preserve partial `.part` file so a subsequent retry resumes seamlessly!
            return Err(DocIntelError::EngineFailure {
                subsystem: "models".to_string(),
                code: "HTTPS_DOWNLOAD_INCOMPLETE".to_string(),
                detail: format!(
                    "expected {} bytes, received {} bytes (partial file saved for resume)",
                    entry.size_bytes, total_written
                ),
            });
        }

        fs::rename(&part_path, &final_path).map_err(|_| DocIntelError::IoFailure {
            code: "DOWNLOAD_PART_PROMOTE".to_string(),
        })?;
        Ok(())
    }
}

fn part_file_path(final_path: &Path) -> PathBuf {
    let mut name = final_path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    final_path.with_file_name(name)
}

fn parse_content_range_start(header_val: &str) -> Option<u64> {
    let trimmed = header_val.trim();
    let rest = trimmed.strip_prefix("bytes ")?;
    let (start_str, _) = rest.split_once('-')?;
    start_str.trim().parse::<u64>().ok()
}

fn resolve_sibling_url(manifest_url: &str, relative_path: &str) -> DocIntelResult<String> {
    if let Some((base, _)) = manifest_url.rsplit_once('/') {
        let rel = relative_path.trim_start_matches('/');
        Ok(format!("{base}/{rel}"))
    } else {
        Err(DocIntelError::invalid_input(
            "INVALID_MANIFEST_BASE_URL",
            "cannot resolve sibling artifact URL from manifest URL",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{sha256_bytes, ModelPackageKind, ModelPackageTier};
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;
    use tempfile::tempdir;

    #[test]
    fn offline_lock_and_missing_opt_in_block_downloads_before_any_socket() -> DocIntelResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| DocIntelError::IoFailure {
            code: "BIND".into(),
        })?;
        let addr = listener
            .local_addr()
            .map_err(|_| DocIntelError::IoFailure {
                code: "ADDR".into(),
            })?;
        listener
            .set_nonblocking(true)
            .map_err(|_| DocIntelError::IoFailure {
                code: "NONBLOCK".into(),
            })?;

        let catalog_dir = tempdir().map_err(|_| DocIntelError::IoFailure { code: "TMP".into() })?;
        let catalog = LocalModelCatalog::open(catalog_dir.path())?;
        let url = format!("http://{addr}/manifest.json");

        // 1. Offline Lock active blocks immediately with 0 sockets opened.
        let policy_locked = DownloadPolicy {
            offline_lock_enabled: true,
            user_opt_in_confirmed: true,
            require_https: false,
            ..DownloadPolicy::default()
        };
        let downloader = OptInHttpsDownloader::new(&policy_locked);
        let cancel = CancelToken::new();
        let res_locked = downloader.download_manifest_and_package(
            &catalog,
            &url,
            &policy_locked,
            &cancel,
            &mut |_| {},
        );
        assert!(matches!(
            res_locked,
            Err(DocIntelError::InvalidInput { ref code, .. }) if code == "OFFLINE_LOCK_ACTIVE"
        ));

        // 2. Missing explicit user opt-in also blocks before connecting.
        let policy_no_consent = DownloadPolicy {
            offline_lock_enabled: false,
            user_opt_in_confirmed: false,
            require_https: false,
            ..DownloadPolicy::default()
        };
        let res_no_consent = downloader.download_manifest_and_package(
            &catalog,
            &url,
            &policy_no_consent,
            &cancel,
            &mut |_| {},
        );
        assert!(matches!(
            res_no_consent,
            Err(DocIntelError::InvalidInput { ref code, .. }) if code == "DOWNLOAD_OPT_IN_REQUIRED"
        ));

        // Confirm zero TCP connections ever hit the listener.
        assert!(listener.accept().is_err());

        // 3. Plaintext HTTP is rejected when `require_https == true` (production default).
        let prod_policy = DownloadPolicy {
            offline_lock_enabled: false,
            user_opt_in_confirmed: true,
            require_https: true,
            ..DownloadPolicy::default()
        };
        assert!(matches!(
            OptInHttpsDownloader::ensure_download_permitted("http://example.com/model.onnx", &prod_policy),
            Err(DocIntelError::InvalidInput { ref code, .. }) if code == "INSECURE_URL_REJECTED"
        ));
        Ok(())
    }

    #[test]
    fn resumable_opt_in_download_recovers_from_midstream_drop_and_verifies_sha256(
    ) -> DocIntelResult<()> {
        let payload: Vec<u8> = (0..(128 * 1024))
            .map(|i| ((i * 31 + 7) % 251) as u8)
            .collect();
        let split_at = 48 * 1024;
        let expected_sha = sha256_bytes(&payload);

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| DocIntelError::IoFailure {
            code: "BIND".into(),
        })?;
        let addr = listener
            .local_addr()
            .map_err(|_| DocIntelError::IoFailure {
                code: "ADDR".into(),
            })?;
        let hits = Arc::new(AtomicUsize::new(0));
        let saw_range = Arc::new(AtomicUsize::new(0));

        let payload_srv = payload.clone();
        let hits_srv = Arc::clone(&hits);
        let saw_range_srv = Arc::clone(&saw_range);
        let expected_sha_srv = expected_sha.clone();

        let seed_srv = [0x24u8; 32];
        let seed_cli = seed_srv;
        let pub_hex_cli = crate::signing::verifying_key_hex_from_seed(&seed_cli);

        let server = thread::spawn(move || {
            let mut manifest = ModelPackageManifest {
                schema_version: 1,
                package_id: "resumable-test-model".to_string(),
                version: "1.0.0".to_string(),
                kind: ModelPackageKind::OcrBundle,
                tier: ModelPackageTier::Tiny,
                license: "Apache-2.0".to_string(),
                languages: vec!["en".to_string()],
                files: vec![ModelFileEntry {
                    relative_path: "model.onnx".to_string(),
                    sha256: expected_sha_srv,
                    size_bytes: payload_srv.len() as u64,
                    download_url: Some(format!("http://{addr}/model.onnx")),
                }],
                signer_key_id: None,
                signature_hex: None,
            };
            let _ = crate::signing::sign_manifest_with_seed(&mut manifest, "release-1", &seed_srv);
            let manifest_body = serde_json::to_vec(&manifest).unwrap_or_default();

            // Handle 3 HTTP requests: manifest (#1), interrupted model (#2), resumed Range model (#3).
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(match stream.try_clone() {
                    Ok(s) => s,
                    Err(_) => break,
                });
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    break;
                }
                let mut range_start: Option<usize> = None;
                loop {
                    let mut hdr = String::new();
                    if reader.read_line(&mut hdr).is_err() || hdr.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = hdr.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("range") {
                            if let Some(s) = v.trim().strip_prefix("bytes=") {
                                if let Some((a, _)) = s.split_once('-') {
                                    range_start = a.trim().parse::<usize>().ok();
                                }
                            }
                        }
                    }
                }

                if req_line.contains("/manifest.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        manifest_body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&manifest_body);
                } else {
                    let hit = hits_srv.fetch_add(1, Ordering::AcqRel);
                    if hit == 0 {
                        // First attempt: claim full length, send only first 48 KiB, then drop socket cleanly!
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_srv.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&payload_srv[..split_at]);
                        let _ = stream.flush();
                    } else if let Some(offset) = range_start {
                        saw_range_srv.store(offset, Ordering::Release);
                        let tail = &payload_srv[offset..];
                        let total = payload_srv.len();
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {offset}-{}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            total - 1,
                            tail.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(tail);
                    }
                }
            }
        });

        let work = tempdir().map_err(|_| DocIntelError::IoFailure { code: "TMP".into() })?;
        let mut keyring = crate::signing::TrustedKeyring::new();
        keyring.add_key_hex("release-1", &pub_hex_cli)?;
        let catalog = LocalModelCatalog::open_strict(work.path(), keyring)?;
        let opt_in_policy = DownloadPolicy {
            offline_lock_enabled: false,
            user_opt_in_confirmed: true,
            require_https: false,
            require_signed_manifest: true,
            ..DownloadPolicy::default()
        };
        let downloader = OptInHttpsDownloader::new(&opt_in_policy);
        let cancel = CancelToken::new();

        // Attempt 1 fetches manifest + partial model (drops at 48 KiB), saving `.part`.
        let first_err = downloader.download_manifest_and_package(
            &catalog,
            &format!("http://{addr}/manifest.json"),
            &opt_in_policy,
            &cancel,
            &mut |_| {},
        );
        assert!(matches!(
            first_err,
            Err(DocIntelError::EngineFailure { ref code, .. })
                if code == "HTTPS_STREAM_INTERRUPTED" || code == "HTTPS_DOWNLOAD_INCOMPLETE"
        ));

        let mut manifest = ModelPackageManifest {
            schema_version: 1,
            package_id: "resumable-test-model".to_string(),
            version: "1.0.0".to_string(),
            kind: ModelPackageKind::OcrBundle,
            tier: ModelPackageTier::Tiny,
            license: "Apache-2.0".to_string(),
            languages: vec!["en".to_string()],
            files: vec![ModelFileEntry {
                relative_path: "model.onnx".to_string(),
                sha256: expected_sha.clone(),
                size_bytes: payload.len() as u64,
                download_url: Some(format!("http://{addr}/model.onnx")),
            }],
            signer_key_id: None,
            signature_hex: None,
        };
        crate::signing::sign_manifest_with_seed(&mut manifest, "release-1", &seed_cli)?;

        // Attempt 2 sends `Range: bytes=49152-` and resumes cleanly without re-downloading!
        let mut progress_events = Vec::new();
        let installed = downloader.download_package_from_manifest(
            &catalog,
            &manifest,
            &opt_in_policy,
            &cancel,
            &mut |p| progress_events.push(p),
        )?;
        assert!(installed.signature_verified);
        assert_eq!(installed.signer_key_id.as_deref(), Some("release-1"));

        let _ = server.join();
        assert_eq!(saw_range.load(Ordering::Acquire), split_at);
        assert!(progress_events
            .iter()
            .any(|p| p.resumed_from_bytes == split_at as u64));
        assert_eq!(installed.source, InstallSource::OptInHttpsDownload);
        assert_eq!(installed.total_bytes, payload.len() as u64);

        let disk_bytes = fs::read(installed.install_dir.join("model.onnx")).map_err(|_| {
            DocIntelError::IoFailure {
                code: "READ".into(),
            }
        })?;
        assert_eq!(disk_bytes, payload);
        Ok(())
    }
}
