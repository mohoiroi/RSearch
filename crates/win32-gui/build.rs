use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=resource.rc");
    println!("cargo:rerun-if-changed=icon.ico");

    // Embed UAC requireAdministrator + Common Controls v6 + Icon on release builds.
    if env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let res_obj = out_dir.join("rsearch_res.o");

    let status = Command::new("windres")
        .args([
            "resource.rc",
            "-O",
            "coff",
            "-o",
            res_obj.to_str().expect("valid UTF-8 path"),
        ])
        .status();

    if let Ok(st) = status {
        if st.success() {
            println!("cargo:rustc-link-arg={}", res_obj.display());
        }
    }
}
