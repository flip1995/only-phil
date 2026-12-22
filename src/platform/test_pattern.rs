//! Synthetic test streams for development: moving color bars + a tone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Profile, UsageType,
};
use openh264::formats::YUVSource;

use super::convert::fit;
use super::{RunningSource, SourceInfo, SourceSpec, tone};
use crate::media::{LO_MAX, Layer, MediaSink, StreamQuality, VIDEO_CLOCK_RATE};

/// The pattern's own size, like a 1080p window.
const NATIVE: (usize, usize) = (1920, 1080);

pub fn list() -> Vec<SourceInfo> {
    (1..=3)
        .map(|variant| SourceInfo {
            spec: SourceSpec::TestPattern { variant },
            title: format!("Test pattern {variant}"),
        })
        .collect()
}

pub fn start(variant: u32, sink: MediaSink) -> anyhow::Result<RunningSource> {
    let stop = Arc::new(AtomicBool::new(false));
    let mut quality = sink.quality();
    let mut layers = vec![
        LayerEncoder::new(Layer::Hi, &quality)?,
        LayerEncoder::new(Layer::Lo, &quality)?,
    ];
    let audio = tone::spawn(220.0 * variant as f32, sink.clone(), stop.clone())?;

    let video_stop = stop.clone();
    let video = std::thread::Builder::new()
        .name("test-pattern".into())
        .spawn(move || {
            // RTP time follows the wall clock, so frame rate changes don't
            // make the timeline jump; pacing restarts with each change.
            let epoch = Instant::now();
            let mut start = epoch;
            let mut n: u64 = 0;
            let mut paced: u64 = 0;
            while !video_stop.load(Ordering::Relaxed) {
                let wanted = sink.quality();
                if wanted != quality {
                    quality = wanted;
                    for layer in &mut layers {
                        match LayerEncoder::new(layer.layer, &quality) {
                            Ok(new) => *layer = new,
                            Err(e) => tracing::warn!("H.264 encoder rebuild failed: {e}"),
                        }
                    }
                    start = Instant::now();
                    paced = 0;
                }
                let rtp_time = epoch.elapsed().as_micros() as u64 * VIDEO_CLOCK_RATE / 1_000_000;
                for layer in &mut layers {
                    // The small layer runs at most at 30 fps.
                    let every = (quality.fps / quality.fps(layer.layer)).max(1) as u64;
                    if !n.is_multiple_of(every) {
                        continue;
                    }
                    let force = layer.fresh || sink.keyframe_requested(layer.layer);
                    layer.fresh = false;
                    match layer.encode(n, variant, force) {
                        Ok(Some((keyframe, data))) => {
                            sink.send_video(layer.layer, keyframe, rtp_time, data)
                        }
                        Ok(None) => {}
                        Err(e) => tracing::warn!("H.264 encoding failed: {e}"),
                    }
                }
                n += 1;
                paced += 1;
                let next = start + Duration::from_secs(paced) / quality.fps;
                if let Some(wait) = next.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
        })?;
    Ok(RunningSource::new(stop, vec![video, audio]))
}

struct LayerEncoder {
    layer: Layer,
    encoder: Encoder,
    frame: I420,
    /// The next frame must be a keyframe (new encoder).
    fresh: bool,
}

impl LayerEncoder {
    fn new(layer: Layer, quality: &StreamQuality) -> anyhow::Result<Self> {
        let max = match layer {
            Layer::Hi => quality.hi_max(),
            Layer::Lo => LO_MAX,
        };
        let (width, height) = fit(NATIVE.0, NATIVE.1, max.0, max.1);
        let fps = quality.fps(layer);
        let bps = quality.bitrate(layer, width as u32, height as u32);
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bps))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .usage_type(UsageType::CameraVideoRealTime)
            .profile(Profile::Baseline)
            .skip_frames(false)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 4));
        let encoder = Encoder::with_api_config(OpenH264API::from_source(), config)?;
        tracing::info!(
            ?layer,
            "test pattern {width}x{height} @ {fps} fps, {} kbit/s",
            bps / 1000
        );
        Ok(Self {
            layer,
            encoder,
            frame: I420::new(width, height),
            fresh: true,
        })
    }

    fn encode(
        &mut self,
        n: u64,
        variant: u32,
        force_keyframe: bool,
    ) -> anyhow::Result<Option<(bool, Vec<u8>)>> {
        draw(&mut self.frame, n, variant);
        if force_keyframe {
            self.encoder.force_intra_frame();
        }
        let bitstream = self.encoder.encode(&self.frame)?;
        let keyframe = matches!(bitstream.frame_type(), FrameType::IDR | FrameType::I);
        let data = bitstream.to_vec();
        Ok((!data.is_empty()).then_some((keyframe, data)))
    }
}

/// Draws scrolling color bars and a bouncing white block into an I420 buffer.
fn draw(frame: &mut I420, n: u64, variant: u32) {
    let (width, height) = (frame.width, frame.height);
    // (Y, U, V) of classic color bars, rotated per variant.
    const BARS: [(u8, u8, u8); 7] = [
        (235, 128, 128),
        (210, 16, 146),
        (170, 166, 16),
        (145, 54, 34),
        (106, 202, 222),
        (81, 90, 240),
        (41, 240, 110),
    ];
    let shift = n as usize * width / 240;
    let bar = |x: usize| BARS[((x + shift) * 7 / width + variant as usize) % 7];

    // A block bouncing left/right so motion is obvious.
    let period = 2 * (width - width / 8);
    let pos = (n as usize * width / 90) % period;
    let block_x = if pos < period / 2 { pos } else { period - pos };
    let block = (block_x, height / 3, width / 8, height / 3);
    let in_block = |x: usize, y: usize| {
        x >= block.0 && x < block.0 + block.2 && y >= block.1 && y < block.1 + block.3
    };

    let (y_plane, uv) = frame.data.split_at_mut(width * height);
    let (u_plane, v_plane) = uv.split_at_mut(width * height / 4);
    for y in 0..height {
        for x in 0..width {
            y_plane[y * width + x] = if in_block(x, y) { 235 } else { bar(x).0 };
        }
    }
    let cw = width / 2;
    for y in 0..height / 2 {
        for x in 0..cw {
            let (_, u, v) = if in_block(x * 2, y * 2) {
                (235, 128, 128)
            } else {
                bar(x * 2)
            };
            u_plane[y * cw + x] = u;
            v_plane[y * cw + x] = v;
        }
    }
}

/// A planar YUV 4:2:0 frame in one buffer.
struct I420 {
    data: Vec<u8>,
    width: usize,
    height: usize,
}

impl I420 {
    fn new(width: usize, height: usize) -> Self {
        Self {
            data: vec![0; width * height * 3 / 2],
            width,
            height,
        }
    }
}

impl YUVSource for I420 {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.width, self.width / 2, self.width / 2)
    }

    fn y(&self) -> &[u8] {
        &self.data[..self.width * self.height]
    }

    fn u(&self) -> &[u8] {
        let y = self.width * self.height;
        &self.data[y..y + y / 4]
    }

    fn v(&self) -> &[u8] {
        let y = self.width * self.height;
        &self.data[y + y / 4..]
    }
}
