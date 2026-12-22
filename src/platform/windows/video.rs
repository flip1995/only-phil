//! The video half of a window stream: latest captured frame → NV12 → H.264,
//! twice (full quality and a small version), at a steady frame rate.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::capture::{CapturedFrame, FrameSlot};
use super::com::{ComApartment, MediaFoundation};
use super::encoder::{EncoderConfig, H264Encoder};
use super::windows_list;
use crate::media::{LO_MAX, Layer, MediaSink, StreamQuality, VIDEO_CLOCK_RATE};
use crate::platform::convert::{Nv12, bgra_to_nv12, fit};

// Size, frame rate and bitrate come from the stream's quality setting (control
// panel), read every frame: a change rebuilds the encoders right away.
/// Re-send the last frame at least this often while the window doesn't change.
const KEEPALIVE: Duration = Duration::from_secs(1);
/// How often to check whether the window was minimized.
const MINIMIZED_CHECK: Duration = Duration::from_millis(500);

pub fn spawn(
    slot: Arc<FrameSlot>,
    window: (u64, u32),
    sink: MediaSink,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    Ok(std::thread::Builder::new()
        .name("video".into())
        .spawn(move || {
            let _com = ComApartment::init();
            let _mf = match MediaFoundation::start() {
                Ok(mf) => mf,
                Err(e) => {
                    tracing::error!("Media Foundation unavailable: {e:#}");
                    sink.end();
                    return;
                }
            };
            run(&slot, window, &sink, &stop);
        })?)
}

fn run(slot: &FrameSlot, (hwnd, pid): (u64, u32), sink: &MediaSink, stop: &AtomicBool) {
    let mut layers = [LayerState::new(Layer::Hi), LayerState::new(Layer::Lo)];
    let start = Instant::now();
    let mut last: Option<CapturedFrame> = None;
    let mut last_check = Instant::now();
    let mut last_minimized_check = Instant::now();
    let mut minimized = false;
    let mut quality = sink.quality();
    // Pacing restarts when the frame rate changes; `n` counts all frames.
    let mut pace_start = start;
    let mut paced: u64 = 0;
    let mut n: u64 = 0;

    while !stop.load(Ordering::Relaxed) {
        let wanted = sink.quality();
        if wanted != quality {
            tracing::info!(?wanted, "stream quality changed");
            quality = wanted;
            pace_start = Instant::now();
            paced = 0;
        }
        n += 1;
        paced += 1;
        let next = pace_start + Duration::from_secs(paced) / quality.fps.max(1);
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }

        if slot.closed.load(Ordering::Relaxed)
            || (last_check.elapsed() > Duration::from_secs(1) && {
                last_check = Instant::now();
                !windows_list::is_window_of(hwnd, pid)
            })
        {
            tracing::info!("captured window closed");
            sink.end();
            return;
        }

        // A minimized window delivers no frames: tell viewers why the
        // picture stands still instead of letting it look frozen.
        if last_minimized_check.elapsed() >= MINIMIZED_CHECK {
            last_minimized_check = Instant::now();
            let now = windows_list::is_minimized(hwnd);
            if now != minimized {
                minimized = now;
                tracing::info!(minimized, "captured window minimized state changed");
                sink.set_paused(minimized.then_some("minimized"));
            }
        }

        let fresh = slot.take();
        let changed = fresh.is_some();
        if let Some(frame) = fresh {
            last = Some(frame);
        }
        let Some(frame) = &last else { continue };

        let elapsed = start.elapsed();
        let time_100ns = (elapsed.as_nanos() / 100) as i64;
        for layer in &mut layers {
            // The small layer runs at most at 30 fps: skip frames above that.
            let every = (quality.fps / quality.fps(layer.layer)).max(1) as u64;
            if !n.is_multiple_of(every) {
                continue;
            }
            if let Err(e) = layer.process(frame, changed, time_100ns, sink, &quality) {
                tracing::warn!(layer = ?layer.layer, "video encoding failed: {e:#}");
                // Start over with the software encoder for this layer.
                layer.software_only = true;
                layer.encoder = None;
                layer.failures += 1;
                if layer.failures > 3 {
                    tracing::error!("giving up on this stream's video");
                    sink.end();
                    return;
                }
            }
        }
    }
}

struct LayerState {
    layer: Layer,
    encoder: Option<H264Encoder>,
    nv12: Option<Nv12>,
    software_only: bool,
    failures: u32,
    last_sent: Option<Instant>,
    /// A size change waits until the window size has settled.
    pending_size: Option<((u32, u32), u32)>,
    needs_keyframe: bool,
    /// `nv12` doesn't hold the latest frame yet (e.g. after a rebuild).
    nv12_stale: bool,
    /// Frames fed since the encoder last produced output.
    silent_frames: u32,
    /// The quality setting the encoder was built for.
    built_for: Option<StreamQuality>,
}

