#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export SUTTUNG_HIDDEN=1
cargo build --offline --release
out=target/launcher
binary=target/x86_64-apple-darwin/release/suttung
version=$("$binary" --version | cut -d' ' -f2)
app="$out/Suttung.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers" "$app/Contents/Resources" "$out/Suttung.iconset"
for arch in arm64 x86_64; do
    swiftc -O -parse-as-library -target "$arch-apple-macosx13.0" launcher/*.swift -o "$out/Launcher-$arch"
done
lipo -create "$out/Launcher-arm64" "$out/Launcher-x86_64" -output "$app/Contents/MacOS/Launcher"
swift launcher/tools/Icon.swift "$out/Suttung.iconset" launcher/Logo.svg
cp launcher/Logo.svg launcher/Texts.txt "$app/Contents/Resources/"
iconutil -c icns "$out/Suttung.iconset" -o "$app/Contents/Resources/Suttung.icns"
cp LICENSE "$app/Contents/Resources/LICENSE"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.suttung.launcher</string>
<key>CFBundleExecutable</key><string>Launcher</string>
<key>CFBundleName</key><string>Suttung</string>
<key>CFBundleIconFile</key><string>Suttung.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>CFBundleLocalizations</key><array><string>en</string><string>ru</string><string>uk</string><string>de</string><string>fr</string>
<string>es</string><string>pt</string><string>it</string><string>pl</string><string>tr</string><string>zh-Hans</string>
<string>zh-Hant</string><string>ja</string><string>ko</string></array>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
EOF
cp "$binary" "$out/suttung-macos-x86_64"
codesign --force --sign - --identifier org.suttung.runtime "$out/suttung-macos-x86_64"
cp "$out/suttung-macos-x86_64" "$app/Contents/Helpers/suttung"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --keepParent "$app" "$out/Suttung.app.zip"
echo "Built Suttung $version in $out"
