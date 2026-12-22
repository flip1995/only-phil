//! The audio half of a window stream: loopback capture → 20 ms Opus packets,
//! plus the streamer's local monitor when the app was moved to VB-CABLE.

pub mod capture;
pub mod monitor;
pub mod route;
pub mod sessions;
pub mod source;

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder};

use self::capture::{CHANNELS, CaptureKind, LoopbackCapture, SAMPLE_RATE};
use self::monitor::MonitorInput;
use super::com::ComApartment;
use crate::media::{AUDIO_CLOCK_RATE, MediaSink};

/// Samples per channel in one 20 ms packet.
const FRAME: usize = SAMPLE_RATE as usize / 50;
/// Drop captured audio beyond this backlog (keeps latency bounded).
const MAX_BACKLOG: usize = FRAME * CHANNELS * 5;

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// `pid`'s process tree, else all PC sound.
    ProcessOrSystem(u32),
    /// `pid`'s process tree, or fail.
    Process(u32),
    /// Everything the default speakers play.
    System,
}

impl Target {
    fn open(self) -> anyhow::Result<LoopbackCapture> {
        match self {
            Self::ProcessOrSystem(pid) => LoopbackCapture::process_or_system(pid),
            Self::Process(pid) => LoopbackCapture::process(pid),
            Self::System => LoopbackCapture::system(),
        }
    }
}

/// Controls one capture thread.
pub struct Feed {
    /// The audio timeline starts here, shared by all feeds of a stream, so
    /// switching the source doesn't make the RTP timestamps jump back.
    pub epoch: Instant,
    /// Only an active feed sends packets and plays on the monitor; a new feed
    /// starts inactive so it can take over from the old one without overlap.
    pub active: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
}

/// Starts capturing `target`. Returns the thread and what is captured.
pub fn spawn(
    target: Target,
    monitor: Option<MonitorInput>,
    sink: MediaSink,
    feed: Feed,
) -> anyhow::Result<(JoinHandle<()>, CaptureKind)> {
    let (kind_tx, kind_rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let _com = ComApartment::init();
            let capture = target.open();
            let _ = kind_tx.send(
                capture
                    .as_ref()
                    .map(|c| c.kind)
                    .map_err(|e| format!("{e:#}")),
            );
            let Ok(capture) = capture else { return };
            // In system mode the monitor would echo the speakers into themselves.
            let monitor = monitor.filter(|_| capture.kind == CaptureKind::Process);
            if let Err(e) = run(capture, monitor.as_ref(), &sink, &feed) {
                tracing::warn!("audio capture stopped: {e:#}");
            }
        })?;
    match kind_rx.recv() {
        Ok(Ok(kind)) => Ok((thread, kind)),
        Ok(Err(e)) => {
            let _ = thread.join();
            anyhow::bail!("no audio capture possible: {e}")
        }
        Err(_) => anyhow::bail!("audio thread failed to start"),
    }
}

fn run(
    mut capture: LoopbackCapture,
    monitor: Option<&MonitorInput>,
    sink: &MediaSink,
    feed: &Feed,
) -> anyhow::Result<()> {
    let mut encoder = OpusEncoder::new(SAMPLE_RATE as i32, CHANNELS, Application::Audio)
        .map_err(|e| anyhow::anyhow!("failed to create Opus encoder: {e}"))?;
    encoder.bitrate_bps = 128_000;
    let mut packet = vec![0u8; MAX_PACKET_BYTES];
    let mut captured = Vec::new();
    let mut backlog: VecDeque<f32> = VecDeque::new();
    let mut pcm = vec![0f32; FRAME * CHANNELS];
    // Continue the stream's timeline where it is now.
    let mut sent: u64 = feed.epoch.elapsed().as_millis() as u64 / 20;

    while !feed.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
        captured.clear();
        capture.read(&mut captured)?;
        let active = feed.active.load(Ordering::Relaxed);
        if !active {
            // Keep draining the capture, but stay silent until taking over.
            backlog.clear();
            sent = feed.epoch.elapsed().as_millis() as u64 / 20;
            continue;
        }
        if let Some(monitor) = monitor {
            monitor.push(&captured);
        }
        backlog.extend(&captured);
        let excess = backlog.len().saturating_sub(MAX_BACKLOG);
        backlog.drain(..excess);

        // One packet per 20 ms of wall-clock time, so the timeline keeps going
        // (with silence) even while the app plays nothing.
        let due = feed.epoch.elapsed().as_millis() as u64 / 20;
        while sent < due {
            let n = pcm.len().min(backlog.len());
            for (dst, src) in pcm.iter_mut().zip(backlog.drain(..n)) {
                *dst = src;
            }
            pcm[n..].fill(0.0);
            match encoder.encode(&pcm, FRAME, &mut packet) {
                Ok(len) => {
                    let rtp_time = sent * FRAME as u64 * AUDIO_CLOCK_RATE / SAMPLE_RATE as u64;
                    sink.send_audio(rtp_time, packet[..len].to_vec());
                }
                Err(e) => tracing::warn!("Opus encoding failed: {e}"),
            }
            sent += 1;
        }
    }
    Ok(())
}
