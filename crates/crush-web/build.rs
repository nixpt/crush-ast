//! Gives the browser module an 8 MiB stack instead of rustc's 1 MiB default.
//!
//! The compiler recurses over nested source. Running off the end of a wasm
//! module's stack traps with "memory access out of bounds" and leaves the stack
//! pointer where it was, so every later call into the module traps too, until
//! the page reloads. The parser refuses source nested deeper than
//! `DEFAULT_MAX_PARSE_DEPTH` (256 on wasm32); this is the room that limit needs.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=8388608");
    }
}
