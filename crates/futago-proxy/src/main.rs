use std::{env, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use futago_proxy::{IdentityResolver, IdentitySigner, LaravelSession, ProxyConfig, ProxyService};
use tokio::{net::TcpListener, sync::watch, time};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config_path =
        env::var_os("FUTAGO_CONFIG").map_or_else(|| PathBuf::from("futago.toml"), PathBuf::from);
    let config = ProxyConfig::from_path(&config_path)
        .with_context(|| format!("loading {}", config_path.display()))?;
    let identity = match &config.identity {
        Some(identity) => {
            let secret = env::var("FUTAGO_IDENTITY_SECRET")
                .context("[identity] needs FUTAGO_IDENTITY_SECRET")?;
            let session = LaravelSession::from_config(identity)?;
            info!(sessions = %identity.session_dir.display(), "signed identity enabled");
            Some(IdentityResolver::new(session, IdentitySigner::new(secret)?))
        }
        None => None,
    };
    let (config_sender, config_receiver) = watch::channel(Arc::new(config));
    let reload_path = config_path.clone();
    tokio::spawn(async move {
        let mut interval = time::interval(Duration::from_millis(500));
        loop {
            interval.tick().await;
            match ProxyConfig::from_path(&reload_path) {
                Ok(config) => {
                    config_sender.send_replace(Arc::new(config));
                }
                Err(error) => {
                    warn!(%error, "configuration reload failed; keeping previous configuration")
                }
            }
        }
    });

    let bind_address: SocketAddr = env::var("FUTAGO_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8081".to_owned())
        .parse()
        .context("FUTAGO_BIND must be a socket address")?;
    std::fs::create_dir_all(".futago").context("creating .futago data directory")?;
    let proxy = ProxyService::with_identity(
        config_receiver,
        "sqlite://.futago/comparisons.sqlite",
        identity,
    )
    .await?;
    let listener = TcpListener::bind(bind_address)
        .await
        .with_context(|| format!("binding proxy to {bind_address}"))?;
    info!(%bind_address, config = %config_path.display(), "Futago proxy listening");
    axum::serve(listener, proxy.router())
        .await
        .context("Futago proxy server failed")?;
    Ok(())
}
