#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="RustNotes"
BIN_NAME="rustnotes"
BUNDLE_ID="${BUNDLE_ID:-io.rustnotes.app}"
ICON_BUNDLE="${ROOT_DIR}/assets/icons/AppIcon.icon"
ASSETS_CAR="${ROOT_DIR}/assets/icons/Assets.car"
ICON_PATH="${ROOT_DIR}/assets/icons/AppIcon.icns"
DIST_DIR="${ROOT_DIR}/dist"
APP_BUNDLE="${DIST_DIR}/${APP_NAME}.app"
INSTALL_DEST="/Applications/${APP_NAME}.app"

DO_INSTALL=false
DO_DMG=false
DMG_OUT=""
NO_FINDER_STYLE=false
SKIP_BUILD=false
AD_HOC=false
CODESIGN_IDENTITY="${CODESIGN_IDENTITY:-}"
NOTARY_PROFILE="${NOTARY_PROFILE:-}"

usage() {
  cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Build, package, sign, and optionally create a .dmg or install ${APP_NAME}.app for macOS.

Options:
  --dmg                     Create a distributable .dmg disk image in dist/
  --dmg-out <PATH>          Output path for the .dmg (implies --dmg)
  --no-finder-style         Skip Finder AppleScript DMG styling (auto-skipped in CI)
  --install                 Install signed ${APP_NAME}.app into /Applications
  --skip-build              Skip 'cargo build --release' and use existing release binary
  --identity <ID>           Signing identity (SHA-1 hash or certificate common name)
  --ad-hoc                  Sign ad-hoc ('-') instead of using an Apple certificate
  --notarize <PROFILE>      Notarize and staple using an xcrun notarytool keychain profile
                            (requires a 'Developer ID Application' signing identity)
  -h, --help                Show this help message

Environment variables:
  CODESIGN_IDENTITY         Default signing identity if --identity is not given
  NOTARY_PROFILE            Default notarytool keychain profile if --notarize is not given
  BUNDLE_ID                 Bundle identifier (default: io.rustnotes.app)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dmg)
      DO_DMG=true
      shift
      ;;
    --dmg-out)
      DO_DMG=true
      DMG_OUT="${2:?--dmg-out requires a path}"
      shift 2
      ;;
    --no-finder-style)
      NO_FINDER_STYLE=true
      shift
      ;;
    --install)
      DO_INSTALL=true
      shift
      ;;
    --skip-build)
      SKIP_BUILD=true
      shift
      ;;
    --identity)
      CODESIGN_IDENTITY="${2:?--identity requires a value}"
      shift 2
      ;;
    --ad-hoc)
      AD_HOC=true
      shift
      ;;
    --notarize)
      NOTARY_PROFILE="${2:?--notarize requires a keychain profile name}"
      shift 2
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

VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "${ROOT_DIR}/Cargo.toml")"
if [[ -z "${VERSION}" ]]; then
  echo "error: failed to read version from Cargo.toml" >&2
  exit 1
fi

if [[ ! -f "${ICON_PATH}" ]]; then
  echo "error: missing app icon at ${ICON_PATH}" >&2
  exit 1
fi

if [[ "${SKIP_BUILD}" == "false" ]]; then
  echo "==> Building ${BIN_NAME} (release)..."
  cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml"
fi

BIN_PATH="${ROOT_DIR}/target/release/${BIN_NAME}"
if [[ ! -x "${BIN_PATH}" ]]; then
  echo "error: release binary not found at ${BIN_PATH}" >&2
  exit 1
fi

echo "==> Assembling ${APP_BUNDLE} (v${VERSION})..."
rm -rf "${APP_BUNDLE}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources"

cp "${BIN_PATH}" "${APP_BUNDLE}/Contents/MacOS/${BIN_NAME}"
chmod +x "${APP_BUNDLE}/Contents/MacOS/${BIN_NAME}"
cp "${ROOT_DIR}/LICENSE" "${APP_BUNDLE}/Contents/Resources/LICENSE"
cp "${ROOT_DIR}/assets/fonts/LICENSE-Meslo.txt" "${APP_BUNDLE}/Contents/Resources/LICENSE-Meslo.txt"

if [[ -d "${ICON_BUNDLE}" ]] && xcrun --find actool >/dev/null 2>&1; then
  echo "==> Compiling Liquid Glass AppIcon.icon via actool..."
  PARTIAL_PLIST="${DIST_DIR}/assetcatalog_generated_info.plist"
  if xcrun actool "${ICON_BUNDLE}" \
    --compile "${APP_BUNDLE}/Contents/Resources" \
    --app-icon AppIcon \
    --enable-on-demand-resources NO \
    --development-region en \
    --target-device mac \
    --minimum-deployment-target 13.0 \
    --platform macosx \
    --output-partial-info-plist "${PARTIAL_PLIST}" >/dev/null 2>&1; then
    rm -f "${PARTIAL_PLIST}"
  else
    rm -f "${PARTIAL_PLIST}"
    echo "warning: actool failed on AppIcon.icon; falling back to precompiled assets" >&2
    [[ -f "${ASSETS_CAR}" ]] && cp "${ASSETS_CAR}" "${APP_BUNDLE}/Contents/Resources/Assets.car"
    cp "${ICON_PATH}" "${APP_BUNDLE}/Contents/Resources/AppIcon.icns"
  fi
else
  [[ -f "${ASSETS_CAR}" ]] && cp "${ASSETS_CAR}" "${APP_BUNDLE}/Contents/Resources/Assets.car"
  cp "${ICON_PATH}" "${APP_BUNDLE}/Contents/Resources/AppIcon.icns"
