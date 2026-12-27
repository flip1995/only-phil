//! Builds what goes into the program besides its own code: the Worker for
//! hosted mode (`cloudflare/hosted`, as WebAssembly) and, on Windows, the app
//! icon. Also makes sure `web/dist` exists so the crate compiles even when
//! the web UI has not been built yet; the server then shows a hint instead of
//! the page.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let dist = Path::new("web/dist");
    if !dist.exists() {
        std::fs::create_dir_all(dist).expect("failed to create web/dist");
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=web/dist");
    println!("cargo::rerun-if-changed=assets/icon.ico");
    worker();

    // Resource ID 1: Explorer shows it, and the tray icon loads it.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile()
            .expect("failed to embed the app icon");
    }
}

/// Puts the Worker's `rust.js` and `rust_bg.wasm` into `OUT_DIR`.
fn worker() {
    const TARGET: &str = "wasm32-unknown-unknown";
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    // One folder for every kind of build: it's the same Worker.
    let built = root.join("target/worker");
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap());
    cargo
        .args(["build", "--release", "--locked", "--target", TARGET])
        .arg("--manifest-path")
        .arg(root.join("cloudflare/hosted/Cargo.toml"))
        .arg("--target-dir")
        .arg(&built);
    // Settings for building the app (or for clippy) aren't meant for this.
    for name in [
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTFLAGS",
        "RUSTC_WORKSPACE_WRAPPER",
        "CLIPPY_ARGS",
        "CARGO_BUILD_TARGET",
    ] {
        cargo.env_remove(name);
    }
    let status = cargo.status().expect("failed to run cargo");
    assert!(
        status.success(),
        "the Worker doesn't build (see above; if {TARGET} is missing: `rustup target add {TARGET}`)"
    );

    let out = built.join(TARGET).join("release");
    // Which files it was made of, as cargo wrote them down.
    let files = std::fs::read_to_string(out.join("only_phil_worker.d")).expect("dep-info");
    let (_, files) = files.trim_end().split_once(": ").expect("dep-info");
    for file in files.replace("\\ ", "\0").split(' ') {
        println!("cargo::rerun-if-changed={}", file.replace('\0', " "));
    }
    for file in ["Cargo.toml", "Cargo.lock"] {
        println!("cargo::rerun-if-changed=cloudflare/hosted/{file}");
    }

    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(out.join("only_phil_worker.wasm"))
        .out_name("rust")
        .web(true)
        .expect("wasm-bindgen")
        .typescript(false)
        .remove_name_section(true)
        .omit_default_module_path(true)
        // To start afresh after a crash.
        .reset_state_function(true)
        .generate(std::env::var_os("OUT_DIR").unwrap())
        .expect("wasm-bindgen");
}
