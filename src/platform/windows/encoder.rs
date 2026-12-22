//! H.264 encoding with Media Foundation: the GPU's encoder (NVIDIA NVENC,
//! AMD AMF, Intel Quick Sync) when available, else Microsoft's software
//! encoder that ships with Windows.
//!
//! Hardware encoder MFTs are asynchronous (they announce through events when
//! they want input or have output); the software one is synchronous. Both are
//! driven from one thread through [`H264Encoder::encode`].

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{GUID, Interface, PWSTR};

use crate::platform::convert::Nv12;

/// One encoded access unit, Annex-B (start codes), SPS/PPS before keyframes.
#[derive(Debug)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// Presentation time in 100 ns units, as passed to `encode`.
    pub time_100ns: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    /// Frames between keyframes.
    pub gop: u32,
}

pub struct H264Encoder {
    transform: IMFTransform,
    codec: Option<ICodecAPI>,
    /// Present for asynchronous (hardware) encoders.
    events: Option<IMFMediaEventGenerator>,
    /// METransformNeedInput events not yet answered (async encoders).
    need_input: u32,
    input_id: u32,
    output_id: u32,
    provides_samples: bool,
    output_buffer_size: u32,
    sequence_header: Vec<u8>,
    config: EncoderConfig,
    name: String,
}

// SAFETY: the encoder is created and used on one thread at a time; the MFT
// interfaces are free-threaded COM objects in the MTA.
unsafe impl Send for H264Encoder {}

