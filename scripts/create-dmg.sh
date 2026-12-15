#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="RustNotes"
DIST_DIR="${ROOT_DIR}/dist"
APP_BUNDLE="${DIST_DIR}/${APP_NAME}.app"
VOLUME_NAME="${APP_NAME}"
BACKGROUND_IMG="${ROOT_DIR}/assets/dmg/background.tiff"
VOLUME_ICON="${ROOT_DIR}/assets/icons/AppIcon.icns"

DMG_OUT=""
CODESIGN_IDENTITY="${CODESIGN_IDENTITY:-}"
NOTARY_PROFILE="${NOTARY_PROFILE:-}"
NO_SIGN=false
NO_FINDER_STYLE=false

usage() {
  cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Create a macOS drag-to-Applications .dmg disk image from a packaged .app bundle.

Options:
  --app <PATH>              Path to .app bundle (default: dist/${APP_NAME}.app)
  --output <PATH>           Output .dmg path (default: dist/${APP_NAME}-<version>-<arch>.dmg)
  --volume-name <NAME>      Mounted DMG volume name (default: ${APP_NAME})
  --background <PATH>       DMG background image (default: assets/dmg/background.tiff)
  --volicon <PATH>          Custom DMG volume icon .icns (default: assets/icons/AppIcon.icns)
  --identity <ID>           Code signing identity for the .dmg (SHA-1 hash or common name)
  --no-sign                 Skip code signing the .dmg file
  --notarize <PROFILE>      Notarize and staple the .dmg using xcrun notarytool
                            (requires a 'Developer ID Application' signing identity)
  --no-finder-style         Skip Finder AppleScript window layout (auto-skipped in CI)
  -h, --help                Show this help message

Environment variables:
  CODESIGN_IDENTITY         Default signing identity if --identity is not given
  NOTARY_PROFILE            Default notarytool keychain profile if --notarize is not given
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app)
      APP_BUNDLE="${2:?--app requires a path}"
      shift 2
      ;;
    --output)
      DMG_OUT="${2:?--output requires a path}"
      shift 2
      ;;
    --volume-name)
      VOLUME_NAME="${2:?--volume-name requires a value}"
      shift 2
      ;;
    --background)
      BACKGROUND_IMG="${2:?--background requires a path}"
      shift 2
      ;;
    --volicon)
      VOLUME_ICON="${2:?--volicon requires a path}"
      shift 2
      ;;
    --identity)
      CODESIGN_IDENTITY="${2:?--identity requires a value}"
      shift 2
      ;;
    --no-sign)
      NO_SIGN=true
      shift
      ;;
    --notarize)
      NOTARY_PROFILE="${2:?--notarize requires a keychain profile name}"
      shift 2
      ;;
    --no-finder-style)
      NO_FINDER_STYLE=true
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1'" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ ! -d "${APP_BUNDLE}" ]]; then
  echo "error: app bundle not found at ${APP_BUNDLE}" >&2
  echo "Run ./scripts/package-macos.sh first (or pass --app <path>)." >&2
  exit 1
fi

APP_BUNDLE="$(cd "$(dirname "${APP_BUNDLE}")" && pwd)/$(basename "${APP_BUNDLE}")"
APP_BUNDLE_NAME="$(basename "${APP_BUNDLE}")"
INFO_PLIST="${APP_BUNDLE}/Contents/Info.plist"

VERSION=""
if [[ -f "${INFO_PLIST}" ]]; then
  VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "${INFO_PLIST}" 2>/dev/null || true)"
fi
if [[ -z "${VERSION}" ]] && [[ -f "${ROOT_DIR}/Cargo.toml" ]]; then
  VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "${ROOT_DIR}/Cargo.toml")"
fi
VERSION="${VERSION:-0.1.0}"

EXEC_NAME=""
if [[ -f "${INFO_PLIST}" ]]; then
  EXEC_NAME="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "${INFO_PLIST}" 2>/dev/null || true)"
fi
ARCH=""
if [[ -n "${EXEC_NAME}" ]] && [[ -f "${APP_BUNDLE}/Contents/MacOS/${EXEC_NAME}" ]]; then
  ARCHS="$(lipo -archs "${APP_BUNDLE}/Contents/MacOS/${EXEC_NAME}" 2>/dev/null || true)"
  if [[ "${ARCHS}" == *" "* ]]; then
    ARCH="universal"
  elif [[ -n "${ARCHS}" ]]; then
    ARCH="${ARCHS}"
  fi
fi
ARCH="${ARCH:-$(uname -m)}"

if [[ -z "${DMG_OUT}" ]]; then
  DMG_OUT="${DIST_DIR}/${APP_NAME}-${VERSION}-${ARCH}.dmg"
