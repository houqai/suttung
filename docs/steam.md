[← Suttung](../README.md)

# Steam from the command line

Most people do not need this: [Suttung.app](launcher.md) does the same with a click.

```sh
cargo run --release -- steam [numbers or addresses of games in the store]
```

This starts the Steam of this Mac so that it installs and starts Windows games, with Suttung as a
compatibility tool. Log in to Steam once and quit it before. All games in
the library that exist for Windows but not for macOS get the tool, as well as the ones that you
name. New games get it the next time. Always start Steam this way, not from the Dock, as long as
such games are installed: otherwise Steam may take them for broken and delete their files.

If Steam picks a program of 32 bits in a folder `x86`, the one in the folder `x64` beside it starts.

Steam believes to be in Linux then. So games for macOS cannot be installed or started until
`steam --remove` takes everything back. That deletes the tool and `steam_dev.cfg`, a file that
turns this part of Steam on. A copy of the settings from before is in
`config/config.vdf.before-suttung`. No program of Valve is changed.

Some games look into the file `steamclient64.dll` of Steam for Windows. If it is in
`~/Library/Application Support/Suttung/steam`, they get it in `C:\Program Files (x86)\Steam`.
With `tier0_s64.dll` and `vstdlib_s64.dll` of the same Steam beside it, this library runs unchanged:
Suttung connects it with the Steam of this Mac, which answers its questions, also those about licenses.
Both must have the same version. Without the two files, its functions lead to the bridge below.

Games talk to the running Steam through a bridge in Suttung: the user, ownership, achievements
and the rest of the Steam API. Their messages go to `~/Library/Logs/Suttung`. Lists of game servers and
the newer functions for network messages do not work yet, and neither do games that need protection
against cheating.

The overlay is the one of Steam for macOS. It works in games that use Direct3D, if it is on in the
settings of Steam: Shift+Tab opens it. If a game has trouble with it, `SUTTUNG_STEAM_OVERLAY=0`
leaves it out.

Steam warns that macOS cannot run 32-bit games if the version for macOS of a game is that old. This is
only about that version. The one for Windows starts anyway.
