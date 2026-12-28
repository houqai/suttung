fn main() {
    // macOS keeps the lowest 4 GB empty otherwise, but Windows shares a page with programs there.
    println!("cargo:rustc-link-arg-bins=-Wl,-pagezero_size,0x1000");
    println!("cargo:rerun-if-changed=build.rs");
}