fi
mkdir -p "$(dirname "${DMG_OUT}")"
DMG_OUT="$(cd "$(dirname "${DMG_OUT}")" && pwd)/$(basename "${DMG_OUT}")"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/rustnotes-dmg.XXXXXX")"
STAGE_DIR="${WORK_DIR}/stage"
RW_DMG="${WORK_DIR}/${APP_NAME}-rw.dmg"
MOUNT_DEV=""
MOUNT_DIR=""

detach_volume() {
  if [[ -n "${MOUNT_DEV}" ]]; then
    for attempt in 1 2 3 4 5; do
      if hdiutil detach "${MOUNT_DEV}" -quiet 2>/dev/null; then
        MOUNT_DEV=""
        MOUNT_DIR=""
        return 0
      fi
      sleep 1
    done
    hdiutil detach "${MOUNT_DEV}" -force -quiet 2>/dev/null || true
    MOUNT_DEV=""
    MOUNT_DIR=""
  fi
}

cleanup() {
  detach_volume
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

echo "==> Staging ${APP_BUNDLE_NAME} for DMG..."
mkdir -p "${STAGE_DIR}"
ditto "${APP_BUNDLE}" "${STAGE_DIR}/${APP_BUNDLE_NAME}"
ln -s /Applications "${STAGE_DIR}/Applications"

HAS_BACKGROUND=false
BG_FILENAME=""
if [[ -n "${BACKGROUND_IMG}" ]] && [[ -f "${BACKGROUND_IMG}" ]]; then
  BG_FILENAME="$(basename "${BACKGROUND_IMG}")"
  mkdir -p "${STAGE_DIR}/.background"
  cp "${BACKGROUND_IMG}" "${STAGE_DIR}/.background/${BG_FILENAME}"
  HAS_BACKGROUND=true
fi

APP_SIZE_MB="$(du -sm "${STAGE_DIR}" | awk '{print $1}')"
DMG_SIZE_MB=$(( APP_SIZE_MB + 32 ))
if (( DMG_SIZE_MB < 64 )); then
  DMG_SIZE_MB=64
fi

echo "==> Creating temporary read-write disk image (${DMG_SIZE_MB} MB)..."
hdiutil create \
  -srcfolder "${STAGE_DIR}" \
  -volname "${VOLUME_NAME}" \
  -fs HFS+ \
  -fsargs "-c c=64,a=16,e=16" \
  -format UDRW \
  -size "${DMG_SIZE_MB}m" \
  -quiet \
  "${RW_DMG}"

echo "==> Mounting temporary disk image..."
ATTACH_PLIST="${WORK_DIR}/attach.plist"
hdiutil attach -readwrite -noverify -noautoopen -plist "${RW_DMG}" > "${ATTACH_PLIST}"

MOUNT_INFO="$(python3 - "${ATTACH_PLIST}" <<'PY'
import plistlib, sys
with open(sys.argv[1], "rb") as f:
    data = plistlib.load(f)
for ent in data.get("system-entities", []):
    mp = ent.get("mount-point")
    dev = ent.get("dev-entry")
    if mp and dev:
        print(dev)
        print(mp)
        break
PY
)"

MOUNT_DEV="$(echo "${MOUNT_INFO}" | sed -n '1p')"
MOUNT_DIR="$(echo "${MOUNT_INFO}" | sed -n '2p')"
if [[ -z "${MOUNT_DEV}" ]] || [[ -z "${MOUNT_DIR}" ]]; then
  echo "error: failed to determine mount point for temporary DMG" >&2
  exit 1
fi
MOUNT_VOL_NAME="$(basename "${MOUNT_DIR}")"

if [[ "${HAS_BACKGROUND}" == "true" ]]; then
  chflags hidden "${MOUNT_DIR}/.background" 2>/dev/null || true
  if xcrun --find SetFile >/dev/null 2>&1; then
    xcrun SetFile -a V "${MOUNT_DIR}/.background" 2>/dev/null || true
  fi
fi

SHOULD_STYLE=true
if [[ "${NO_FINDER_STYLE}" == "true" ]] || [[ "${CI:-}" == "true" ]]; then
  SHOULD_STYLE=false
elif ! pgrep -x Finder >/dev/null 2>&1; then
  SHOULD_STYLE=false
fi

if [[ "${SHOULD_STYLE}" == "true" ]]; then
  echo "==> Configuring Finder window layout..."
  BG_SCRIPT=""
  if [[ "${HAS_BACKGROUND}" == "true" ]]; then
    BG_SCRIPT="set background picture of viewOptions to file \".background:${BG_FILENAME}\""
  fi

  if ! osascript <<APPLESCRIPT
tell application "Finder"
  tell disk "${MOUNT_VOL_NAME}"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 800, 500}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 104
    set text size of viewOptions to 13
    ${BG_SCRIPT}
    set position of item "${APP_BUNDLE_NAME}" of container window to {165, 175}
    set position of item "Applications" of container window to {435, 175}
    update without registering applications
    delay 1
    close
    open
    delay 1
    close
  end tell
