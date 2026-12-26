use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use serenity::async_trait;
use serenity::builder::{CreateAttachment, CreateMessage};
use serenity::gateway::ShardManager;
use serenity::model::channel::Message;
use serenity::model::gateway::Ready;
use serenity::model::id::UserId;
use serenity::prelude::*;
use tokio::sync::RwLock;
use tracing::{error, info, warn};

use crate::config::Config;
use crate::rules::RuleSet;
use crate::scanner::{
    delete_scan_results, parse_user_id, scan_all_guilds, split_discord_message, ScanResult,
    DISCORD_MESSAGE_LIMIT,
};

pub struct BotHandler {
    config: Arc<Config>,
    rules: Arc<RuleSet>,
    last_scans: Arc<RwLock<HashMap<UserId, ScanResult>>>,
    shard_manager: Arc<OnceLock<Arc<ShardManager>>>,
}

impl BotHandler {
    pub fn new(
        config: Arc<Config>,
        rules: Arc<RuleSet>,
        shard_manager: Arc<OnceLock<Arc<ShardManager>>>,
    ) -> Self {
        Self {
            config,
            rules,
            last_scans: Arc::new(RwLock::new(HashMap::new())),
            shard_manager,
        }
    }

    async fn send_reply(ctx: &Context, msg: &Message, content: &str) {
        for chunk in split_discord_message(content, DISCORD_MESSAGE_LIMIT) {
            if let Err(err) = msg.channel_id.say(&ctx.http, chunk).await {
                error!(channel_id = %msg.channel_id, error = %err, "Failed to send message");
                break;
            }
        }
    }

    async fn handle_ping(&self, ctx: &Context, msg: &Message) {
        let latency_str = match self.shard_manager.get() {
            Some(manager) => {
                let runners = manager.runners.lock().await;
                runners
                    .get(&ctx.shard_id)
                    .and_then(|r| r.latency)
                    .map(|d| format!("{} ms", d.as_millis()))
                    .unwrap_or_else(|| "N/A".to_string())
            }
            None => "N/A".to_string(),
        };

        let reply = format!(
            "Pong!\nLatency: `{latency_str}`\nCaller: `{}` (`{}`)",
            msg.author.name, msg.author.id
        );
        Self::send_reply(ctx, msg, &reply).await;
    }

    async fn handle_help(&self, ctx: &Context, msg: &Message) {
        let p = &self.config.prefix;
        let reply = format!(
            "Commands (prefix `{p}`):\n\
             - `{p}scan <user_id>` — Scan all guilds for messages by the user matching detection rules (server only)\n\
             - `{p}confirm_delete DELETE ALL` — Delete matching messages from your last scan where the bot has permission (server only)\n\
             - `{p}export_scan` — Send your last scan results as `scan_export.json` via DM (server only)\n\
             - `{p}ping` — Show bot latency and caller info"
        );
        Self::send_reply(ctx, msg, &reply).await;
    }

    async fn handle_scan(&self, ctx: &Context, msg: &Message, args: &str) {
        if msg.guild_id.is_none() {
            Self::send_reply(ctx, msg, "This command can only be used inside a server.").await;
            return;
        }

        let target_arg = args.split_whitespace().next().unwrap_or_default();
        let Some(target_user_id) = parse_user_id(target_arg) else {
            Self::send_reply(
                ctx,
                msg,
                &format!(
                    "Please provide a valid numeric Discord user ID or mention.\nUsage: `{}scan <target_user_id>`",
                    self.config.prefix
                ),
            )
            .await;
            return;
        };

        let bot_user_id = ctx.cache.current_user().id;
        Self::send_reply(
            ctx,
            msg,
            &format!("Starting scan for user ID {target_user_id}. This may take a while..."),
        )
        .await;

        let result = scan_all_guilds(
            ctx,
            bot_user_id,
            target_user_id,
            &self.rules,
            self.config.scan_limit_per_channel,
            self.config.channel_delay,
        )
        .await;

        let summary = format_scan_summary(&result, &self.config.prefix);

        {
            let mut scans = self.last_scans.write().await;
            scans.insert(msg.author.id, result);
        }

        Self::send_reply(ctx, msg, &summary).await;
    }

