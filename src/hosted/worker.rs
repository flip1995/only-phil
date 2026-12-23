//! The Worker script: `cloudflare/hosted/worker.js` with the web pages
//! built into it, so one upload has everything and always matches this
//! only-phil version.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const TEMPLATE: &str = include_str!("../../cloudflare/hosted/worker.js");
const ASSETS_LINE: &str = "const ASSETS = {};";
const VERSION_LINE: &str = "const VERSION = \"dev\";";

/// Files only the control panel uses stay on the PC.
fn for_friends(path: &str) -> bool {
    !(path == "control.html" || path.starts_with("assets/control-"))
}

/// The script with `assets` (path, MIME type, contents) built in.
pub fn script_with(assets: &[(String, String, Vec<u8>)]) -> String {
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
    let assets = format!("const ASSETS = {};", serde_json::Value::Object(map));
    TEMPLATE.replacen(ASSETS_LINE, &assets, 1).replacen(
        VERSION_LINE,
        &format!("const VERSION = \"{}\";", env!("CARGO_PKG_VERSION")),
        1,
    )
}

/// The script with this build's web pages.
pub fn script() -> String {
    let assets: Vec<(String, String, Vec<u8>)> = crate::server::assets::all()
        .into_iter()
        .map(|(p, m, d)| (p, m, d.into_owned()))
        .collect();
    script_with(&assets)
}

/// Identifies the uploaded Worker: the version plus a hash of the script, so
/// a new build re-uploads it even when the version number stayed the same
/// (test builds).
pub fn fingerprint() -> String {
    use sha2::Digest as _;
    let hash = sha2::Sha256::digest(script().as_bytes());
    let hex: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}+{hex}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the real script to `$ONLY_PHIL_WORKER_OUT`; the Worker tests
    /// (`npm test` in cloudflare/hosted, with the variable set) load it in workerd.
    #[test]
    #[ignore = "writes a file for the Worker tests"]
    fn write_script() {
        let path = std::env::var("ONLY_PHIL_WORKER_OUT").expect("ONLY_PHIL_WORKER_OUT");
        std::fs::write(path, script()).unwrap();
    }

    #[test]
    fn the_pages_are_built_in_but_not_the_control_panel() {
        assert!(TEMPLATE.contains(ASSETS_LINE) && TEMPLATE.contains(VERSION_LINE));
        let script = script_with(&[
            (
                "index.html".into(),
                "text/html".into(),
                b"<p>hi</p>".to_vec(),
            ),
            (
                "control.html".into(),
                "text/html".into(),
                b"secret".to_vec(),
            ),
            (
                "assets/control-x.js".into(),
                "text/javascript".into(),
                b"x".to_vec(),
            ),
        ]);
        assert!(script.contains(r#""/index.html":["text/html","PHA+aGk8L3A+"]"#));
        assert!(!script.contains("control.html") || !script.contains("c2VjcmV0"));
        assert!(!script.contains("assets/control-x.js"));
        assert!(script.contains(&format!(
            "const VERSION = \"{}\";",
            env!("CARGO_PKG_VERSION")
        )));
    }
}
