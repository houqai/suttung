//! Builds real Windows executables with mingw-w64 and runs them.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// For programs without the C runtime.
const FREESTANDING: &[&str] = &["-ffreestanding", "-nostdlib", "-Wl,--entry=start,--dynamicbase", "-lkernel32"];

fn build(name: &str, flags: &[&str]) -> PathBuf {
    // Each test gets its own output, since tests run in parallel.
    let id = std::thread::current().name().unwrap().to_owned();
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{id}.exe"));
    let (source, compiler) = match name.ends_with(".cpp") {
        true => (name.to_owned(), "x86_64-w64-mingw32-g++"),
        false => (format!("{name}.c"), "x86_64-w64-mingw32-gcc"),
    };
    let status = Command::new(compiler)
        .args(["-O1", "-Wall"])
        .arg(format!("{}/tests/exe/{source}", env!("CARGO_MANIFEST_DIR")))
        .arg("-o")
        .arg(&exe)
        .args(flags)
        .status()
        .expect("needs mingw-w64: brew install mingw-w64");
    assert!(status.success());
    exe
}

fn suttung(args: &[&str]) -> Output {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(std::thread::current().name().unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_suttung"))
        .args(args)
        .current_dir(dir)
        .env("SUTTUNG_TEST", "yes")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Most programs exit without reading this, so a broken pipe is fine.
    let _ = child.stdin.take().unwrap().write_all(b"15 word\n");
    child.wait_with_output().unwrap()
}

/// Runs a program and returns its output.
fn run_ok(exe: &Path, code: i32) -> String {
    let out = suttung(&[exe.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn assert_hello(out: Output) {
    let text = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(42), "{:?}\n{text}{err}", out.status);
    assert!(text.starts_with("Hello from Windows code!\n"), "{text}");
    assert!(text.contains("Привет\n"), "{text}");
    assert!(text.ends_with(" \"two words\"\n"), "{text}");
}

#[test]
fn hello() {
    let exe = build("hello", FREESTANDING);
    assert_hello(suttung(&[exe.to_str().unwrap(), "two words"]));
}

#[test]
fn hello_relocated() {
    let exe = build("hello", FREESTANDING);
    assert_hello(suttung(&["--relocate", exe.to_str().unwrap(), "two words"]));
}

#[test]
fn c_runtime() {
    let exe = build("crt", &["-lm"]);
    for flags in [&[][..], &["--relocate"]] {
        let out = suttung(&[flags, &[exe.to_str().unwrap(), "two words"]].concat());
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text, "read 15 word, argc=2 argv[1]=two words\natexit ran\n", "{:?}", out);
        assert_eq!(out.status.code(), Some(42));
    }
}

#[test]
fn threads() {
    let exe = build("threads", &["-static"]);
    let out = run_ok(&exe, 42);
    assert_eq!(out, "done\n");
}

#[test]
fn cpp() {
    let exe = build("threads.cpp", &["-static", "-std=c++17"]);
    assert_eq!(run_ok(&exe, 0), "4000 0 42 a=1 b=2 1.50 ff 123\n");
}

#[test]
fn cpp_exceptions_and_streams() {
    let exe = build("exceptions.cpp", &["-static", "-std=c++17"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
    let out = suttung(&[exe.to_str().unwrap(), "uncaught"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("nobody catches this"));
}

#[test]
fn structured_exceptions() {
    // Only clang knows __try. It uses the headers of mingw-w64, and gcc links.
    let headers = Command::new("x86_64-w64-mingw32-gcc").arg("-print-sysroot").output().unwrap().stdout;
    let headers = Path::new(String::from_utf8(headers).unwrap().trim()).join("x86_64-w64-mingw32/include");
    let object = Path::new(env!("CARGO_TARGET_TMPDIR")).join("seh.o");
    let status = Command::new("clang")
        .args(["--target=x86_64-w64-windows-gnu", "-fms-extensions", "-O1", "-Wall", "-c", "-isystem"])
        .arg(headers)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe/seh.c"))
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap();
    assert!(status.success());
    let exe = object.with_file_name("structured_exceptions.exe");
    let status = Command::new("x86_64-w64-mingw32-gcc").arg(&object).arg("-static").arg("-o").arg(&exe).status().unwrap();
    assert!(status.success());

    let exe_name = exe.to_str().unwrap();
    assert_eq!(run_ok(&exe, 42), "done\n");
    let out = suttung(&["--relocate", exe_name]);
    assert_eq!(out.status.code(), Some(42), "{out:?}");

    // The exit code is the low byte of the exception code.
    let out = suttung(&[exe_name, "crash"]);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("access violation"), "{out:?}");
    let out = suttung(&[exe_name, "filter"]);
    assert_eq!((out.status.code(), &out.stdout[..]), (Some(5), &b"filter c0000005\n"[..]));
    let out = suttung(&[exe_name, "overflow"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("stack overflow"), "{out:?}");
}

#[test]
fn suspend_and_low_level_files() {
    let exe = build("suspend", &["-static"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

#[test]
fn missing_function_is_named() {
    let exe = build("missing", FREESTANDING);
    let out = suttung(&[exe.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(127));
    assert!(String::from_utf8_lossy(&out.stderr).contains("KERNEL32.dll!Beep"));
}

#[test]
fn rejects_other_files() {
    let out = suttung(&[concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")]);
    assert_eq!(out.status.code(), Some(127));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no MZ header"));
}