impl H264Encoder {
    /// Creates the best available encoder: hardware first unless
    /// `software_only`, then Microsoft's software encoder.
    pub fn new(config: EncoderConfig, software_only: bool) -> anyhow::Result<Self> {
        let software_only = software_only || super::debug_switch("ONLY_PHIL_SOFTWARE_ENCODER");
        let mut candidates = Vec::new();
        if !software_only {
            candidates.extend(enumerate(
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            ));
        }
        candidates.extend(enumerate(
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        ));
        if candidates.is_empty() {
            bail!("no H.264 encoder found (Windows \"N\" editions need the Media Feature Pack)");
        }
        let mut last_error = None;
        for activate in candidates {
            let name = friendly_name(&activate);
            match Self::configure(&activate, config, name.clone()) {
                Ok(encoder) => {
                    tracing::info!(
                        encoder = %name,
                        "H.264 encoder ready ({}x{} @ {} fps, {} kbit/s)",
                        config.width,
                        config.height,
                        config.fps,
                        config.bitrate / 1000
                    );
                    return Ok(encoder);
                }
                Err(e) => {
                    tracing::info!(encoder = %name, "encoder not usable: {e:#}");
                    // SAFETY: releases the MFT that ActivateObject created.
                    let _ = unsafe { activate.ShutdownObject() };
                    last_error = Some(e);
                }
            }
        }
        Err(last_error.unwrap()).context("no H.264 encoder could be configured")
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn config(&self) -> EncoderConfig {
        self.config
    }

    fn configure(
        activate: &IMFActivate,
        config: EncoderConfig,
        name: String,
    ) -> anyhow::Result<Self> {
        // SAFETY: standard MFT setup; every call's HRESULT is checked, and all
        // objects are reference counted by the `windows` crate wrappers.
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;

            let attributes = transform.GetAttributes().ok();
            let is_async = attributes
                .as_ref()
                .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                .unwrap_or(0)
                != 0;
            if let Some(attributes) = &attributes {
                if is_async {
                    attributes
                        .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                        .context("unlocking async MFT")?;
                }
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let codec = transform.cast::<ICodecAPI>().ok();
            if let Some(codec) = &codec {
                set_codec_value(codec, &CODECAPI_AVLowLatencyMode, variant_bool(true));
                set_codec_value(
                    codec,
                    &CODECAPI_AVEncCommonRateControlMode,
                    variant_u32(eAVEncCommonRateControlMode_CBR.0 as u32),
                );
                set_codec_value(
                    codec,
                    &CODECAPI_AVEncCommonMeanBitRate,
                    variant_u32(config.bitrate),
                );
                set_codec_value(codec, &CODECAPI_AVEncMPVGOPSize, variant_u32(config.gop));
                set_codec_value(
                    codec,
                    &CODECAPI_AVEncMPVDefaultBPictureCount,
                    variant_u32(0),
                );
            }

            let (input_id, output_id) = stream_ids(&transform);

            // Encoders want the output type first, then the input type.
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, config.bitrate)?;
            output.SetUINT64(&MF_MT_FRAME_SIZE, pack(config.width, config.height))?;
            output.SetUINT64(&MF_MT_FRAME_RATE, pack(config.fps, 1))?;
            output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
            transform
                .SetOutputType(output_id, &output, 0)
                .context("setting the H.264 output type")?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(config.width, config.height))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pack(config.fps, 1))?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, config.width)?;
            transform
                .SetInputType(input_id, &input, 0)
                .context("setting the NV12 input type")?;

            let info = transform.GetOutputStreamInfo(output_id)?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            let raw_size = config.width * config.height * 3 / 2;
            let output_buffer_size = info.cbSize.max(raw_size);

            let events = if is_async {
                Some(
                    transform
                        .cast::<IMFMediaEventGenerator>()
                        .context("async MFT without event generator")?,
                )
            } else {
                None
            };

            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let mut encoder = Self {
                transform,
                codec,
                events,
                need_input: 0,
                input_id,
                output_id,
                provides_samples,
                output_buffer_size,
                sequence_header: Vec::new(),
                config,
                name,
            };
            encoder.refresh_sequence_header();
            Ok(encoder)
        }
    }

    /// Feeds one frame; returns every access unit that came out (usually the
    /// one for this frame, sometimes from earlier frames, sometimes none yet).
    pub fn encode(
        &mut self,
        frame: &Nv12,
        time_100ns: i64,
        force_keyframe: bool,
    ) -> anyhow::Result<Vec<EncodedFrame>> {
        debug_assert_eq!(
            (frame.width as u32, frame.height as u32),
            (self.config.width, self.config.height)
        );
        let mut out = Vec::new();
        if force_keyframe && let Some(codec) = &self.codec {
            set_codec_value(codec, &CODECAPI_AVEncVideoForceKeyFrame, variant_u32(1));
        }
        let sample = self.make_sample(frame, time_100ns)?;

        if self.events.is_some() {
            // Asynchronous: only feed input after the encoder asked for it.
            self.pump_events(true, &mut out)?;
            if self.need_input == 0 {
                tracing::debug!("hardware encoder busy, skipping a frame");
                return Ok(out);
            }
            // SAFETY: valid sample for our negotiated input stream.
            unsafe { self.transform.ProcessInput(self.input_id, &sample, 0)? };
            self.need_input -= 1;
            self.pump_events(false, &mut out)?;
        } else {
            // SAFETY: as above.
            let result = unsafe { self.transform.ProcessInput(self.input_id, &sample, 0) };
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    // Collect pending output, then retry once.
                    self.drain_sync(&mut out)?;
                    unsafe { self.transform.ProcessInput(self.input_id, &sample, 0)? };
                }
                Err(e) => return Err(e).context("ProcessInput"),
            }
            self.drain_sync(&mut out)?;
        }
        Ok(out)
    }

    fn drain_sync(&mut self, out: &mut Vec<EncodedFrame>) -> anyhow::Result<()> {
        loop {
            match self.process_output()? {
                Output::Frame(frame) => out.push(frame),
                Output::StreamChanged => continue,
                Output::NeedMoreInput => return Ok(()),
            }
        }
    }

    /// Handles queued events of an async encoder. With `wait_for_input`, waits
    /// (briefly) until the encoder asks for input.
    fn pump_events(
        &mut self,
        wait_for_input: bool,
        out: &mut Vec<EncodedFrame>,
    ) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(250);
        let events = self.events.clone().expect("async encoder");
        loop {
            // SAFETY: non-blocking event query on a valid generator.
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => {
                    // SAFETY: reading the type of a valid event.
                    let kind = unsafe { event.GetType()? };
                    if kind == METransformNeedInput.0 as u32 {
                        self.need_input += 1;
                    } else if kind == METransformHaveOutput.0 as u32 {
                        match self.process_output()? {
                            Output::Frame(frame) => out.push(frame),
                            Output::StreamChanged | Output::NeedMoreInput => {}
                        }
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if !wait_for_input || self.need_input > 0 {
                        return Ok(());
                    }
                    if Instant::now() > deadline {
                        // Don't block the capture loop; the frame gets skipped.
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e).context("encoder event"),
            }
        }
    }

    fn process_output(&mut self) -> anyhow::Result<Output> {
        // SAFETY: MFT_OUTPUT_DATA_BUFFER's COM fields are ManuallyDrop; we take
        // them back out after the call so their references are released exactly
        // once. The sample (ours or the MFT's) is only read while alive.
        unsafe {
            let own_sample = if self.provides_samples {
                None
            } else {
                let sample = MFCreateSample()?;
                let buffer = MFCreateMemoryBuffer(self.output_buffer_size)?;
                sample.AddBuffer(&buffer)?;
                Some(sample)
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_id,
                pSample: ManuallyDrop::new(own_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
            let [buffer] = buffers;
            let sample = ManuallyDrop::into_inner(buffer.pSample);
            drop(ManuallyDrop::into_inner(buffer.pEvents));

            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Ok(Output::NeedMoreInput);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // The encoder changed its output type (e.g. to add the
                    // sequence header): accept its first offer.
                    let offered = self.transform.GetOutputAvailableType(self.output_id, 0)?;
                    self.transform.SetOutputType(self.output_id, &offered, 0)?;
                    let info = self.transform.GetOutputStreamInfo(self.output_id)?;
                    self.output_buffer_size = info.cbSize.max(self.output_buffer_size);
                    self.refresh_sequence_header();
                    return Ok(Output::StreamChanged);
                }
                Err(e) => return Err(e).context("ProcessOutput"),
            }

            let Some(sample) = sample else {
                return Ok(Output::NeedMoreInput);
            };
            let time_100ns = sample.GetSampleTime().unwrap_or(0);
            let contiguous = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            contiguous.Lock(&mut ptr, None, Some(&mut len))?;
            let mut data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
            contiguous.Unlock()?;

            let keyframe = nal_types(&data).any(|t| t == 5);
            if keyframe && !nal_types(&data).any(|t| t == 7) {
                if self.sequence_header.is_empty() {
                    self.refresh_sequence_header();
                }
                if !self.sequence_header.is_empty() {
                    let mut with_header = self.sequence_header.clone();
                    with_header.extend_from_slice(&data);
                    data = with_header;
                }
            }
            Ok(Output::Frame(EncodedFrame {
                data,
                keyframe,
                time_100ns,
            }))
        }
    }

    /// Reads SPS/PPS from the output type, if the encoder exposes them there in
    /// Annex-B form.
    fn refresh_sequence_header(&mut self) {
        // SAFETY: the blob is copied into a buffer of the size MF reports.
        unsafe {
            let Ok(current) = self.transform.GetOutputCurrentType(self.output_id) else {
                return;
            };
            let Ok(size) = current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else {
                return;
            };
            let mut blob = vec![0u8; size as usize];
            if current
                .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None)
                .is_ok()
                && (blob.starts_with(&[0, 0, 0, 1]) || blob.starts_with(&[0, 0, 1]))
            {
                self.sequence_header = blob;
            }
        }
    }

    fn make_sample(&self, frame: &Nv12, time_100ns: i64) -> anyhow::Result<IMFSample> {
        // SAFETY: the locked buffer has at least `len` bytes (we created it so).
        unsafe {
            let len = frame.data.len() as u32;
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(frame.data.as_ptr(), ptr, frame.data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time_100ns)?;
            sample.SetSampleDuration(10_000_000 / self.config.fps as i64)?;
            Ok(sample)
        }
    }
}

