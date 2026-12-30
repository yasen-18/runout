//! Embeds the icon and version, and the desktop crate's manifest: its own build script can only do
//! so for its own programs.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../desktop/app.manifest");
    println!("cargo:rerun-if-changed=../../assets/runout.ico");
    let folder = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{folder}\\..\\desktop\\app.manifest");
    winresource::WindowsResource::new()
        .set_icon("../../assets/runout.ico")
        .set("ProductName", "Runout")
        .set("FileDescription", "Runout")
        .set("OriginalFilename", "runout.exe")
        .compile()
        .expect("the resource compiler of the Windows SDK");
}
