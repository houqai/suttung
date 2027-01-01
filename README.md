# Suttung

Runs Windows programs for x64 and x86 on macOS. Written from scratch in Rust, without dependencies.

Early stage: programs built with mingw-w64 work, on the console and with simple windows of
their own. SDL2 works, and draws through Direct3D 11 on Metal. That part is called Gunnlod, and
has Direct3D 12 as well. The first real game runs too: Severed Steel, made with Unreal Engine 4,
gets into its first level with `-dx11` and with `-dx12`, and its movies play. The Planet Crafter,
made with Unity 6, runs from its menu into the world and back, and saves. Hades, with Direct3D 11,
gets into its first room. Breathedge, with Direct3D 11, loads a saved game into its world. Satisfactory, with
Direct3D 12, gets to its menu.

## Usage

```sh
cargo run --release -- program.exe [arguments]
```

Suttung needs macOS 13. It is an x86-64 program. On Apple silicon it runs under Rosetta 2, together with the
Windows code. Rust needs the target once: `rustup target add x86_64-apple-darwin`.

If a program calls a Windows function that does not exist here yet, Suttung prints its name
and exits with code 127.

### Suttung.app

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

**Check for updates** under **Settings** asks GitHub Releases. For private releases, sign in to GitHub CLI with access
to this repository. The launcher looks for `gh` in `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin`.
It can also read public releases directly. Choose **Install** to get the prebuilt x86-64 runtime.
The launcher checks the release size and SHA-256 digest, executable header, code signature and version.
It replaces the Steam runtime for future launches. The launcher itself is distributed separately in
`Suttung.app.zip`. Local builds are ad hoc signed and are not notarized by Apple.

To build and test the launcher with the macOS developer tools and the Rust target above:

```sh
launcher/build.sh
launcher/test.sh
```

For a release, use a tag matching the Cargo version (for example `v0.1.1`) and attach both
`target/launcher/Suttung.app.zip` and `target/launcher/suttung-macos-x86_64` to the same GitHub release.
The optional `launcher/test.sh --check-release` downloads the latest matching asset into a temporary
test profile and compares it with the local build.

### Steam from the command line

```sh
cargo run --release -- steam [numbers or addresses of games in the store]
```

This starts the Steam of this Mac so that it installs and starts Windows games, with Suttung as a
compatibility tool, like Proton in Linux. Log in to Steam once and quit it before. All games in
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
and the rest of the Steam API. Their messages go to `~/Library/Logs/Suttung`. The overlay, Steam
Cloud, lists of game servers and the newer functions for network messages do not work yet, and
neither do games that need protection against cheating.

## What works

- Loading PE32+ programs: relocations, imports, thread-local storage.
- File searches include the unnamed data stream and hard links in the same folder or in folders
  where the process created links. Searches do not scan the entire Mac for other link names.
  Named Windows data streams are unsupported. File copies support progress callbacks and cancellation.
- Checking the signatures of files, with the certificates that macOS trusts. Those of Microsoft are not
  among them.
- The C runtime (UCRT): files, printf, scanf, strings, math, time.
- Threads, events, mutexes, semaphores, critical sections, SRW locks, condition variables.
- Windows fibers, including direct access to the current fiber and its data through the GS register.
- COM streams backed by global memory, per-thread error objects and apartment queries.
- Local named pipes for bytes or messages, with one server instance per name, synchronous reads and
  writes, and synchronous or overlapped connections. Remote pipes are unsupported.
- DirectWrite with the fonts of macOS: families, metrics of glyphs, and layouts of text that report their size.
- The Windows Imaging Component: reading images with ImageIO, and converting, scaling, cutting and turning them.
- Memory pressure notifications, shared executable sections and unwind callbacks for generated code.
  Runtimes can register Windows Error Reporting modules locally. Suttung does not submit reports.
- `CreateProcess` and `ShellExecuteExW` start Windows x64 executables through Suttung with arguments and a working
  directory, and `CreateProcess` also with other variables, streams and handles of files. Handles of events and
  other objects cannot be handed on, and `CREATE_SUSPENDED` has no effect.
  The caller can wait on the process handle, end the process and read the low byte of the exit code. URLs, documents,
  native applications and elevation are unsupported. Such a program can find the one that has started it,
  and read its memory.
- C++ exceptions of GCC and Visual C++, `__try`/`__except`/`__finally`, processor faults as Windows exceptions.
  A jump to an invalid address reaches Windows exception handlers even after the program clears its stack.
