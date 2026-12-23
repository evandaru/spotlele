#!/bin/zsh
# Build Spotlele.app + Spotlele.dmg from the Rust release binary.
# Signs with the stable self-signed "Spotlele Dev" identity when present
# (so the Accessibility grant survives rebuilds), otherwise ad-hoc.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release

rm -rf Spotlele.app
mkdir -p Spotlele.app/Contents/MacOS
cp target/release/spotlele Spotlele.app/Contents/MacOS/spotlele

if [[ -f AppIcon.icns ]]; then
  mkdir -p Spotlele.app/Contents/Resources
  cp AppIcon.icns Spotlele.app/Contents/Resources/AppIcon.icns
fi

cat > Spotlele.app/Contents/Info.plist <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key>
	<string>Spotlele</string>
	<key>CFBundleDisplayName</key>
	<string>Spotlele</string>
	<key>CFBundleIdentifier</key>
	<string>com.spotlele.launcher</string>
	<key>CFBundleExecutable</key>
	<string>spotlele</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>0.1.0</string>
	<key>CFBundleVersion</key>
	<string>0.1.0</string>
	<key>LSUIElement</key>
	<true/>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>LSMinimumSystemVersion</key>
	<string>12.0</string>
	<key>NSDownloadsFolderUsageDescription</key>
	<string>Spotlele searches file names in your Downloads folder so downloads appear instantly in search results.</string>
	<key>NSDocumentsFolderUsageDescription</key>
	<string>Spotlele searches file names in your Documents folder so your documents appear instantly in search results.</string>
	<key>NSDesktopFolderUsageDescription</key>
	<string>Spotlele searches file names on your Desktop so files there appear instantly in search results.</string>
	<key>NSBluetoothAlwaysUsageDescription</key>
	<string>Spotlele shows and toggles Bluetooth power from its system actions when you search for Bluetooth.</string>
</dict>
</plist>
PLIST

IDENTITY="-"
if security find-identity -p codesigning 2>/dev/null | grep -q '"Spotlele Dev"'; then
  IDENTITY="Spotlele Dev"
fi
codesign --force --deep --sign "$IDENTITY" Spotlele.app
echo "Signed with: $IDENTITY"

BIN_SIZE=$(stat -f%z Spotlele.app/Contents/MacOS/spotlele)
echo "Spotlele.app ready. Binary: ${BIN_SIZE} bytes ($((${BIN_SIZE} / 1024)) KB, target < 1024 KB)"

# --- DMG ---------------------------------------------------------------------
rm -rf dist/stage Spotlele.dmg
mkdir -p dist/stage
cp -R Spotlele.app dist/stage/
ln -s /Applications dist/stage/Applications

cat > dist/stage/Readme.txt <<'TXT'
Spotlele — install:

1. Drag Spotlele.app onto the Applications folder.
2. Launch Spotlele, click "Open System Settings" in the
   permission dialog, and turn ON Spotlele under
   Privacy & Security > Accessibility (Touch ID).
3. Quit and reopen Spotlele once. Shortcuts:
   Cmd+Space          App search
   Ctrl+Cmd+V         Clipboard history
   Cmd+;              Emoji picker
   Ctrl+Cmd+S         Screenshot selection
   Change any shortcut in Spotlele Settings (menu bar icon).
TXT

hdiutil create -volname "Spotlele" -srcfolder dist/stage -ov -format UDZO Spotlele.dmg
rm -rf dist
echo "DMG ready: Spotlele.dmg ($(stat -f%z Spotlele.dmg) bytes)"
