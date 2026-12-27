use std::env;
use std::path::{Path, PathBuf};

include!("../../scripts/tokens_codegen.rs");

fn main() {
    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = crate_dir
        .parent()
        .and_then(Path::parent)
        .expect("android/rust must live two levels below repo root")
        .to_path_buf();

    println!(
        "cargo:rerun-if-changed={}",
        repo_root.join("scripts/tokens_codegen.rs").display()
    );
    watch_dir_recursive(&repo_root.join("ui"), "slint");

    // Enforce 16 KB ELF page alignment on Android 15/16+ (Samsung Galaxy S25 Ultra / Play Store requirement)
    // and fail loudly at link time if any libc++/NDK symbol is unresolved.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-lib=android");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,max-page-size=16384");
        println!("cargo:rustc-cdylib-link-arg=-Wl,--no-undefined");
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    generate_design_tokens(&repo_root, &out_dir);

    let ui_mobile = repo_root.join("ui/mobile/main_mobile.slint");
    let config = slint_build::CompilerConfiguration::new()
        .with_include_paths(vec![out_dir, repo_root.join("ui")]);
    slint_build::compile_with_config(&ui_mobile, config)
        .expect("failed to compile ui/mobile/main_mobile.slint");
}
