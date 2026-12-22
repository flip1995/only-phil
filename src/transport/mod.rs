//! Getting media to viewers: directly from the PC, or relayed through the
//! Cloudflare Realtime SFU. Both use the same signaling protocol.

pub mod cloudflare;
pub mod direct;

use serde::{Deserialize, Serialize};

use crate::media::{Layer, StreamId, StreamInfo};

pub use direct::DirectTransport;

/// Messages from the server to a viewer's browser (over the WebSocket).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// Sent every few seconds so the WebSocket never looks idle: Cloudflare
    /// closes WebSockets without traffic after 100 s, which made viewers
    /// rebuild their whole media connection every ~2 minutes.
    Keepalive,
    /// The live streams. Sent on connect and whenever the list changes.
    Streams { streams: Vec<StreamInfo> },
    /// Which media path this viewer uses. The browser (re)creates its
    /// RTCPeerConnection with these ICE servers. Sent before the first offer.
    Transport {
        kind: TransportKind,
        ice_servers: Vec<cloudflare::api::IceServer>,
    },
    /// A new SDP offer; the browser answers with [`ClientMsg::Answer`].
    Offer {
        sdp: String,
        /// Relay only: which stream each m-line belongs to (the SFU chooses
        /// its own stream ids).
        #[serde(skip_serializing_if = "Option::is_none")]
        tracks: Option<Vec<TrackMapping>>,
    },
    /// The media connection ended; the browser should reconnect.
    Closed { reason: String },
    /// A stream shows no new pictures for `paused` (e.g. `minimized`), or runs
    /// normally again (`null`). Sent on connect for paused streams and on change.
    StreamState {
        stream: StreamId,
        paused: Option<String>,
    },
    /// Media can't be delivered; `message` is shown to the viewer.
    Error { code: String, message: String },
    /// The friend's account (`null`: not logged in to one). Sent on connect
    /// and whenever it changes (points, settings, log in/out).
    Account {
        account: Option<crate::game::AccountView>,
    },
    /// The running predictions (empty for guests and friends who opted out).
    Predictions {
        predictions: Vec<crate::game::PredictionView>,
    },
    /// A short message for the friend, e.g. a prediction's result.
    Notice { text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportKind {
    Direct,
    Relay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackMapping {
    pub mid: String,
    pub stream: StreamId,
    /// `audio` or `video`.
    pub kind: &'static str,
}

/// Messages from a viewer's browser to the server.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// The SDP answer to the last offer.
    Answer { sdp: String },
    /// The streams this viewer wants media for. Others get none, which saves upload.
    Subscribe { streams: Vec<StreamId> },
    /// Which quality layer the viewer wants for a stream.
    Quality { stream: StreamId, layer: Layer },
    /// The direct connection didn't come up (e.g. the viewer has IPv4 only).
    DirectFailed,
    /// Whether the page is visible (sent on connect and on change; only
    /// visible pages earn points). Handled by the viewer server.
    Visibility { visible: bool },
}
