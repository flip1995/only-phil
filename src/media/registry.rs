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
    /// Their names (`None`: the friend gave no name).
    pub viewer_names: Vec<Option<String>>,
}

struct Entry {
    /// `info.title` is the name (with a number if another stream has it too),
    /// or else `source_title`.
    info: StreamInfo,
    source_title: String,
    name: Option<String>,
    /// For the yearly stats: the app or site, never a window title.
    label: String,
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
    pages: HashMap<u64, Page>,
}

/// One open viewer page.
#[derive(Default)]
struct Page {
    streams: HashSet<StreamId>,
    /// The friend's account, if logged in to one.
    name: Option<String>,
    /// Watching through the Cloudflare relay.
    relay: bool,
}

/// What is streamed and watched right now (for the yearly stats).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub streams: Vec<StreamSnapshot>,
    /// Every open viewer page, by name.
    pub online: Vec<Option<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamSnapshot {
    pub id: StreamId,
    /// The stream's name, or else its app or site.
    pub label: String,
    pub viewers: Vec<Option<String>>,
    /// How many of them watch through the relay.
    pub relay: u32,
}

/// One open viewer page, counted while it lives (see [`Registry::join_audience`]).
pub struct AudienceSeat {
    registry: Arc<Registry>,
    page: u64,
}

impl AudienceSeat {
    fn with_page(&self, f: impl FnOnce(&mut Page)) {
        let mut audience = self.registry.audience.lock().unwrap();
        f(audience.pages.entry(self.page).or_default());
    }

    /// The streams this page now has open.
    pub fn watch(&self, streams: &[StreamId]) {
        self.with_page(|p| p.streams = streams.iter().copied().collect());
    }

    pub fn set_name(&self, name: Option<String>) {
        self.with_page(|p| p.name = name);
    }

    pub fn set_relay(&self, relay: bool) {
        self.with_page(|p| p.relay = relay);
    }
}

impl Drop for AudienceSeat {
    fn drop(&mut self) {
        let mut audience = self.registry.audience.lock().unwrap();
        audience.pages.remove(&self.page);
    }
}

