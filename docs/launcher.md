[← Suttung](../README.md)

# Suttung.app

The macOS launcher includes the Windows runtime. It runs on macOS 13 or later.
Apple silicon needs Rosetta 2 for the runtime. For games of Steam, install Steam and sign in first.

**Your own games and apps.** Click **Add…** in the **Library**, or drop a folder on the window. Suttung looks for
Windows programs in the folder. If there are several, it asks which ones to add. Click an icon to start the program.
Its menu has more, such as another name. When the folder is deleted, its icons go too. Programs on a disk that is
not connected stay, but cannot be started. Removing a program from the library deletes neither its files nor its
saved games. The list is in `~/Library/Application Support/Suttung/library.json`.

**Games of Steam.**

1. Choose **Start Steam**. If Steam is open, the launcher asks before requesting a restart. Finish games and
   downloads first.
2. Windows-only games are added automatically. To use a Windows build of another game, enter its
   Steam App ID or store link under **Settings**, **More games**, before starting Steam.

**Always start Steam from Suttung while Windows games are installed.** Starting it normally may cause
Steam to remove their files. To return to macOS mode, quit Steam and choose **Turn off Steam support**
under **Settings**.

Options under **Settings** are saved at once. The next launch of a game reads
`~/Library/Application Support/Suttung/launcher.conf`. They apply to all games, from Steam and your own.
Environment variables already set for a game take priority.

The launcher speaks English, Russian, Ukrainian, German, French, Spanish, Portuguese, Italian, Polish, Turkish,
Chinese (simplified and traditional), Japanese and Korean. It starts in the language of macOS. The texts are in
`launcher/Texts.txt`.

**Diagnostics** lists Steam starts and launches of programs. Open it again after reproducing a problem. Select the
launch and review the preview before sharing it or saving a text file. Reports include the game App ID,
time, macOS version, runtime version, switch names and recognized diagnostic events. For large logs the
preview reads the first and last 512 KiB. Enable missing function reports or frame times for more detail.
No reports are sent automatically. Raw logs under `~/Library/Logs/Suttung` may contain personal information.
Keep them private. Frame capture writes one image per second under `Frames` and can use a lot of disk space.

## Updates

Suttung asks GitHub Releases for a new version when it opens, and when you choose **Check for updates** under
**Settings**. Nothing is sent with that question, and nothing is installed without a click. **Install** downloads only
the part that runs Windows programs, checks its size, SHA-256 digest, code signature and version, and uses it from the
next launch on, also for games of Steam. Programs that are running keep the old one.

The app around it seldom changes. A new one is in `Suttung.app.zip` of the release.

A private fork needs the GitHub CLI (`gh`), signed in with access to it. Suttung looks for it in `/opt/homebrew/bin`,
`/usr/local/bin` and `~/.local/bin`.
