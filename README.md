# Suttung

Runs Windows x64 programs on macOS. Written from scratch in Rust, without dependencies.

Early stage: programs built with mingw-w64 work, on the console and with simple windows of
their own. SDL2 works with its software renderer. There is no Direct3D or OpenGL yet, so most
games do not run.

## Usage

```sh
cargo run --release -- program.exe [arguments]
```

Suttung is an x86-64 program. On Apple silicon it runs under Rosetta 2, together with the
Windows code. Rust needs the target once: `rustup target add x86_64-apple-darwin`.

If a program calls a Windows function that does not exist here yet, Suttung prints its name
and exits with code 127.

## What works

- Loading PE32+ programs: relocations, imports, thread-local storage.
- The C runtime (UCRT): files, printf, scanf, strings, math, time.
- Threads, events, mutexes, semaphores, critical sections, SRW locks, condition variables.
- C++ exceptions, `__try`/`__except`/`__finally`, processor faults as Windows exceptions.
- DLLs of the program, also through `LoadLibrary`. They stay loaded after `FreeLibrary`.
- Windows and child windows, messages, timers, keyboard, mouse, raw input, message boxes.
- Drawing with GDI: shapes, bitmaps, text, regions.
- Sound output through `waveOut`, and texts on the clipboard, shared with macOS.

## What is missing

- `msvcrt.dll` and the Visual C++ runtime. Programs that bring the latter along are untested.
- OpenGL and Direct3D. The latter will be a separate part, Gunnlod.
- WASAPI, DirectSound and sound recording. COM has no classes at all.
- The registry (it is always empty), resources, and asynchronous file access.
- Standard controls such as buttons and text fields, menus, dialogs from templates, icons,
  cursors with a picture, hooks, dropping files, input methods, and game controllers.
- Other screen resolutions, and all monitors but the main one. On Retina screens one pixel
  of the program covers several of the screen.
- Stack overflow ends the program instead of raising an exception.
- Exceptions cannot pass through functions of ours that call back into the program, such as
  `qsort` or `DispatchMessage`.

## Tests

```sh
brew install mingw-w64
cargo test
```

The tests build real Windows programs from `tests/exe` and run them. They set `SUTTUNG_HIDDEN`,
which keeps all windows off the screen, mutes the sound and leaves the clipboard alone.

SDL2 has a test suite too. Of the 308 tests of `testautomation.exe` from SDL 2.32.10, 291 pass, 8
are disabled by SDL, and 9 fail: they need WASAPI, DirectSound, DirectInput or a graphics card.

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
| `src/winmm.rs` | Sound |
| `src/ole32.rs`, `src/shell.rs` | COM basics, and small parts of other system DLLs |
| `src/cocoa.rs` | The connection to the windows and the clipboard of macOS |

## License

GPL-3.0-only, see [LICENSE](LICENSE).
