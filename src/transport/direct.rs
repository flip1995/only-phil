//! Direct transport: the PC sends every stream to every viewer over WebRTC.
//!
//! One str0m `Rtc` per viewer, all sharing one UDP port. The server acts as
//! an ICE-lite peer and is always the SDP offerer: whenever the set of live
//! streams changes, each viewer gets a new offer.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};

use super::{ClientMsg, ServerMsg};
use crate::media::{Layer, MediaPacket, Payload, Registry, StreamId, StreamInfo};

pub type ViewerId = u64;

enum Command {
    Connect {
        viewer: ViewerId,
        out: mpsc::UnboundedSender<ServerMsg>,
    },
    Client {
        viewer: ViewerId,
        msg: ClientMsg,
    },
    Disconnect {
        viewer: ViewerId,
    },
}

/// Handle to the transport's event loop.
#[derive(Clone)]
pub struct DirectTransport {
    cmd_tx: mpsc::UnboundedSender<Command>,
    next_viewer: Arc<AtomicU64>,
    local_addrs: Arc<Vec<SocketAddr>>,
}

impl DirectTransport {
    /// Binds the UDP port on every usable local address and starts the loop.
    pub async fn start(
        registry: Arc<Registry>,
        media_rx: mpsc::Receiver<MediaPacket>,
        udp_port: u16,
    ) -> anyhow::Result<Self> {
        static CRYPTO: Once = Once::new();
        CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());

        let (in_tx, in_rx) = mpsc::channel(4096);
        let mut sockets = HashMap::new();
        for ip in local_ips()? {
            let addr = SocketAddr::new(ip, udp_port);
            match UdpSocket::bind(addr).await {
                Ok(socket) => {
                    let socket = Arc::new(socket);
                    // The reader runs as long as the process does.
                    drop(spawn_reader(socket.clone(), addr, in_tx.clone()));
                    sockets.insert(addr, socket);
                }
                Err(e) => tracing::warn!("cannot use UDP {addr}: {e}"),
            }
        }
        anyhow::ensure!(
            !sockets.is_empty(),
            "could not open UDP port {udp_port} on any network address"
        );
        let mut local_addrs: Vec<_> = sockets.keys().copied().collect();
        local_addrs.sort();
        tracing::info!("media (WebRTC) on UDP {local_addrs:?}");

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let streams_rx = registry.subscribe();
        let event_loop = Loop {
            sockets,
            local_addrs: local_addrs.clone(),
            viewers: HashMap::new(),
            streams: registry.streams(),
            registry,
        };
        tokio::spawn(event_loop.run(cmd_rx, in_rx, media_rx, streams_rx));

        Ok(Self {
            cmd_tx,
            next_viewer: Arc::new(AtomicU64::new(1)),
            local_addrs: Arc::new(local_addrs),
        })
    }

    /// The UDP addresses media is sent from.
    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.local_addrs
    }

    /// Registers a viewer; `out` receives the messages for its browser.
    pub fn connect(&self, out: mpsc::UnboundedSender<ServerMsg>) -> ViewerId {
        let viewer = self.next_viewer.fetch_add(1, Ordering::Relaxed);
        let _ = self.cmd_tx.send(Command::Connect { viewer, out });
        viewer
    }

    pub fn client_msg(&self, viewer: ViewerId, msg: ClientMsg) {
        let _ = self.cmd_tx.send(Command::Client { viewer, msg });
    }

    pub fn disconnect(&self, viewer: ViewerId) {
        let _ = self.cmd_tx.send(Command::Disconnect { viewer });
    }
}

