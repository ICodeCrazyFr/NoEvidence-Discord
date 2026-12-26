use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use serenity::builder::GetMessages;
use serenity::http::HttpError;
use serenity::model::channel::{ChannelType, GuildChannel};
use serenity::model::guild::Member;
use serenity::model::id::{ChannelId, GuildId, MessageId, UserId};
use serenity::model::Permissions;
use serenity::prelude::Context;
use tokio::time::sleep;
use tracing::{debug, error, warn};

use crate::rules::{truncate_snippet, RuleSet};

pub const DISCORD_MESSAGE_LIMIT: usize = 2000;
const PAGE_SIZE: u8 = 100;
const SNIPPET_MAX_CHARS: usize = 300;

#[derive(Debug, Clone)]
pub struct MatchedMessage {
    pub message_id: MessageId,
    pub channel_id: ChannelId,
    pub channel_name: String,
    pub author_id: UserId,
    pub guild_id: GuildId,
    pub guild_name: String,
    pub created_at: String,
    pub content_snippet: String,
    pub matched_categories: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GuildScanResult {
    pub guild_name: String,
    pub messages: Vec<MatchedMessage>,
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub target_user_id: UserId,
    pub total_checked: usize,
    pub total_matches: usize,
    pub by_guild: BTreeMap<GuildId, GuildScanResult>,
}

impl ScanResult {
    pub fn is_empty(&self) -> bool {
        self.by_guild.is_empty()
    }

    pub fn total_messages(&self) -> usize {
        self.by_guild.values().map(|g| g.messages.len()).sum()
    }

    pub fn to_export_json(&self) -> serde_json::Result<Vec<u8>> {
        let mut export: BTreeMap<String, Vec<ExportedMessage<'_>>> = BTreeMap::new();
        for guild_res in self.by_guild.values() {
            let entries = guild_res
                .messages
                .iter()
                .map(|m| ExportedMessage {
                    message_id: m.message_id.get(),
                    channel_id: m.channel_id.get(),
                    channel_name: &m.channel_name,
                    created_at: &m.created_at,
                    content_snippet: &m.content_snippet,
                    matched_categories: &m.matched_categories,
                })
                .collect();
            export.insert(guild_res.guild_name.clone(), entries);
        }
        serde_json::to_vec_pretty(&export)
    }
}

#[derive(Debug, Serialize)]
struct ExportedMessage<'a> {
    message_id: u64,
    channel_id: u64,
    channel_name: &'a str,
    created_at: &'a str,
    content_snippet: &'a str,
    matched_categories: &'a [String],
}

#[derive(Debug, Clone)]
struct ChannelTarget {
    id: ChannelId,
    name: String,
}

#[derive(Debug, Clone)]
struct GuildSnapshot {
    id: GuildId,
    name: String,
    bot_member: Option<Member>,
    text_channels: Vec<ChannelTarget>,
}

fn collect_guild_targets(ctx: &Context, bot_user_id: UserId) -> Vec<GuildSnapshot> {
    let guild_ids = ctx.cache.guilds();
    let mut snapshots = Vec::with_capacity(guild_ids.len());

    for guild_id in guild_ids {
        // Extract everything while holding the cache guard, then drop immediately before any .await
        if let Some(guild) = ctx.cache.guild(guild_id) {
            let bot_member = guild.members.get(&bot_user_id).cloned();
            let text_channels = guild
                .channels
                .values()
                .filter(|ch| ch.kind == ChannelType::Text)
                .filter(|ch| match bot_member.as_ref() {
                    Some(member) => {
                        let perms = guild.user_permissions_in(ch, member);
                        perms.contains(Permissions::VIEW_CHANNEL)
                            && perms.contains(Permissions::READ_MESSAGE_HISTORY)
                    }
                    // Permissions will be verified after fetching member via HTTP.
                    None => true,
                })
                .map(|ch| ChannelTarget {
                    id: ch.id,
                    name: ch.name.clone(),
                })
                .collect();

            snapshots.push(GuildSnapshot {
                id: guild_id,
                name: guild.name.clone(),
                bot_member,
                text_channels,
            });
        }
    }

    snapshots
}

fn check_channel_permissions(
    ctx: &Context,
    guild_id: GuildId,
    channel: &GuildChannel,
    member: &Member,
) -> Option<Permissions> {
    ctx.cache
        .guild(guild_id)
        .map(|guild| guild.user_permissions_in(channel, member))
}

