#!/usr/bin/env bash
# Stage verified native FFI, PDFium, and ONNX Runtime artifacts into macOS/iOS app bundles
# (`REQ-PLAT-002`, `REQ-PLAT-005`, Subphase `v2-6.1.1`).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

PLATFORM=""
APP_BUNDLE=""
CONFIG="${CONFIGURATION:-Release}"
STRICT=0
VERIFY_IOS_ARCHIVE=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --platform)
      PLATFORM="${2:-}"
      shift 2
      ;;
    --app-bundle)
      APP_BUNDLE="${2:-}"
      shift 2
      ;;
    --configuration)
      CONFIG="${2:-}"
      shift 2
      ;;
    --strict)
      STRICT=1
      shift
      ;;
    --verify-ios-archive)
      VERIFY_IOS_ARCHIVE="${2:-}"
      shift 2
      ;;
    *)
      echo "[stage_apple_frameworks] Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

verify_ios_archive_bundle() {
  local archive="$1"
  local runner_app="${archive}/Products/Applications/Runner.app"
  local runner_bin="${runner_app}/Runner"
  local pdfium_fw_bin="${runner_app}/Frameworks/pdfium.framework/pdfium"

  if [[ ! -d "${runner_app}" ]]; then
    echo "[stage_apple_frameworks] ERROR: Runner.app missing in ${archive}" >&2
    exit 1
  fi
  if [[ ! -f "${pdfium_fw_bin}" ]]; then
    echo "[stage_apple_frameworks] ERROR: Missing embedded iOS framework binary ${pdfium_fw_bin}" >&2
    exit 1
  fi
  if command -v nm >/dev/null 2>&1; then
    if ! nm -g "${runner_bin}" 2>/dev/null | grep -q "frb_get_rust_content_hash"; then
      echo "[stage_apple_frameworks] ERROR: Static FFI symbol frb_get_rust_content_hash not linked into ${runner_bin}" >&2
      exit 1
    fi
  fi
  echo "[stage_apple_frameworks] Verified iOS archive bundle (${runner_app})"
}

if [[ -n "${VERIFY_IOS_ARCHIVE}" ]]; then
  verify_ios_archive_bundle "${VERIFY_IOS_ARCHIVE}"
  exit 0
fi

# Determine bundle Frameworks destination (either Xcode env vars or explicit --app-bundle).
resolve_frameworks_dir() {
  if [[ -n "${APP_BUNDLE}" ]]; then
    if [[ "${PLATFORM}" == "macos" ]]; then
      echo "${APP_BUNDLE}/Contents/Frameworks"
    else
      echo "${APP_BUNDLE}/Frameworks"
    fi
    return
  fi
  if [[ -n "${TARGET_BUILD_DIR:-}" && -n "${FRAMEWORKS_FOLDER_PATH:-}" ]]; then
    echo "${TARGET_BUILD_DIR}/${FRAMEWORKS_FOLDER_PATH}"
    return
  fi
  echo ""
}

FRAMEWORKS_DIR="$(resolve_frameworks_dir)"
if [[ -z "${FRAMEWORKS_DIR}" ]]; then
  echo "[stage_apple_frameworks] ERROR: Provide --app-bundle or invoke from Xcode build phase." >&2
  exit 1
fi
mkdir -p "${FRAMEWORKS_DIR}"

sign_macho_if_needed() {
  local target="$1"
  if [[ "${CODE_SIGNING_ALLOWED:-YES}" == "NO" ]]; then
    return
  fi
  if [[ -n "${EXPANDED_CODE_SIGN_IDENTITY:-}" && "${EXPANDED_CODE_SIGN_IDENTITY}" != "-" ]]; then
    codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY}" --timestamp=none "${target}"
  fi
}

