use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use serenity::prelude::*;
use tokio::sync::watch;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use noevidence_discord::config::Config;
use noevidence_discord::handler::BotHandler;
use noevidence_discord::keep_alive::run_keep_alive;
use noevidence_discord::rules::RuleSet;

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = Arc::new(Config::from_env()?);
    let rules = Arc::new(RuleSet::load_from_path(&config.rules_path)?);

    info!(
        path = %config.rules_path.display(),
        categories = rules.category_count(),
        patterns = rules.pattern_count(),
        prefix = %config.prefix,
        "Loaded detection rules"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let keep_alive_task = config.keep_alive_port.map(|port| {
        tokio::spawn(async move {
            if let Err(err) = run_keep_alive(port, shutdown_rx).await {
                error!(error = %err, "Keep-alive server exited with error");
            }
        })
    });

    let intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::DIRECT_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT;

    let shard_manager_slot = Arc::new(OnceLock::new());
    let handler = BotHandler::new(config.clone(), rules, shard_manager_slot.clone());

    let mut client = Client::builder(&config.token, intents)
        .event_handler(handler)
        .await
        .context("Failed to create Discord client")?;

    let shard_manager = client.shard_manager.clone();
    let _ = shard_manager_slot.set(shard_manager.clone());

    let signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        info!("Shutdown signal received; stopping bot gracefully");
        let _ = shutdown_tx.send(true);
        shard_manager.shutdown_all().await;
    });

    let start_result = client.start().await.context("Discord client error");

    signal_task.abort();
    if let Some(handle) = keep_alive_task {
        let _ = handle.await;
    }

    start_result
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
