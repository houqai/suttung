#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
compile_error!("suttung must be built for x86_64-apple-darwin");

mod about;
mod bundle;
mod ciphers;
mod cocoa;
mod crypt32;
mod devices;
mod drive;
mod dmusic;
mod dsound;
mod dwrite;
mod exceptions;
mod facade;
mod gamepad;
mod gdi32;
mod graphics;
mod hashes;
mod rsa;
mod hlsl;
mod image;
mod kernel32;
mod loader;
mod locks;
mod media;
mod mmio;
mod modules;
mod mscoree;
mod net;
mod notices;
mod old;
mod ole32;
mod pe;
mod peb;
mod rare;
mod profile;
mod directx;
mod redist;
mod registry;
mod schannel;
mod security;
mod shell;
mod small;
mod steam;
mod sync;
mod sys;
mod syscalls;
mod thread;
mod trace;
mod ucrt;
mod user32;
mod watch;
mod wasapi;
mod wic;
mod winmm;
mod wintrust;
mod x86;

#[global_allocator]
static ALLOCATOR: narrow::low::Allocator = narrow::low::Allocator;

pub const EXIT_LOADER_ERROR: i32 = 127;

const USAGE: &str = "usage: suttung [--relocate] program.exe [args...]
       suttung steam [numbers or addresses of games]   starts Steam, which starts Windows games with Suttung
       suttung steam --remove                          takes this back";

/// Only returns if the program could not be started.
fn run() -> Result<std::convert::Infallible, String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // Debug switch: ignore the preferred address, so relocations are exercised.
    let relocate = args.first().is_some_and(|a| a == "--relocate");
    if relocate {
        args.remove(0);
    }
    match args.first().map(|a| &a[..]) {
        Some("--version") => {
            println!("Suttung {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        Some("steam") => {
            let is_removal = args.get(1).is_some_and(|a| a == "--remove");
            if is_removal { steam::setup::remove()? } else { steam::setup::run(&args[1..])? }
            std::process::exit(0);
        }
        // The launcher asks this before it adds a program, and starts it with `--app`, which reads its settings.
        Some("--about") => {
            let path = args.get(1).ok_or(USAGE)?;
            x86::start(path); // otherwise files with 32 bits are not read
            println!("{}", about::describe(std::path::Path::new(path), args.get(2).map(std::path::Path::new))?);
            std::process::exit(0);
        }
        Some("--app") => {
            args.remove(0);
            steam::setup::preferences();
        }
        // Steam starts games this way, see `steam::setup`.
        Some("--steam") => {
            let what = args.get(1).map_or("", |a| a);
            // Other questions are about paths, and small programs that prepare a game for Windows.
            if what != "waitforexitandrun" {
                std::process::exit(0);
            }
            args.drain(..2);
            steam::setup::preferences();
            steam::arguments::restore(&mut args);
            if let Some(program) = args.first_mut() {
                steam::prefer_x64(program);
            }
        }
        _ => {}
    }
    let path = args.first().ok_or(USAGE)?;
    x86::start(path);
    drive::choose(std::path::Path::new(path));
    redist::prepare();
    if let Err(e) = bundle::enter(path) {
        eprintln!("suttung: no name and icon for the Dock: {e}");
    }

    kernel32::parent::init();
    kernel32::init(&args);
    ucrt::init(&args);
    graphics::init();
    exceptions::signals::install_handlers();
    syscalls::share_page()?;
    let (entry, stack_size) = loader::load_program(path, relocate)?;
    profile::start();
    thread::start_main(entry, stack_size)?;
    // macOS wants all window functions on the first thread of the process, so the program
    // gets a thread of its own. It ends the process.
    cocoa::serve()
}

fn main() {
    let Err(e) = run();
    eprintln!("suttung: {e}");
    std::process::exit(EXIT_LOADER_ERROR);
}
