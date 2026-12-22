//! Makes sure `web/dist` exists so the crate compiles even when the web UI
//! has not been built yet. The server then shows a hint instead of the page.
//! On Windows it also puts the app icon into the .exe.

fn main() {
    let dist = std::path::Path::new("web/dist");
    if !dist.exists() {
        std::fs::create_dir_all(dist).expect("failed to create web/dist");
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=web/dist");
    println!("cargo::rerun-if-changed=assets/icon.ico");

    // Resource ID 1: Explorer shows it, and the tray icon loads it.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile()
            .expect("failed to embed the app icon");
    }
}
