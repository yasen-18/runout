//! Embeds the icon, version and manifest.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=../../assets/runout.ico");
    let folder = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{folder}\\app.manifest");
    winresource::WindowsResource::new()
        .set_icon("../../assets/runout.ico")
        .set("ProductName", "Runout")
        .set("FileDescription", "Runout")
        .set("OriginalFilename", "runout.exe")
        .compile()
        .expect("the resource compiler of the Windows SDK");
}
