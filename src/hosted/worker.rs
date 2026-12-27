//! The Worker's modules: `cloudflare/hosted` as `build.rs` compiled it, with
//! the web pages built into `build.js`, so one upload has everything and
//! always matches this only-phil version.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// The entry module.
pub const MAIN: &str = "worker.js";
/// The generated module.
const BUILD: &str = "build.js";

macro_rules! file {
    ($($path:tt)*) => {
        include_bytes!(concat!($($path)*)).as_slice()
    };
}
const MODULES: &[(&str, &[u8])] = &[
    (MAIN, file!("../../cloudflare/hosted/js/worker.js")),
    ("host.js", file!("../../cloudflare/hosted/js/host.js")),
    ("warmup.js", file!("../../cloudflare/hosted/js/warmup.js")),
    ("rust.js", file!(env!("OUT_DIR"), "/rust.js")),
    ("rust_bg.wasm", file!(env!("OUT_DIR"), "/rust_bg.wasm")),
];

/// A module's file name and code.
pub type Module = (&'static str, Vec<u8>);

/// Files only the control panel uses stay on the PC.
fn for_friends(path: &str) -> bool {
    !(path == "control.html" || path.starts_with("assets/control-"))
}

/// The modules with `assets` (path, MIME type, contents) built in.
fn modules_with(assets: &[(String, String, Vec<u8>)]) -> Vec<Module> {
    let map: serde_json::Map<String, serde_json::Value> = assets
        .iter()
        .filter(|(path, _, _)| for_friends(path))
        .map(|(path, mime, data)| {
            (
                format!("/{path}"),
                serde_json::json!([mime, STANDARD.encode(data)]),
            )
        })
        .collect();
    let build = format!(
        "export const ASSETS = {};\nexport const VERSION = \"{}\";\n",
        serde_json::Value::Object(map),
        env!("CARGO_PKG_VERSION")
    );
    MODULES
        .iter()
        .map(|&(name, code)| (name, code.to_owned()))
        .chain([(BUILD, build.into_bytes())])
        .collect()
}

/// The modules with this build's web pages.
pub fn modules() -> Vec<Module> {
    let assets: Vec<(String, String, Vec<u8>)> = crate::server::assets::all()
        .into_iter()
        .map(|(p, m, d)| (p, m, d.into_owned()))
        .collect();
    modules_with(&assets)
}

/// Identifies the uploaded Worker: the version plus a hash of the modules, so
/// a new build re-uploads it even when the version number stayed the same
/// (test builds).
pub fn fingerprint() -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    for (name, code) in modules() {
        hasher.update(name);
        hasher.update([0]);
        hasher.update(code);
        hasher.update([0]);
    }
    let hash = hasher.finalize();
    let hex: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}+{hex}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the modules, as they are uploaded, to `cloudflare/hosted/build`:
    /// the Worker tests (`npm test` there) load them in workerd.
    #[test]
    #[ignore = "writes files for the Worker tests"]
    fn write_worker() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/cloudflare/hosted/build");
        std::fs::create_dir_all(dir).unwrap();
        for (name, code) in modules() {
            std::fs::write(std::path::Path::new(dir).join(name), code).unwrap();
        }
    }

    #[test]
    fn the_pages_are_built_in_but_not_the_control_panel() {
        let file = |path: &str, mime: &str, data: &[u8]| (path.into(), mime.into(), data.to_vec());
        let modules = modules_with(&[
            file("index.html", "text/html", b"<p>hi</p>"),
            file("control.html", "text/html", b"secret"),
            file("assets/control-x.js", "text/javascript", b"x"),
        ]);
        let (_, build) = modules.iter().find(|(name, _)| *name == BUILD).unwrap();
        let build = std::str::from_utf8(build).unwrap();
        assert!(build.contains(r#""/index.html":["text/html","PHA+aGk8L3A+"]"#));
        assert!(!build.contains("control"));
        assert!(build.contains(&format!(
            "const VERSION = \"{}\";",
            env!("CARGO_PKG_VERSION")
        )));
    }
}
