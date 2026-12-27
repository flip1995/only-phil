//! The Worker's modules: `cloudflare/hosted/src/`, with the web pages built
//! into `build.js`, so one upload has everything and always matches this
//! only-phil version.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

macro_rules! modules {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../cloudflare/hosted/src/", $name)))),*]
    };
}

/// The entry module.
pub const MAIN: &str = "worker.js";
/// The generated module.
const BUILD: &str = "build.js";
const MODULES: &[(&str, &str)] = modules![
    "worker.js",
    "admin.js",
    "calendar.js",
    "calendar-rules.js",
    "helpers.js",
    "logins.js",
    "pages.js",
    "points.js",
    "push.js",
    "reminders.js",
    "rules.js",
    "sportsdb.js",
];

/// A module's file name and code.
pub type Module = (&'static str, String);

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
        .chain([(BUILD, build)])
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

    /// Writes the real modules to the folder `$ONLY_PHIL_WORKER_OUT`; the
    /// Worker tests (`npm test` in cloudflare/hosted, with the variable set)
    /// load them in workerd.
    #[test]
    #[ignore = "writes files for the Worker tests"]
    fn write_script() {
        let dir = std::env::var("ONLY_PHIL_WORKER_OUT").expect("ONLY_PHIL_WORKER_OUT");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, code) in modules() {
            std::fs::write(std::path::Path::new(&dir).join(name), code).unwrap();
        }
    }

    #[test]
    fn every_module_is_uploaded() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/cloudflare/hosted/src");
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let mut uploaded: Vec<&str> = modules_with(&[]).iter().map(|(n, _)| *n).collect();
        uploaded.sort_unstable();
        assert_eq!(files, uploaded);
        assert_eq!(MODULES[0].0, MAIN);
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
        assert!(build.contains(r#""/index.html":["text/html","PHA+aGk8L3A+"]"#));
        assert!(!build.contains("control"));
        assert!(build.contains(&format!(
            "const VERSION = \"{}\";",
            env!("CARGO_PKG_VERSION")
        )));
    }
}
