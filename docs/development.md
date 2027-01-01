[← Suttung](../README.md)

# Development

## Build and run

```sh
rustup target add x86_64-apple-darwin
cargo run --release -- program.exe [arguments]
```

Suttung is an x86-64 program. On Apple silicon it runs under Rosetta 2, together with the Windows code.
If a program calls a Windows function that does not exist here yet, Suttung prints its name and exits with code 127.

## Tests

```sh
brew install mingw-w64
cargo test --workspace
```

The tests build real Windows programs from `tests/exe` and run them. They set `SUTTUNG_HIDDEN`,
which keeps all windows off the screen, mutes the sound and leaves the clipboard alone.
The Schannel tests use `python3` with TLS 1.3 support and `/usr/bin/openssl` for a local TLS peer.
They exchange records over pipes and trust a temporary certificate only inside test connections.

SDL2 has a test suite too. Of the 308 tests of `testautomation.exe` from SDL 2.32.10, 297 pass, 8
are disabled by SDL, and 3 fail: they need DirectSound, or DirectInput for game controllers.

## Launcher

With the developer tools of macOS:

```sh
launcher/build.sh
launcher/test.sh
```

For a release, use a tag matching the Cargo version (for example `v0.2.0`) and attach both
`target/launcher/Suttung.app.zip` and `target/launcher/suttung-macos-x86_64` to the same GitHub release.
The optional `launcher/test.sh --check-release` downloads the latest matching asset into a temporary
test profile and compares it with the local build.

## Source

| Path | Contents |
|---|---|
| `src/pe.rs`, `src/image.rs`, `src/loader.rs` | Parsing and loading programs and DLLs |
| `src/modules.rs` | Finding our replacements for Windows functions |
| `src/kernel32.rs` | Files, memory, modules, time |
| `src/thread.rs`, `src/sync.rs`, `src/locks.rs` | Threads, kernel objects, locks |
| `src/exceptions.rs` | Exceptions and stack unwinding |
| `src/ucrt.rs` | The C runtime |
| `src/user32.rs` | Windows, messages, input |
| `src/gdi32.rs` | Drawing |
| `src/winmm.rs`, `src/wasapi.rs`, `src/dsound/`, `src/dmusic/` | Sound |
| `narrow/`, `src/x86/` | Programs of 32 bits |
| `src/graphics.rs` | The connection to Gunnlod |
| `src/dwrite.rs`, `src/dwrite/` | DirectWrite on Core Text |
| `src/wic.rs`, `src/wic/` | The Windows Imaging Component on ImageIO |
| `src/ole32.rs`, `src/shell.rs`, `src/small.rs` | COM basics, and small parts of other system DLLs |
| `src/browser.rs` | Functions that mostly Chromium asks for |
| `src/media.rs` | Movies: Media Foundation on top of AVFoundation |
| `src/about.rs`, `src/bundle.rs` | The name and the icon of the program, and an application of macOS that shows them |
| `src/net.rs`, `src/net/` | Sockets, names and network adapters on those of macOS, and WinHTTP on CFNetwork |
| `src/cocoa.rs` | The connection to the windows and the clipboard of macOS |
| `gunnlod/src/com.rs` | COM objects written in Rust |
| `gunnlod/src/dxbc.rs`, `gunnlod/src/msl.rs` | Reading shaders, and translating them for Metal |
| `gunnlod/src/bitcode.rs`, `gunnlod/src/dxil.rs` | The same for shaders of model 6 |
| `gunnlod/src/hlsl/` | The compiler for HLSL |
| `gunnlod/src/device.rs`, `resource.rs`, `state.rs` | The device and the objects that it makes |
| `gunnlod/src/calls.rs`, `context.rs` | Drawing |
| `gunnlod/src/shared.rs`, `global.rs`, `statistics.rs` | Resources that devices and processes share, and counting what the pipeline does |
| `gunnlod/src/work.rs` | Compiling shaders and pipelines in the background |
| `gunnlod/src/d3d12/` | Direct3D 12: `list.rs` records commands, and `player.rs` gives them to Metal |
| `gunnlod/src/d3d9/` | Direct3D 9 and 8 on the objects of Direct3D 11 |
| `gunnlod/src/ddraw/` | DirectDraw on the processor, and Direct3D 1 to 7 on the device of Direct3D 8 |
| `gunnlod/src/dxgi.rs` | The graphics card, the screen and swap chains |
