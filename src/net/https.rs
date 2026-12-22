//! HTTPS for the viewer page in DynDNS mode, with a Let's Encrypt certificate
//! obtained via TLS-ALPN-01 on the same port (no port 80 needed).

use std::net::{Ipv6Addr, SocketAddr};
use std::path::PathBuf;

use anyhow::Context as _;
use axum::Router;
use futures_util::StreamExt as _;
use rustls_acme::AcmeConfig;
use rustls_acme::caches::DirCache;

/// Serves `router` over HTTPS on all addresses (IPv6 and IPv4) at `port`.
pub async fn serve(
    router: Router,
    port: u16,
    hostname: String,
    cache_dir: PathBuf,
) -> anyhow::Result<()> {
    // rustls needs a process-wide crypto provider; ignore "already installed".
    // ring is the provider rustls-acme is built with here.
    #[allow(deprecated)]
    let _ = rustls_acme::futures_rustls::rustls::crypto::ring::default_provider().install_default();

    // Let's Encrypt staging for development: avoids the production rate limits.
    let production = std::env::var_os("ONLY_PHIL_ACME_STAGING").is_none();
    let mut state = AcmeConfig::new([hostname.clone()])
        .cache(DirCache::new(cache_dir))
        .directory_lets_encrypt(production)
        .state();
    let acceptor = state.axum_acceptor(state.default_rustls_config());
    tokio::spawn(async move {
        while let Some(event) = state.next().await {
            match event {
                Ok(ok) => tracing::info!("HTTPS certificate: {ok:?}"),
                Err(err) => tracing::warn!("HTTPS certificate problem: {err:?}"),
            }
        }
    });

    let listener = dual_stack_listener(port)?;
    tracing::info!("viewer page:   https://{hostname} (port {port})");
    axum_server::from_tcp(listener)
        .context("cannot use the HTTPS port")?
        .acceptor(acceptor)
        .serve(router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .context("HTTPS server failed")
}

/// One listener for IPv6 and IPv4 (`[::]` with IPV6_V6ONLY off), falling back
/// to IPv4 only on systems without IPv6.
fn dual_stack_listener(port: u16) -> anyhow::Result<std::net::TcpListener> {
    use socket2::{Domain, Socket, Type};
    let bind = |domain: Domain, addr: SocketAddr| -> std::io::Result<Socket> {
        let socket = Socket::new(domain, Type::STREAM, None)?;
        if domain == Domain::IPV6 {
            socket.set_only_v6(false)?;
        }
        #[cfg(not(windows))]
        socket.set_reuse_address(true)?;
        socket.bind(&addr.into())?;
        socket.listen(1024)?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    };
    let socket = bind(
        Domain::IPV6,
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
    )
    .or_else(|_| bind(Domain::IPV4, SocketAddr::from(([0, 0, 0, 0], port))))
    .with_context(|| format!("cannot listen on TCP port {port}"))?;
    Ok(socket.into())
}
