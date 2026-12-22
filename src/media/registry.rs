//! The set of streams that are currently live.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use serde::Serialize;
use tokio::sync::{mpsc, watch};

use super::{
    KeyframeRequests, Layer, MediaPacket, MediaSink, MonitorLevel, PausedStreams, StreamId,
    StreamQuality,
};
use crate::platform::{self, AudioChoice, RunningSource, SourceSpec};

/// What viewers know about a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StreamInfo {
    pub id: StreamId,
    pub title: String,
    /// The frame rate Phil set for it (the viewer's stats compare to it).
    pub fps: u32,
}

/// The streamer's local monitor for one stream (played only on the PC).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Monitor {
    pub muted: bool,
    /// 0.0 ..= 1.0
    pub volume: f32,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 1.0,
        }
    }
}

/// The longest stream name the control panel accepts, in characters.
pub const MAX_NAME_CHARS: usize = 60;

/// What the control panel knows about a stream.
#[derive(Debug, Clone, Serialize)]
pub struct StreamDetail {
    pub id: StreamId,
    /// What viewers see: the name, or else the source's title.
    pub title: String,
    /// The name the streamer gave it, if any.
    pub name: Option<String>,
    /// The source's own title (e.g. the window title when it started).
    pub source_title: String,
    pub source: SourceSpec,
    pub monitor: Monitor,
    /// Where the stream's sound comes from, if the source says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    /// The current "Sound from" choice; `None` if it can't be changed.
    pub audio_choice: Option<AudioChoice>,
    /// Why viewers see no new pictures right now (e.g. `minimized`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
    /// How the stream is sent (resolution, frame rate, bitrate).
    pub quality: StreamQuality,
    /// Viewer pages that have this stream open (and not paused).
    pub viewers: usize,
}

struct Entry {
    /// `info.title` is the name, or else `source_title`.
    info: StreamInfo,
    source_title: String,
    name: Option<String>,
    spec: SourceSpec,
    monitor: Monitor,
    monitor_level: Arc<MonitorLevel>,
    keyframes: Arc<KeyframeRequests>,
    quality: watch::Sender<StreamQuality>,
    // Dropping the source stops it.
    source: RunningSource,
}

#[derive(Default)]
struct Inner {
    next_id: StreamId,
    entries: Vec<Entry>,
    /// Set by `stop_all` (shutdown): no stream may start afterwards.
    closed: bool,
}

/// Which streams each open viewer page watches.
#[derive(Default)]
struct Audience {
    next_page: u64,
    pages: HashMap<u64, HashSet<StreamId>>,
}

/// One open viewer page, counted while it lives (see [`Registry::join_audience`]).
pub struct AudienceSeat {
    registry: Arc<Registry>,
    page: u64,
}

impl AudienceSeat {
    /// The streams this page now has open.
    pub fn watch(&self, streams: &[StreamId]) {
        let mut audience = self.registry.audience.lock().unwrap();
        audience
            .pages
            .insert(self.page, streams.iter().copied().collect());
    }
}

impl Drop for AudienceSeat {
    fn drop(&mut self) {
        let mut audience = self.registry.audience.lock().unwrap();
        audience.pages.remove(&self.page);
    }
}

pub struct Registry {
    inner: Mutex<Inner>,
    audience: Mutex<Audience>,
    streams_tx: watch::Sender<Vec<StreamInfo>>,
    media_tx: mpsc::Sender<MediaPacket>,
    ended_tx: std::sync::mpsc::Sender<StreamId>,
    paused_tx: Arc<watch::Sender<PausedStreams>>,
}

impl Registry {
    pub fn new(media_tx: mpsc::Sender<MediaPacket>) -> Arc<Self> {
        let (ended_tx, ended_rx) = std::sync::mpsc::channel::<StreamId>();
        Arc::new_cyclic(|weak: &Weak<Self>| {
            // Sources that end by themselves (a closed window) report here and
            // are removed like a stream stopped from the control panel.
            let weak = weak.clone();
            let spawned = std::thread::Builder::new()
                .name("stream-reaper".into())
                .spawn(move || {
                    for id in ended_rx {
                        let Some(registry) = weak.upgrade() else {
                            break;
                        };
                        if registry.remove(id) {
                            tracing::info!(id, "stream ended by its source");
                        }
                    }
                });
            if let Err(e) = spawned {
                tracing::error!("failed to start the stream reaper: {e}");
            }
            Self {
                inner: Mutex::new(Inner {
                    next_id: 1,
                    entries: Vec::new(),
                    closed: false,
                }),
                audience: Mutex::new(Audience::default()),
                streams_tx: watch::Sender::new(Vec::new()),
                media_tx,
                ended_tx,
                paused_tx: Arc::new(watch::Sender::new(PausedStreams::new())),
            }
        })
    }

    /// Watches the list of live streams.
    pub fn subscribe(&self) -> watch::Receiver<Vec<StreamInfo>> {
        self.streams_tx.subscribe()
    }