impl Drop for H264Encoder {
    fn drop(&mut self) {
        // SAFETY: tells the MFT we're done; errors are irrelevant at this point.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

enum Output {
    Frame(EncodedFrame),
    StreamChanged,
    NeedMoreInput,
}

/// Encoder MFTs that take NV12 and produce H.264.
fn enumerate(flags: MFT_ENUM_FLAG) -> Vec<IMFActivate> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: MFTEnumEx allocates `count` activates with CoTaskMemAlloc; we take
    // ownership of each element and free the array itself.
    unsafe {
        if let Err(e) = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            Some(&input),
            Some(&output),
            &mut array,
            &mut count,
        ) {
            tracing::debug!("MFTEnumEx: {e}");
            return Vec::new();
        }
        if array.is_null() {
            return Vec::new();
        }
        let items = std::slice::from_raw_parts_mut(array, count as usize)
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        CoTaskMemFree(Some(array as *const core::ffi::c_void));
        items
    }
}

fn friendly_name(activate: &IMFActivate) -> String {
    // SAFETY: the string is allocated by MF and freed with CoTaskMemFree.
    unsafe {
        let mut value = PWSTR::null();
        let mut len = 0u32;
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut value, &mut len)
            .is_ok()
            && !value.is_null()
        {
            let name = value.to_string().unwrap_or_default();
            CoTaskMemFree(Some(value.0 as *const core::ffi::c_void));
            return name;
        }
    }
    "unknown H.264 encoder".to_owned()
}

fn stream_ids(transform: &IMFTransform) -> (u32, u32) {
    let mut input = [0u32; 1];
    let mut output = [0u32; 1];
    // SAFETY: arrays of the size we pass. E_NOTIMPL means the ids are 0..n.
    match unsafe { transform.GetStreamIDs(&mut input, &mut output) } {
        Ok(()) => (input[0], output[0]),
        Err(_) => (0, 0),
    }
}

fn set_codec_value(codec: &ICodecAPI, api: &GUID, value: VARIANT) {
    // SAFETY: valid GUID and VARIANT pointers for the duration of the call.
    if let Err(e) = unsafe { codec.SetValue(api, &value) } {
        tracing::debug!("ICodecAPI::SetValue({api:?}) not supported: {e}");
    }
}

fn variant_u32(value: u32) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: writes the tag and the matching union member of a zeroed VARIANT.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = value;
    }
    variant
}

fn variant_bool(value: bool) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: as in variant_u32.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = VARIANT_BOOL(if value { -1 } else { 0 });
    }
    variant
}

fn pack(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

/// NAL unit types in an Annex-B buffer.
pub fn nal_types(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut i = 0;
    std::iter::from_fn(move || {
        while i + 3 <= data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                i += 3;
                return data.get(i).map(|b| b & 0x1f);
            }
            i += 1;
        }
        None
    })
}