- DLLs of the program, also through `LoadLibrary`. They stay loaded after `FreeLibrary`.
- A drive C for each program, for its saved games and settings: in the folder that Steam makes for
  the game (`steamapps/compatdata/<number>/pfx/drive_c`, as with Proton), or in
  `~/Library/Application Support/Suttung/games/<program>/drive_c`. Steam Cloud loads saved games of
  Windows into the first one.
- Windows and child windows, messages, timers, keyboard, mouse, raw input, DirectInput, message boxes,
  thread CBT hooks, dialogs from templates and standard controls (buttons, labels, edit and rich edit fields,
  list boxes, combo boxes and tabs).
- Game windows are normal windows of macOS, in the Dock and the application switcher. A borderless
  full-screen window gets native full screen, and Control+Command+F changes the full-screen mode.
- The main screen and its current resolution, refresh rate and SDR color format through `QueryDisplayConfig`
  and `DisplayConfigGetDeviceInfo`. Programs can choose another resolution: the Mac keeps its own one, and the
  windows of the program are stretched.
- Drawing with GDI: shapes, bitmaps, text, regions.
- Sound output through `waveOut`, WASAPI, DirectSound with places in space, sounds of DirectMusic, files of `mmio`, and texts on the clipboard, shared with macOS.
- Resources of programs, asynchronous file access, completion ports, timers.
- Visual C++ runtime DLLs that a program brings along. If it does not, they come from the Microsoft
  Visual C++ 2010–2022 installers that Steam downloads with many games. They are unpacked once, into
  `~/Library/Application Support/Suttung/visual-c++`, and never run. Missing DLLs are unpacked again
  when needed, even if the game changes its environment before loading a plugin. Launchers that ask the
  registry for the runtime find the version of the unpacked DLLs.
- The network: TCP and UDP sockets for IPv4 and IPv6 that wait, do not wait, report events, or work in the
  background with events, completion ports and `AcceptEx`/`ConnectEx`; names, network adapters, and WinHTTP.
  macOS checks the certificates for HTTPS, and programs that check them on their own find the authorities of
  macOS in the store `ROOT`. Programs can add encoded certificates to private memory stores.
  `CertGetCertificateChain` checks a certificate with macOS: its authority, dates, usages and, on request, revocation.
  `CertVerifyCertificateChainPolicy` also compares the name of the server.
  This leaves the macOS keychain and the authorities trusted by Schannel unchanged.
- SSPI package discovery, credential queries and Schannel client streams. TLS 1.2 works with
  Secure Transport. Clients that allow TLS 1.3 use the system LibreSSL when its x86-64
  `/usr/lib/libssl.48.dylib` interface is available. A TLS 1.3-only request fails if it is unavailable.
  Both paths require a server name and use macOS certificate validation. When the caller requests
  revocation checks, missing confirmation of certificate status fails the handshake. macOS asks OCSP
  servers, and signed lists of revoked certificates (CRL) are downloaded and checked here.
- A registry that all programs share, in `~/Library/Application Support/Suttung/registry`.
- What Mono needs, and so games made with Unity: thread-local values in the TEB, the registers of
  suspended threads, and heaps with code.
- Movies through media sessions, sample grabbers and source readers of Media Foundation, decoded
  by macOS.
- XInput game controllers through the GameController framework of macOS: the buttons, both sticks,
  both triggers and the directional pad of up to four controllers, the guide button for programs
  that ask for it by its old number, and vibration where the controller can do it. DirectInput
  still has no game controllers.
- A compiler for HLSL of our own, for programs that do not bring a `d3dcompiler_*.dll` along: shaders of models 2 to 5
  in all stages, and effects of Direct3D 10. Descriptions of compiled shaders (`D3DReflect` and the functions for
  signatures).
- DLLs of C++/CLI, as long as only their machine code is used. There is no .NET.
- Programs of 32 bits, with the functions that exist for the others.
- Direct3D 9, 9Ex and 8: the fixed pipeline with lights, fog and texture stages, shaders up to model 3, state
  blocks, multisampling, queries, curved patches, N-patches, `ProcessVertices`, gamma, and presenting to other windows.
- DirectDraw and Direct3D 1 to 7: surfaces with palettes, colour keys and clippers, overlays, small modes of the screen,
  execute buffers, picking, gamma, and viewports, lights and materials as objects.
- Direct3D 10 and 10.1, as further interfaces of the objects of Direct3D 11, with state blocks, descriptions of shaders,
  and effects with pools, compiled or as text.
