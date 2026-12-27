//! `only-phil.exe selftest audio`: checks on the user's PC that a Chrome
//! window's sound can be captured on its own, and that it still can after moving it to
//! VB-CABLE while the speakers go quiet (the "mute for me only" feature).

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW,
};
use windows::core::{HSTRING, w};

use super::audio::capture::{LoopbackCapture, rms};
use super::audio::route::{self, RouteGuard};
use super::browser::{self, BrowserInstance};
use super::com::ComApartment;

/// Clearly audible vs. effectively silent RMS levels.
const AUDIBLE: f32 = 0.01;
const SILENT: f32 = 0.003;

pub fn run(args: &[String]) -> i32 {
    // SAFETY: attaching to the console of the terminal that started us, if any.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    match args.first().map(String::as_str) {
        Some("audio") => audio(),
        _ => {
            println!("usage: only-phil selftest audio");
            2
        }
    }
}

#[derive(Default)]
struct Report {
    text: String,
    failed: bool,
}

impl Report {
    fn line(&mut self, line: impl AsRef<str>) {
        println!("{}", line.as_ref());
        let _ = writeln!(self.text, "{}", line.as_ref());
    }

    fn check(&mut self, ok: bool, what: &str, detail: String) {
        if !ok {
            self.failed = true;
        }
        self.line(format!(
            "[{}] {what} ({detail})",
            if ok { "PASS" } else { "FAIL" }
        ));
    }
}

fn audio() -> i32 {
    // Show only-phil's own log lines (e.g. routing results) in the console.
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stdout)
        .with_ansi(false)
        .try_init();
    let _com = ComApartment::init();
    let mut report = Report::default();
    report.line(format!(
        "only-phil {} audio self-test",
        env!("CARGO_PKG_VERSION")
    ));
    report.line("Please keep other sound on this PC quiet for the next ~15 seconds.");

    if let Err(e) = audio_steps(&mut report) {
        report.check(false, "the test could run", format!("{e:#}"));
    }

    report.line(if report.failed {
        "RESULT: FAIL. Please send this text to Phil's developer."
    } else {
        "RESULT: PASS"
    });
    let path = crate::platform::data_dir().join("selftest-audio.txt");
    let saved = std::fs::create_dir_all(path.parent().unwrap())
        .and_then(|()| std::fs::write(&path, &report.text))
        .is_ok();
    let mut message = report.text.clone();
    if saved {
        let _ = write!(message, "\nSaved to {}", path.display());
    }
    let icon = if report.failed {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    // SAFETY: valid strings for a modal message box without owner.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("only-phil self-test"),
            MB_OK | icon,
        )
    };
    i32::from(report.failed)
}

fn audio_steps(report: &mut Report) -> anyhow::Result<()> {
    // Browser streams (and this test) use Google Chrome.
    match browser::find_chrome() {
        Some(path) => report.check(
            true,
            "Google Chrome is installed",
            path.display().to_string(),
        ),
        None => {
            report.check(
                false,
                "Google Chrome is installed",
                browser::CHROME_MISSING.to_owned(),
            );
            return Ok(());
        }
    }
    // A page that plays a 440 Hz tone as soon as it loads.
    let page = "data:text/html,<title>only-phil self-test</title>\
        <body style='background:%23202020;color:white;font:20px sans-serif'>\
        only-phil self-test: playing a 440 Hz tone</body>\
        <script>const c=new AudioContext();const o=c.createOscillator();\
        const g=c.createGain();o.frequency.value=440;g.gain.value=0.3;\
        o.connect(g).connect(c.destination);o.start();</script>";
    let browser = BrowserInstance::launch(
        Some(page),
        &["--autoplay-policy=no-user-gesture-required"],
        // The self-test needs a clean browser, not the streamer's profile,
        // and no proxy.
        false,
        false,
    )?;
    report.line(format!("Started {} (pid {})", browser.name, browser.pid));
    browser.wait_for_window(Duration::from_secs(20))?;
    report.line("... browser window is open, waiting 3 s for its sound to start");
    // Give the browser time to start its audio process.
    std::thread::sleep(Duration::from_secs(3));

    report.line("... recording the browser's sound for 2 s (per-app capture)");
    let level = measure(|| LoopbackCapture::process(browser.pid))?;
    report.check(
        level > AUDIBLE,
        "per-app capture hears the browser's tone",
        format!("level {level:.4}"),
    );

    match route::find_vb_cable() {
        None => report.line(
            "[SKIP] VB-CABLE is not installed, so \"mute for me only\" can't be tested \
             (install it as described in the documentation, then run this test again).",
        ),
        Some(cable) => {
            let guard = RouteGuard::start(browser.pid, cable)?;
            // The routing thread needs a moment, and the browser re-opens its
            // audio stream on the new device.
            std::thread::sleep(Duration::from_secs(3));
            report.line("... recording the browser's sound again, now routed to VB-CABLE");
            let routed = measure(|| LoopbackCapture::process(browser.pid))?;
            report.check(
                routed > AUDIBLE,
                "capture still hears it after moving it to VB-CABLE",
                format!("level {routed:.4}"),
            );
            report.line("... recording what the speakers play");
            describe_routing(report, browser.pid);
            let speakers = measure(LoopbackCapture::system)?;
            report.check(
                speakers < SILENT,
                "the speakers no longer play it",
                if speakers < SILENT {
                    format!("speaker level {speakers:.4}")
                } else {
                    // This check hears everything the PC plays.
                    format!(
                        "speaker level {speakers:.4}; if other apps were playing sound, \
                         make the PC quiet and run the test again"
                    )
                },
            );
            drop(guard);
            std::thread::sleep(Duration::from_secs(3));
            let restored = measure(LoopbackCapture::system)?;
            report.check(
                restored > AUDIBLE,
                "after stopping, the speakers play it again",
                format!("speaker level {restored:.4}"),
            );
        }
    }
    drop(browser);
    Ok(())
}

/// Prints what Windows stored as the output of each process of the browser
/// and which device its sound sessions are on.
fn describe_routing(report: &mut Report, root: u32) {
    let tree = super::process::process_tree(root);
    match route::AudioPolicy::new() {
        Ok(policy) => {
            for pid in &tree {
                let stored = policy.get(*pid);
                report.line(format!(
                    "    stored output for pid {pid}: {}",
                    stored.as_deref().unwrap_or("default device")
                ));
            }
        }
        Err(e) => report.line(format!("    can't read stored outputs: {e:#}")),
    }
    match super::audio::sessions::by_device() {
        Ok(sessions) => {
            let ours: Vec<_> = sessions.iter().filter(|s| tree.contains(&s.pid)).collect();
            if ours.is_empty() {
                report.line("    the browser has no sound session right now");
            }
            for s in ours {
                report.line(format!(
                    "    sound session of pid {} on \"{}\"{}",
                    s.pid,
                    s.device,
                    if s.playing { " (playing)" } else { "" }
                ));
            }
        }
        Err(e) => report.line(format!("    can't list sound sessions: {e:#}")),
    }
}

/// Captures for two seconds and returns the RMS level.
fn measure(open: impl FnOnce() -> anyhow::Result<LoopbackCapture>) -> anyhow::Result<f32> {
    println!("    opening the capture");
    let mut capture = open()?;
    println!("    capture open ({:?}), reading", capture.kind);
    let mut samples = Vec::new();
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
        capture.read(&mut samples)?;
    }
    Ok(rms(&samples))
}
