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

/// A program of 32 bits without the C runtime.
fn build_x86(name: &str) -> PathBuf {
    build_x86_with(name, &[])
}
fn build_x86_with(name: &str, flags: &[&str]) -> PathBuf {
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.exe"));
    let status = Command::new("i686-w64-mingw32-gcc")
        .args(["-O1", "-w", "-fno-stack-protector", "-fno-asynchronous-unwind-tables", "-nostdlib", "-Wl,-e,_start"])
        .arg(format!("{}/tests/exe/{name}.c", env!("CARGO_MANIFEST_DIR")))
        .arg("-o")
        .arg(&exe)
        .args(flags)
        .args(["-lkernel32", "-luser32", "-lgdi32", "-lgcc"])
        .status()
        .expect("needs mingw-w64: brew install mingw-w64");
    assert!(status.success());
    exe
}
/// A C++ program of 32 bits with its C runtime. It calculates with SSE, as programs of 64 bits do.
fn build_x86_cpp(name: &str, libraries: &[&str]) -> PathBuf {
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}_x86.exe"));
    let status = Command::new("i686-w64-mingw32-g++")
        .args(["-O1", "-w", "-msse2", "-mfpmath=sse", "-static", "-std=c++17"])
        .arg(format!("{}/tests/exe/{name}.cpp", env!("CARGO_MANIFEST_DIR")))
        .arg("-o")
        .arg(&exe)
        .args(libraries)
        .status()
        .expect("needs mingw-w64: brew install mingw-w64");
    assert!(status.success());
    exe
}
/// Compiles with clang, which knows `__try` and real thread-local variables, unlike gcc.
/// It uses the headers of mingw-w64.
fn compile(dir: &Path, source: &str, flags: &[&str], object: &str) {
    let root = Command::new("x86_64-w64-mingw32-gcc").arg("-print-sysroot").output().unwrap().stdout;
    let headers = Path::new(String::from_utf8(root).unwrap().trim()).join("x86_64-w64-mingw32/include");
    let status = Command::new("clang")
        .current_dir(dir)
        .args(["--target=x86_64-w64-windows-gnu", "-fms-extensions", "-O1", "-Wall", "-c", "-isystem"])
        .arg(headers)
        .args(flags)
        .arg(format!("{}/tests/exe/{source}", env!("CARGO_MANIFEST_DIR")))
        .args(["-o", object])
        .status()
        .unwrap();
    assert!(status.success());
}
fn link(dir: &Path, args: &[&str]) {
    let status = Command::new("x86_64-w64-mingw32-gcc").current_dir(dir).arg("-static").args(args).status().unwrap();
    assert!(status.success());
}

