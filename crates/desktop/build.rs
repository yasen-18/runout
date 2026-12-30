//! Embeds a manifest declaring Windows 10/11 support. Windows refuses WS_EX_LAYERED on child
//! windows for programs that do not declare it.

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    let folder = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{folder}\\app.manifest");
}