    /// Watches which streams are paused (e.g. their window is minimized).
    pub fn subscribe_paused(&self) -> watch::Receiver<PausedStreams> {
        self.paused_tx.subscribe()
    }

    pub fn streams(&self) -> Vec<StreamInfo> {
        self.streams_tx.borrow().clone()
    }

    /// Counts a viewer page until the returned seat is dropped.
    pub fn join_audience(self: &Arc<Self>) -> AudienceSeat {
        let mut audience = self.audience.lock().unwrap();
        let page = audience.next_page;
        audience.next_page += 1;
        audience.pages.insert(page, HashSet::new());
        AudienceSeat {
            registry: self.clone(),
            page,
        }
    }

    /// Viewer pages open right now.
    pub fn online(&self) -> usize {
        self.audience.lock().unwrap().pages.len()
    }

    /// How many viewer pages have each stream open.
    fn viewer_counts(&self) -> HashMap<StreamId, usize> {
        let mut counts = HashMap::new();
        for streams in self.audience.lock().unwrap().pages.values() {
            for id in streams {
                *counts.entry(*id).or_default() += 1;
            }
        }
        counts
    }

    pub fn details(&self) -> Vec<StreamDetail> {
        let viewers = self.viewer_counts();
        let paused = self.paused_tx.borrow().clone();
        let inner = self.inner.lock().unwrap();
        inner
            .entries
            .iter()
            .map(|e| StreamDetail {
                id: e.info.id,
                title: e.info.title.clone(),
                name: e.name.clone(),
                source_title: e.source_title.clone(),
                source: e.spec.clone(),
                monitor: e.monitor,
                audio: e.source.audio_label(),
                audio_choice: e.source.audio_control().map(|a| a.choice()),
                paused: paused.get(&e.info.id).cloned(),
                quality: *e.quality.borrow(),
                viewers: viewers.get(&e.info.id).copied().unwrap_or(0),
            })
            .collect()
    }

    /// Switches where a stream's sound comes from. Can take a few seconds.
    pub fn set_audio_source(&self, id: StreamId, choice: AudioChoice) -> anyhow::Result<()> {
        let control = {
            let inner = self.inner.lock().unwrap();
            let entry = inner
                .entries
                .iter()
                .find(|e| e.info.id == id)
                .ok_or_else(|| anyhow::anyhow!("no such stream"))?;
            entry
                .source
                .audio_control()
                .ok_or_else(|| anyhow::anyhow!("this stream's sound can't be changed"))?
        };
        // Outside the lock: the transport needs it while the capture restarts.
        control.set_source(choice)
    }

