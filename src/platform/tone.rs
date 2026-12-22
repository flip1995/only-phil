//! A sine tone encoded as Opus: the audio half of the test streams.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder};

use crate::media::{AUDIO_CLOCK_RATE, MediaSink};

const SAMPLE_RATE: i32 = 48_000;
const CHANNELS: usize = 2;
/// 20 ms per packet.
const FRAME: usize = (SAMPLE_RATE / 50) as usize;

/// Plays a quiet tone at `frequency` Hz, beeping once per second.
#[cfg_attr(windows, allow(dead_code))]
pub fn spawn(
    frequency: f32,
    sink: MediaSink,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    let mut encoder = OpusEncoder::new(SAMPLE_RATE, CHANNELS, Application::Audio)
        .map_err(|e| anyhow::anyhow!("failed to create Opus encoder: {e}"))?;
    encoder.bitrate_bps = 64_000;

    let thread = std::thread::Builder::new()
        .name("tone".into())
        .spawn(move || {
            let start = Instant::now();
            let mut pcm = vec![0f32; FRAME * CHANNELS];
            let mut packet = vec![0u8; MAX_PACKET_BYTES];
            let mut n: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                for i in 0..FRAME {
                    let sample_index = n * FRAME as u64 + i as u64;
                    let t = sample_index as f32 / SAMPLE_RATE as f32;
                    // Beep for 200 ms at the start of every second.
                    let on = t.fract() < 0.2;
                    let v = if on {
                        (TAU * frequency * t).sin() * 0.2
                    } else {
                        0.0
                    };
                    pcm[i * 2] = v;
                    pcm[i * 2 + 1] = v;
                }
                match encoder.encode(&pcm, FRAME, &mut packet) {
                    Ok(len) => {
                        let rtp_time = n * FRAME as u64 * AUDIO_CLOCK_RATE / SAMPLE_RATE as u64;
                        sink.send_audio(rtp_time, packet[..len].to_vec());
                    }
                    Err(e) => tracing::warn!("Opus encoding failed: {e}"),
                }
                n += 1;
                let next = start + Duration::from_millis(20 * n);
                if let Some(wait) = next.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
        })?;
    Ok(thread)
}