- Direct3D 11 with feature level 11.0: vertex, geometry, pixel and compute shaders of models 4 and 5, all
  usual textures and buffers, unordered access views, atomic functions on textures, reading depth
  and stencil buffers, multisampling, queries, swap chains with HDR10 and scRGB, deferred contexts
  and command lists, stream output of vertex shaders, tessellation of triangles, quads and isolines,
  geometry shaders after tessellation into points, lines and triangles, predicates that skip
  commands, statistics of the pipeline, and resources that several devices or processes share, also with a
  keyed mutex.
- Direct3D 12 with feature level 12.0 and the interfaces up to `ID3D12Device10` and
  `ID3D12GraphicsCommandList7`: command lists and queues, fences, heaps, descriptor
  tables, root signatures 1.0 and 1.1, render passes, predication, clearing parts of targets,
  indirect drawing with argument and count buffer validation, clearing command list state,
  pipeline libraries with named entries and checks of the pipeline descriptions, the debug layer's checks of
  pipeline state, primitive topology, root signatures and their arguments, descriptor heaps,
  vertex and index buffers and their states at draws, color and depth stencil states at draws and
  clears, target formats, sample counts and bindings at draws, buffer and texture transitions,
  copy resource states and unordered access clear checks, indirect argument states, stream output
  states, shader resource and constant buffer states at draws and dispatches, and its message
  queue with storage and retrieval filters, reports of live application objects, queries,
  resources in tiles that shaders can check for missing memory, and memory shared
  by the resources of a heap.
  Vertex, pixel and compute shaders up to model 5.1, with stream output of vertex shaders and of
  tessellated vertices, and tessellation of patches into triangles, points and lines. From macOS 15
  on also shaders up to model 6.6 (DXIL), with descriptors chosen by the shader, waves, numbers of
  16 bits, functions that are not inlined, mesh and amplification shaders, tessellation into
  triangles, points and lines, and ray tracing of tier 1.1 with static samplers in local root
  signatures, descriptions inside libraries and their named associations, and acceleration
  structures that can be stored in files even after releasing their build inputs.
  Geometry shaders also work after tessellation, and their vertices can go to buffers. Sample masks, resolving
  a part of a texture or the least or greatest sample, textures that the program writes itself, and heaps in memory
  of the program or in file mappings.
  Numbers of type `double` work in all models, although Metal has none. They are slow.
  The GPU generates isolines for drawing and stream output. Shader model 6 also supports
  64-bit integer wave products and exclusive prefix products.

## What is missing

- Our own Visual C++ runtime, for programs that find none in the ways above.
- Schannel servers, client certificates and custom trust stores. Other SSPI packages such as
  Kerberos and NTLM are unavailable.
- In the network: proxies, web sockets, cookies and passwords in WinHTTP, WinINet, and data that
  goes with messages (`WSARecvMsg` gives none).
- In Media Foundation: sinks that belong to the program, its own sound output, decoding
  to textures, recording, and cameras.
- In shaders of model 6: geometry shaders with several streams, and for numbers of type `double` the remainder and functions
  across a wave. Atomic functions with 64 bits need an Apple M3 or A17 Pro or later. On textures there are only the lesser
  and the greater number, without the old value.
- In Direct3D 12: reserved resources need macOS 26.4 and only have two dimensions. Shaders see
  whether all accessed tiles of a reserved texture are mapped, but always see those of a buffer as
  mapped. Pipeline libraries save names and description fingerprints. Metal compiles pipelines
  again on first use after loading a library. Geometry shaders and stream output after tessellation, and
  tessellation into points, read factors back on the CPU. Depth bounds need a graphics card newer than Apple M4 or A18.
  Resolving a stencil, shared handles, several views at once, own places for samples, sampler feedback, variable
  shading rates, conservative rasterization and ordered views are missing, and programs are told so. The debug layer does not instrument shaders for GPU validation.
  It reports missing or mismatched pipeline and root signature state, invalid
  or missing root arguments, missing or invalid vertex and index buffers, inconsistent buffer and
  texture transitions within a command list, and copies of resources in the wrong state. It does
  not check most other misuse of the API.
- In bcrypt: everything but hashes, random numbers, RSA, and AES in the modes CBC, ECB and GCM. Elliptic curves and
  secrets that two sides agree on are missing, and programs are told so. The older functions of advapi32 have no RSA.
