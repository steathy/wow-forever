//! Compiles launcher.rc (icon, manifest, version block) and links it into the exe; the exe's imported DLLs come
//! from System32 only.
fn main() {
    println!("cargo:rerun-if-changed=launcher.rc");
    println!("cargo:rerun-if-changed=launcher.manifest");
    println!("cargo:rerun-if-changed=assets/launcher.ico");
    // The manifest is required (Common Controls 6, DPI awareness): when no resource compiler is found, the
    // build fails here instead of producing an exe without it.
    embed_resource::compile("launcher.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
    // The exe imports DLLs that are not KnownDLLs (version, dnsapi, crypt32, secur32, bcrypt, iphlpapi): Windows
    // would load a copy beside the exe first, also in the elevated helper. 0x800 is LOAD_LIBRARY_SEARCH_SYSTEM32 for
    // the static imports. Bins only: the test program is not changed.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
}