fn has_read_perms(
    ctx: &Context,
    guild_id: GuildId,
    channel_id: ChannelId,
    member: &Member,
) -> bool {
    ctx.cache
        .guild(guild_id)
        .and_then(|guild| {
            guild
                .channels
                .get(&channel_id)
                .map(|ch| guild.user_permissions_in(ch, member))
        })
        .map(|perms| {
            perms.contains(Permissions::VIEW_CHANNEL)
                && perms.contains(Permissions::READ_MESSAGE_HISTORY)
        })
        .unwrap_or(true)
}

fn is_forbidden(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(resp))
            if resp.status_code.as_u16() == 403
    )
}

pub async fn scan_all_guilds(
    ctx: &Context,
    bot_user_id: UserId,
    target_user_id: UserId,
    rules: &RuleSet,
    scan_limit_per_channel: Option<usize>,
    channel_delay: Duration,
) -> ScanResult {
    let snapshots = collect_guild_targets(ctx, bot_user_id);
    let mut by_guild = BTreeMap::new();
    let mut total_checked = 0usize;
    let mut total_matches = 0usize;

    for guild in snapshots {
        let needs_perm_recheck = guild.bot_member.is_none();
        let fetched_member = if needs_perm_recheck {
            match guild.id.member(&ctx.http, bot_user_id).await {
                Ok(m) => Some(m),
                Err(err) => {
                    warn!(
                        guild_id = %guild.id,
                        guild_name = %guild.name,
                        error = %err,
                        "Could not fetch bot member for permission check; relying on API responses"
                    );
                    None
                }
            }
        } else {
            None
        };

        let mut guild_matches = Vec::new();

        for channel in &guild.text_channels {
            if needs_perm_recheck {
                if let Some(member) = fetched_member.as_ref() {
                    if !has_read_perms(ctx, guild.id, channel.id, member) {
                        continue;
                    }
                }
            }

            match scan_channel(
                ctx,
                &guild.id,
                &guild.name,
                channel,
                target_user_id,
                rules,
                scan_limit_per_channel,
            )
            .await
            {
                Ok((checked, matches)) => {
                    total_checked += checked;
                    total_matches += matches.len();
                    guild_matches.extend(matches);
                }
                Err(err) if is_forbidden(&err) => {
                    debug!(
                        guild = %guild.name,
                        channel = %channel.name,
                        "Skipping channel due to missing permissions (403)"
                    );
                }
                Err(err) => {
                    error!(
                        guild = %guild.name,
                        channel = %channel.name,
                        error = %err,
                        "HTTP error reading channel history"
                    );
                }
            }

            if !channel_delay.is_zero() {
                sleep(channel_delay).await;
            }
        }

        if !guild_matches.is_empty() {
            by_guild.insert(
                guild.id,
                GuildScanResult {
                    guild_name: guild.name,
                    messages: guild_matches,
                },
            );
        }
    }

    ScanResult {
        target_user_id,
        total_checked,
        total_matches,
        by_guild,
    }
}

async fn scan_channel(
    ctx: &Context,
    guild_id: &GuildId,
    guild_name: &str,
    channel: &ChannelTarget,
    target_user_id: UserId,
    rules: &RuleSet,
    scan_limit: Option<usize>,
) -> Result<(usize, Vec<MatchedMessage>), serenity::Error> {
    let mut cursor = MessageId::new(1);
    let mut checked = 0usize;
    let mut matches = Vec::new();

    loop {
        let remaining = scan_limit.map(|limit| limit.saturating_sub(checked));
        if matches!(remaining, Some(0)) {
            break;
        }

        let batch_limit = remaining
            .map(|r| r.min(PAGE_SIZE as usize) as u8)
            .unwrap_or(PAGE_SIZE);

        let builder = GetMessages::new().after(cursor).limit(batch_limit);
        let mut page = channel.id.messages(&ctx.http, builder).await?;
        if page.is_empty() {
            break;
        }

        // Discord returns messages newest-first even with `after`, so sort oldest-first.
        page.sort_by_key(|m| m.id);

        for msg in &page {
            checked += 1;
            if msg.author.id == target_user_id {
                let cats = rules.detect(&msg.content);
                if !cats.is_empty() {
                    matches.push(MatchedMessage {
                        message_id: msg.id,
                        channel_id: msg.channel_id,
                        channel_name: channel.name.clone(),
                        author_id: msg.author.id,
                        guild_id: *guild_id,
                        guild_name: guild_name.to_string(),
                        created_at: msg
                            .timestamp
                            .to_rfc3339()
                            .unwrap_or_else(|| msg.timestamp.to_string()),
                        content_snippet: truncate_snippet(&msg.content, SNIPPET_MAX_CHARS),
                        matched_categories: cats.into_iter().map(str::to_string).collect(),
                    });
                }
            }
        }

        let reached_end = page.len() < batch_limit as usize;
        if let Some(last) = page.last() {
            if last.id <= cursor {
                break;
            }
            cursor = last.id;
        }

        if reached_end {
            break;
        }
    }

    Ok((checked, matches))
}