impl LayerState {
    fn new(layer: Layer) -> Self {
        Self {
            layer,
            encoder: None,
            nv12: None,
            software_only: false,
            failures: 0,
            last_sent: None,
            pending_size: None,
            needs_keyframe: true,
            nv12_stale: true,
            silent_frames: 0,
            built_for: None,
        }
    }

    fn target_size(&self, frame: &CapturedFrame, quality: &StreamQuality) -> (u32, u32) {
        let (max_w, max_h) = match self.layer {
            Layer::Hi => quality.hi_max(),
            Layer::Lo => LO_MAX,
        };
        let (w, h) = fit(frame.width, frame.height, max_w, max_h);
        // Hardware encoders are happiest with multiples of 16.
        let align = |v: usize| ((v / 16) * 16).max(16) as u32;
        (align(w), align(h))
    }

    fn process(
        &mut self,
        frame: &CapturedFrame,
        changed: bool,
        time_100ns: i64,
        sink: &MediaSink,
        quality: &StreamQuality,
    ) -> anyhow::Result<()> {
        let size = self.target_size(frame, quality);
        let current = self.encoder.as_ref().map(|e| {
            let c = e.config();
            (c.width, c.height)
        });
        if self.encoder.is_some() && self.built_for != Some(*quality) {
            // The streamer changed the quality: apply it right away.
            self.pending_size = None;
            self.rebuild(size, quality)?;
        } else if current != Some(size) {
            // Rebuild immediately the first time, after 10 stable frames later.
            let settled = match &mut self.pending_size {
                _ if current.is_none() => true,
                Some((pending, count)) if *pending == size => {
                    *count += 1;
                    *count >= 10
                }
                pending => {
                    *pending = Some((size, 1));
                    false
                }
            };
            if settled {
                self.pending_size = None;
                self.rebuild(size, quality)?;
            }
        } else {
            self.pending_size = None;
        }
        let Some(encoder) = &mut self.encoder else {
            return Ok(());
        };

        let requested = sink.keyframe_requested(self.layer);
        let keepalive_due = self.last_sent.is_none_or(|t| t.elapsed() >= KEEPALIVE);
        if !changed && !requested && !keepalive_due && !self.needs_keyframe {
            return Ok(());
        }

        let nv12 = self
            .nv12
            .get_or_insert_with(|| Nv12::new(size.0 as usize, size.1 as usize));
        if changed || self.nv12_stale {
            let complete = frame.width > 0
                && frame.height > 0
                && frame.stride >= frame.width * 4
                && frame.data.len() >= frame.stride * (frame.height - 1) + frame.width * 4;
            if !complete {
                // Not an encoder problem: skip it, the next frame is fine.
                tracing::debug!("skipping an incomplete frame");
                return Ok(());
            }
            bgra_to_nv12(&frame.data, frame.width, frame.height, frame.stride, nv12);
            self.nv12_stale = false;
        }
        let force = requested || self.needs_keyframe;
        let outputs = encoder.encode(nv12, time_100ns, force)?;
        // A hardware encoder that never delivers (some refuse system-memory
        // input without saying so) counts as failed: fall back to software.
        self.silent_frames = if outputs.is_empty() {
            self.silent_frames + 1
        } else {
            0
        };
        if self.silent_frames > 3 * quality.fps(self.layer) {
            anyhow::bail!("{} produced no output", encoder.name());
        }
        for out in outputs {
            let rtp_time = out.time_100ns.max(0) as u64 * VIDEO_CLOCK_RATE / 10_000_000;
            if out.keyframe {
                self.needs_keyframe = false;
            }
            sink.send_video(self.layer, out.keyframe, rtp_time, out.data);
        }
        self.last_sent = Some(Instant::now());
        Ok(())
    }

    fn rebuild(
        &mut self,
        (width, height): (u32, u32),
        quality: &StreamQuality,
    ) -> anyhow::Result<()> {
        let fps = quality.fps(self.layer);
        let bitrate = quality.bitrate(self.layer, width, height);
        self.encoder = None;
        self.built_for = Some(*quality);
        let encoder = H264Encoder::new(
            EncoderConfig {
                width,
                height,
                fps,
                bitrate,
                gop: fps * 2,
            },
            self.software_only,
        )?;
        tracing::info!(layer = ?self.layer, encoder = encoder.name(), "{width}x{height}");
        self.encoder = Some(encoder);
        self.nv12 = Some(Nv12::new(width as usize, height as usize));
        self.nv12_stale = true;
        self.needs_keyframe = true;
        self.silent_frames = 0;
        Ok(())
    }
}
