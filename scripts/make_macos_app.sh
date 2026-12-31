#!/usr/bin/env bash
set -euo pipefail

BINARY=${1:?usage: make_macos_app.sh <binary> <output.app> <version>}
APP=${2:?usage: make_macos_app.sh <binary> <output.app> <version>}
VERSION=${3:?usage: make_macos_app.sh <binary> <output.app> <version>}

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ICON="${HERE}/../resources/icon.icns"

rm -rf "${APP}"
mkdir -p "${APP}/Contents/MacOS" "${APP}/Contents/Resources"
cp "${BINARY}" "${APP}/Contents/MacOS/ziva-agent-installer"
chmod +x "${APP}/Contents/MacOS/ziva-agent-installer"
[ -f "${ICON}" ] && cp "${ICON}" "${APP}/Contents/Resources/icon.icns"

cat > "${APP}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Ziva Installer</string>
    <key>CFBundleDisplayName</key>
    <string>Ziva Installer</string>
    <key>CFBundleExecutable</key>
    <string>ziva-agent-installer</string>
    <key>CFBundleIdentifier</key>
    <string>sh.ziva.ziva-agent-installer</string>
    <key>CFBundleIconFile</key>
    <string>icon.icns</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>10.15</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright (c) Ziva.sh</string>
</dict>
</plist>
PLIST

SIGN_IDENTITY=${MACOS_SIGN_IDENTITY:--}
if [ "${SIGN_IDENTITY}" = "-" ]; then
  codesign --force --sign - --timestamp=none "${APP}"
else
  codesign --force --sign "${SIGN_IDENTITY}" --options runtime --timestamp "${APP}"
fi
codesign --verify --strict "${APP}"
echo "built ${APP}"