pub async fn delete_scan_results(
    ctx: &Context,
    bot_user_id: UserId,
    scan: &ScanResult,
    delete_delay: Duration,
) -> (usize, usize) {
    let mut deleted = 0usize;
    let mut failed = 0usize;

    // Cache bot member per guild for permission checks without redundant HTTP calls.
    let mut member_cache: BTreeMap<GuildId, Option<Member>> = BTreeMap::new();

    for (guild_id, guild_res) in &scan.by_guild {
        let bot_member = if let Some(cached) = member_cache.get(guild_id) {
            cached.clone()
        } else {
            let from_cache = ctx
                .cache
                .guild(*guild_id)
                .and_then(|g| g.members.get(&bot_user_id).cloned());
            let resolved = match from_cache {
                Some(m) => Some(m),
                None => guild_id.member(&ctx.http, bot_user_id).await.ok(),
            };
            member_cache.insert(*guild_id, resolved.clone());
            resolved
        };

        for msg in &guild_res.messages {
            let can_delete = if msg.author_id == bot_user_id {
                true
            } else if let Some(member) = bot_member.as_ref() {
                let channel = ctx
                    .cache
                    .guild(*guild_id)
                    .and_then(|g| g.channels.get(&msg.channel_id).cloned());
                match channel {
                    Some(ch) => check_channel_permissions(ctx, *guild_id, &ch, member)
                        .map(|p| p.contains(Permissions::MANAGE_MESSAGES))
                        .unwrap_or(true),
                    None => true,
                }
            } else {
                true
            };

            if !can_delete {
                failed += 1;
                continue;
            }

            match msg.channel_id.delete_message(&ctx.http, msg.message_id).await {
                Ok(()) => {
                    deleted += 1;
                    if !delete_delay.is_zero() {
                        sleep(delete_delay).await;
                    }
                }
                Err(err) => {
                    debug!(
                        guild_id = %guild_id,
                        channel_id = %msg.channel_id,
                        message_id = %msg.message_id,
                        error = %err,
                        "Failed to delete message"
                    );
                    failed += 1;
                }
            }
        }
    }

    (deleted, failed)
}

/// Split a long message into chunks of at most `max_chars` Unicode characters,
/// preferring newline boundaries so Discord never rejects summaries over 2000 chars.
pub fn split_discord_message(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    for line in text.split('\n') {
        let line_len = line.chars().count();
        let needed = if current.is_empty() {
            line_len
        } else {
            line_len + 1
        };

        if current_len + needed <= max_chars {
            if !current.is_empty() {
                current.push('\n');
                current_len += 1;
            }
            current.push_str(line);
            current_len += line_len;
            continue;
        }

        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }

        if line_len <= max_chars {
            current.push_str(line);
            current_len = line_len;
        } else {
            let mut slice = String::new();
            let mut slice_len = 0usize;
            for ch in line.chars() {
                if slice_len == max_chars {
                    chunks.push(std::mem::take(&mut slice));
                    slice_len = 0;
                }
                slice.push(ch);
                slice_len += 1;
            }
            current = slice;
            current_len = slice_len;
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

/// Parse a raw user ID or Discord mention (`<@123>` / `<@!123>`).
pub fn parse_user_id(raw: &str) -> Option<UserId> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("<@!")
        .or_else(|| trimmed.strip_prefix("<@"))
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed);

    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }

    let id: u64 = digits.parse().ok()?;
    if id == 0 {
        return None;
    }
    Some(UserId::new(id))
}
