//! Embeds the desktop crate's manifest: its own build script can only do so for its own programs.

fn main() {
    println!("cargo:rerun-if-changed=../desktop/app.manifest");
    let folder = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{folder}\\..\\desktop\\app.manifest");
}
