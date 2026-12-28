# Suttung

Runs Windows x64 programs on macOS. Written from scratch in Rust, without dependencies.

Early stage: console programs built with mingw-w64 work. There are no windows, graphics or
sound yet.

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

## What is missing

- DLLs that come with a program, `msvcrt.dll` and the Visual C++ runtime.
- The registry, windows, sound, and Direct3D. The last will be a separate part, Gunnlod.
- Stack overflow ends the program instead of raising an exception.
- Exceptions cannot pass through functions of ours that call back into the program, such as `qsort`.

## Tests

```sh
brew install mingw-w64
cargo test
```

The tests build real Windows programs from `tests/exe` and run them.

## Source

| Path | Contents |
|---|---|
| `src/pe.rs`, `src/image.rs` | Parsing and loading programs |
| `src/modules.rs` | Finding our replacements for Windows functions |
| `src/kernel32.rs` | Files, memory, modules, time |
| `src/thread.rs`, `src/sync.rs`, `src/locks.rs` | Threads, kernel objects, locks |
| `src/exceptions.rs` | Exceptions and stack unwinding |
| `src/ucrt.rs` | The C runtime |

## License

GPL-3.0-only, see [LICENSE](LICENSE).
