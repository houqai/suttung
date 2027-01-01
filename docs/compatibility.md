[← Suttung](../README.md)

# Compatibility

What Suttung can do, and what it cannot do yet. It changes quickly.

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
- DirectWrite with the fonts of macOS and those that a program brings along: families, metrics, pictures and outlines of
  glyphs, and layouts of text that report their size.
- The Windows Imaging Component: reading images with ImageIO, and converting, scaling, cutting and turning them.
- Memory pressure notifications, shared executable sections and unwind callbacks for generated code.
  Runtimes can register Windows Error Reporting modules locally. Suttung does not submit reports.
- `CreateProcess` and `ShellExecuteExW` start Windows x64 executables through Suttung with arguments and a working
  directory, and `CreateProcess` also with other variables, streams and handles of files. Handles of events and
  other objects cannot be handed on, and `CREATE_SUSPENDED` has no effect.
  The caller can wait on the process handle, end the process and read the low byte of the exit code. URLs, documents,
  native applications and elevation are unsupported. Such a program can find the one that has started it,
  and read its memory.
- Programs made with NW.js, which contains Chromium. Suttung adds the switches `--no-sandbox`, `--single-process`
  and `--in-process-gpu`, since Chromium otherwise hands many kinds of handles to other processes. Without its sandbox,
  only run those that you trust.
- C++ exceptions of GCC and Visual C++, `__try`/`__except`/`__finally`, processor faults as Windows exceptions.
  A jump to an invalid address reaches Windows exception handlers even after the program clears its stack.
- DLLs of the program, also through `LoadLibrary`. They stay loaded after `FreeLibrary`.
- A drive C for each program, for its saved games and settings: in the folder that Steam makes for
  the game (`steamapps/compatdata/<number>/pfx/drive_c`), or in
  `~/Library/Application Support/Suttung/games/<program>/drive_c`. Steam Cloud loads saved games of
  Windows into the first one.
- Windows and child windows, messages, timers, keyboard, mouse, raw input, DirectInput, message boxes,
  thread CBT hooks, dialogs from templates and standard controls (buttons, labels, edit and rich edit fields,
  list boxes, combo boxes and tabs).
- Game windows are normal windows of macOS, in the Dock and the application switcher. A borderless
  full-screen window gets native full screen, and Control+Command+F changes the full-screen mode.
- The main screen and its current resolution, refresh rate and SDR color format through `QueryDisplayConfig`
  and `DisplayConfigGetDeviceInfo`. Programs can choose another resolution: the Mac keeps its own one, and the
  windows of the program are stretched. A borderless game window in the corner of the screen, as large as one of its
  resolutions, is stretched over the whole screen too.
- Drawing with GDI: shapes, bitmaps, text, regions.
- Sound output through `waveOut`, WASAPI, DirectSound with places in space, sounds of DirectMusic, files of `mmio`, and texts on the clipboard, shared with macOS.
- Resources of programs, asynchronous file access, completion ports, timers.
- Visual C++ runtime DLLs that a program brings along. If it does not, they come from the Microsoft
  Visual C++ 2010–2022 installers that Steam downloads with many games. They are unpacked once, into
  `~/Library/Application Support/Suttung/visual-c++`, and never run. Missing DLLs are unpacked again
  when needed, even if the game changes its environment before loading a plugin. Launchers that ask the
  registry for the runtime find the version of the unpacked DLLs.
- XAudio2 up to version 2.7, X3DAudio and XAPOFX. They come from the installer of DirectX from June 2010, which Steam
  downloads with the games that need it, and are unpacked beside the DLLs of Visual C++. Without that installer,
  such games have no sound.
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
- OpenGL. Programs are told that there is none, and some then go on to Direct3D.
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
- In DirectWrite: drawing whole layouts, and different styles in one layout.
- Performance counters, other than the numbers of processes. Lists of processes only have the program
  itself and the one that has started it. Memory dumps.
- In the Windows Imaging Component: writing images, palettes and metadata. Transparent parts of windows.
- XAudio2 2.8 and 2.9 of Windows itself. Many games bring their own copy, which works.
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
