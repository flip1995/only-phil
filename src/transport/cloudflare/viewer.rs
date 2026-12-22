//! One viewer's session on the Cloudflare SFU: subscribes to the streams the
//! viewer has open, at the chosen quality, and relays the SFU's offers to the
//! browser over the WebSocket.
//!
//! All API calls for the session happen in this one task, so they are
//! serialized as the SFU requires.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tokio::sync::{broadcast, mpsc, watch};

use super::api::{IceServer, SfuApi, TrackObject, TracksRequest};
use super::publisher::{PublishState, rid};
use crate::media::{Layer, Registry, StreamId, StreamInfo};
use crate::transport::{ClientMsg, ServerMsg, TrackMapping, TransportKind};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);

pub enum ViewerEvent {
    Client(ClientMsg),
}

struct Sub {
    video_mid: String,
    audio_mid: String,
    layer: Layer,
}

pub struct RelayViewer {
    pub api: SfuApi,
    pub registry: Arc<Registry>,
    pub publish: watch::Receiver<PublishState>,
    pub out: mpsc::UnboundedSender<ServerMsg>,
    pub ice_servers: Vec<IceServer>,
    /// Relay-wide stops (limit reached, relay failed); the message is for the viewer.
    stop: Option<broadcast::Receiver<String>>,
    session: Option<String>,
    publisher_session: Option<String>,
    subs: HashMap<StreamId, Sub>,
    /// Streams whose subscription failed; not retried until they change.
    failed: HashSet<StreamId>,
    subscribed: Option<HashSet<StreamId>>,
    layers: HashMap<StreamId, Layer>,
}

enum Flow {
    Continue,
    Stop(String),
    Closed,
}

impl RelayViewer {
    pub fn new(
        api: SfuApi,
        registry: Arc<Registry>,
        publish: watch::Receiver<PublishState>,
        out: mpsc::UnboundedSender<ServerMsg>,
        ice_servers: Vec<IceServer>,
    ) -> Self {
        Self {
            api,
            registry,
            publish,
            out,
            ice_servers,
            stop: None,
            session: None,
            publisher_session: None,
            subs: HashMap::new(),
            failed: HashSet::new(),
            subscribed: None,
            layers: HashMap::new(),
        }
    }

    fn send(&self, msg: ServerMsg) {
        let _ = self.out.send(msg);
    }

    /// Runs until the viewer leaves (`events` closes) or relaying stops.
    pub async fn run(
        mut self,
        mut events: mpsc::UnboundedReceiver<ViewerEvent>,
        stop: broadcast::Receiver<String>,
    ) {
        self.stop = Some(stop);
        let mut streams_rx = self.registry.subscribe();
        self.send(ServerMsg::Streams {
            streams: streams_rx.borrow_and_update().clone(),
        });
        loop {
            match self.reconcile(&mut events).await {
                Ok(Flow::Continue) => {}
                Ok(Flow::Stop(message)) => {
                    self.stop(message);
                    return;
                }
                Ok(Flow::Closed) => return,
                Err(e) => {
                    tracing::warn!("relay viewer failed: {e:#}");
                    self.stop(format!("The Cloudflare relay failed: {e:#}"));
                    return;
                }
            }
            tokio::select! {
                message = stopped(&mut self.stop) => {
                    self.stop(message);
                    return;
                }
                event = events.recv() => match event {
                    None => return,
                    Some(ViewerEvent::Client(msg)) => self.apply(msg),
                },
                Ok(()) = streams_rx.changed() => {
                    let streams: Vec<StreamInfo> = streams_rx.borrow_and_update().clone();
                    self.failed.retain(|id| streams.iter().any(|s| s.id == *id));
                    self.send(ServerMsg::Streams { streams });
                }
                Ok(()) = self.publish.changed() => {}
            }
        }
    }

    fn stop(&self, message: String) {
        self.send(ServerMsg::Error {
            code: "relay_stopped".into(),
            message,
        });
    }

    /// Records what the browser wants; `reconcile` acts on it.
    fn apply(&mut self, msg: ClientMsg) {
        match msg {
            ClientMsg::Subscribe { streams } => {
                self.subscribed = Some(streams.into_iter().collect());
            }
            ClientMsg::Quality { stream, layer } => {
                self.layers.insert(stream, layer);
            }
            ClientMsg::Answer { .. } => tracing::debug!("relay: unexpected answer"),
            ClientMsg::DirectFailed | ClientMsg::Visibility { .. } => {}
        }
    }

    fn layer(&self, stream: StreamId) -> Layer {
        self.layers.get(&stream).copied().unwrap_or(Layer::Hi)
    }

