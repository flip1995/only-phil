//! Encoded media flowing from sources to the transport.

pub mod registry;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub use registry::{Monitor, Registry, StreamInfo};

/// The small version of every stream: up to 640x360 at about 1 Mbit/s and at
/// most 30 fps, for small tiles and slow connections.
pub const LO_MAX: (usize, usize) = (640, 360);
pub const LO_BITRATE: u32 = 1_000_000;
pub const LO_MAX_FPS: u32 = 30;

pub type StreamId = u32;

/// RTP clock rate of H.264 video.
pub const VIDEO_CLOCK_RATE: u64 = 90_000;
/// RTP clock rate of Opus audio.
pub const AUDIO_CLOCK_RATE: u64 = 48_000;

/// Every stream is encoded twice: full quality and a small version for small
/// tiles. Viewers pick one per stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    Hi,
    Lo,
}

impl Layer {
    pub fn index(self) -> usize {
        match self {
            Layer::Hi => 0,
            Layer::Lo => 1,
        }
    }
}

/// The largest size of a stream's full-quality layer. Never upscales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MaxResolution {
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1440p")]
    P1440,
    /// The window's own size.
    #[serde(rename = "source")]
    Source,
}

/// How the streamer wants one stream sent (its full-quality layer; the small
/// layer is fixed, see [`LO_MAX`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamQuality {
    pub resolution: MaxResolution,
    /// 30 or 60.
    pub fps: u32,
    /// Bitrate of the full-quality layer in kbit/s; `None` = automatic from
    /// size and frame rate.
    pub bitrate_kbps: Option<u32>,
}

impl Default for StreamQuality {
    fn default() -> Self {
        Self {
            resolution: MaxResolution::P1080,
            fps: 30,
            bitrate_kbps: None,
        }
    }
}

impl StreamQuality {
    /// Allowed manual bitrates, in kbit/s.
    pub const BITRATE_RANGE: (u32, u32) = (500, 50_000);

    /// Clamps values from the outside (control panel, settings file).
    pub fn normalized(self) -> Self {
        Self {
            resolution: self.resolution,
            fps: if self.fps >= 45 { 60 } else { 30 },
            bitrate_kbps: self
                .bitrate_kbps
                .map(|b| b.clamp(Self::BITRATE_RANGE.0, Self::BITRATE_RANGE.1)),
        }
    }

    /// The box the full-quality layer is fitted into.
    pub fn hi_max(&self) -> (usize, usize) {
        match self.resolution {
            MaxResolution::P720 => (1280, 720),
            MaxResolution::P1080 => (1920, 1080),
            MaxResolution::P1440 => (2560, 1440),
            // Effectively unlimited (8K).
            MaxResolution::Source => (7680, 4320),
        }
    }

    pub fn fps(&self, layer: Layer) -> u32 {
        match layer {
            Layer::Hi => self.fps,
            Layer::Lo => self.fps.min(LO_MAX_FPS),
        }
    }

    /// Bitrate in bit/s for a layer encoded at `width`x`height`.
    pub fn bitrate(&self, layer: Layer, width: u32, height: u32) -> u32 {
        match layer {
            Layer::Lo => LO_BITRATE,
            Layer::Hi => match self.bitrate_kbps {
                Some(kbps) => kbps * 1000,
                None => auto_bitrate(width, height, self.fps),
            },
        }
    }
}