/// `name`, or the first of "name 2", "name 3" … no other stream has.
fn free_title(entries: &[Entry], id: StreamId, name: &str) -> String {
    let taken = |title: &str| {
        let mut others = entries.iter().filter(|e| e.info.id != id);
        others.any(|e| e.name.is_some() && e.info.title == title)
    };
    let numbered = (2..).map(|n| format!("{name} {n}"));
    let mut titles = std::iter::once(name.to_owned()).chain(numbered);
    titles.find(|t| !taken(t)).unwrap_or_default()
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

    /// Counts a viewer page (named `name`) until the returned seat is dropped.
    pub fn join_audience(self: &Arc<Self>, name: Option<String>) -> AudienceSeat {
        let mut audience = self.audience.lock().unwrap();
        let page = audience.next_page;
        audience.next_page += 1;
        audience.pages.insert(
            page,
            Page {
                name,
                ..Page::default()
            },
        );
        AudienceSeat {
            registry: self.clone(),
            page,
        }
    }

    /// Accounts watching right now: a stream open (and not paused), also in
    /// a background tab. They earn points.
    pub fn watching_accounts(&self) -> HashSet<String> {
        self.audience
            .lock()
            .unwrap()
            .pages
            .values()
            .filter(|p| !p.streams.is_empty())
            .filter_map(|p| p.name.clone())
            .collect()
    }

    /// Viewer pages open right now, by account (sorted, guests last).
    pub fn online(&self) -> Vec<Option<String>> {
        let mut names: Vec<_> = (self.audience.lock().unwrap().pages.values())
            .map(|p| p.name.clone())
            .collect();
        sort_names(&mut names);
        names
    }

    /// Who has each stream open, and how many of them through the relay.
    fn viewers(&self) -> HashMap<StreamId, (Vec<Option<String>>, u32)> {
        let mut viewers: HashMap<StreamId, (Vec<Option<String>>, u32)> = HashMap::new();
        for page in self.audience.lock().unwrap().pages.values() {
            for id in &page.streams {
                let entry = viewers.entry(*id).or_default();
                entry.0.push(page.name.clone());
                entry.1 += u32::from(page.relay);
            }
        }
        for (names, _) in viewers.values_mut() {
            sort_names(names);
        }
        viewers
    }

    /// What is streamed and watched right now.
    pub fn snapshot(&self) -> Snapshot {
        let mut viewers = self.viewers();
        let online = self.online();
        let inner = self.inner.lock().unwrap();
        let streams = inner
            .entries
            .iter()
            .map(|e| {
                let (names, relay) = viewers.remove(&e.info.id).unwrap_or_default();
                StreamSnapshot {
                    id: e.info.id,
                    label: e.name.clone().unwrap_or_else(|| e.label.clone()),
                    viewers: names,
                    relay,
                }
            })
            .collect();
        Snapshot { streams, online }
    }

    pub fn details(&self) -> Vec<StreamDetail> {
        let viewers = self.viewers();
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
                viewers: viewers.get(&e.info.id).map_or(0, |v| v.0.len()),
                viewer_names: viewers
                    .get(&e.info.id)
                    .map(|v| v.0.clone())
                    .unwrap_or_default(),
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
        let label = platform::stats_label(&spec);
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
            label,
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

    /// Names a stream for the viewers (their tab title; the second "NFL" is
    /// "NFL 2" there). An empty name goes back to the source's title. Returns
    /// the title viewers now see.
    pub fn rename(&self, id: StreamId, name: &str) -> Option<String> {
        let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
        let mut inner = self.inner.lock().unwrap();
        let title = (!name.is_empty()).then(|| free_title(&inner.entries, id, &name));
        let entry = inner.entries.iter_mut().find(|e| e.info.id == id)?;
        entry.info.title = title.unwrap_or_else(|| entry.source_title.clone());
        entry.name = (!name.is_empty()).then_some(name);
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

/// Names A–Z, unnamed pages last.
fn sort_names(names: &mut [Option<String>]) {
    names.sort_by(|a, b| match (a, b) {
        (Some(a), Some(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audience_counts_open_pages_and_streams() {
        let (media_tx, _media_rx) = mpsc::channel(16);
        let registry = Registry::new(media_tx);
        let a = registry.join_audience(Some("Max".into()));
        let b = registry.join_audience(None);
        assert_eq!(registry.online(), vec![Some("Max".into()), None]);
        assert!(registry.viewers().is_empty());
        a.watch(&[1, 2]);
        b.watch(&[2]);
        b.set_relay(true);
        let viewers = registry.viewers();
        assert_eq!(viewers[&1], (vec![Some("Max".into())], 0));
        assert_eq!(viewers[&2], (vec![Some("Max".into()), None], 1));
        // Closing a tile (or pausing it) sends a smaller list.
        a.watch(&[1]);
        assert_eq!(registry.viewers()[&2].0, vec![None]);
        b.set_name(Some("Anna".into()));
        assert_eq!(
            registry.online(),
            vec![Some("Anna".into()), Some("Max".into())]
        );
        // Points: a named page with a stream open.
        assert_eq!(
            registry.watching_accounts(),
            HashSet::from(["Max".to_owned(), "Anna".to_owned()])
        );
        b.watch(&[]);
        assert_eq!(
            registry.watching_accounts(),
            HashSet::from(["Max".to_owned()])
        );
        b.watch(&[2]);
        // A closed page no longer counts.
        drop(b);
        assert_eq!(registry.online().len(), 1);
        assert_eq!(registry.viewers().get(&2), None);
        drop(a);
        assert!(registry.online().is_empty());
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
        // Two streams of the same category: numbered for viewers only.
        assert_eq!(registry.rename(id, "NFL").as_deref(), Some("NFL"));
        let spec = SourceSpec::TestPattern { variant: 1 };
        let second = registry
            .add(spec, "Window".into(), StreamQuality::default())
            .unwrap()
            .id;
        assert_eq!(registry.rename(second, "NFL").as_deref(), Some("NFL 2"));
        assert_eq!(registry.rename(second, "NFL").as_deref(), Some("NFL 2"));
        assert_eq!(registry.rename(id, "NFL").as_deref(), Some("NFL"));
        let labels: Vec<_> = registry
            .snapshot()
            .streams
            .into_iter()
            .map(|s| s.label)
            .collect();
        assert_eq!(labels, ["NFL", "NFL"]);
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
