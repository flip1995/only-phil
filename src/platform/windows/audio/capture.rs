//! Loopback audio capture: the sound of one process tree (Windows 10 2004+),
//! or everything the default speakers play as a fallback.

use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context as _;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0_0};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, Ref, implement};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

/// 48 kHz stereo 32-bit float, the format we ask Windows to convert into.
pub fn float_format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: CHANNELS as u16,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * CHANNELS as u32 * 4,
        nBlockAlign: CHANNELS as u16 * 4,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    /// Only the target process and its children.
    Process,
    /// Everything played on the default output device.
    System,
}

pub struct LoopbackCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    pub kind: CaptureKind,
}

// SAFETY: the audio client lives in the MTA and is used from one thread at a time.
unsafe impl Send for LoopbackCapture {}

impl LoopbackCapture {
    /// The sound of `pid` and all its child processes.
    pub fn process(pid: u32) -> anyhow::Result<Self> {
        let client = activate_process_loopback(pid)?;
        Self::start(client, CaptureKind::Process)
    }

    /// Everything the default output device plays.
    pub fn system() -> anyhow::Result<Self> {
        // SAFETY: standard MMDevice activation; results are checked.
        let client: IAudioClient = unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            device.Activate(CLSCTX_ALL, None)?
        };
        Self::start(client, CaptureKind::System)
    }

    /// The process's sound if possible, else the whole PC's sound.
    pub fn process_or_system(pid: u32) -> anyhow::Result<Self> {
        match Self::process(pid) {
            Ok(capture) => Ok(capture),
            Err(e) => {
                tracing::warn!("per-app audio capture unavailable ({e:#}); capturing all PC sound");
                Self::system()
            }
        }
    }

    fn start(client: IAudioClient, kind: CaptureKind) -> anyhow::Result<Self> {
        let format = float_format();
        tracing::info!(?kind, "loopback capture: initializing");
        // SAFETY: `format` outlives the call; the buffer duration is in 100 ns.
        unsafe {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    2_000_000,
                    0,
                    &format,
                    None,
                )
                .context("initializing loopback capture")?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            tracing::info!(?kind, "loopback capture: started");
            Ok(Self {
                client,
                capture,
                kind,
            })
        }
    }

    /// Appends everything captured since the last call to `out`
    /// (interleaved stereo f32).
    pub fn read(&mut self, out: &mut Vec<f32>) -> anyhow::Result<()> {
        // SAFETY: GetBuffer hands out `frames` frames in our float format, valid
        // until ReleaseBuffer; we copy them before releasing.
        unsafe {
            loop {
                let packet = self.capture.GetNextPacketSize()?;
                if packet == 0 {
                    return Ok(());
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let samples = frames as usize * CHANNELS;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    out.resize(out.len() + samples, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(data as *const f32, samples));
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        // SAFETY: stopping a started client.
        let _ = unsafe { self.client.Stop() };
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn activate_process_loopback(pid: u32) -> anyhow::Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // `windows` implements Drop for PROPVARIANT by calling PropVariantClear,
    // which would CoTaskMemFree the blob, here a pointer to `params` on our
    // stack. That corrupted the heap (STATUS_HEAP_CORRUPTION) right after
    // every activation. The blob is ours, so the PROPVARIANT must never be
    // cleared: keep it in a ManuallyDrop.
    let mut prop = std::mem::ManuallyDrop::new(PROPVARIANT::default());
    // SAFETY: a VT_BLOB PROPVARIANT pointing at `params`, which outlives the
    // activation call (both live until this function returns).
    unsafe {
        let inner: &mut PROPVARIANT_0_0 = &mut prop.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &params as *const _ as *mut u8,
        };
    }

    tracing::info!(pid, "process loopback: activating");
    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
    // SAFETY: all pointers are valid for the call; the handler is reference
    // counted by COM.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )
        .context("ActivateAudioInterfaceAsync (needs Windows 10 version 2004 or newer)")?
    };
    rx.recv_timeout(Duration::from_secs(5))
        .context("timed out activating per-app audio capture")?;
    tracing::info!(pid, "process loopback: activation completed");

    let mut hr = HRESULT(0);
    let mut unknown: Option<IUnknown> = None;
    // SAFETY: the operation completed (signalled above).
    unsafe { operation.GetActivateResult(&mut hr, &mut unknown)? };
    tracing::info!(
        pid,
        ?hr,
        got = unknown.is_some(),
        "process loopback: activation result"
    );
    hr.ok().context("per-app audio capture activation failed")?;
    let client = unknown
        .context("activation returned no audio client")?
        .cast::<IAudioClient>()?;
    tracing::info!(pid, "process loopback: audio client ready");
    Ok(client)
}

/// Root-mean-square level of interleaved samples (0.0 = silence, ~0.7 = full sine).
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}
