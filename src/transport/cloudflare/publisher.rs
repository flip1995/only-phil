//! Publishes every live stream once to the Cloudflare SFU.
//!
//! The PC is a normal (full ICE) WebRTC client here. Each stream becomes one
//! video track with two simulcast layers (rid `h` = "hi", rid `l` = "lo") and
//! one audio track. Viewers' sessions subscribe to these publications and
//! pick a layer through the API, so a quality switch needs no renegotiation.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{
    Direction, Frequency, MediaKind, MediaTime, Mid, Pt, Rid, Simulcast, SimulcastLayer,
};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

use super::api::{SfuApi, TrackObject, TracksRequest};
use crate::media::{Layer, MediaPacket, Payload, Registry, StreamId, StreamInfo};
use crate::transport::direct::{Datagram, local_ips, pick_pt, spawn_reader};

pub const RID_HI: &str = "h";
pub const RID_LO: &str = "l";

pub fn rid(layer: Layer) -> &'static str {
    match layer {
        Layer::Hi => RID_HI,
        Layer::Lo => RID_LO,
    }
}

/// What viewers' sessions need to subscribe to a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    pub video: String,
    pub audio: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublishState {
    pub session: Option<String>,
    /// Streams that are published and flowing.
    pub streams: HashMap<StreamId, Publication>,
    pub connected: bool,
}

struct Track {
    video: Mid,
    audio: Mid,
    video_pt: Option<Pt>,
    audio_pt: Option<Pt>,
    /// Accepted by the SFU.
    published: bool,
}

enum Change {
    Add(Vec<StreamId>),
    Remove(Vec<StreamId>),
}

struct Pending {
    change: Change,
    offer: SdpPendingOffer,
    request: JoinHandle<anyhow::Result<String>>,
}

