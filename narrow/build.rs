fn main() {
    // For the tests, which need the lowest 2 GB like the program itself.
    println!("cargo:rustc-link-arg=-Wl,-pagezero_size,0x10000");
    println!("cargo:rustc-link-arg=-Wl,-no_pie,-image_base,0x7a000000");
    println!("cargo:rerun-if-changed=build.rs");
}
