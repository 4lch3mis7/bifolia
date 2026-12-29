#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 4 || $# -gt 5 ]]; then
    echo "Usage: $0 <binary-path> <libpdfium.dylib-path> <version> <tag> [out-dir]" >&2
    exit 1
fi

BINARY="$1"
PDFIUM_DYLIB="$2"
VERSION="$3"
TAG="$4"
OUT_DIR="${5:-dist}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
ICON_SRC="${REPO_ROOT}/assets/bifolia-icon.png"
PLIST_TEMPLATE="${SCRIPT_DIR}/Info.plist.in"

test -f "${BINARY}" || { echo "Binary not found: ${BINARY}" >&2; exit 1; }
test -f "${PDFIUM_DYLIB}" || { echo "PDFium dylib not found: ${PDFIUM_DYLIB}" >&2; exit 1; }
test -f "${ICON_SRC}" || { echo "Icon PNG not found: ${ICON_SRC}" >&2; exit 1; }
test -f "${PLIST_TEMPLATE}" || { echo "Info.plist template not found: ${PLIST_TEMPLATE}" >&2; exit 1; }

WORK_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

mkdir -p "${OUT_DIR}"

# 1. Generate Retina-ready Bifolia.icns from assets/bifolia-icon.png (2048x2048).
ICONSET_DIR="${WORK_DIR}/Bifolia.iconset"
mkdir -p "${ICONSET_DIR}"
for spec in \
    "16:icon_16x16.png" \
    "32:icon_16x16@2x.png" \
    "32:icon_32x32.png" \
    "64:icon_32x32@2x.png" \
    "128:icon_128x128.png" \
    "256:icon_128x128@2x.png" \
    "256:icon_256x256.png" \
    "512:icon_256x256@2x.png" \
    "512:icon_512x512.png" \
    "1024:icon_512x512@2x.png"
do
    size="${spec%%:*}"
    name="${spec#*:}"
    sips -z "${size}" "${size}" "${ICON_SRC}" --out "${ICONSET_DIR}/${name}" >/dev/null
done
iconutil -c icns "${ICONSET_DIR}" -o "${WORK_DIR}/Bifolia.icns"

# 2. Assemble Bifolia.app bundle layout.
APP_DIR="${WORK_DIR}/Bifolia.app"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Frameworks" "${APP_DIR}/Contents/Resources"

install -m 755 "${BINARY}" "${APP_DIR}/Contents/MacOS/bifolia"
install -m 644 "${PDFIUM_DYLIB}" "${APP_DIR}/Contents/Frameworks/libpdfium.dylib"
install -m 644 "${WORK_DIR}/Bifolia.icns" "${APP_DIR}/Contents/Resources/Bifolia.icns"
install -m 644 "${REPO_ROOT}/LICENSE" "${APP_DIR}/Contents/Resources/LICENSE"
install -m 644 "${REPO_ROOT}/THIRD_PARTY_LICENSES.md" "${APP_DIR}/Contents/Resources/THIRD_PARTY_LICENSES.md"

sed "s/@VERSION@/${VERSION}/g" "${PLIST_TEMPLATE}" > "${APP_DIR}/Contents/Info.plist"
plutil -lint "${APP_DIR}/Contents/Info.plist"

# 3. Ad-hoc sign inside-out (dylib first, then app bundle) so Apple Silicon executes cleanly.
codesign --force --sign - "${APP_DIR}/Contents/Frameworks/libpdfium.dylib"
codesign --force --sign - "${APP_DIR}"
codesign --verify --deep --strict --verbose=2 "${APP_DIR}"

# Log architectures and linked libraries for CI verification.
file "${APP_DIR}/Contents/MacOS/bifolia" "${APP_DIR}/Contents/Frameworks/libpdfium.dylib"
lipo -info "${APP_DIR}/Contents/MacOS/bifolia" "${APP_DIR}/Contents/Frameworks/libpdfium.dylib"
otool -L "${APP_DIR}/Contents/MacOS/bifolia"
otool -L "${APP_DIR}/Contents/Frameworks/libpdfium.dylib"

# 4. Build drag-to-Applications compressed DMG.
DMG_STAGE="${WORK_DIR}/dmg-stage"
mkdir -p "${DMG_STAGE}"
cp -R "${APP_DIR}" "${DMG_STAGE}/Bifolia.app"
ln -s /Applications "${DMG_STAGE}/Applications"

DMG_PATH="${OUT_DIR}/bifolia-${TAG}-universal-macos.dmg"
rm -f "${DMG_PATH}"
hdiutil create -volname "Bifolia" -srcfolder "${DMG_STAGE}" -ov -format UDZO "${DMG_PATH}"
ls -lh "${DMG_PATH}"