/// Runs until an error occurs or the caller drops the future.
pub async fn run(
    api: SfuApi,
    registry: Arc<Registry>,
    mut media: broadcast::Receiver<MediaPacket>,
    state: watch::Sender<PublishState>,
) -> anyhow::Result<()> {
    let session = api.new_session().await?;
    tracing::info!("Cloudflare relay: publishing session {session}");
    state.send_replace(PublishState {
        session: Some(session.clone()),
        ..Default::default()
    });

    let (in_tx, mut in_rx) = mpsc::channel(4096);
    let mut sockets = HashMap::new();
    let mut readers = Vec::new();
    let mut rtc = Rtc::builder()
        .clear_codecs()
        .enable_h264(true)
        .enable_opus(true, false)
        .build(Instant::now());
    for ip in local_ips()? {
        let Ok(socket) = UdpSocket::bind(SocketAddr::new(ip, 0)).await else {
            continue;
        };
        let local = socket.local_addr()?;
        let socket = Arc::new(socket);
        readers.push(AbortOnDrop(spawn_reader(
            socket.clone(),
            local,
            in_tx.clone(),
        )));
        if let Ok(candidate) = Candidate::host(local, "udp") {
            rtc.add_local_candidate(candidate);
            sockets.insert(local, socket);
        }
    }
    anyhow::ensure!(
        !sockets.is_empty(),
        "no network address to reach Cloudflare from"
    );

    let mut streams_rx = registry.subscribe();
    let mut publisher = Publisher {
        api,
        session,
        rtc,
        sockets,
        tracks: HashMap::new(),
        pending: None,
        connected: false,
        state,
        registry,
    };
    publisher.plan(&streams_rx.borrow_and_update().clone());

    loop {
        let deadline = publisher.drive()?;
        tokio::select! {
            Some(datagram) = in_rx.recv() => publisher.handle_datagram(datagram)?,
            packet = media.recv() => match packet {
                Ok(packet) => publisher.write(&packet),
                Err(broadcast::error::RecvError::Lagged(_)) => publisher.request_all_keyframes(),
                Err(broadcast::error::RecvError::Closed) => anyhow::bail!("media stopped"),
            },
            Ok(()) = streams_rx.changed() => {
                let streams = streams_rx.borrow_and_update().clone();
                publisher.plan(&streams);
            }
            result = async { (&mut publisher.pending.as_mut().unwrap().request).await }, if publisher.pending.is_some() => {
                let pending = publisher.pending.take().unwrap();
                let answer = result.context("negotiation task failed")??;
                publisher.finish(pending, &answer)?;
                publisher.plan(&streams_rx.borrow().clone());
            }
            () = tokio::time::sleep_until(deadline.into()) => {}
        }
        publisher.rtc.handle_input(Input::Timeout(Instant::now()))?;
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Publisher {
    api: SfuApi,
    session: String,
    rtc: Rtc,
    sockets: HashMap<SocketAddr, Arc<UdpSocket>>,
    tracks: HashMap<StreamId, Track>,
    pending: Option<Pending>,
    connected: bool,
    state: watch::Sender<PublishState>,
    registry: Arc<Registry>,
}

fn names(stream: StreamId) -> Publication {
    Publication {
        video: format!("s{stream}-video"),
        audio: format!("s{stream}-audio"),
    }
}

impl Publisher {
    fn drive(&mut self) -> anyhow::Result<Instant> {
        loop {
            anyhow::ensure!(self.rtc.is_alive(), "connection to Cloudflare closed");
            match self.rtc.poll_output()? {
                Output::Timeout(t) => return Ok(t.min(Instant::now() + Duration::from_millis(100))),
                Output::Transmit(t) => {
                    if let Some(socket) = self.sockets.get(&t.source) {
                        let _ = socket.try_send_to(&t.contents, t.destination);
                    }
                }
                Output::Event(event) => self.handle_event(event)?,
            }
        }
    }

    fn handle_event(&mut self, event: Event) -> anyhow::Result<()> {
        if let Event::IceConnectionStateChange(state) = &event {
            tracing::info!(?state, "Cloudflare relay: network check");
        }
        match event {
            Event::Connected => {
                tracing::info!("Cloudflare relay: publisher connected");
                self.connected = true;
                self.request_all_keyframes();
                self.publish_state();
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                anyhow::bail!("lost the connection to Cloudflare");
            }
            Event::KeyframeRequest(req) => {
                let layer = match req.rid.as_deref() {
                    Some(RID_LO) => Layer::Lo,
                    _ => Layer::Hi,
                };
                if let Some((&stream, _)) = self.tracks.iter().find(|(_, t)| t.video == req.mid) {
                    self.registry.request_keyframe(stream, layer);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_datagram(&mut self, datagram: Datagram) -> anyhow::Result<()> {
        let Ok(contents) = datagram.data.as_slice().try_into() else {
            return Ok(());
        };
        let input = Input::Receive(
            Instant::now(),
            Receive {
                proto: Protocol::Udp,
                source: datagram.source,
                destination: datagram.local,
                contents,
            },
        );
        if self.rtc.accepts(&input) {
            self.rtc.handle_input(input)?;
        }
        Ok(())
    }

    /// Cloudflare's addresses from its answer. str0m's SDP parser drops
    /// candidate lines it doesn't understand without a word, which leaves the
    /// connection nothing to check (the relay then fails with a DTLS
    /// timeout). So they are logged and read here as well; adding one str0m
    /// already knows is harmless.
    fn add_answer_candidates(&mut self, sdp: &str) {
        let summary: Vec<&str> = sdp
            .lines()
            .map(str::trim)
            .filter(|l| {
                l.starts_with("a=candidate:")
                    || l.starts_with("a=setup:")
                    || *l == "a=ice-lite"
                    || l.starts_with("c=")
            })
            .collect();
        tracing::info!("Cloudflare relay: answer {}", summary.join(" | "));
        let mut added = 0;
        for line in sdp.lines() {
            for addr in candidate_addrs(line) {
                match Candidate::host(addr, "udp") {
                    Ok(candidate) => {
                        self.rtc.add_remote_candidate(candidate);
                        added += 1;
                    }
                    Err(e) => tracing::debug!("Cloudflare relay: skipped candidate {addr}: {e}"),
                }
            }
        }
        if added == 0 {
            tracing::warn!("Cloudflare relay: the answer has no usable address");
        }
    }

    fn request_all_keyframes(&self) {
        for &stream in self.tracks.keys() {
            self.registry.request_keyframe(stream, Layer::Hi);
            self.registry.request_keyframe(stream, Layer::Lo);
        }
    }

    fn publish_state(&self) {
        let streams = self
            .tracks
            .iter()
            .filter(|(_, t)| t.published)
            .map(|(&s, _)| (s, names(s)))
            .collect();
        self.state.send_modify(|state| {
            state.streams = streams;
            state.connected = self.connected;
        });
    }

    /// Starts the next negotiation: removals first, then additions.
    fn plan(&mut self, streams: &[StreamInfo]) {
        if self.pending.is_some() {
            return;
        }
        let removed: Vec<StreamId> = self
            .tracks
            .keys()
            .copied()
            .filter(|id| !streams.iter().any(|s| s.id == *id))
            .collect();
        let added: Vec<StreamId> = streams
            .iter()
            .map(|s| s.id)
            .filter(|id| !self.tracks.contains_key(id))
            .collect();
        let mut sdp = self.rtc.sdp_api();
        let change = if !removed.is_empty() {
            for id in &removed {
                let track = &self.tracks[id];
                sdp.stop_media(track.video);
                sdp.stop_media(track.audio);
            }
            Change::Remove(removed)
        } else if !added.is_empty() {
            for &id in &added {
                let msid = format!("s{id}");
                let mut simulcast = Simulcast::new();
                simulcast.add_send_layer(SimulcastLayer::new(RID_HI));
                simulcast.add_send_layer(SimulcastLayer::new(RID_LO));
                let video = sdp.add_media(
                    MediaKind::Video,
                    Direction::SendOnly,
                    Some(msid.clone()),
                    Some(names(id).video),
                    Some(simulcast),
                );
                let audio = sdp.add_media(
                    MediaKind::Audio,
                    Direction::SendOnly,
                    Some(msid),
                    Some(names(id).audio),
                    None,
                );
                self.tracks.insert(
                    id,
                    Track {
                        video,
                        audio,
                        video_pt: None,
                        audio_pt: None,
                        published: false,
                    },
                );
            }
            Change::Add(added)
        } else {
            return;
        };
        let Some((offer, pending_offer)) = sdp.apply() else {
            return;
        };
        let offer = offer.to_sdp_string();
        let api = self.api.clone();
        let session = self.session.clone();
        let request = match &change {
            Change::Remove(ids) => {
                let mids: Vec<String> = ids
                    .iter()
                    .flat_map(|id| {
                        let t = &self.tracks[id];
                        [t.video.to_string(), t.audio.to_string()]
                    })
                    .collect();
                tokio::spawn(async move {
                    let response = api.tracks_close(&session, &mids, Some(offer)).await?;
                    response
                        .session_description
                        .map(|d| d.sdp)
                        .context("Cloudflare sent no answer when closing tracks")
                })
            }
            Change::Add(ids) => {
                let tracks = ids
                    .iter()
                    .flat_map(|id| {
                        let t = &self.tracks[id];
                        let n = names(*id);
                        [
                            TrackObject::local(t.video.to_string(), n.video),
                            TrackObject::local(t.audio.to_string(), n.audio),
                        ]
                    })
                    .collect();
                let request = TracksRequest {
                    session_description: Some(super::api::SessionDescription::offer(offer)),
                    tracks,
                };
                tokio::spawn(async move {
                    let response = api.tracks_new(&session, &request).await?;
                    if let Some(error) = response.tracks.iter().find_map(TrackObject::error) {
                        anyhow::bail!("Cloudflare refused a track: {error}");
                    }
                    response
                        .session_description
                        .map(|d| d.sdp)
                        .context("Cloudflare sent no answer when publishing")
                })
            }
        };
        self.pending = Some(Pending {
            change,
            offer: pending_offer,
            request,
        });
    }

    fn finish(&mut self, pending: Pending, answer: &str) -> anyhow::Result<()> {
        let sdp = answer;
        let answer = SdpAnswer::from_sdp_string(sdp).context("invalid SDP from Cloudflare")?;
        self.rtc
            .sdp_api()
            .accept_answer(pending.offer, answer)
            .context("Cloudflare's SDP answer was not accepted")?;
        self.add_answer_candidates(sdp);
        match pending.change {
            Change::Remove(ids) => {
                for id in ids {
                    self.tracks.remove(&id);
                }
            }
            Change::Add(ids) => {
                for id in ids {
                    let Some(track) = self.tracks.get(&id) else {
                        continue;
                    };
                    let (video, audio) = (track.video, track.audio);
                    let video_pt = pick_pt(&mut self.rtc, video, Codec::H264);
                    let audio_pt = pick_pt(&mut self.rtc, audio, Codec::Opus);
                    if let Some(track) = self.tracks.get_mut(&id) {
                        track.video_pt = video_pt;
                        track.audio_pt = audio_pt;
                        track.published = true;
                    }
                    self.registry.request_keyframe(id, Layer::Hi);
                    self.registry.request_keyframe(id, Layer::Lo);
                }
            }
        }
        self.publish_state();
        Ok(())
    }

    fn write(&mut self, packet: &MediaPacket) {
        if !self.connected {
            return;
        }
        let Some(track) = self.tracks.get(&packet.stream).filter(|t| t.published) else {
            return;
        };
        let (mid, pt, time, layer) = match packet.payload {
            Payload::Audio => (
                track.audio,
                track.audio_pt,
                MediaTime::new(packet.rtp_time, Frequency::FORTY_EIGHT_KHZ),
                None,
            ),
            Payload::Video { layer, .. } => (
                track.video,
                track.video_pt,
                MediaTime::new(packet.rtp_time, Frequency::NINETY_KHZ),
                Some(layer),
            ),
        };
        let (Some(pt), Some(mut writer)) = (pt, self.rtc.writer(mid)) else {
            return;
        };
        if let Some(layer) = layer {
            writer = writer.rid(Rid::from(rid(layer)));
        }
        if let Err(e) = writer.write(pt, Instant::now(), time, packet.data.clone()) {
            tracing::debug!("relay: failed to write media: {e}");
        }
    }
}

/// The UDP addresses of one SDP `a=candidate:` line, read leniently: any case,
/// extra fields, and a host name instead of an IP address (resolved here).
fn candidate_addrs(line: &str) -> Vec<SocketAddr> {
    use std::net::ToSocketAddrs as _;
    let Some(rest) = line.trim().strip_prefix("a=candidate:") else {
        return Vec::new();
    };
    // foundation component transport priority address port typ kind …
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let [_, component, transport, _, address, port, ..] = fields[..] else {
        return Vec::new();
    };
    let Ok(port) = port.parse::<u16>() else {
        return Vec::new();
    };
    if component != "1" || !transport.eq_ignore_ascii_case("udp") {
        return Vec::new();
    }
    if let Ok(ip) = address.parse::<std::net::IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    (address, port)
        .to_socket_addrs()
        .map(|addrs| addrs.collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_lines_are_read_leniently() {
        let v4 = "a=candidate:1 1 udp 2130706431 162.159.207.1 3478 typ host";
        assert_eq!(
            candidate_addrs(v4),
            vec!["162.159.207.1:3478".parse().unwrap()]
        );
        let v6 = "a=candidate:2 1 UDP 2130706431 2606:4700::1 3478 typ host generation 0 foo bar\r";
        assert_eq!(
            candidate_addrs(v6),
            vec!["[2606:4700::1]:3478".parse().unwrap()]
        );
        let named = "a=candidate:3 1 udp 1 localhost 3478 typ host";
        assert!(!candidate_addrs(named).is_empty());
        assert!(
            candidate_addrs("a=candidate:4 1 tcp 1 10.0.0.1 9 typ host tcptype passive").is_empty()
        );
        assert!(candidate_addrs("a=candidate:5 2 udp 1 10.0.0.1 9 typ host").is_empty());
        assert!(candidate_addrs("a=setup:passive").is_empty());
    }
}