    /// Starts a source and makes it a live stream, sent with `quality`.
    pub fn add(
        &self,
        spec: SourceSpec,
        title: String,
        quality: StreamQuality,
    ) -> anyhow::Result<StreamInfo> {
        // Starting a source can take seconds (e.g. launching a browser), so it
        // happens outside the lock that the transport also needs.
        let id = {
            let mut inner = self.inner.lock().unwrap();
            anyhow::ensure!(!inner.closed, "only-phil is shutting down");
            let id = inner.next_id;
            inner.next_id += 1;
            id
        };
        let keyframes = Arc::new(KeyframeRequests::default());
        let monitor_level = Arc::new(MonitorLevel::default());
        let quality = watch::Sender::new(quality.normalized());
        let sink = MediaSink::new(
            id,
            self.media_tx.clone(),
            keyframes.clone(),
            monitor_level.clone(),
            self.ended_tx.clone(),
            self.paused_tx.clone(),
            quality.subscribe(),
        );
        let source = platform::start(&spec, sink)?;
        let info = StreamInfo {
            id,
            title: title.clone(),
            fps: quality.borrow().fps,
        };
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            // stop_all ran while the source started: stop it here instead of
            // adding a stream nobody would stop (outside the lock).
            drop(inner);
            drop(source);
            anyhow::bail!("only-phil is shutting down");
        }
        inner.entries.push(Entry {
            info: info.clone(),
            source_title: title,
            name: None,
            spec,
            monitor: Monitor::default(),
            monitor_level,
            keyframes,
            quality,
            source,
        });
        self.publish(&inner);
        tracing::info!(id, title = %info.title, "stream started");
        Ok(info)
    }

    /// Stops a stream. Returns false if it didn't exist.
    pub fn remove(&self, id: StreamId) -> bool {
        let removed = {
            let mut inner = self.inner.lock().unwrap();
            let Some(pos) = inner.entries.iter().position(|e| e.info.id == id) else {
                return false;
            };
            let entry = inner.entries.remove(pos);
            self.publish(&inner);
            entry
        };
        self.paused_tx.send_if_modified(|p| p.remove(&id).is_some());
        // Stop the source outside the lock: it may wait for its threads.
        drop(removed);
        tracing::info!(id, "stream stopped");
        true
    }

    /// Stops every stream (on shutdown).
    pub fn stop_all(&self) {
        let entries = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            let entries = std::mem::take(&mut inner.entries);
            self.publish(&inner);
            entries
        };
        self.paused_tx.send_if_modified(|p| {
            let changed = !p.is_empty();
            p.clear();
            changed
        });
        // Sources stop outside the lock: they wait for their threads.
        drop(entries);
    }

    /// Names a stream for the viewers (their tab title). An empty name goes
    /// back to the source's title. Returns the title viewers now see.
    pub fn rename(&self, id: StreamId, name: &str) -> Option<String> {
        let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.entries.iter_mut().find(|e| e.info.id == id)?;
        entry.name = (!name.is_empty()).then_some(name);
        entry.info.title = entry
            .name
            .clone()
            .unwrap_or_else(|| entry.source_title.clone());
        let title = entry.info.title.clone();
        self.publish(&inner);
        tracing::info!(id, %title, "stream renamed");
        Some(title)
    }

    pub fn set_monitor(&self, id: StreamId, monitor: Monitor) -> bool {
        let mut inner = self.inner.lock().unwrap();
        match inner.entries.iter_mut().find(|e| e.info.id == id) {
            Some(entry) => {
                entry.monitor = Monitor {
                    muted: monitor.muted,
                    volume: monitor.volume.clamp(0.0, 1.0),
                };
                entry.monitor_level.set(entry.monitor);
                true
            }
            None => false,
        }
    }

    /// Changes how a stream is sent. The source's encoders pick it up with the
    /// next frame (and start with a keyframe), without restarting the stream.
    pub fn set_quality(&self, id: StreamId, quality: StreamQuality) -> Option<StreamQuality> {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.entries.iter_mut().find(|e| e.info.id == id)?;
        let quality = quality.normalized();
        entry.quality.send_replace(quality);
        entry.keyframes.request(Layer::Hi);
        entry.keyframes.request(Layer::Lo);
        if entry.info.fps != quality.fps {
            entry.info.fps = quality.fps;
            self.publish(&inner);
        }
        tracing::info!(id, ?quality, "stream quality changed");
        Some(quality)
    }

    pub fn request_keyframe(&self, id: StreamId, layer: Layer) {
        let inner = self.inner.lock().unwrap();
        if let Some(entry) = inner.entries.iter().find(|e| e.info.id == id) {
            entry.keyframes.request(layer);
        }
    }

    fn publish(&self, inner: &Inner) {
        let streams = inner.entries.iter().map(|e| e.info.clone()).collect();
        self.streams_tx.send_replace(streams);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audience_counts_open_pages_and_streams() {
        let (media_tx, _media_rx) = mpsc::channel(16);
        let registry = Registry::new(media_tx);
        let a = registry.join_audience();
        let b = registry.join_audience();
        assert_eq!(registry.online(), 2);
        assert!(registry.viewer_counts().is_empty());
        a.watch(&[1, 2]);
        b.watch(&[2]);
        let counts = registry.viewer_counts();
        assert_eq!((counts.get(&1), counts.get(&2)), (Some(&1), Some(&2)));
        // Closing a tile (or pausing it) sends a smaller list.
        a.watch(&[1]);
        assert_eq!(registry.viewer_counts().get(&2), Some(&1));
        // A closed page no longer counts.
        drop(b);
        assert_eq!(registry.online(), 1);
        assert_eq!(registry.viewer_counts().get(&2), None);
        drop(a);
        assert_eq!(registry.online(), 0);
    }

    // Test patterns are a Linux development source.
    #[cfg(not(windows))]
    #[test]
    fn rename_changes_what_viewers_see() {
        let (media_tx, _media_rx) = mpsc::channel(16);
        let registry = Registry::new(media_tx);
        let spec = SourceSpec::TestPattern { variant: 1 };
        let id = registry
            .add(spec, "Window".into(), StreamQuality::default())
            .unwrap()
            .id;
        assert_eq!(registry.rename(id, "  Match  ").as_deref(), Some("Match"));
        assert_eq!(registry.streams()[0].title, "Match");
        let detail = &registry.details()[0];
        assert_eq!(detail.name.as_deref(), Some("Match"));
        assert_eq!(detail.source_title, "Window");
        // Empty: back to the source's title.
        assert_eq!(registry.rename(id, " ").as_deref(), Some("Window"));
        assert_eq!(registry.details()[0].name, None);
        let long = "x".repeat(100);
        assert_eq!(
            registry.rename(id, &long).unwrap().chars().count(),
            MAX_NAME_CHARS
        );
        assert_eq!(registry.rename(id + 1, "Nope"), None);
        registry.stop_all();
    }

    #[test]
    fn no_streams_start_after_stop_all() {
        let (media_tx, _media_rx) = mpsc::channel(16);
        let registry = Registry::new(media_tx);
        registry.stop_all();
        let spec = SourceSpec::TestPattern { variant: 1 };
        let err = registry
            .add(spec, "Test".into(), StreamQuality::default())
            .unwrap_err();
        assert!(err.to_string().contains("shutting down"), "{err}");
        assert!(registry.streams().is_empty());
    }
}
