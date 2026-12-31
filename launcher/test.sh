#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export SUTTUNG_HIDDEN=1
out="$PWD/target/launcher"
export LAUNCHER_TEST_HOME="$(mktemp -d "$out/test.XXXXXX")"
swiftc -target "$(uname -m)-apple-macosx13.0" -parse-as-library -DLAUNCHER_TESTS launcher/*.swift \
    launcher/tools/Tests.swift -o "$out/tests"
"$out/tests" "$out/suttung-macos-x86_64" "$@"
export HOME="$LAUNCHER_TEST_HOME" SteamAppId=480
unset STEAM_COMPAT_CLIENT_INSTALL_PATH
folder="$HOME/Library/Application Support/Suttung/compatibilitytools.d/suttung"
cp src/steam/run.sh "$folder/run"
for i in 1 2; do
    sh "$folder/run" waitforexitandrun "$HOME/no-such-game.exe" || test "$?" = 127
done
logs="$HOME/Library/Logs/Suttung"
test "$(grep -l 'switches GUNNLOD_HUD,SUTTUNG_RETINA,SUTTUNG_TRACE' "$logs"/steam-480-* | wc -l)" -eq 2
echo "Steam wrapper passed"
