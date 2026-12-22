//! The streamer's local monitor: plays the captured sound of streams whose
//! apps were moved to VB-CABLE, on the default speakers, with each stream's
//! monitor volume/mute from the control panel.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use anyhow::Context as _;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

use super::capture::{CHANNELS, SAMPLE_RATE, float_format};
use crate::media::MediaSink;
use crate::platform::windows::com::ComApartment;

/// Keep at most this much unplayed audio per stream (bounds the delay).
const MAX_QUEUED: usize = SAMPLE_RATE as usize / 5 * CHANNELS;
/// Aim for this much audio in the device buffer.
const TARGET_BUFFERED_FRAMES: u32 = SAMPLE_RATE / 25;

struct Input {
    queue: Mutex<VecDeque<f32>>,
    sink: MediaSink,
    /// Only plays once the app was moved off the speakers; before that the
    /// streamer already hears the app itself.
    active: AtomicBool,
}

/// One stream's feed into the monitor; removed when the last clone is dropped.
#[derive(Clone)]
pub struct MonitorInput(Arc<Input>);

impl MonitorInput {
    pub fn set_active(&self, active: bool) {
        self.0.active.store(active, Ordering::Relaxed);
    }

    /// Queues interleaved stereo samples for playback.
    pub fn push(&self, samples: &[f32]) {
        if !self.0.active.load(Ordering::Relaxed) {
            return;
        }
        let mut queue = self.0.queue.lock().unwrap();
        queue.extend(samples);
        let excess = queue.len().saturating_sub(MAX_QUEUED);
        queue.drain(..excess);
    }
}

#[derive(Default)]
struct Mixer {
    inputs: Mutex<Vec<Weak<Input>>>,
}

static MIXER: OnceLock<Arc<Mixer>> = OnceLock::new();

/// Adds a stream to the monitor (starting the playback thread on first use).
pub fn register(sink: MediaSink) -> MonitorInput {
    let mixer = MIXER.get_or_init(|| {
        let mixer = Arc::new(Mixer::default());
        let thread_mixer = mixer.clone();
        let spawned = std::thread::Builder::new()
            .name("monitor".into())
            .spawn(move || {
                // Retry if the device goes away (e.g. headphones unplugged).
                loop {
                    if let Err(e) = play(&thread_mixer) {
                        tracing::warn!("local monitor playback stopped: {e:#}");
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            });
        if let Err(e) = spawned {
            tracing::error!("failed to start the local monitor: {e}");
        }
        mixer
    });
    let input = Arc::new(Input {
        queue: Mutex::new(VecDeque::new()),
        sink,
        active: AtomicBool::new(false),
    });
    mixer.inputs.lock().unwrap().push(Arc::downgrade(&input));
    MonitorInput(input)
}

fn play(mixer: &Mixer) -> anyhow::Result<()> {
    let _com = ComApartment::init()?;
    let format = float_format();
    tracing::info!("monitor: opening the default playback device");
    // SAFETY: standard shared-mode WASAPI rendering. GetBuffer returns room for
    // exactly `frames` frames in our float format, filled before ReleaseBuffer.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &format,
                None,
            )
            .context("initializing monitor playback")?;
        let render: IAudioRenderClient = client.GetService()?;
        let buffer_frames = client.GetBufferSize()?;
        client.Start()?;
        tracing::info!(buffer_frames, "monitor: playing");

        let mut mix = Vec::new();
        loop {
            std::thread::sleep(Duration::from_millis(10));
            let padding = client.GetCurrentPadding()?;
            let wanted = TARGET_BUFFERED_FRAMES
                .min(buffer_frames)
                .saturating_sub(padding);
            if wanted == 0 {
                continue;
            }
            let samples = wanted as usize * CHANNELS;
            mix.clear();
            mix.resize(samples, 0.0f32);
            {
                let mut inputs = mixer.inputs.lock().unwrap();
                inputs.retain(|w| w.strong_count() > 0);
                for input in inputs.iter().filter_map(Weak::upgrade) {
                    let gain = input.sink.monitor_gain();
                    let mut queue = input.queue.lock().unwrap();
                    let n = samples.min(queue.len());
                    for (out, s) in mix.iter_mut().zip(queue.drain(..n)) {
                        *out += s * gain;
                    }
                }
            }
            let data = render.GetBuffer(wanted)? as *mut f32;
            for (i, s) in mix.iter().enumerate() {
                *data.add(i) = s.clamp(-1.0, 1.0);
            }
            render.ReleaseBuffer(wanted, 0)?;
        }
    }
}