/// Addresses to offer as ICE host candidates: every non-loopback interface
/// address except IPv6 link-local ones (they need a scope id). Loopback is
/// only used if nothing else exists or `ONLY_PHIL_LOOPBACK=1` is set.
pub(crate) fn local_ips() -> anyhow::Result<Vec<IpAddr>> {
    let interfaces = if_addrs::get_if_addrs().context("failed to list network interfaces")?;
    let usable = |ip: &IpAddr| match ip {
        IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_unspecified(),
        IpAddr::V6(v6) => !v6.is_unicast_link_local() && !v6.is_unspecified(),
    };
    let mut ips: Vec<IpAddr> = interfaces
        .iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(usable)
        .collect();
    let want_loopback = std::env::var("ONLY_PHIL_LOOPBACK").is_ok_and(|v| v == "1");
    if ips.is_empty() || want_loopback {
        ips.push(IpAddr::from([127, 0, 0, 1]));
    }
    ips.sort();
    ips.dedup();
    Ok(ips)
}

pub(crate) struct Datagram {
    pub local: SocketAddr,
    pub source: SocketAddr,
    pub data: Vec<u8>,
}

pub(crate) fn spawn_reader(
    socket: Arc<UdpSocket>,
    local: SocketAddr,
    tx: mpsc::Sender<Datagram>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        loop {
            match socket.recv_from(&mut buf).await {
                Ok((n, source)) => {
                    let datagram = Datagram {
                        local,
                        source,
                        data: buf[..n].to_vec(),
                    };
                    if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send(datagram) {
                        return;
                    }
                }
                // Windows reports ICMP "port unreachable" from earlier sends as
                // an error on the next receive; it's harmless.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                Err(e) => {
                    tracing::warn!("UDP receive on {local} failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    })
}

struct Loop {
    sockets: HashMap<SocketAddr, Arc<UdpSocket>>,
    local_addrs: Vec<SocketAddr>,
    viewers: HashMap<ViewerId, Viewer>,
    streams: Vec<StreamInfo>,
    registry: Arc<Registry>,
}

impl Loop {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::UnboundedReceiver<Command>,
        mut in_rx: mpsc::Receiver<Datagram>,
        mut media_rx: mpsc::Receiver<MediaPacket>,
        mut streams_rx: watch::Receiver<Vec<StreamInfo>>,
    ) {
        loop {
            let deadline = self.drive();
            tokio::select! {
                Some(datagram) = in_rx.recv() => self.handle_datagram(datagram),
                Some(cmd) = cmd_rx.recv() => self.handle_command(cmd),
                Some(packet) = media_rx.recv() => self.handle_media(&packet),
                Ok(()) = streams_rx.changed() => {
                    let streams = streams_rx.borrow_and_update().clone();
                    self.update_streams(streams);
                }
                () = tokio::time::sleep_until(deadline.into()) => {}
            }
            let now = Instant::now();
            for viewer in self.viewers.values_mut() {
                viewer.handle_input(Input::Timeout(now));
            }
        }
    }

    /// Sends everything the viewers want to send, drops dead viewers, and
    /// returns when the loop must wake up next.
    fn drive(&mut self) -> Instant {
        let mut deadline = Instant::now() + Duration::from_millis(100);
        for viewer in self.viewers.values_mut() {
            deadline = deadline.min(viewer.poll(&self.sockets, &self.registry));
        }
        self.viewers.retain(|id, viewer| {
            let alive = viewer.rtc.is_alive();
            if !alive {
                tracing::info!(viewer = id, "media connection closed");
                let _ = viewer.out.send(ServerMsg::Closed {
                    reason: "media connection lost".into(),
                });
            }
            alive
        });
        deadline
    }

    fn handle_datagram(&mut self, datagram: Datagram) {
        let Ok(contents) = datagram.data.as_slice().try_into() else {
            return;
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
        if let Some(viewer) = self.viewers.values_mut().find(|v| v.rtc.accepts(&input)) {
            viewer.handle_input(input);
        }
    }

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::Connect { viewer, out } => {
                let mut v = Viewer::new(viewer, out, &self.local_addrs);
                let _ = v.out.send(ServerMsg::Streams {
                    streams: self.streams.clone(),
                });
                v.negotiate(&self.streams);
                self.viewers.insert(viewer, v);
                tracing::info!(viewer, "viewer connected");
            }
            Command::Client { viewer, msg } => {
                if let Some(v) = self.viewers.get_mut(&viewer) {
                    v.handle_client_msg(msg, &self.streams, &self.registry);
                }
            }
            Command::Disconnect { viewer } => {
                if self.viewers.remove(&viewer).is_some() {
                    tracing::info!(viewer, "viewer left");
                }
            }
        }
    }

    fn handle_media(&mut self, packet: &MediaPacket) {
        for viewer in self.viewers.values_mut() {
            viewer.write(packet);
        }
    }

    fn update_streams(&mut self, streams: Vec<StreamInfo>) {
        self.streams = streams;
        for viewer in self.viewers.values_mut() {
            let _ = viewer.out.send(ServerMsg::Streams {
                streams: self.streams.clone(),
            });
            viewer.negotiate(&self.streams);
        }
    }
}

/// The m-lines carrying one stream to one viewer.
struct Track {
    stream: StreamId,
    video: Mid,
    audio: Mid,
    /// Part of an accepted offer: media may be written.
    active: bool,
    /// Offered for removal; dropped once the answer arrives.
    stopping: bool,
    video_pt: Option<Pt>,
    audio_pt: Option<Pt>,
}

struct Viewer {
    id: ViewerId,
    rtc: Rtc,
    out: mpsc::UnboundedSender<ServerMsg>,
    tracks: Vec<Track>,
    pending: Option<SdpPendingOffer>,
    /// The stream set changed while an offer was pending.
    renegotiate: bool,
    has_channel: bool,
    connected: bool,
    /// `None` until the browser says what it wants: then everything.
    subscribed: Option<HashSet<StreamId>>,
    layers: HashMap<StreamId, Layer>,
    /// Streams whose video waits for a keyframe (after start or a layer switch).
    awaiting_keyframe: HashSet<StreamId>,
}

impl Viewer {
    fn new(
        id: ViewerId,
        out: mpsc::UnboundedSender<ServerMsg>,
        local_addrs: &[SocketAddr],
    ) -> Self {
        let mut rtc = Rtc::builder()
            .set_ice_lite(true)
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .build(Instant::now());
        for addr in local_addrs {
            match Candidate::host(*addr, "udp") {
                Ok(candidate) => {
                    rtc.add_local_candidate(candidate);
                }
                Err(e) => tracing::debug!("skipping candidate {addr}: {e}"),
            }
        }
        Self {
            id,
            rtc,
            out,
            tracks: Vec::new(),
            pending: None,
            renegotiate: false,
            has_channel: false,
            connected: false,
            subscribed: None,
            layers: HashMap::new(),
            awaiting_keyframe: HashSet::new(),
        }
    }

    fn handle_input(&mut self, input: Input) {
        if !self.rtc.is_alive() {
            return;
        }
        if let Err(e) = self.rtc.handle_input(input) {
            tracing::warn!(viewer = self.id, "WebRTC error: {e}");
            self.rtc.disconnect();
        }
    }

    /// Polls str0m until it wants to wait; returns when to wake up.
    fn poll(
        &mut self,
        sockets: &HashMap<SocketAddr, Arc<UdpSocket>>,
        registry: &Registry,
    ) -> Instant {
        loop {
            if !self.rtc.is_alive() {
                return Instant::now();
            }
            let output = match self.rtc.poll_output() {
                Ok(output) => output,
                Err(e) => {
                    tracing::warn!(viewer = self.id, "WebRTC error: {e}");
                    self.rtc.disconnect();
                    return Instant::now();
                }
            };
            match output {
                Output::Timeout(t) => return t,
                Output::Transmit(t) => {
                    if let Some(socket) = sockets.get(&t.source) {
                        // UDP send buffers are rarely full; if they are, the
                        // packet is lost like any other UDP packet.
                        if let Ok(n) = socket.try_send_to(&t.contents, t.destination) {
                            crate::wrapped::DIRECT_BYTES
                                .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                Output::Event(event) => self.handle_event(event, registry),
            }
        }
    }

    fn handle_event(&mut self, event: Event, registry: &Registry) {
        match event {
            Event::Connected => {
                tracing::info!(viewer = self.id, "media connected");
                self.connected = true;
                let streams: Vec<_> = self
                    .tracks
                    .iter()
                    .filter(|t| t.active)
                    .map(|t| t.stream)
                    .collect();
                for stream in streams {
                    self.restart_video(stream, registry);
                }
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.rtc.disconnect();
            }
            Event::KeyframeRequest(req) => {
                if let Some(track) = self.tracks.iter().find(|t| t.video == req.mid) {
                    registry.request_keyframe(track.stream, self.layer(track.stream));
                }
            }
            _ => {}
        }
    }

    fn layer(&self, stream: StreamId) -> Layer {
        self.layers.get(&stream).copied().unwrap_or(Layer::Hi)
    }

    fn is_subscribed(&self, stream: StreamId) -> bool {
        self.subscribed.as_ref().is_none_or(|s| s.contains(&stream))
    }

    /// Holds back a stream's video until the next keyframe of the viewer's
    /// layer, and asks the encoder for one.
    fn restart_video(&mut self, stream: StreamId, registry: &Registry) {
        self.awaiting_keyframe.insert(stream);
        registry.request_keyframe(stream, self.layer(stream));
    }

    /// Offers m-lines for new streams and removes those of ended streams.
    fn negotiate(&mut self, streams: &[StreamInfo]) {
        if self.pending.is_some() {
            self.renegotiate = true;
            return;
        }
        let mut api = self.rtc.sdp_api();
        for s in streams {
            if self.tracks.iter().any(|t| t.stream == s.id && !t.stopping) {
                continue;
            }
            let msid = format!("s{}", s.id);
            let video = api.add_media(
                MediaKind::Video,
                Direction::SendOnly,
                Some(msid.clone()),
                Some(format!("{msid}-video")),
                None,
            );
            let audio = api.add_media(
                MediaKind::Audio,
                Direction::SendOnly,
                Some(msid.clone()),
                Some(format!("{msid}-audio")),
                None,
            );
            self.tracks.push(Track {
                stream: s.id,
                video,
                audio,
                active: false,
                stopping: false,
                video_pt: None,
                audio_pt: None,
            });
        }
        for track in &mut self.tracks {
            if !track.stopping && !streams.iter().any(|s| s.id == track.stream) {
                api.stop_media(track.video);
                api.stop_media(track.audio);
                track.stopping = true;
                track.active = false;
            }
        }
        if !self.has_channel {
            // A data channel keeps the connection up even without streams.
            api.add_channel("only-phil".into());
            self.has_channel = true;
        }
        if !api.has_changes() {
            return;
        }
        let Some((offer, pending)) = api.apply() else {
            return;
        };
        self.pending = Some(pending);
        let _ = self.out.send(ServerMsg::Offer {
            sdp: offer.to_sdp_string(),
            tracks: None,
        });
    }

    fn handle_client_msg(&mut self, msg: ClientMsg, streams: &[StreamInfo], registry: &Registry) {
        match msg {
            ClientMsg::Answer { sdp } => self.handle_answer(&sdp, streams, registry),
            ClientMsg::Subscribe { streams: wanted } => {
                let wanted: HashSet<_> = wanted.into_iter().collect();
                let newly: Vec<_> = wanted
                    .iter()
                    .copied()
                    .filter(|s| !self.is_subscribed(*s) || self.subscribed.is_none())
                    .collect();
                self.subscribed = Some(wanted);
                for stream in newly {
                    self.restart_video(stream, registry);
                }
            }
            ClientMsg::Quality { stream, layer } => {
                if self.layer(stream) != layer {
                    self.layers.insert(stream, layer);
                    self.restart_video(stream, registry);
                }
            }
            // Handled by the signaling layer (switch to the relay).
            ClientMsg::DirectFailed | ClientMsg::Visibility { .. } => {}
        }
    }

    fn handle_answer(&mut self, sdp: &str, streams: &[StreamInfo], registry: &Registry) {
        let Some(pending) = self.pending.take() else {
            tracing::debug!(viewer = self.id, "unexpected answer");
            return;
        };
        let answer = match SdpAnswer::from_sdp_string(sdp) {
            Ok(answer) => answer,
            Err(e) => {
                tracing::warn!(viewer = self.id, "invalid SDP answer: {e}");
                self.rtc.disconnect();
                return;
            }
        };
        if let Err(e) = self.rtc.sdp_api().accept_answer(pending, answer) {
            tracing::warn!(viewer = self.id, "SDP answer rejected: {e}");
            self.rtc.disconnect();
            return;
        }
        self.tracks.retain(|t| !t.stopping);
        let mut started = Vec::new();
        for track in &mut self.tracks {
            if !track.active {
                track.active = true;
                track.video_pt = pick_pt(&mut self.rtc, track.video, Codec::H264);
                track.audio_pt = pick_pt(&mut self.rtc, track.audio, Codec::Opus);
                started.push(track.stream);
            }
        }
        if self.connected {
            for stream in started {
                self.restart_video(stream, registry);
            }
        }
        if std::mem::take(&mut self.renegotiate) {
            self.negotiate(streams);
        }
    }

    fn write(&mut self, packet: &MediaPacket) {
        if !self.connected || !self.is_subscribed(packet.stream) {
            return;
        }
        let Some(track) = self
            .tracks
            .iter()
            .find(|t| t.stream == packet.stream && t.active)
        else {
            return;
        };
        let (mid, pt, time) = match packet.payload {
            Payload::Audio => (
                track.audio,
                track.audio_pt,
                MediaTime::new(packet.rtp_time, Frequency::FORTY_EIGHT_KHZ),
            ),
            Payload::Video { layer, keyframe } => {
                if layer != self.layer(packet.stream) {
                    return;
                }
                if self.awaiting_keyframe.contains(&packet.stream) {
                    if !keyframe {
                        return;
                    }
                    self.awaiting_keyframe.remove(&packet.stream);
                }
                (
                    track.video,
                    track.video_pt,
                    MediaTime::new(packet.rtp_time, Frequency::NINETY_KHZ),
                )
            }
        };
        let Some(pt) = pt else {
            return;
        };
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        if let Err(e) = writer.write(pt, Instant::now(), time, packet.data.clone()) {
            tracing::debug!(viewer = self.id, "failed to write media: {e}");
        }
    }
}

/// Chooses the payload type for our encoders' output among what was
/// negotiated. For H.264 we produce constrained baseline with packetization
/// mode 1.
pub(crate) fn pick_pt(rtc: &mut Rtc, mid: Mid, codec: Codec) -> Option<Pt> {
    let writer = rtc.writer(mid)?;
    let candidates: Vec<_> = writer
        .payload_params()
        .filter(|p| p.spec().codec == codec)
        .collect();
    if codec != Codec::H264 {
        return candidates.first().map(|p| p.pt());
    }
    let mode1: Vec<_> = candidates
        .into_iter()
        .filter(|p| p.spec().format.packetization_mode == Some(1))
        .collect();
    let constrained_baseline = |p: &&&str0m::format::PayloadParams| {
        p.spec()
            .format
            .profile_level_id
            .is_some_and(|id| id >> 8 == 0x42e0)
    };
    mode1
        .iter()
        .find(constrained_baseline)
        .or(mode1.first())
        .map(|p| p.pt())
}