    /// Brings the SFU session in line with what the viewer wants.
    async fn reconcile(
        &mut self,
        events: &mut mpsc::UnboundedReceiver<ViewerEvent>,
    ) -> anyhow::Result<Flow> {
        let publish = self.publish.borrow_and_update().clone();
        if !publish.connected {
            return Ok(Flow::Continue);
        }
        if publish.session != self.publisher_session {
            if self.session.is_some() {
                // The publisher restarted: start over with a fresh connection.
                self.session = None;
                self.subs.clear();
                self.send(ServerMsg::Transport {
                    kind: TransportKind::Relay,
                    ice_servers: self.ice_servers.clone(),
                });
            }
            self.publisher_session = publish.session.clone();
        }
        let Some(publisher) = publish.session.clone() else {
            return Ok(Flow::Continue);
        };
        let wanted: Vec<StreamId> = publish
            .streams
            .keys()
            .copied()
            .filter(|id| self.subscribed.as_ref().is_none_or(|s| s.contains(id)))
            .filter(|id| !self.failed.contains(id))
            .collect();

        // Unsubscribe without renegotiation; the m-lines just go quiet.
        let removed: Vec<StreamId> = self
            .subs
            .keys()
            .copied()
            .filter(|id| !wanted.contains(id))
            .collect();
        if !removed.is_empty()
            && let Some(session) = &self.session
        {
            let mids: Vec<String> = removed
                .iter()
                .flat_map(|id| {
                    let sub = &self.subs[id];
                    [sub.video_mid.clone(), sub.audio_mid.clone()]
                })
                .collect();
            self.api.tracks_close(session, &mids, None).await?;
            for id in removed {
                self.subs.remove(&id);
            }
        }

        // Quality switches: the SFU forwards the other simulcast layer.
        let switches: Vec<(StreamId, Layer)> = self
            .subs
            .iter()
            .filter(|(id, sub)| sub.layer != self.layer(**id))
            .map(|(id, _)| (*id, self.layer(*id)))
            .collect();
        if let Some(session) = &self.session {
            for (id, layer) in switches {
                let sub = self.subs.get_mut(&id).expect("subscription");
                self.api
                    .select_layer(session, &sub.video_mid, rid(layer))
                    .await?;
                sub.layer = layer;
            }
        }

        let added: Vec<StreamId> = wanted
            .iter()
            .copied()
            .filter(|id| !self.subs.contains_key(id))
            .collect();
        if added.is_empty() {
            return Ok(Flow::Continue);
        }
        let session = match &self.session {
            Some(session) => session.clone(),
            None => {
                let session = self.api.new_session().await?;
                self.session = Some(session.clone());
                session
            }
        };
        let tracks = added
            .iter()
            .flat_map(|id| {
                let p = &publish.streams[id];
                [
                    TrackObject::remote(
                        publisher.clone(),
                        p.video.clone(),
                        Some(rid(self.layer(*id))),
                    ),
                    TrackObject::remote(publisher.clone(), p.audio.clone(), None),
                ]
            })
            .collect();
        let response = self
            .api
            .tracks_new(
                &session,
                &TracksRequest {
                    session_description: None,
                    tracks,
                },
            )
            .await?;
        for id in &added {
            let p = &publish.streams[id];
            let find = |name: &str| {
                response
                    .tracks
                    .iter()
                    .find(|t| t.track_name.as_deref() == Some(name))
            };
            let (Some(video), Some(audio)) = (find(&p.video), find(&p.audio)) else {
                tracing::warn!(stream = id, "relay: SFU didn't return the stream's tracks");
                self.failed.insert(*id);
                continue;
            };
            if let Some(error) = video.error().or_else(|| audio.error()) {
                tracing::warn!(stream = id, "relay: subscription failed: {error}");
                self.failed.insert(*id);
                continue;
            }
            let (Some(video_mid), Some(audio_mid)) = (video.mid.clone(), audio.mid.clone()) else {
                self.failed.insert(*id);
                continue;
            };
            self.subs.insert(
                *id,
                Sub {
                    video_mid,
                    audio_mid,
                    layer: self.layer(*id),
                },
            );
        }
        if response.requires_immediate_renegotiation {
            let offer = response
                .session_description
                .context("the SFU asked for renegotiation without an offer")?;
            let mapping = self
                .subs
                .iter()
                .flat_map(|(&stream, sub)| {
                    [
                        TrackMapping {
                            mid: sub.video_mid.clone(),
                            stream,
                            kind: "video",
                        },
                        TrackMapping {
                            mid: sub.audio_mid.clone(),
                            stream,
                            kind: "audio",
                        },
                    ]
                })
                .collect();
            self.send(ServerMsg::Offer {
                sdp: offer.sdp,
                tracks: Some(mapping),
            });
            let answer = match self.wait_for_answer(events).await {
                Ok(answer) => answer,
                Err(flow) => return Ok(flow),
            };
            self.api.renegotiate(&session, answer).await?;
        }
        Ok(Flow::Continue)
    }

    /// Waits for the browser's answer; other messages are recorded meanwhile.
    async fn wait_for_answer(
        &mut self,
        events: &mut mpsc::UnboundedReceiver<ViewerEvent>,
    ) -> Result<String, Flow> {
        let deadline = tokio::time::Instant::now() + ANSWER_TIMEOUT;
        loop {
            let event = tokio::select! {
                message = stopped(&mut self.stop) => return Err(Flow::Stop(message)),
                event = tokio::time::timeout_at(deadline, events.recv()) => event,
            };
            match event {
                Err(_) => {
                    return Err(Flow::Stop(
                        "Your browser didn't answer the connection setup in time.".into(),
                    ));
                }
                Ok(None) => return Err(Flow::Closed),
                Ok(Some(ViewerEvent::Client(ClientMsg::Answer { sdp }))) => return Ok(sdp),
                Ok(Some(ViewerEvent::Client(msg))) => self.apply(msg),
            }
        }
    }
}

/// Resolves with the message of the next relay-wide stop.
async fn stopped(stop: &mut Option<broadcast::Receiver<String>>) -> String {
    let Some(stop) = stop else {
        return std::future::pending().await;
    };
    loop {
        match stop.recv().await {
            Ok(message) => return message,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
        }
    }
}
