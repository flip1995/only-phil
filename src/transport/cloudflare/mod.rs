//! Relaying through Cloudflare Realtime: the PC publishes each stream once to
//! the SFU, and every relayed viewer gets its own SFU session.
//!
//! Used for all viewers in Cloudflare mode, and in Direct mode for viewers
//! whose direct connection fails (IPv4-only) when the IPv4 relay is on. The
//! publisher only runs while at least one relayed viewer exists, and nothing
//! is relayed while the usage limit isn't confirmed to have room.

pub mod api;
pub mod publisher;
pub mod usage;
pub mod viewer;

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{broadcast, mpsc, watch};

use self::api::SfuApi;
use self::publisher::PublishState;
use self::usage::Usage;
use self::viewer::{RelayViewer, ViewerEvent};
use crate::config::SettingsStore;
use crate::media::{MediaPacket, Registry};
use crate::transport::{ClientMsg, ServerMsg, TransportKind};

/// How long the publisher keeps running after the last relayed viewer left.
const IDLE_GRACE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize)]
pub struct RelayStatus {
    /// `idle`, `starting`, `publishing` or `error`.
    pub state: &'static str,
    pub message: String,
    pub viewers: usize,
}

#[derive(Clone)]
pub struct Relay {
    settings: Arc<SettingsStore>,
    registry: Arc<Registry>,
    http: reqwest::Client,
    pub usage: Arc<Usage>,
    media: broadcast::Sender<MediaPacket>,
    publish: watch::Sender<PublishState>,
    viewers: watch::Sender<usize>,
    stop: broadcast::Sender<String>,
    status: watch::Sender<RelayStatus>,
}

/// A relayed viewer; dropping it ends the viewer's SFU session.
pub struct RelayHandle {
    events: mpsc::UnboundedSender<ViewerEvent>,
}

impl RelayHandle {
    pub fn client_msg(&self, msg: ClientMsg) {
        let _ = self.events.send(ViewerEvent::Client(msg));
    }
}

impl Relay {
    pub fn start(
        settings: Arc<SettingsStore>,
        registry: Arc<Registry>,
        http: reqwest::Client,
        media: broadcast::Sender<MediaPacket>,
    ) -> Self {
        let usage = Usage::new(settings.clone(), http.clone());
        let relay = Self {
            settings,
            registry,
            http,
            usage,
            media,
            publish: watch::Sender::new(PublishState::default()),
            viewers: watch::Sender::new(0),
            stop: broadcast::Sender::new(16),
            status: watch::Sender::new(RelayStatus {
                state: "idle",
                message: "No friend is watching through Cloudflare.".into(),
                viewers: 0,
            }),
        };
        tokio::spawn(relay.clone().manage());
        if relay.settings.get().cloudflare.usage_configured() {
            let usage = relay.usage.clone();
            tokio::spawn(async move {
                usage.check().await;
            });
        }
        relay
    }

    pub fn status(&self) -> RelayStatus {
        let mut status = self.status.borrow().clone();
        status.viewers = *self.viewers.borrow();
        status
    }

