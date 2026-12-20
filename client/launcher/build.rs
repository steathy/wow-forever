//! Compiles launcher.rc (icon, manifest, version block) and links it into the exe.
fn main() {
    println!("cargo:rerun-if-changed=launcher.rc");
    println!("cargo:rerun-if-changed=launcher.manifest");
    println!("cargo:rerun-if-changed=assets/launcher.ico");
    // The manifest is required (Common Controls 6, DPI awareness): when no resource compiler is found, the
    // build fails here instead of producing an exe without it.
    embed_resource::compile("launcher.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