fn suttung(args: &[&str]) -> Output {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(std::thread::current().name().unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_suttung"))
        .args(args)
        .env("SUTTUNG_REGISTRY", dir.join("registry"))
        .env("SUTTUNG_DRIVE", dir.join("drive_c"))
        .current_dir(dir)
        .env("SUTTUNG_TEST", "yes")
        .env("SUTTUNG_HIDDEN", "yes")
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
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    compile(dir, "seh.c", &[], "seh.o");
    link(dir, &["seh.o", "-o", "structured_exceptions.exe"]);
    let exe = dir.join("structured_exceptions.exe");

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
    assert!(String::from_utf8_lossy(&out.stderr).contains("fatal exception 0xc0000005 at"));
    let out = suttung(&[exe_name, "breakpoint"]);
    assert_eq!((out.status.code(), &out.stdout[..]), (Some(3), &b"filter 80000003\n"[..]));
    let out = suttung(&[exe_name, "overflow"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("stack overflow"), "{out:?}");
    let out = suttung(&[exe_name, "empty"]);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("executing 0x0"), "{out:?}");
    let out = suttung(&[exe_name, "empty-filter"]);
    assert_eq!((out.status.code(), &out.stdout[..]), (Some(5), &b"filter c0000005\n"[..]));
}

#[test]
fn fibers() {
    let exe = build("fibers", &["-static"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn hashes() {
    let libraries = ["-static", "-lbcrypt", "-ladvapi32"];
    assert_eq!(run_ok(&build("hashes", &libraries), 42), "");
    // Some structures for RSA are read in another way for programs of 32 bits.
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join("hashes_x86.exe");
    let source = format!("{}/tests/exe/hashes.c", env!("CARGO_MANIFEST_DIR"));
    let status = Command::new("i686-w64-mingw32-gcc").args(["-O1", "-w", &source, "-o"]).arg(&exe).args(libraries).status();
    assert!(status.expect("needs mingw-w64: brew install mingw-w64").success());
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn rare_functions() {
    let exe = build("rare", &["-static", "-lrpcrt4", "-lshlwapi", "-lole32", "-lgdi32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

/// A single uncompressed file in a CAB.
fn cabinet(name: &str, data: &[u8]) -> Vec<u8> {
    let offset = 61 + name.len();
    let size = offset + 8 + data.len();
    let mut cab = b"MSCF\0\0\0\0".to_vec();
    for word in [size, 0, 44, 0, 0x10301, 1, 0, offset, 1, data.len(), 0, 0, 0] {
        cab.extend((word as u32).to_le_bytes());
    }
    cab.extend(name.as_bytes());
    cab.extend([0; 5]);
    for _ in 0..2 {
        cab.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
    }
    cab.extend(data);
    assert_eq!(cab.len(), size);
    cab
}

#[test]
fn xaudio_from_directx() {
    let exe = build("xaudio", &["-static", "-lole32", "-luuid"]);
    let dir = exe.with_extension("home");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    let installer = dir.join("steamapps/common/Steamworks Shared/_CommonRedist/DirectX/Jun2010");
    std::fs::create_dir_all(&installer).unwrap();
    let run = || {
        let out = Command::new(env!("CARGO_BIN_EXE_suttung")).arg(&exe).current_dir(&dir)
            .env("HOME", &dir).env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &dir).env("SUTTUNG_HIDDEN", "1")
            .output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    // Without the installer, the program gets an error and can go on.
    let (code, text) = run();
    assert!(code == Some(2) && text.contains("xaudio2_7.dll is missing"), "{code:?} {text}");
    compile(&dir, "xaudio.c", &["-DLIBRARY", "-ffreestanding"], "library.o");
    link(&dir, &["-shared", "-nostdlib", "-Wl,--entry=0,--export-all-symbols", "library.o", "-lkernel32", "-luuid", "-s", "-o", "XAudio2_7.dll"]);
    let dll = std::fs::read(dir.join("XAudio2_7.dll")).unwrap();
    std::fs::remove_file(dir.join("XAudio2_7.dll")).unwrap();
    std::fs::write(installer.join("Jun2010_XAudio_x64.cab"), cabinet("XAudio2_7.dll", &dll)).unwrap();
    assert_eq!(run(), (Some(42), String::new()));
}

#[test]
fn first_runtime_load() {
    // The file is nested as in the redistributable.
    let exe = build("redist", FREESTANDING);
    let dir = exe.with_extension("home");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    let installer = dir.join("steamapps/common/Steamworks Shared/_CommonRedist/vcredist/2022");
    std::fs::create_dir_all(&installer).unwrap();
    compile(&dir, "redist.c", &["-ffreestanding", "-DRUNTIME"], "runtime.o");
    link(&dir, &["-shared", "-nostdlib", "-Wl,--entry=attach,--export-all-symbols,--out-implib,runtime.a",
        "runtime.o", "-o", "VCRUNTIME140.dll"]);
    compile(&dir, "redist.c", &["-ffreestanding", "-DPLUGIN"], "plugin.o");
    link(&dir, &["-shared", "-nostdlib", "-Wl,--entry=attach", "plugin.o", "runtime.a", "-o", "plugin.dll"]);
    let dll = std::fs::read(dir.join("VCRUNTIME140.dll")).unwrap();
    std::fs::remove_file(dir.join("VCRUNTIME140.dll")).unwrap();
    let inner = cabinet("vcruntime140.dll_amd64", &dll);
    std::fs::write(installer.join("VC_redist.x64.exe"), cabinet("inner", &inner)).unwrap();
    let cache = dir.join("Library/Application Support/Suttung/visual-c++");
    let run = || {
        let out = Command::new(env!("CARGO_BIN_EXE_suttung")).arg(&exe).current_dir(&dir)
            .env("HOME", &dir).env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &dir).env("SUTTUNG_HIDDEN", "1")
            .output().unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    run();
    std::fs::remove_file(cache.join("vcruntime140.dll")).unwrap();
    std::fs::write(cache.join("msvcp140.dll"), &dll).unwrap();
    run();
}

#[test]
fn dlls() {
    let dir = &Path::new(env!("CARGO_TARGET_TMPDIR")).join("dll_files");
    std::fs::create_dir_all(dir).unwrap();
    compile(dir, "library.c", &[], "first.o");
    compile(dir, "library.c", &["-DSECOND"], "second.o");
    compile(dir, "library.c", &["-DREFUSES"], "refuses.o");
    compile(dir, "dll.c", &[], "dll.o");
    let exports = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe/library.def");
    link(dir, &["-shared", "first.o", exports, "-o", "first.dll", "-Wl,--out-implib,libfirst.a"]);
    link(dir, &["-shared", "second.o", "libfirst.a", "-o", "second.dll"]);
    link(dir, &["-shared", "refuses.o", "-o", "refuses.dll"]);
    std::fs::copy(dir.join("refuses.dll"), dir.join("d3dcompiler_43.dll")).unwrap();
    link(dir, &["dll.o", "libfirst.a", "-ldbghelp", "-lpsapi", "-o", "dll.exe"]);
    let exe = dir.join("dll.exe");
    for flags in [&[][..], &["--relocate"]] {
        let out = suttung(&[flags, &[exe.to_str().unwrap()]].concat());
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text, "done\nsecond detached\nfirst detached\n", "{out:?}");
        assert_eq!(out.status.code(), Some(42));
    }
}

#[test]
fn exit_while_a_dll_is_busy() {
    let dir = &Path::new(env!("CARGO_TARGET_TMPDIR")).join("busy_exit");
    std::fs::create_dir_all(dir).unwrap();
    compile(dir, "busy_exit.c", &["-DLIBRARY"], "busy.o");
    compile(dir, "busy_exit.c", &[], "program.o");
    link(dir, &["-shared", "busy.o", "-o", "busy.dll", "-Wl,--out-implib,libbusy.a"]);
    link(dir, &["program.o", "libbusy.a", "-o", "busy_exit.exe"]);
    assert_eq!(run_ok(&dir.join("busy_exit.exe"), 42), "detached\n");
}

#[test]
fn directwrite() {
    let exe = build("dwrite.cpp", &["-static", "-std=c++17", "-ldwrite"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

#[test]
fn images() {
    let exe = build("wic.cpp", &["-static", "-std=c++17", "-lole32", "-lwindowscodecs", "-luuid"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

#[test]
fn signatures() {
    let exe = build("wintrust", &["-static", "-lwintrust", "-lcrypt32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn sockets() {
    let exe = build("sockets", &["-static", "-lws2_32", "-lmswsock", "-liphlpapi", "-luser32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn schannel() {
    let exe = build("schannel", &["-static", "-lsecur32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn http() {
    let exe = build("http", &["-static", "-lwinhttp", "-lws2_32", "-lcrypt32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn network_address_changes() {
    let exe = build("network", &["-static", "-lws2_32", "-liphlpapi"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn named_pipes() {
    let exe = build("pipes", &["-static", "-lshell32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn shell_execute() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shell_execute/child dir");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("marker"), []).unwrap();
    std::fs::write(dir.join("invalid.exe"), b"not an executable").unwrap();
    let exe = build("shell", &["-static", "-lshell32", "-lgdi32"]);
    assert_eq!(run_ok(&exe, 42), "");
}

#[test]
fn steam_dependencies() {
    let dir = &Path::new(env!("CARGO_TARGET_TMPDIR")).join("steam_files");
    let steam = "Library/Application Support/Suttung/steam";
    std::fs::create_dir_all(dir.join(steam)).unwrap();
    compile(dir, "library.c", &[], "first.o");
    compile(dir, "steam.c", &["-DCLIENT"], "client.o");
    compile(dir, "steam.c", &[], "steam.o");
    link(dir, &["-shared", "first.o", "-o", "first.dll", "-Wl,--out-implib,libfirst.a"]);
    link(dir, &["-shared", "client.o", "libfirst.a", "-o", &format!("{steam}/steamclient64.dll")]);
    link(dir, &["steam.o", "-o", "steam.exe"]);
    for flags in [&[][..], &["--relocate"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_suttung"))
            .current_dir(dir)
            .env("HOME", dir)
            .env("SUTTUNG_HIDDEN", "1")
            .env("SteamAppId", "0")
            .args(flags)
            .arg("steam.exe")
            .output().unwrap();
        assert_eq!(out.status.code(), Some(42), "{out:?}");
        assert_eq!(out.stdout, b"first detached\n");
    }
}

/// Each program has a drive C of its own for its files. Folders of a studio that macOS knows are used further.
#[test]
fn files_of_games() {
    let exe = build("saves", &["-static", "-lshell32", "-lole32", "-luuid"]);
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("files_of_games_home");
    let _ = std::fs::remove_dir_all(&home);
    let support = home.join("Library/Application Support");
    std::fs::create_dir_all(support.join("Old Studio")).unwrap();
    std::fs::write(support.join("Old Studio/save.txt"), "old").unwrap();
    let run = |exe: &Path, steam: Option<&Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_suttung"));
        command.arg(exe).env("HOME", &home).env("SUTTUNG_HIDDEN", "yes").env_remove("SUTTUNG_DRIVE");
        command.env_remove("STEAM_COMPAT_DATA_PATH").envs(steam.map(|folder| ("STEAM_COMPAT_DATA_PATH", folder)));
        let out = command.output().unwrap();
        assert_eq!(out.status.code(), Some(42), "{out:?}");
    };
    let second = home.join("second.exe");
    std::fs::copy(&exe, &second).unwrap();
    run(&exe, None);
    run(&second, None);
    // Steam Cloud has put a file on the drive before the start. The folder of macOS is not used then.
    let cloud = home.join("4711/pfx/drive_c/users/steamuser/AppData/LocalLow/Old Studio");
    std::fs::create_dir_all(&cloud).unwrap();
    std::fs::write(cloud.join("save.txt"), "old from the cloud").unwrap();
    // It also makes folders with old names, which are links later.
    let documents = home.join("4711/pfx/drive_c/users/steamuser/My Documents/My Games");
    std::fs::create_dir_all(&documents).unwrap();
    std::fs::write(documents.join("cloud.txt"), "documents").unwrap();
    run(&exe, Some(&home.join("4711")));
    assert_eq!(std::fs::read(home.join("4711/pfx/drive_c/users/steamuser/Documents/My Games/cloud.txt")).unwrap(), b"documents");
    assert_eq!(std::fs::read(cloud.join("save.txt")).unwrap(), b"old and newe cloud");
    let user = home.join("4711/pfx/drive_c/users/steamuser");
    for (old, new) in [("My Documents/My Games", "Documents/My Games"), ("Application Data", "AppData/Roaming"),
        ("Local Settings/Application Data", "AppData/Local")] {
        assert_eq!(user.join(old).canonicalize().unwrap(), user.join(new).canonicalize().unwrap());
    }
    let first = support.join("Suttung/games").join(exe.file_stem().unwrap()).join("drive_c");
    for drive in [first, support.join("Suttung/games/second/drive_c"), home.join("4711/pfx/drive_c")] {
        for file in ["users/steamuser/AppData/LocalLow/New Studio/save.txt", "users/steamuser/Documents/My Games/save.txt",
            "users/steamuser/Saved Games/save.txt", "ProgramData/save.txt", "Any Folder/save.txt"] {
            assert_eq!(std::fs::read(drive.join(file)).unwrap(), b"new", "{file}");
        }
    }
    assert_eq!(std::fs::read(support.join("Old Studio/save.txt")).unwrap(), b"old and new");
    assert!(!support.join("New Studio").exists());
}

/// The compiler's own DLLs, with exceptions that cross from one to another.
#[test]
fn cpp_with_runtime_dlls() {
    let exe = build("exceptions.cpp", &["-std=c++17"]);
    for dll in ["libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll"] {
        let found = Command::new("x86_64-w64-mingw32-gcc").arg(format!("-print-file-name={dll}")).output().unwrap();
        let mut path = PathBuf::from(String::from_utf8(found.stdout).unwrap().trim());
        if !path.is_absolute() {
            // Not in the library path of this installation, but in the bin directory of the target.
            let root = Command::new("x86_64-w64-mingw32-gcc").arg("-print-sysroot").output().unwrap().stdout;
            path = Path::new(String::from_utf8(root).unwrap().trim()).join("x86_64-w64-mingw32/bin").join(dll);
        }
        std::fs::copy(&path, exe.with_file_name(dll)).unwrap();
    }
    assert_eq!(run_ok(&exe, 42), "done\n");
}

/// Nothing is shown on the screen, see `SUTTUNG_HIDDEN`.
#[test]
fn windows_drawing_and_input() {
    let exe = build("window", &["-static", "-lgdi32", "-luser32"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

/// A program that knows about dense screens gets all pixels of a Retina screen.
#[test]
fn windows_in_all_pixels() {
    let exe = build("window", &["-static", "-DKNOWS_DENSITY", "-lgdi32", "-luser32"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

#[test]
fn dialogs_and_controls() {
    let exe = build("dialogs", &["-static", "-lgdi32", "-luser32", "-lcomctl32"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

#[test]
fn direct_input() {
    let exe = build("dinput", &["-static", "-luser32", "-ldinput8", "-ldxguid"]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

/// XInput, with a controller that the test writes into a file.
#[test]
fn xinput_gamepad() {
    let exe = build("xinput", &["-static"]);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("xinput");
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("controller");
    let out = Command::new(env!("CARGO_BIN_EXE_suttung"))
        .arg(&exe)
        .arg(&state)
        .env("SUTTUNG_REGISTRY", dir.join("registry"))
        .env("SUTTUNG_DRIVE", dir.join("drive_c"))
        .env("SUTTUNG_HIDDEN", "yes")
        .env("SUTTUNG_FAKE_GAMEPAD", format!("@{}", state.display()))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(42), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "done\n");
}

#[test]
fn clipboard_sound_and_system() {
    let exe = build("system", &[
        "-static", "-lgdi32", "-luser32", "-lwinmm", "-lole32", "-loleaut32", "-lshell32", "-ladvapi32", "-luuid",
    ]);
    assert_eq!(run_ok(&exe, 42), "done\n");
}

/// The result is 43 on computers without a graphics card, such as virtual machines.
#[test]
fn direct3d_11() {
    let exe = build("d3d11.cpp", &["-static", "-std=c++17", "-ld3d11", "-ldxgi", "-lgdi32", "-luser32", "-luuid"]);
    let out = suttung(&[exe.to_str().unwrap(), concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe")]);
    assert!(matches!(out.status.code(), Some(42 | 43)), "{out:?}");
}

#[test]
fn direct3d_11_of_32_bits() {
    let exe = build_x86_cpp("d3d11", &["-ld3d11", "-ldxgi", "-lgdi32", "-luser32", "-luuid", "-ldxguid"]);
    let out = suttung(&[exe.to_str().unwrap(), concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe")]);
    assert!(matches!(out.status.code(), Some(42 | 43)), "{out:?}");
}

#[test]
fn direct3d_10() {
    let libraries = ["-ld3d10", "-ldxgi", "-lgdi32", "-luser32", "-luuid"];
    let exe = build("d3d10.cpp", &[&["-static", "-std=c++17"][..], &libraries].concat());
    for exe in [exe, build_x86_cpp("d3d10", &libraries)] {
        let out = suttung(&[exe.to_str().unwrap(), concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe")]);
        assert!(matches!(out.status.code(), Some(42 | 43)), "{out:?}");
    }
}

#[test]
fn shader_compiler() {
    let libraries = ["-ld3d11", "-ld3d9", "-ldxgi", "-lgdi32", "-luser32", "-luuid", "-ldxguid"];
    let exe = build("hlsl.cpp", &[&["-static", "-std=c++17"][..], &libraries].concat());
    for exe in [exe, build_x86_cpp("hlsl", &libraries)] {
        let out = suttung(&[exe.to_str().unwrap()]);
        assert!(matches!(out.status.code(), Some(42 | 43)), "{out:?}");
    }
}

#[test]
fn shared_resources() {
    let libraries = ["-ld3d11", "-ld3d9", "-ldxgi", "-lgdi32", "-luser32", "-luuid"];
    let exe = build("shared.cpp", &[&["-static", "-std=c++17"][..], &libraries].concat());
    for exe in [exe, build_x86_cpp("shared", &libraries)] {
        let out = suttung(&[exe.to_str().unwrap()]);
        assert!(matches!(out.status.code(), Some(42 | 43)), "{out:?}");
    }
}

#[test]
fn direct3d_12() {
    let exe = build("d3d12.cpp", &["-static", "-std=c++17", "-ld3d12", "-ldxgi", "-lgdi32", "-luser32", "-luuid", "-ldxguid"]);
    let out = suttung(&[exe.to_str().unwrap(), concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe/dxil")]);
    assert!(matches!(out.status.code(), Some(42 | 43)), "{out:?}");
}

/// The older parts of DirectX, which programs of 32 bits use most.
fn old_directx(name: &str, library: &[&str]) {
    let flags = ["-lgdi32", "-luser32", "-luuid", "-ldxguid"];
    let exe = build(name, &[library, &flags].concat());
    assert_eq!(run_ok(&exe, 42), "done\n");
    assert_eq!(run_ok(&build_x86_with(name, &[library, &flags].concat()), 42), "done\n");
}
#[test]
fn direct3d_9() {
    old_directx("d3d9", &["-ld3d9"]);
}
#[test]
fn direct_sound() {
    old_directx("dsound", &["-lole32"]);
}
#[test]
fn directdraw_and_direct3d_up_to_7() {
    old_directx("ddraw", &["-lddraw", "-lwinmm"]);
}
#[test]
fn direct3d_8() {
    old_directx("d3d8", &[]);
}

#[test]
fn movies() {
    let flags = ["-static", "-municode", "-std=c++17", "-lmfplat", "-lmf", "-lmfreadwrite", "-lmfuuid", "-lole32", "-luuid"];
    let exe = build("movie.cpp", &flags);
    let out = suttung(&[exe.to_str().unwrap(), concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe/movie.mp4")]);
    assert_eq!(out.status.code(), Some(42), "{out:?}");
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

#[test]
fn program_of_32_bits() {
    assert_eq!(run_ok(&build_x86("x86"), 42), "done\n");
}
/// Compiled as by Visual C++, and with the handlers of msvcrt.dll.
#[test]
fn exceptions_of_32_bits() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let run = |program: &str, args: &[&str]| {
        assert!(Command::new(program).current_dir(dir).args(args).status().unwrap().success());
    };
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/exe/x86_catch.cpp");
    run("clang", &["--target=i686-pc-windows-msvc", "-fms-extensions", "-fcxx-exceptions", "-fexceptions",
        "-fno-threadsafe-statics", "-O1", "-Wall", "-Wno-missing-noreturn", "-c", source, "-o", "x86_catch.obj"]);
    run("i686-w64-mingw32-objcopy", &["-R", ".sxdata", "x86_catch.obj"]);
    run("i686-w64-mingw32-gcc", &["-nostdlib", "-Wl,-e,_start", "-o", "x86_catch.exe", "x86_catch.obj", "-lmsvcrt-os",
        "-lkernel32"]);
    assert_eq!(run_ok(&dir.join("x86_catch.exe"), 42), "done\n");
}
/// Rosetta translates everything again when code is changed or goes away, while other threads are running.
#[test]
fn changing_code_of_32_bits() {
    assert_eq!(run_ok(&build_x86("x86_code"), 42), "busy\nmade\ndone\n");
}
