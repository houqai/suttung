<p align="center">
  <img src="launcher/Logo.svg" alt="Suttung logo" width="140">
</p>

<h1 align="center">Suttung</h1>

<p align="center">
  Windows games and apps on your Mac, without Windows.<br>
  Written from scratch in Rust, with Direct3D on Metal.
</p>

<p align="center">
  <a href="https://github.com/houqai/suttung/releases/latest"><b>Download</b></a> ·
  <a href="docs/launcher.md">Guide</a> ·
  <a href="docs/compatibility.md">Compatibility</a> ·
  <a href="docs/development.md">Development</a>
</p>

> [!WARNING]
> **This is an early alpha.** Most games do not run yet, and those that do can be slow, look wrong or crash.
> Keep copies of saved games that matter to you.

## What it is

Suttung starts Windows games and apps directly on macOS. You do not need Windows or a virtual machine. Windows,
sound, input, files and the network go through macOS. **Gunnlod**, the graphics part, draws Direct3D 1 to 12 and
DirectDraw with Metal.

- Programs for x64 and x86
- Your own games and apps: choose a folder, and Suttung finds the program in it
- Windows games from your Steam library
- Updates from inside the app

## Install

You need macOS 13 or later. Macs with Apple silicon also need Rosetta 2:

```sh
softwareupdate --install-rosetta
```

1. Download `Suttung.app.zip` from the [latest release](https://github.com/houqai/suttung/releases/latest)
   and unpack it.
2. Move Suttung to your Applications folder and open it.
3. The app is not notarized by Apple, so macOS stops it the first time. Allow it in **System Settings**,
   **Privacy & Security**, **Open Anyway**.

## Use

### Your own games

Click **Add…** and choose the folder of a game, or drop it on the window. Click its icon to play.

### Steam

Suttung works with the normal Steam for Mac. You do not need Steam for Windows.

1. Install [Steam for Mac](https://store.steampowered.com/about/), sign in once and quit it.
2. Open Suttung and click **Start Steam**. Steam opens as usual, but now it can also install games that exist only
   for Windows.
3. Install a game and click **Play** in Steam. Steam starts it with Suttung.

If a game exists for both systems and you want its Windows version, add its store link under **Settings**,
**More games**, before you start Steam.

> [!IMPORTANT]
> Always start Steam from Suttung while Windows games are installed. Started normally, Steam may delete their files.

While Steam runs this way, it cannot install or start games for macOS. To get them back, quit Steam and choose
**Turn off Steam support** under **Settings**. The Steam overlay works in games that
use Direct3D: press Shift+Tab.

### Updates

Suttung looks for a new version when it opens, and shows a button if there is one. This replaces the
part that runs Windows programs, so you do not have to download the app again.

## Games

These are results of a few tests on one Mac, not promises.

| Game | Graphics | State |
|---|---|---|
| The Planet Crafter | Direct3D 11 | Playable, saves work |
| Breathedge | Direct3D 11 | Loads a saved game into its world |
| Hades | Direct3D 11 | Gets into its first room |
| Kenshi | Direct3D 11 | Gets into its world |
| Prey (2017) | Direct3D 11 | Loads its first level |
| Severed Steel | Direct3D 11 and 12 | Gets into its first level |
| Satisfactory | Direct3D 12 | Main menu |
| Counter-Strike 2 | Direct3D 11 | Main menu, no online games |
| Deadlock | Direct3D 11 | Walks around in the hideout, no matches tried. Needs low settings with 8 GB of memory |

Games with protection against cheating do not work online. Suttung does not go around copy protection.

## More

- [Suttung.app](docs/launcher.md): library, settings, reports and updates
- [Compatibility](docs/compatibility.md): what works, and what is missing
- [Steam from the command line](docs/steam.md)
- [Overlay, logs and other switches](docs/debugging.md)
- [Development](docs/development.md): building, tests and a map of the source

If something does not work, open an [issue](https://github.com/houqai/suttung/issues) with a report from
**Diagnostics**. Do not attach raw logs, since they can contain personal data.

## License

GPL-3.0-only, see [LICENSE](LICENSE).

Suttung is not connected to Microsoft, Valve or Apple. Names of products belong to their owners.