    /// Starts relaying to a viewer. The error is shown to the viewer.
    pub async fn connect(
        &self,
        out: mpsc::UnboundedSender<ServerMsg>,
    ) -> Result<RelayHandle, String> {
        let cf = self.settings.get().cloudflare;
        if !cf.sfu_configured() {
            return Err(
                "Phil hasn't set up the Cloudflare relay yet (SFU app ID and secret).".into(),
            );
        }
        self.usage.ensure_allowed().await?;
        let ice_servers = match (cf.turn_configured(), &cf.turn_api_token) {
            (true, Some(token)) => api::turn_ice_servers(&self.http, &cf.turn_key_id, token)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!("TURN credentials failed, using STUN only: {e:#}");
                    api::default_ice_servers()
                }),
            _ => api::default_ice_servers(),
        };
        let _ = out.send(ServerMsg::Transport {
            kind: TransportKind::Relay,
            ice_servers: ice_servers.clone(),
        });
        let sfu = SfuApi::new(
            self.http.clone(),
            &cf.sfu_app_id,
            cf.sfu_app_secret.as_deref().unwrap_or_default(),
        );
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let viewer = RelayViewer::new(
            sfu,
            self.registry.clone(),
            self.publish.subscribe(),
            out,
            ice_servers,
        );
        let stop = self.stop.subscribe();
        let viewers = self.viewers.clone();
        viewers.send_modify(|n| *n += 1);
        tokio::spawn(async move {
            viewer.run(events_rx, stop).await;
            viewers.send_modify(|n| *n = n.saturating_sub(1));
        });
        Ok(RelayHandle { events: events_tx })
    }

    fn set_status(&self, state: &'static str, message: impl Into<String>) {
        let message = message.into();
        self.status.send_modify(|s| {
            s.state = state;
            s.message = message;
        });
    }

    /// Runs the publisher while relayed viewers exist and the limit allows it.
    async fn manage(self) {
        let mut viewers = self.viewers.subscribe();
        let mut changes = self.settings.subscribe();
        loop {
            if *viewers.borrow_and_update() == 0 {
                self.set_status("idle", "No friend is watching through Cloudflare.");
                let _ = viewers.changed().await;
                continue;
            }
            if let Err(message) = self.usage.ensure_allowed().await {
                self.set_status("error", message.clone());
                let _ = self.stop.send(message);
                let _ = viewers.changed().await;
                continue;
            }
            let cf = self.settings.get().cloudflare;
            let sfu = SfuApi::new(
                self.http.clone(),
                &cf.sfu_app_id,
                cf.sfu_app_secret.as_deref().unwrap_or_default(),
            );
            self.set_status("starting", "Connecting to Cloudflare…");
            let mut publish_state = self.publish.subscribe();
            let mut usage_status = self.usage.subscribe();
            usage_status.mark_unchanged();
            let run = publisher::run(
                sfu,
                self.registry.clone(),
                self.media.subscribe(),
                self.publish.clone(),
            );
            tokio::pin!(run);
            let credentials = (cf.sfu_app_id.clone(), cf.sfu_app_secret.clone());
            let mut poll = tokio::time::interval(usage::POLL_INTERVAL);
            poll.tick().await;
            let reason: Option<String> = loop {
                tokio::select! {
                    result = &mut run => {
                        let message = match result {
                            Ok(()) => "The Cloudflare relay stopped.".to_owned(),
                            Err(e) => format!("The Cloudflare relay failed: {e:#}"),
                        };
                        break Some(message);
                    }
                    Ok(()) = publish_state.changed() => {
                        if publish_state.borrow_and_update().connected {
                            self.set_status("publishing", "Streams are being sent to Cloudflare.");
                        }
                    }
                    _ = poll.tick() => {
                        self.usage.check().await;
                        if let Err(message) = self.usage.ensure_allowed().await {
                            break Some(message);
                        }
                    }
                    // A manual "Check now" can also find the limit reached.
                    Ok(()) = usage_status.changed() => {
                        usage_status.mark_unchanged();
                        if let Err(message) = self.usage.ensure_allowed().await {
                            break Some(message);
                        }
                    }
                    Ok(()) = viewers.changed() => {
                        if *viewers.borrow_and_update() == 0 {
                            // Keep publishing a little while for quick reconnects.
                            let came_back = tokio::time::timeout(IDLE_GRACE, async {
                                while viewers.changed().await.is_ok() {
                                    if *viewers.borrow_and_update() > 0 {
                                        return;
                                    }
                                }
                            });
                            if came_back.await.is_err() {
                                break None;
                            }
                        }
                    }
                    Ok(()) = changes.changed() => {
                        let cf = self.settings.get().cloudflare;
                        if (cf.sfu_app_id, cf.sfu_app_secret) != credentials {
                            break Some("Phil changed the Cloudflare settings. Reload the page.".into());
                        }
                        // A lowered limit applies right away.
                        if let Err(message) = self.usage.ensure_allowed().await {
                            break Some(message);
                        }
                    }
                }
            };
            self.publish.send_replace(PublishState::default());
            match reason {
                None => self.set_status("idle", "No friend is watching through Cloudflare."),
                Some(message) => {
                    tracing::warn!("{message}");
                    self.set_status("error", message.clone());
                    let _ = self.stop.send(message);
                    // Don't hammer Cloudflare if something is broken.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }
}