end tell
APPLESCRIPT
  then
    echo "warning: Finder AppleScript styling failed (headless session or Automation permission denied); continuing with default Finder layout" >&2
  fi
else
  echo "==> Skipping Finder AppleScript window styling (headless/CI or --no-finder-style)"
fi

# Set custom volume icon AFTER Finder closes the window so Finder does not strip it
if [[ -n "${VOLUME_ICON}" ]] && [[ -f "${VOLUME_ICON}" ]]; then
  echo "==> Setting custom DMG volume icon..."
  cp "${VOLUME_ICON}" "${MOUNT_DIR}/.VolumeIcon.icns"
  chflags hidden "${MOUNT_DIR}/.VolumeIcon.icns" 2>/dev/null || true
  if xcrun --find SetFile >/dev/null 2>&1; then
    xcrun SetFile -c icnC "${MOUNT_DIR}/.VolumeIcon.icns"
    xcrun SetFile -a C "${MOUNT_DIR}"
  fi
fi

# Clean up stray metadata before finalizing read-only image
rm -rf "${MOUNT_DIR}/.fseventsd" "${MOUNT_DIR}/.Trashes" 2>/dev/null || true
sync
sleep 1

echo "==> Detaching temporary disk image..."
detach_volume

echo "==> Compressing final DMG to ${DMG_OUT}..."
rm -f "${DMG_OUT}"
hdiutil convert "${RW_DMG}" \
  -format UDZO \
  -imagekey zlib-level=9 \
  -ov \
  -quiet \
  -o "${DMG_OUT}"

echo "==> Verifying disk image integrity..."
hdiutil verify -quiet "${DMG_OUT}"

SIGN_ID=""
SIGN_LABEL=""
if [[ "${NO_SIGN}" == "false" ]]; then
  if [[ -n "${CODESIGN_IDENTITY}" ]]; then
    SIGN_ID="${CODESIGN_IDENTITY}"
    SIGN_LABEL="${CODESIGN_IDENTITY}"
  else
    IDENTITIES="$(security find-identity -v -p codesigning 2>/dev/null || true)"
    DEV_ID_LINE="$(echo "${IDENTITIES}" | grep 'Developer ID Application:' | head -n 1 || true)"
    APPLE_DEV_LINE="$(echo "${IDENTITIES}" | grep 'Apple Development:' | head -n 1 || true)"
    if [[ -n "${DEV_ID_LINE}" ]]; then
      SIGN_ID="$(echo "${DEV_ID_LINE}" | awk '{print $2}')"
      SIGN_LABEL="$(echo "${DEV_ID_LINE}" | sed -E 's/.*"([^"]+)".*/\1/')"
    elif [[ -n "${APPLE_DEV_LINE}" ]]; then
      SIGN_ID="$(echo "${APPLE_DEV_LINE}" | awk '{print $2}')"
      SIGN_LABEL="$(echo "${APPLE_DEV_LINE}" | sed -E 's/.*"([^"]+)".*/\1/')"
    fi
  fi
fi

if [[ -n "${SIGN_ID}" ]] && [[ "${SIGN_ID}" != "-" ]]; then
  if [[ "${SIGN_LABEL}" == "${SIGN_ID}" ]]; then
    echo "==> Signing ${DMG_OUT} with ${SIGN_ID}..."
  else
    echo "==> Signing ${DMG_OUT} with ${SIGN_LABEL} (${SIGN_ID})..."
  fi
  codesign --force --timestamp --sign "${SIGN_ID}" "${DMG_OUT}"
  codesign --verify --verbose=2 "${DMG_OUT}"
else
  if [[ "${NO_SIGN}" == "true" ]]; then
    echo "==> Skipping DMG signing (--no-sign)"
  else
    echo "==> Skipping DMG signing (no Apple signing identity found in Keychain)"
  fi
fi

if [[ -n "${NOTARY_PROFILE}" ]]; then
  echo "==> Submitting DMG for Apple notarization (profile: ${NOTARY_PROFILE})..."
  xcrun notarytool submit "${DMG_OUT}" --keychain-profile "${NOTARY_PROFILE}" --wait
  xcrun stapler staple "${DMG_OUT}"
  xcrun stapler validate "${DMG_OUT}"
  spctl --assess --type open --context context:primary-signature --verbose=4 "${DMG_OUT}"
fi

DMG_SIZE="$(du -h "${DMG_OUT}" | awk '{print $1}')"
DMG_SHA256="$(shasum -a 256 "${DMG_OUT}" | awk '{print $1}')"
echo "==> Created ${DMG_OUT} (${DMG_SIZE})"
echo "    SHA-256: ${DMG_SHA256}"
