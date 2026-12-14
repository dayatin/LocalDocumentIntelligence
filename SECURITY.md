# Security Policy & Threat Model (`SECURITY.md`)

**Baseline Audit:** [docs/audit/0.1.3-dependency-licensing-security-audit.md](docs/audit/0.1.3-dependency-licensing-security-audit.md)

## 1. Reporting a Vulnerability

Please report security or privacy vulnerabilities privately via **GitHub Security Advisories** (see `.github/ISSUE_TEMPLATE/config.yml`). Do **not** disclose unpatched parser, FFI, or privacy bypasses in public issues.

## 2. Threat Model & Mandatory Controls

| Threat Vector | Architectural Control | Enforcement |
|---|---|---|
| **Document-Data Egress** | Processing, orchestration, storage, and FFI crates have zero network dependencies. | `cargo-deny` ban list + Linux `unshare -n` (`verify_offline_isolation.sh`) & Win32 socket audit (`verify_offline_isolation.ps1`) |
| **Malicious PDFs / Decompression Bombs / Zip Slip** | `ResourceLimits` enforced before decoding (max image dimensions/pixels, archive byte/ratio caps, PDF nesting/size caps, canonicalized paths). | `docintel-types::ResourceLimits` + malicious test corpus (`2.1.1`, `3.1.1`, `8.5.1`) |
| **Native C/C++ FFI Crashes / Memory Safety** | Minimal audited `unsafe` wrappers around PDFium/ONNX Runtime/optional OpenCV; `std::panic::catch_unwind` at every FFI boundary. | `docintel-ffi` panic tests + `clippy` |
| **Tampered Models / Updates** | HTTPS-only downloads in isolated `docintel-models`; Ed25519 signature + SHA-256 checksum verified in staging before atomic install + rollback. | `docintel-models` tamper-rejection tests (`6.6.1`) |
| **Local Data-at-Rest / Temp Leaks** | App-private directories, RAII temp cleanup, AES-256-GCM `SealedDatabaseSession` (`ADR-010`) + optional SQLCipher hooks, log & error redaction. | `docintel-storage` & `security_threat_audit` (`1.5.2`, `1.6.1`, `8.5.1`, `10.5.1`) |
| **Supply-Chain & Copyleft Drift** | Lockfiles (`Cargo.lock`, `pubspec.lock`), `native_deps.lock.json` SHA-256 pinning, Tier 1–3 license policy, CycloneDX/SPDX SBOMs. | `cargo-deny` + CI SBOM job (`9.4.1`) |
