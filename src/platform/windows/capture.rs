//! Window capture with Windows Graphics Capture (via `windows-capture`).
//!
//! The capture thread only copies each new frame into a shared slot; the video
//! thread picks up the latest frame at its own pace. Windows only delivers a
//! frame when the window's content changes.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

/// A captured frame in BGRA, `stride` bytes per row.
pub struct CapturedFrame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub data: Vec<u8>,
}

/// Hand-over point between the capture thread and the video thread.
#[derive(Default)]
pub struct FrameSlot {
    latest: Mutex<Option<CapturedFrame>>,
    /// The window was closed.
    pub closed: AtomicBool,
    /// Number of frames delivered so far.
    pub frames: AtomicU64,
}

impl FrameSlot {
    /// The newest frame since the last call, if any.
    pub fn take(&self) -> Option<CapturedFrame> {
        self.latest.lock().unwrap().take()
    }
}

struct Handler {
    slot: Arc<FrameSlot>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Arc<FrameSlot>;
    type Error = anyhow::Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { slot: ctx.flags })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let mut buffer = frame.buffer()?;
        let (width, height) = (buffer.width() as usize, buffer.height() as usize);
        let stride = buffer.row_pitch() as usize;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let raw = buffer.as_raw_buffer();
        let len = stride * (height - 1) + width * 4;
        if stride < width * 4 || raw.len() < len {
            // Can happen while a window is created or resized; the next frame
            // is fine. Skipping is better than converting garbage.
            tracing::debug!(
                "skipping a capture frame: {width}x{height}, stride {stride}, {} bytes",
                raw.len()
            );
            return Ok(());
        }
        // Reuse the previous allocation if the video thread hasn't taken it.
        let mut latest = self.slot.latest.lock().unwrap();
        let mut data = latest.take().map(|f| f.data).unwrap_or_default();
        data.clear();
        data.extend_from_slice(&raw[..len]);
        *latest = Some(CapturedFrame {
            width,
            height,
            stride,
            data,
        });
        drop(latest);
        self.slot.frames.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.slot.closed.store(true, Ordering::Relaxed);
        Ok(())
    }
}

/// A running window capture. Dropping it stops the capture.
pub struct WindowCapture {
    control: Option<CaptureControl<Handler, anyhow::Error>>,
    pub slot: Arc<FrameSlot>,
}

// SAFETY: CaptureControl only holds thread/atomic handles of the capture thread.
unsafe impl Send for WindowCapture {}

impl WindowCapture {
    pub fn start(hwnd: u64) -> anyhow::Result<Self> {
        let window = Window::from_raw_hwnd(hwnd as usize as *mut core::ffi::c_void);
        let slot = Arc::new(FrameSlot::default());
        // Optional features that older Windows 10 builds don't support.
        let cursor = if GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false) {
            CursorCaptureSettings::WithCursor
        } else {
            CursorCaptureSettings::Default
        };
        let border = if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
            DrawBorderSettings::WithoutBorder
        } else {
            DrawBorderSettings::Default
        };
        let settings = Settings::new(
            window,
            cursor,
            border,
            SecondaryWindowSettings::Default,
            // Without a limit Windows delivers a frame per monitor refresh
            // (144 Hz and more), and each one is copied from the GPU, which
            // stalls it: the streamed window itself started to lag with a
            // few streams. Streams run at 30 or 60 fps.
            MinimumUpdateIntervalSettings::Custom(std::time::Duration::from_micros(16_667)),
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            slot.clone(),
        );
        let control = Handler::start_free_threaded(settings)
            .map_err(|e| anyhow::anyhow!("window capture failed to start: {e}"))?;
        Ok(Self {
            control: Some(control),
            slot,
        })
    }
}

impl Drop for WindowCapture {
    fn drop(&mut self) {
        if let Some(control) = self.control.take()
            && let Err(e) = control.stop()
        {
            tracing::debug!("stopping window capture: {e}");
        }
    }
}
