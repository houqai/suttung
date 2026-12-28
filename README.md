# Suttung

Runs Windows x64 programs on macOS. Written from scratch in Rust, without dependencies.

Early stage: programs built with mingw-w64 work, on the console and with simple windows of
their own. There is no Direct3D, OpenGL or sound yet, so games do not run.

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

## What is missing

- `msvcrt.dll` and the Visual C++ runtime. Programs that bring the latter along are untested.
- The registry, sound, OpenGL, and Direct3D. The last will be a separate part, Gunnlod.
- Standard controls such as buttons and text fields, menus, dialogs, the clipboard, icons,
  cursors with a picture, hooks, and game controllers.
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
which keeps all windows off the screen.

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
| `src/cocoa.rs` | The connection to the windows of macOS |

## License

GPL-3.0-only, see [LICENSE](LICENSE).
