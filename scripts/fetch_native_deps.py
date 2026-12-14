#!/usr/bin/env python3
"""Downloads and SHA-256 verifies pinned native PDFium and ONNX Runtime binaries for CI & local builds."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import pathlib
import platform
import shutil
import sys
import tarfile
import time
import urllib.error
import urllib.request
import zipfile

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
LOCK_PATH = REPO_ROOT / "native_deps.lock.json"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest().lower()


def resolve_host_platform() -> str:
    sys_name = platform.system().lower()
    machine = platform.machine().lower()
    if sys_name == "windows":
        return "windows-x86_64"
    if sys_name == "linux":
        return "linux-x86_64"
    if sys_name == "darwin":
        return "macos-arm64" if machine in ("arm64", "aarch64") else "macos-x86_64"
    raise RuntimeError(f"Unsupported host platform: {sys_name} / {machine}")


def candidate_urls(url: str) -> list[str]:
    urls = [url]
    maven_prefix = "https://repo1.maven.org/maven2/"
    if url.startswith(maven_prefix):
        urls.append("https://maven-central.storage-download.googleapis.com/maven2/" + url[len(maven_prefix) :])
    return urls


def download_and_verify(url: str, expected_sha256: str) -> bytes:
    retryable_codes = {429, 500, 502, 503, 504}
    last_err: Exception | None = None
    for cand in candidate_urls(url):
        if not cand.startswith("https://"):
            raise ValueError(f"Refusing non-HTTPS URL: {cand}")
        for attempt in range(1, 5):
            req = urllib.request.Request(cand, headers={"User-Agent": "docintel-ci-fetcher/1.0"})
            try:
                with urllib.request.urlopen(req, timeout=120) as resp:
                    data = resp.read()
                actual = sha256_bytes(data)
                if actual != expected_sha256.lower():
                    raise RuntimeError(
                        f"SHA-256 mismatch for {cand}: expected {expected_sha256}, got {actual}"
                    )
                return data
            except urllib.error.HTTPError as err:
                last_err = err
                if err.code not in retryable_codes or attempt == 4:
                    break
                retry_after = err.headers.get("Retry-After") if err.headers else None
                delay = min(float(retry_after), 30.0) if (retry_after and retry_after.isdigit()) else min(3.0 * (2 ** (attempt - 1)), 30.0)
                print(
                    f"[native_deps] HTTP {err.code} from {cand} (attempt {attempt}/4); retrying in {delay:.1f}s...",
                    file=sys.stderr,
                )
                time.sleep(delay)
            except urllib.error.URLError as err:
                last_err = err
                if attempt == 4:
                    break
                delay = min(3.0 * (2 ** (attempt - 1)), 30.0)
                print(
                    f"[native_deps] Network error from {cand} (attempt {attempt}/4): {err}; retrying in {delay:.1f}s...",
                    file=sys.stderr,
                )
                time.sleep(delay)
    raise RuntimeError(f"Failed downloading verified artifact from {url}: {last_err}")


def install_pdfium(lock: dict, plat: str, out_root: pathlib.Path) -> pathlib.Path:
    pdfium_key = "macos-universal" if plat.startswith("macos-") else plat
    spec = lock["artifacts"]["pdfium"]["targets"][pdfium_key]
    out_dir = out_root / pdfium_key
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / spec["filename"]
    if dest.is_file():
        print(f"[native_deps] Using cached {dest}")
        return dest

    tgz_bytes = download_and_verify(spec["url"], spec["sha256"])
    target_member = spec["archive_path"].lstrip("./")
    with tarfile.open(fileobj=io.BytesIO(tgz_bytes), mode="r:gz") as tf:
        for member in tf.getmembers():
            if not member.isfile():
                continue
            norm = member.name.lstrip("./")
            if norm == target_member or norm.endswith("/" + target_member):
                extracted = tf.extractfile(member)
                if extracted is None:
                    raise RuntimeError(f"Failed reading {member.name} from PDFium archive")
                payload = extracted.read()
                pinned_extracted = spec.get("extracted_sha256")
                if pinned_extracted and sha256_bytes(payload) != pinned_extracted.lower():
                    raise RuntimeError(f"Extracted PDFium SHA-256 mismatch for {dest}")
                dest.write_bytes(payload)
                print(f"[native_deps] Installed verified {dest} ({dest.stat().st_size} bytes)")
                return dest
    raise RuntimeError(f"Member '{target_member}' not found in {spec['url']}")


def install_onnxruntime(lock: dict, plat: str, out_root: pathlib.Path) -> pathlib.Path | None:
    spec = lock["artifacts"]["onnxruntime"]["targets"][plat]
    if not spec.get("url"):
        print(f"[native_deps] Skipping optional ORT dynamic binary for {plat} ({spec.get('status')})")
        return None

    out_dir = out_root / spec.get("output_subdir", plat)
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / spec["filename"]

    if dest.is_file():
        pinned_file_sha = spec.get("sha256")
        main_ok = not pinned_file_sha or sha256_bytes(dest.read_bytes()) == pinned_file_sha.lower()
        sidecar_name = spec.get("sidecar_filename")
        sidecar_sha = spec.get("sidecar_sha256")
        sidecar_ok = True
        if sidecar_name:
            sidecar_dest = out_dir / sidecar_name
            if not sidecar_dest.is_file():
                print(
                    f"[native_deps] Cached {dest} missing sidecar {sidecar_dest}; re-installing from pinned archive...",
                    file=sys.stderr,
                )
                sidecar_ok = False
            elif sidecar_sha and sha256_bytes(sidecar_dest.read_bytes()) != sidecar_sha.lower():
                raise RuntimeError(f"SHA-256 mismatch on existing sidecar {sidecar_dest}")
        if not main_ok:
            raise RuntimeError(f"SHA-256 mismatch on existing {dest}")
        if sidecar_ok:
            print(f"[native_deps] Using verified {dest}")
            return dest

    archive_bytes = download_and_verify(spec["url"], spec["archive_sha256"])

    # Android Maven AAR archive path extraction
    if spec["url"].endswith(".aar"):
        target_member = spec["archive_path"].lstrip("./")
        with zipfile.ZipFile(io.BytesIO(archive_bytes), "r") as zf:
            payload = zf.read(target_member)
        pinned_file_sha = spec.get("sha256")
        if pinned_file_sha and sha256_bytes(payload) != pinned_file_sha.lower():
            raise RuntimeError(f"Extracted SHA-256 mismatch for {dest}")
        dest.write_bytes(payload)
        print(f"[native_deps] Installed verified {dest} ({len(payload)} bytes)")
        return dest

    # Desktop PyPI wheel extraction
    installed_main = False
    with zipfile.ZipFile(io.BytesIO(archive_bytes), "r") as zf:
        for info in zf.infolist():
            if info.is_dir():
                continue
            name = info.filename.replace("\\", "/")
            if not name.startswith("onnxruntime/capi/"):
                continue
            base = name.rsplit("/", 1)[-1]
            if (
                base == spec["filename"]
                or base.startswith("libonnxruntime.so.")
                or (base.startswith("libonnxruntime.") and base.endswith(".dylib"))
            ):
                payload = zf.read(info)
                pinned_file_sha = spec.get("sha256")
                if pinned_file_sha and sha256_bytes(payload) != pinned_file_sha.lower():
                    raise RuntimeError(f"Extracted SHA-256 mismatch for {dest}")
                dest.write_bytes(payload)
                installed_main = True
                print(f"[native_deps] Installed verified {dest} ({len(payload)} bytes)")
            elif base.startswith("onnxruntime_providers_shared") or base.startswith(
                "libonnxruntime_providers_shared"
            ):
                sidecar_payload = zf.read(info)
                sidecar_sha = spec.get("sidecar_sha256")
                if sidecar_sha and sha256_bytes(sidecar_payload) != sidecar_sha.lower():
                    raise RuntimeError(f"Extracted sidecar SHA-256 mismatch for {base}")
                sidecar = out_dir / base
                sidecar.write_bytes(sidecar_payload)
                print(f"[native_deps] Installed verified sidecar {sidecar}")

    if not installed_main:
        raise RuntimeError(f"Could not locate {spec['filename']} inside {spec['url']}")
    return dest


def stage_android_jni_libs(
    abi: str,
    pdfium_path: pathlib.Path,
    ort_path: pathlib.Path | None,
) -> None:
    jni_dir = REPO_ROOT / "app" / "android" / "app" / "src" / "main" / "jniLibs" / abi
    jni_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(pdfium_path, jni_dir / pdfium_path.name)
    if ort_path is not None:
        shutil.copy2(ort_path, jni_dir / ort_path.name)
    print(f"[native_deps] Staged Android jniLibs into {jni_dir}")


def validate_lockfile(lock: dict) -> None:
    for pkg in ("pdfium", "onnxruntime"):
        targets = lock["artifacts"][pkg]["targets"]
        for name, spec in targets.items():
            for digest_key in ("sha256", "archive_sha256", "extracted_sha256", "sidecar_sha256"):
                digest = spec.get(digest_key)
                if digest is not None:
                    norm = str(digest).lower()
                    if len(norm) != 64 or not all(c in "0123456789abcdef" for c in norm):
                        raise RuntimeError(f"{pkg}.{name}.{digest_key} is not a 64-char hex SHA-256: {digest!r}")
            if spec.get("status") == "PINNED_VERIFIED":
                has_digest = bool(spec.get("sha256") or spec.get("archive_sha256"))
                if not spec.get("url") or not has_digest:
                    raise RuntimeError(f"{pkg}.{name} marked PINNED_VERIFIED without url+sha256")
                if pkg == "onnxruntime" and not spec.get("sha256"):
                    raise RuntimeError(f"onnxruntime.{name} must pin extracted file sha256")
    print(f"[native_deps] Lockfile schema & digests valid ({LOCK_PATH})")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--platform",
        default="auto",
        choices=[
            "auto",
            "windows-x86_64",
            "linux-x86_64",
            "macos-arm64",
            "macos-x86_64",
            "android-arm64-v8a",
            "android-x86_64",
            "android-all",
            "ios-arm64",
        ],
        help="Target platform subdir to populate under native_libs/",
    )
    parser.add_argument(
        "--check-lock",
        action="store_true",
        help="Validate native_deps.lock.json without downloading missing archives",
    )
    args = parser.parse_args()

    lock = json.loads(LOCK_PATH.read_text(encoding="utf-8"))
    validate_lockfile(lock)
    if args.check_lock:
        return 0

    out_root = REPO_ROOT / "native_libs"
    platforms = (
        ["android-arm64-v8a", "android-x86_64"]
        if args.platform == "android-all"
        else [resolve_host_platform() if args.platform == "auto" else args.platform]
    )
    for plat in platforms:
        pdfium_path = install_pdfium(lock, plat, out_root)
        ort_path = install_onnxruntime(lock, plat, out_root)
        if plat == "android-arm64-v8a":
            stage_android_jni_libs("arm64-v8a", pdfium_path, ort_path)
        elif plat == "android-x86_64":
            stage_android_jni_libs("x86_64", pdfium_path, ort_path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
