#!/usr/bin/env bash
set -euo pipefail
version="${1:?version required}"
binary="${2:?binary path required}"
out="${3:-dist}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
mkdir -p "$out"; out="$(cd "$out" && pwd)"
root="$(mktemp -d)"; trap 'rm -rf "$root"' EXIT
app="$root/Creatora Codex Switch.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m644 "$(dirname "$0")/icons/app.icns" "$app/Contents/Resources/app.icns"
install -m755 "$binary" "$app/Contents/MacOS/creatora-codex-switch"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Creatora Codex Switch</string>
<key>CFBundleDisplayName</key><string>Creatora Codex Switch</string>
<key>CFBundleIdentifier</key><string>de.creatora.codexswitch</string>
<key>CFBundleExecutable</key><string>creatora-codex-switch</string>
<key>CFBundleIconFile</key><string>app.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$app"
ln -s /Applications "$root/Applications"
hdiutil create -volname "Creatora Codex Switch" -srcfolder "$root" -ov -format UDZO "$out/Creatora-Codex-Switch-$version-macos-arm64.dmg"