    async fn handle_confirm_delete(&self, ctx: &Context, msg: &Message, args: &str) {
        if msg.guild_id.is_none() {
            Self::send_reply(ctx, msg, "This command can only be used inside a server.").await;
            return;
        }

        let has_scan = {
            let scans = self.last_scans.read().await;
            scans.get(&msg.author.id).is_some_and(|s| !s.is_empty())
        };

        if !has_scan {
            Self::send_reply(
                ctx,
                msg,
                "No stored scan results for you. Run the scan command first.",
            )
            .await;
            return;
        }

        if args.trim() != "DELETE ALL" {
            Self::send_reply(
                ctx,
                msg,
                &format!(
                    "Confirmation did not match. To delete, run: `{}confirm_delete DELETE ALL` (exact).",
                    self.config.prefix
                ),
            )
            .await;
            return;
        }

        let scan = {
            let mut scans = self.last_scans.write().await;
            scans.remove(&msg.author.id)
        };

        let Some(scan) = scan else {
            Self::send_reply(
                ctx,
                msg,
                "No stored scan results for you. Run the scan command first.",
            )
            .await;
            return;
        };

        let total_to_delete = scan.total_messages();
        Self::send_reply(
            ctx,
            msg,
            &format!("Attempting to delete {total_to_delete} message(s) where I have permission..."),
        )
        .await;

        let bot_user_id = ctx.cache.current_user().id;
        let (deleted, failed) =
            delete_scan_results(ctx, bot_user_id, &scan, self.config.delete_delay).await;

        Self::send_reply(
            ctx,
            msg,
            &format!("Deletion complete. Deleted: {deleted}. Failed/Skipped: {failed}."),
        )
        .await;
    }

    async fn handle_export_scan(&self, ctx: &Context, msg: &Message) {
        if msg.guild_id.is_none() {
            Self::send_reply(ctx, msg, "This command can only be used inside a server.").await;
            return;
        }

        let payload = {
            let scans = self.last_scans.read().await;
            match scans.get(&msg.author.id) {
                Some(scan) if !scan.is_empty() => scan.to_export_json(),
                _ => {
                    drop(scans);
                    Self::send_reply(ctx, msg, "No scan results stored for you.").await;
                    return;
                }
            }
        };

        let bytes = match payload {
            Ok(bytes) => bytes,
            Err(err) => {
                error!(error = %err, "Failed to serialize scan export");
                Self::send_reply(ctx, msg, "Failed to serialize scan results to JSON.").await;
                return;
            }
        };

        let dm_channel = match msg.author.create_dm_channel(&ctx.http).await {
            Ok(ch) => ch,
            Err(err) => {
                warn!(user_id = %msg.author.id, error = %err, "Could not open DM channel");
                Self::send_reply(
                    ctx,
                    msg,
                    "Could not send you a DM. Please ensure your DMs are open to this bot.",
                )
                .await;
                return;
            }
        };

        let attachment = CreateAttachment::bytes(bytes, "scan_export.json");
        let dm_message = CreateMessage::new().add_file(attachment);

        match dm_channel.send_message(&ctx.http, dm_message).await {
            Ok(_) => {
                Self::send_reply(ctx, msg, "Exported scan results to your DMs.").await;
            }
            Err(err) => {
                warn!(user_id = %msg.author.id, error = %err, "Failed to DM scan export");
                Self::send_reply(
                    ctx,
                    msg,
                    "Could not send you a DM. Please ensure your DMs are open to this bot.",
                )
                .await;
            }
        }
    }
}

#[async_trait]
impl EventHandler for BotHandler {
    async fn ready(&self, _ctx: Context, ready: Ready) {
        info!(
            user = %ready.user.name,
            user_id = %ready.user.id,
            guilds = ready.guilds.len(),
            categories = self.rules.category_count(),
            patterns = self.rules.pattern_count(),
            prefix = %self.config.prefix,
            "Logged in and ready"
        );
    }

    async fn message(&self, ctx: Context, msg: Message) {
        if msg.author.bot {
            return;
        }

        let Some((cmd, args)) = parse_command(&msg.content, &self.config.prefix) else {
            return;
        };

        match cmd {
            "ping" => self.handle_ping(&ctx, &msg).await,
            "help" => self.handle_help(&ctx, &msg).await,
            "scan" => self.handle_scan(&ctx, &msg, args).await,
            "confirm_delete" => self.handle_confirm_delete(&ctx, &msg, args).await,
            "export_scan" => self.handle_export_scan(&ctx, &msg).await,
            _ => {}
        }
    }
}

pub fn parse_command<'a>(content: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    let rest = content.strip_prefix(prefix)?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return None;
    }

    match rest.find(char::is_whitespace) {
        Some(idx) => Some((&rest[..idx], rest[idx..].trim_start())),
        None => Some((rest, "")),
    }
}

pub fn format_scan_summary(result: &ScanResult, prefix: &str) -> String {
    if result.is_empty() {
        return format!(
            "Scan complete. No matching messages found for user {}. Checked ~{} messages.",
            result.target_user_id, result.total_checked
        );
    }

    let mut lines = Vec::with_capacity(result.by_guild.len() + 6);
    lines.push(format!(
        "Scan complete. Detected {} matching message(s) from user {}.",
        result.total_matches, result.target_user_id
    ));
    lines.push("Per-server breakdown:".to_string());

    for guild_res in result.by_guild.values() {
        lines.push(format!(
            "- {}: {}",
            guild_res.guild_name,
            guild_res.messages.len()
        ));
    }

    lines.push(String::new());
    lines.push(format!(
        "To delete these messages where I have permission, run: `{prefix}confirm_delete DELETE ALL`"
    ));
    lines.push(
        "This will only delete messages in channels where I have Manage Messages permission."
            .to_string(),
    );

    lines.join("\n")
}