/// About 6 Mbit/s at 1080p30, growing less than linearly with the picture
/// size and by half for 60 fps.
pub fn auto_bitrate(width: u32, height: u32, fps: u32) -> u32 {
    let share = (width as f64 * height as f64) / (1920.0 * 1080.0);
    let fps_factor = if fps > 30 { 1.5 } else { 1.0 };
    let bps = 6_000_000.0 * share.powf(0.75) * fps_factor;
    (bps as u32).clamp(1_500_000, 25_000_000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    /// One H.264 access unit in Annex-B format (constrained baseline).
    Video { layer: Layer, keyframe: bool },
    /// One 20 ms Opus packet, 48 kHz stereo.
    Audio,
}

#[derive(Debug, Clone)]
pub struct MediaPacket {
    pub stream: StreamId,
    pub payload: Payload,
    /// Timestamp in the codec's RTP clock ([`VIDEO_CLOCK_RATE`] or [`AUDIO_CLOCK_RATE`]).
    pub rtp_time: u64,
    pub data: Arc<[u8]>,
}

/// Keyframe requests from viewers back to a stream's encoders, one flag per layer.
#[derive(Debug, Default)]
pub struct KeyframeRequests([AtomicBool; 2]);

impl KeyframeRequests {
    pub fn request(&self, layer: Layer) {
        self.0[layer.index()].store(true, Ordering::Relaxed);
    }

    /// Returns whether a keyframe was requested, and resets the request.
    pub fn take(&self, layer: Layer) -> bool {
        self.0[layer.index()].swap(false, Ordering::Relaxed)
    }
}

/// The streamer's local monitor setting for one stream, readable from audio
/// threads without locking.
#[derive(Debug)]
pub struct MonitorLevel {
    muted: AtomicBool,
    volume_bits: AtomicU32,
}

impl Default for MonitorLevel {
    fn default() -> Self {
        let level = Self {
            muted: AtomicBool::new(false),
            volume_bits: AtomicU32::new(0),
        };
        level.set(Monitor::default());
        level
    }
}

impl MonitorLevel {
    pub fn set(&self, monitor: Monitor) {
        self.muted.store(monitor.muted, Ordering::Relaxed);
        self.volume_bits
            .store(monitor.volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// The factor to apply to the stream's audio in the local monitor.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn gain(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
        }
    }
}

/// Streams that currently show no new pictures, and why (e.g. `minimized`).
pub type PausedStreams = std::collections::BTreeMap<StreamId, String>;

/// Where a running source delivers its encoded media.
#[derive(Clone)]
pub struct MediaSink {
    stream: StreamId,
    tx: mpsc::Sender<MediaPacket>,
    keyframes: Arc<KeyframeRequests>,
    // Only Windows sources end by themselves or feed a local monitor.
    #[cfg_attr(not(windows), allow(dead_code))]
    monitor: Arc<MonitorLevel>,
    #[cfg_attr(not(windows), allow(dead_code))]
    ended: std::sync::mpsc::Sender<StreamId>,
    #[cfg_attr(not(windows), allow(dead_code))]
    paused: Arc<tokio::sync::watch::Sender<PausedStreams>>,
    quality: tokio::sync::watch::Receiver<StreamQuality>,
}

impl MediaSink {
    pub fn new(
        stream: StreamId,
        tx: mpsc::Sender<MediaPacket>,
        keyframes: Arc<KeyframeRequests>,
        monitor: Arc<MonitorLevel>,
        ended: std::sync::mpsc::Sender<StreamId>,
        paused: Arc<tokio::sync::watch::Sender<PausedStreams>>,
        quality: tokio::sync::watch::Receiver<StreamQuality>,
    ) -> Self {
        Self {
            stream,
            tx,
            keyframes,
            monitor,
            ended,
            paused,
            quality,
        }
    }

    /// How the streamer currently wants this stream sent. Encoders check it
    /// every frame and rebuild themselves when it changes.
    pub fn quality(&self) -> StreamQuality {
        *self.quality.borrow()
    }

    /// Tells viewers that the stream shows no new pictures for `reason`
    /// (e.g. `"minimized"`), or that it runs normally again with `None`.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_paused(&self, reason: Option<&str>) {
        self.paused.send_if_modified(|paused| match reason {
            Some(reason) if paused.get(&self.stream).map(String::as_str) != Some(reason) => {
                paused.insert(self.stream, reason.to_owned());
                true
            }
            None => paused.remove(&self.stream).is_some(),
            Some(_) => false,
        });
    }

    /// The source ended by itself (e.g. its window was closed): the stream is
    /// removed and disappears for viewers. Must not be called while holding
    /// anything the source's `Drop` waits for.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn end(&self) {
        let _ = self.ended.send(self.stream);
    }

    /// Gain of the streamer's local monitor for this stream.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn monitor_gain(&self) -> f32 {
        self.monitor.gain()
    }

    pub fn keyframe_requested(&self, layer: Layer) -> bool {
        self.keyframes.take(layer)
    }

    pub fn send_video(&self, layer: Layer, keyframe: bool, rtp_time: u64, data: Vec<u8>) {
        let sent = self.send(Payload::Video { layer, keyframe }, rtp_time, data);
        if !sent {
            // A lost video frame breaks decoding until the next keyframe.
            self.keyframes.request(layer);
        }
    }

    pub fn send_audio(&self, rtp_time: u64, data: Vec<u8>) {
        self.send(Payload::Audio, rtp_time, data);
    }

    /// Never blocks the encoder: if the transport falls behind, the packet is dropped.
    fn send(&self, payload: Payload, rtp_time: u64, data: Vec<u8>) -> bool {
        let packet = MediaPacket {
            stream: self.stream,
            payload,
            rtp_time,
            data: data.into(),
        };
        match self.tx.try_send(packet) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::debug!(
                    stream = self.stream,
                    "transport busy, dropping media packet"
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_defaults_and_bitrates() {
        let q = StreamQuality::default();
        assert_eq!(q.hi_max(), (1920, 1080));
        assert_eq!(q.bitrate(Layer::Hi, 1920, 1080), 6_000_000);
        assert_eq!(q.bitrate(Layer::Lo, 640, 360), LO_BITRATE);
        assert!(auto_bitrate(1280, 720, 30) < 6_000_000);
        assert!(auto_bitrate(2560, 1440, 60) > auto_bitrate(2560, 1440, 30));
        let manual = StreamQuality {
            bitrate_kbps: Some(8000),
            ..q
        };
        assert_eq!(manual.bitrate(Layer::Hi, 1280, 720), 8_000_000);
        let q60 = StreamQuality { fps: 60, ..q };
        assert_eq!(q60.fps(Layer::Hi), 60);
        assert_eq!(q60.fps(Layer::Lo), 30);
    }

    #[test]
    fn quality_is_normalized() {
        let q = StreamQuality {
            resolution: MaxResolution::Source,
            fps: 144,
            bitrate_kbps: Some(1),
        }
        .normalized();
        assert_eq!(q.fps, 60);
        assert_eq!(q.bitrate_kbps, Some(500));
        let json = serde_json::to_string(&q).unwrap();
        assert_eq!(
            json,
            r#"{"resolution":"source","fps":60,"bitrate_kbps":500}"#
        );
        let parsed: StreamQuality = serde_json::from_str(r#"{"resolution":"720p"}"#).unwrap();
        assert_eq!(parsed.fps, 30);
        assert_eq!(parsed.resolution, MaxResolution::P720);
    }
}
