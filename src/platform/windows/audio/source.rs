//! A window stream's switchable sound: which process (or the whole PC) is
//! captured, plus the "mute for me only" routing of that process to VB-CABLE.
//!
//! Switching starts the new capture first and only then retires the old one,
//! so a failed switch keeps the old sound, and an app that stays routed (same
//! executable) is never put back on the speakers in between.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::capture::CaptureKind;
use super::route::RouteGuard;
use super::{Feed, Target, monitor};
use crate::media::MediaSink;
use crate::platform::{AudioChoice, AudioControl};

/// One running capture with its routing. Dropping it stops the capture, then
/// restores the app's output device.
struct Part {
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    route: Option<RouteGuard>,
}

impl Drop for Part {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // After the capture stopped, so the streamer never hears the app twice.
        self.route.take();
    }
}

struct State {
    part: Option<Part>,
    choice: AudioChoice,
    label: String,
    closed: bool,
}

pub struct AudioController {
    /// The streamed window's process tree root ("Automatic").
    auto_pid: u32,
    sink: MediaSink,
    /// VB-CABLE's endpoint id, if installed.
    cable: Option<String>,
    epoch: Instant,
    /// Serializes switches (each can take seconds).
    switching: Mutex<()>,
    state: Mutex<State>,
}

impl AudioController {
    /// Starts with the automatic choice. A stream without sound is fine: the
    /// error is logged and the streamer can pick another source.
    pub fn start(auto_pid: u32, sink: MediaSink, cable: Option<String>) -> Arc<Self> {
        let controller = Arc::new(Self {
            auto_pid,
            sink,
            cable,
            epoch: Instant::now(),
            switching: Mutex::new(()),
            state: Mutex::new(State {
                part: None,
                choice: AudioChoice::Automatic,
                label: "No sound".to_owned(),
                closed: false,
            }),
        });
        if let Err(e) = controller.set_source(AudioChoice::Automatic) {
            tracing::warn!("stream has no sound: {e:#}");
        }
        controller
    }

    fn start_part(&self, choice: AudioChoice) -> anyhow::Result<(Part, String)> {
        let (target, routed_pid) = match choice {
            AudioChoice::Automatic => (Target::ProcessOrSystem(self.auto_pid), self.auto_pid),
            AudioChoice::Process { pid } => (Target::Process(pid), pid),
            AudioChoice::System => (Target::System, 0),
        };
        let monitor = self
            .cable
            .is_some()
            .then(|| monitor::register(self.sink.clone()));
        let active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let feed = Feed {
            epoch: self.epoch,
            active: active.clone(),
            stop: stop.clone(),
        };
        let (thread, kind) = super::spawn(target, monitor.clone(), self.sink.clone(), feed)?;
        let mut part = Part {
            active,
            stop,
            thread: Some(thread),
            route: None,
        };

        // Only move the app off the speakers if we capture it on its own;
        // otherwise its sound would be lost entirely.
        if let (Some(cable), CaptureKind::Process) = (&self.cable, kind) {
            match RouteGuard::start(routed_pid, cable.clone()) {
                Ok(guard) => {
                    if let Some(monitor) = &monitor {
                        monitor.set_active(true);
                    }
                    part.route = Some(guard);
                }
                Err(e) => tracing::warn!("can't mute this app for you only: {e:#}"),
            }
        }
        let routed = part.route.is_some();
        let label = match (choice, kind, routed) {
            (_, CaptureKind::Process, true) => "App sound · you hear it via the monitor",
            (_, CaptureKind::Process, false) => "App sound",
            (AudioChoice::System, CaptureKind::System, _) => "All PC sound",
            (_, CaptureKind::System, _) => "All PC sound (per-app capture unavailable)",
        };
        // The audio thread keeps its own monitor handle.
        drop(monitor);
        Ok((part, label.to_owned()))
    }
}

impl AudioControl for AudioController {
    fn set_source(&self, choice: AudioChoice) -> anyhow::Result<()> {
        let _switching = self.switching.lock().unwrap();
        if self.state.lock().unwrap().closed {
            anyhow::bail!("the stream has stopped");
        }
        let (part, label) = self.start_part(choice)?;

        // Hand over: silence the old feed, give it a moment to finish its
        // current packet (outside the lock), then let the new one send.
        let had_old = {
            let state = self.state.lock().unwrap();
            if let Some(old) = &state.part {
                old.active.store(false, Ordering::Relaxed);
            }
            state.part.is_some()
        };
        if had_old {
            std::thread::sleep(Duration::from_millis(30));
        }
        let old = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                // The stream stopped while we were starting; `part` stops on drop.
                drop(state);
                drop(part);
                anyhow::bail!("the stream has stopped");
            }
            part.active.store(true, Ordering::Relaxed);
            state.choice = choice;
            state.label = label;
            state.part.replace(part)
        };
        // Outside the lock: joins the old thread and restores its routing.
        drop(old);
        tracing::info!(?choice, "stream sound source set");
        Ok(())
    }

    fn choice(&self) -> AudioChoice {
        self.state.lock().unwrap().choice
    }

    fn label(&self) -> String {
        self.state.lock().unwrap().label.clone()
    }

    fn shutdown(&self) {
        let part = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.label = "No sound".to_owned();
            state.part.take()
        };
        drop(part);
    }
}

impl Drop for AudioController {
    fn drop(&mut self) {
        self.shutdown();
    }
}
