//! Embeds the built `noctis.exe` (env `NOCTIS_PAYLOAD`), the icon and the manifest.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/noctis.ico");
    println!("cargo:rerun-if-changed=../../assets/app.manifest");
    println!("cargo:rerun-if-env-changed=NOCTIS_PAYLOAD");

    let payload = match std::env::var_os("NOCTIS_PAYLOAD").filter(|p| !p.is_empty()) {
        Some(p) => {
            let p = Path::new(&p);
            println!("cargo:rerun-if-changed={}", p.display());
            let bytes = std::fs::read(p)
                .unwrap_or_else(|e| panic!("NOCTIS_PAYLOAD {}: {e}", p.display()));
            assert!(bytes.starts_with(b"MZ"), "NOCTIS_PAYLOAD is not a Windows program");
            bytes
        }
        // Lets `cargo check` and the tests work; installing then says what is missing.
        None => vec![],
    };
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("payload.bin"), payload).unwrap();

    // The manifest asks for no elevation; Windows guesses otherwise from "setup".
    winresource::WindowsResource::new()
        .set_icon("../../assets/noctis.ico")
        .set("ProductName", "Noctis")
        .set("FileDescription", "Noctis Setup")
        .set("CompanyName", "Noctis")
        .set("OriginalFilename", "noctis-setup.exe")
        .set_manifest(include_str!("../../assets/app.manifest"))
        .compile()
        .expect("Windows resources");
}
