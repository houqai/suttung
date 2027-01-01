fn main() {
    // macOS keeps the lowest 4 GB empty otherwise, but Windows shares a page with programs there. The first
    // 64 KB are never used in Windows either.
    println!("cargo:rustc-link-arg-bins=-Wl,-pagezero_size,0x10000");
    // Programs of 32 bits begin at 0x400000 and have to reach our data, so we live at the end of their 2 GB. Rosetta puts
    // its translation right behind us. For a build with debug information both need about 100 MB, and the page that
    // Windows shares with programs at 0x7ffe0000 must stay free.
    println!("cargo:rustc-link-arg-bins=-Wl,-no_pie,-image_base,0x76000000");
    println!("cargo:rerun-if-changed=build.rs");
}
