#!/bin/sh
# Keep one private log per game launch. Steam also calls this tool for setup and path queries.
tool="$(dirname "$0")/suttung"
if [ "$1" = waitforexitandrun ]; then
    logs="$HOME/Library/Logs/Suttung"
    app=${SteamAppId:-0}
    case "$app" in *[!0-9]*|???????????*) app=0 ;; esac
    if mkdir -p "$logs" && log=$(mktemp "$logs/steam-$app-$(date +%Y%m%d-%H%M%S)-XXXXXX"); then
        exec >> "$log" 2>&1
    fi
fi
exec "$tool" --steam "$@"