fi

cat > "${APP_BUNDLE}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>${APP_NAME}</string>
  <key>CFBundleDisplayName</key>
  <string>${APP_NAME}</string>
  <key>CFBundleIdentifier</key>
  <string>${BUNDLE_ID}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleExecutable</key>
  <string>${BIN_NAME}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIconName</key>
  <string>AppIcon</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key>
      <string>${APP_NAME} URL</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>antinote</string>
      </array>
    </dict>
  </array>
</dict>
</plist>
PLIST

# Strip extended attributes / Finder detritus before code signing
xattr -cr "${APP_BUNDLE}"

SIGN_ID=""
SIGN_LABEL=""

if [[ "${AD_HOC}" == "true" ]]; then
  SIGN_ID="-"
  SIGN_LABEL="ad-hoc (-)"
elif [[ -n "${CODESIGN_IDENTITY}" ]]; then
  SIGN_ID="${CODESIGN_IDENTITY}"
  SIGN_LABEL="${CODESIGN_IDENTITY}"
else
  IDENTITIES="$(security find-identity -v -p codesigning)"
  # Prefer Developer ID Application for distribution, then Apple Development for local install.
  # Use SHA-1 hash to avoid ambiguity when multiple certificates share the same display name.
  DEV_ID_LINE="$(echo "${IDENTITIES}" | grep 'Developer ID Application:' | head -n 1 || true)"
  APPLE_DEV_LINE="$(echo "${IDENTITIES}" | grep 'Apple Development:' | head -n 1 || true)"

  if [[ -n "${DEV_ID_LINE}" ]]; then
    SIGN_ID="$(echo "${DEV_ID_LINE}" | awk '{print $2}')"
    SIGN_LABEL="$(echo "${DEV_ID_LINE}" | sed -E 's/.*"([^"]+)".*/\1/')"
  elif [[ -n "${APPLE_DEV_LINE}" ]]; then
    SIGN_ID="$(echo "${APPLE_DEV_LINE}" | awk '{print $2}')"
    SIGN_LABEL="$(echo "${APPLE_DEV_LINE}" | sed -E 's/.*"([^"]+)".*/\1/')"
  else
    echo "error: no Apple signing identity found in Keychain." >&2
    echo "Sign in via Xcode (Settings -> Accounts) or pass --ad-hoc for local ad-hoc signing." >&2
    exit 1
  fi
fi

echo "==> Signing ${APP_BUNDLE} with ${SIGN_LABEL} (${SIGN_ID})..."
if [[ "${SIGN_ID}" == "-" ]]; then
  codesign --force --deep --sign - "${APP_BUNDLE}"
else
  codesign --force --deep --options runtime --timestamp --sign "${SIGN_ID}" "${APP_BUNDLE}"
fi

echo "==> Verifying code signature..."
codesign --verify --deep --strict --verbose=2 "${APP_BUNDLE}"
codesign -dv --verbose=2 "${APP_BUNDLE}" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier|Signature|Timestamp|Flags)=' || true

if [[ -n "${NOTARY_PROFILE}" ]]; then
  echo "==> Submitting for Apple notarization (profile: ${NOTARY_PROFILE})..."
  NOTARY_ZIP="${DIST_DIR}/${APP_NAME}-${VERSION}-notarize.zip"
  rm -f "${NOTARY_ZIP}"
  ditto -c -k --keepParent "${APP_BUNDLE}" "${NOTARY_ZIP}"
  xcrun notarytool submit "${NOTARY_ZIP}" --keychain-profile "${NOTARY_PROFILE}" --wait
  xcrun stapler staple "${APP_BUNDLE}"
  rm -f "${NOTARY_ZIP}"
  spctl --assess --type execute --verbose=4 "${APP_BUNDLE}"
fi

if [[ "${DO_DMG}" == "true" ]]; then
  DMG_ARGS=(--app "${APP_BUNDLE}")
  if [[ -n "${DMG_OUT}" ]]; then
    DMG_ARGS+=(--output "${DMG_OUT}")
  fi
  if [[ "${SIGN_ID}" == "-" ]]; then
    DMG_ARGS+=(--no-sign)
  else
    DMG_ARGS+=(--identity "${SIGN_ID}")
  fi
  if [[ -n "${NOTARY_PROFILE}" ]]; then
    DMG_ARGS+=(--notarize "${NOTARY_PROFILE}")
  fi
  if [[ "${NO_FINDER_STYLE}" == "true" ]]; then
    DMG_ARGS+=(--no-finder-style)
  fi
  "${ROOT_DIR}/scripts/create-dmg.sh" "${DMG_ARGS[@]}"
fi

if [[ "${DO_INSTALL}" == "true" ]]; then
  echo "==> Installing to ${INSTALL_DEST}..."
  rm -rf "${INSTALL_DEST}"
  ditto "${APP_BUNDLE}" "${INSTALL_DEST}"
  xattr -dr com.apple.quarantine "${INSTALL_DEST}" 2>/dev/null || true

  LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
  if [[ -x "${LSREGISTER}" ]]; then
    "${LSREGISTER}" -f "${INSTALL_DEST}"
  fi

  echo "==> Verifying installed bundle..."
  codesign --verify --deep --strict --verbose=2 "${INSTALL_DEST}"
  echo "Installed ${INSTALL_DEST}"
elif [[ "${DO_DMG}" == "false" ]]; then
  echo "Packaged ${APP_BUNDLE} (re-run with --dmg to create a DMG or --install to copy to /Applications)"
fi