- OpenGL.
- Files of `mmio` have no procedures of the program.
- In the compiler for HLSL: numbers of 64 bits, interfaces and namespaces, effects of Direct3D 9 and 11, showing the
  instructions of a shader as text, and values at other places of a pixel (`EvaluateAttribute...`). Shaders of model 6
  have to be compiled already.
- In Direct3D 10 and 11: other processes can only open flat textures with one level and without depth, and buffers.
  There are no counters of the graphics card, and programs are told so. In the statistics of the pipeline, vertices from
  the cache count again, primitives outside of the screen count as drawn, and pixels only count if they pass the depth
  test.
- In Direct3D 9Ex: shared vertex and index buffers, and textures around memory of the program.
- In `SetThreadContext`: breakpoints of the processor for reads and writes. Those for instructions only work where a jump
  or a call leads to, such as the start of a function, because Rosetta ignores the others.
- In DirectWrite: drawing text, fonts that a program brings along, and different styles in one layout.
- Performance counters, other than the numbers of processes. Lists of processes only have the program
  itself and the one that has started it. Memory dumps.
- In the Windows Imaging Component: writing images, palettes and metadata. Transparent parts of windows.
- Sound recording, MIDI music, effects of DirectSound, and the exclusive mode of WASAPI.
- Services and the keys that Windows itself has in the registry.
- Windows data protection (DPAPI). Security descriptors can be made from strings (SDDL), but have no effect.
- Menus, icons, cursors with a picture that are not in files of their own, global hooks, dropping files,
  and input methods.
- All monitors but the main one. On Retina screens, programs that say they know about dense screens get all pixels.
  For the others one pixel covers several of the screen. `SUTTUNG_RETINA=0` does that for all programs, which is faster.
- Stack overflow ends the program instead of raising an exception.
- Exceptions cannot pass through functions of ours that call back into the program, such as
  `qsort` or `DispatchMessage`.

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

Option+Command+1 toggles the performance overlay. `FPS` counts frames the game submits with
`Present`. With VSync off, the game can submit frames faster than macOS displays them. `1% low`
is the frame rate of the slowest 1% of the last 4000 frames, and the graph shows the times of the
last 90 frames. Pauses of a second or more do not count as frames.

Below that are the load and the temperature of the GPU and the CPU, and the memory of the game.
The CPU load is the share of all cores that the game uses. Its temperature is that of the hottest
core where the Mac reports one, or else the mean of all cores. `GUNNLOD_HUD=1` shows the overlay
from the start.

In full screen with VSync off, Suttung draws custom cursors loaded from `.cur` files directly
in the game frame by default. This keeps the macOS pointer still while the mouse moves.
Windowed games and standard Windows pointers use macOS cursors. Set `SUTTUNG_SOFTWARE_CURSOR=0`
to use macOS cursors everywhere.

`GUNNLOD_RAYS=0` hides ray tracing from programs. Structures for ray tracing can be stored if the program asks
about that before it builds them. `GUNNLOD_KEEP_RAYS=1` makes that work for all of them, which takes more memory.

`GUNNLOD_DUMP=1` prints every shader after its translation. `GUNNLOD_FRAMES=folder` saves one
picture of each second there. `GUNNLOD_TIMES=1` reports what frames cost, once a second,
and late frames with what they waited for. It also names the passes for Instruments.
`GUNNLOD_MEMORY=1` reports every ten seconds which textures, buffers and heaps fill the memory, with the size that
the program asked for and the one that Metal takes. `GUNNLOD_VIDEO_MB` is how much memory programs are told of.
`SUTTUNG_SOUND=1` reports gaps in the sound. `MTL_DEBUG_LAYER=1` turns on the checks of Metal itself.
`SUTTUNG_TLS=1` reports negotiated TLS versions, trust errors and the presence of OCSP or
CRL information in the chain, without logging server names or certificate contents.

For programs that do not start: `SUTTUNG_MISSING=1` prints functions that a program needs and that
do not exist here. `SUTTUNG_TRACE=Sleep,TlsGetValue` prints all calls of our functions except the
listed ones, with the thread, four arguments and the caller, and also system calls and exceptions.
`SUTTUNG_TRACE=+GetCursorPos` prints only the listed ones.
`SUTTUNG_WATCH=1` prints where a program reads the process environment block, the lists of modules
or the headers and exports of system DLLs by itself. This is very slow.

Shaders and pipelines are compiled in the background. While a pipeline is not ready, objects that
are drawn in every frame may be missing from a few frames.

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

## License

GPL-3.0-only, see [LICENSE](LICENSE).