stage_macos() {
  local cfg_lower
  cfg_lower="$(printf '%s' "${CONFIG}" | tr '[:upper:]' '[:lower:]')"
  local profile_dir="release"
  if [[ "${cfg_lower}" == "debug" ]]; then
    profile_dir="debug"
  fi

  local ffi_candidates=(
    "${REPO_ROOT}/target/${profile_dir}/libdocintel_ffi.dylib"
    "${REPO_ROOT}/target/aarch64-apple-darwin/${profile_dir}/libdocintel_ffi.dylib"
    "${REPO_ROOT}/target/x86_64-apple-darwin/${profile_dir}/libdocintel_ffi.dylib"
    "${REPO_ROOT}/target/release/libdocintel_ffi.dylib"
    "${REPO_ROOT}/target/debug/libdocintel_ffi.dylib"
  )
  local ffi_src=""
  for c in "${ffi_candidates[@]}"; do
    if [[ -f "${c}" ]]; then
      ffi_src="${c}"
      break
    fi
  done

  if [[ -z "${ffi_src}" ]]; then
    if [[ "${STRICT}" -eq 1 ]]; then
      echo "[stage_apple_frameworks] ERROR: libdocintel_ffi.dylib not found for macOS (${profile_dir})." >&2
      exit 1
    fi
    echo "[stage_apple_frameworks] WARN: libdocintel_ffi.dylib not built yet; skipping macOS FFI embed."
  else
    local ffi_dst="${FRAMEWORKS_DIR}/libdocintel_ffi.dylib"
    cp -f "${ffi_src}" "${ffi_dst}"
    chmod +x "${ffi_dst}"
    install_name_tool -id "@rpath/libdocintel_ffi.dylib" "${ffi_dst}" 2>/dev/null || true
    sign_macho_if_needed "${ffi_dst}"
    echo "[stage_apple_frameworks] Embedded ${ffi_dst}"
  fi

  local native_dir="${REPO_ROOT}/native_libs/macos-universal"
  local pdfium_src="${native_dir}/libpdfium.dylib"
  if [[ ! -f "${pdfium_src}" ]]; then
    if [[ "${STRICT}" -eq 1 ]]; then
      echo "[stage_apple_frameworks] ERROR: Missing pinned macOS PDFium at ${pdfium_src}" >&2
      exit 1
    fi
    echo "[stage_apple_frameworks] WARN: ${pdfium_src} not present; run scripts/fetch_native_deps.py --platform macos-arm64."
  else
    local pdfium_dst="${FRAMEWORKS_DIR}/libpdfium.dylib"
    cp -f "${pdfium_src}" "${pdfium_dst}"
    chmod +x "${pdfium_dst}"
    install_name_tool -id "@rpath/libpdfium.dylib" "${pdfium_dst}" 2>/dev/null || true
    sign_macho_if_needed "${pdfium_dst}"
    echo "[stage_apple_frameworks] Embedded ${pdfium_dst}"
  fi

  if [[ -d "${native_dir}" ]]; then
    for ort_lib in "${native_dir}"/libonnxruntime*.dylib; do
      [[ -e "${ort_lib}" ]] || continue
      local base
      base="$(basename "${ort_lib}")"
      local ort_dst="${FRAMEWORKS_DIR}/${base}"
      cp -f "${ort_lib}" "${ort_dst}"
      chmod +x "${ort_dst}"
      install_name_tool -id "@rpath/${base}" "${ort_dst}" 2>/dev/null || true
      sign_macho_if_needed "${ort_dst}"
      echo "[stage_apple_frameworks] Embedded optional ${ort_dst}"
    done
  fi
}

stage_ios() {
  if [[ "${PLATFORM_NAME:-iphoneos}" == "iphonesimulator" ]]; then
    echo "[stage_apple_frameworks] Simulator build detected; skipping device-only arm64 PDFium framework embed."
    return
  fi

  local pdfium_src="${REPO_ROOT}/native_libs/ios-arm64/libpdfium.dylib"
  if [[ ! -f "${pdfium_src}" ]]; then
    if [[ "${STRICT}" -eq 1 ]]; then
      echo "[stage_apple_frameworks] ERROR: Missing pinned iOS PDFium at ${pdfium_src}" >&2
      exit 1
    fi
    echo "[stage_apple_frameworks] WARN: ${pdfium_src} not present; run scripts/fetch_native_deps.py --platform ios-arm64."
    return
  fi

  local fw_dir="${FRAMEWORKS_DIR}/pdfium.framework"
  mkdir -p "${fw_dir}"
  cp -f "${pdfium_src}" "${fw_dir}/pdfium"
  chmod +x "${fw_dir}/pdfium"
  install_name_tool -id "@rpath/pdfium.framework/pdfium" "${fw_dir}/pdfium" 2>/dev/null || true

  cat > "${fw_dir}/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>pdfium</string>
  <key>CFBundleIdentifier</key>
  <string>org.chromium.pdfium</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>pdfium</string>
  <key>CFBundlePackageType</key>
  <string>FMWK</string>
  <key>CFBundleShortVersionString</key>
  <string>1.0</string>
  <key>CFBundleVersion</key>
  <string>8206</string>
  <key>MinimumOSVersion</key>
  <string>15.0</string>
  <key>CFBundleSupportedPlatforms</key>
  <array>
    <string>iPhoneOS</string>
  </array>
</dict>
</plist>
PLIST
  sign_macho_if_needed "${fw_dir}"
  echo "[stage_apple_frameworks] Embedded iOS framework ${fw_dir}"
}

case "${PLATFORM}" in
  macos)
    stage_macos
    ;;
  ios)
    stage_ios
    ;;
  *)
    echo "[stage_apple_frameworks] ERROR: Unsupported --platform '${PLATFORM}' (expected macos|ios)" >&2
    exit 2
    ;;
esac
