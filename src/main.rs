#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
compile_error!("suttung must be built for x86_64-apple-darwin");

mod cocoa;
mod exceptions;
mod gdi32;
mod graphics;
mod image;
mod kernel32;
mod loader;
mod locks;
mod media;
mod modules;
mod net;
mod ole32;
mod pe;
mod shell;
mod small;
mod sync;
mod sys;
mod thread;
mod ucrt;
mod user32;
mod wasapi;
mod winmm;

pub const EXIT_LOADER_ERROR: i32 = 127;

/// Only returns if the program could not be started.
fn run() -> Result<std::convert::Infallible, String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // Debug switch: ignore the preferred address, so relocations are exercised.
    let relocate = args.first().is_some_and(|a| a == "--relocate");
    if relocate {
        args.remove(0);
    }
    let path = args.first().ok_or("usage: suttung [--relocate] program.exe [args...]")?;

    kernel32::init(&args);
    ucrt::init(&args);
    graphics::init();
    exceptions::signals::install_handlers();
    let (entry, stack_size) = loader::load_program(path, relocate)?;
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
