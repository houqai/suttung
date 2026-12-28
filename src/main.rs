#[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
compile_error!("suttung must be built for x86_64-apple-darwin");

mod exceptions;
mod image;
mod kernel32;
mod locks;
mod modules;
mod pe;
mod sync;
mod sys;
mod thread;
mod ucrt;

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

    let file = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let pe = pe::parse(&file)?;
    let img = image::Image::load(&file, &pe, !relocate)?;
    if pe.entry_rva == 0 || pe.entry_rva >= pe.image_size {
        return Err("bad entry point".into());
    }
    kernel32::init(img.base, img.size, &args);
    ucrt::init(&args);

    img.publish(&pe)?;
    exceptions::signals::install_handlers();
    let tls = img.tls(&pe)?;
    thread::start_main(img.base, img.base + pe.entry_rva, tls, pe.stack_size)
}

fn main() {
    let Err(e) = run();
    eprintln!("suttung: {e}");
    std::process::exit(EXIT_LOADER_ERROR);
}
