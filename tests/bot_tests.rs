use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

use noevidence_discord::config::Config;
use noevidence_discord::handler::{format_scan_summary, parse_command};
use noevidence_discord::keep_alive::build_http_response;
use noevidence_discord::rules::{truncate_snippet, RuleSet};
use noevidence_discord::scanner::{
    parse_user_id, split_discord_message, GuildScanResult, MatchedMessage, ScanResult,
};
use serenity::model::id::{ChannelId, GuildId, MessageId, UserId};

fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

#[test]
fn config_parses_defaults_and_token_fallback() {
    let cfg = Config::from_lookup(env_map(&[("TOKEN", "abc123")])).unwrap();
    assert_eq!(cfg.token, "abc123");
    assert_eq!(cfg.prefix, "$");
    assert_eq!(cfg.rules_path, Path::new("detection_rules.json"));
    assert_eq!(cfg.scan_limit_per_channel, None);
    assert_eq!(cfg.channel_delay, Duration::from_secs_f64(0.8));
    assert_eq!(cfg.delete_delay, Duration::from_secs_f64(0.2));
    assert_eq!(cfg.keep_alive_port, None);
}

#[test]
fn config_prefers_discord_bot_token_and_parses_overrides() {
    let cfg = Config::from_lookup(env_map(&[
        ("DISCORD_BOT_TOKEN", "preferred"),
        ("TOKEN", "fallback"),
        ("BOT_PREFIX", "!"),
        ("DETECTION_RULES_PATH", "custom.json"),
        ("SCAN_LIMIT_PER_CHANNEL", "250"),
        ("CHANNEL_DELAY", "1.5"),
        ("DELETE_DELAY", "0.0"),
        ("KEEP_ALIVE_PORT", "9090"),
    ]))
    .unwrap();

    assert_eq!(cfg.token, "preferred");
    assert_eq!(cfg.prefix, "!");
    assert_eq!(cfg.rules_path, Path::new("custom.json"));
    assert_eq!(cfg.scan_limit_per_channel, Some(250));
    assert_eq!(cfg.channel_delay, Duration::from_secs_f64(1.5));
    assert_eq!(cfg.delete_delay, Duration::from_secs(0));
    assert_eq!(cfg.keep_alive_port, Some(9090));
}

#[test]
fn config_enables_default_keep_alive_port_when_flag_set() {
    let cfg =
        Config::from_lookup(env_map(&[("DISCORD_BOT_TOKEN", "tok"), ("KEEP_ALIVE_ENABLED", "true")]))
            .unwrap();
    assert_eq!(cfg.keep_alive_port, Some(8080));
}

#[test]
fn config_rejects_invalid_values() {
    assert!(Config::from_lookup(env_map(&[])).is_err());
    assert!(Config::from_lookup(env_map(&[
        ("DISCORD_BOT_TOKEN", "tok"),
        ("SCAN_LIMIT_PER_CHANNEL", "0")
    ]))
    .is_err());
    assert!(Config::from_lookup(env_map(&[
        ("DISCORD_BOT_TOKEN", "tok"),
        ("CHANNEL_DELAY", "-1")
    ]))
    .is_err());
    assert!(Config::from_lookup(env_map(&[
        ("DISCORD_BOT_TOKEN", "tok"),
        ("CHANNEL_DELAY", "NaN")
    ]))
    .is_err());
    assert!(Config::from_lookup(env_map(&[
        ("DISCORD_BOT_TOKEN", "tok"),
        ("KEEP_ALIVE_PORT", "0")
    ]))
    .is_err());
}

#[test]
fn loads_repo_detection_rules_and_matches_samples() {
    let path = Path::new("detection_rules.json");
    let rules = RuleSet::load_from_path(path).expect("detection_rules.json must parse and compile");
    assert_eq!(rules.category_count(), 6);
    assert!(rules.pattern_count() > 0);

    assert!(rules.detect("I will kill you").contains(&"threats"));
    assert!(rules
        .detect("13 year old nude pictures")
        .contains(&"sexual_minors"));
    assert!(rules.detect("john.doe@example.com").contains(&"doxxing"));
    assert!(rules
        .detect("how to make a bomb")
        .contains(&"illegal_activity"));
    assert!(rules
        .detect("they should be killed")
        .contains(&"hate_speech_violent"));
    assert!(rules
        .detect("Claim your free giftcard here: https://t.co/abc")
        .contains(&"phishing_scam"));
    assert!(rules.detect("hello friends, nice weather today!").is_empty());
    assert!(rules.detect("").is_empty());
}

#[test]
fn missing_rules_file_returns_empty_ruleset() {
    let rules = RuleSet::load_from_path(Path::new("does_not_exist_12345.json")).unwrap();
    assert_eq!(rules.category_count(), 0);
    assert!(rules.detect("anything").is_empty());
}

#[test]
fn invalid_regex_in_rules_returns_error() {
    let raw = r#"{"bad": {"patterns": ["(unclosed"]}}"#;
    assert!(RuleSet::from_json_str(raw).is_err());
}

#[test]
fn truncate_snippet_is_unicode_safe() {
    assert_eq!(truncate_snippet("hello", 10), "hello");
    assert_eq!(truncate_snippet("héllo🌍world", 7), "héllo🌍w…");
}

#[test]
fn parse_command_handles_whitespace_and_prefix() {
    assert_eq!(parse_command("$scan 12345", "$"), Some(("scan", "12345")));
    assert_eq!(
        parse_command("$confirm_delete   DELETE ALL", "$"),
        Some(("confirm_delete", "DELETE ALL"))
    );
    assert_eq!(parse_command("$ping", "$"), Some(("ping", "")));
    assert_eq!(parse_command("$ notcmd", "$"), None);
    assert_eq!(parse_command("!scan 123", "$"), None);
    assert_eq!(parse_command("$", "$"), None);
}

#[test]
fn parse_user_id_accepts_raw_and_mentions() {
    assert_eq!(parse_user_id("123456789012345678"), Some(UserId::new(123456789012345678)));
    assert_eq!(parse_user_id("<@123456789012345678>"), Some(UserId::new(123456789012345678)));
    assert_eq!(parse_user_id("<@!123456789012345678>"), Some(UserId::new(123456789012345678)));
    assert_eq!(parse_user_id("0"), None);
    assert_eq!(parse_user_id("abc"), None);
    assert_eq!(parse_user_id(""), None);
}

#[test]
fn split_discord_message_respects_limit_and_unicode() {
    let lines = (0..100)
        .map(|i| format!("- Server {i}: 42"))
        .collect::<Vec<_>>()
        .join("\n");
    let chunks = split_discord_message(&lines, 200);
    assert!(chunks.len() > 1);
    for chunk in &chunks {
        assert!(chunk.chars().count() <= 200);
    }
    assert_eq!(chunks.join("\n"), lines);

    let single_long = "🦀".repeat(50);
    let chunks = split_discord_message(&single_long, 20);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks.concat(), single_long);
}

#[test]
fn scan_result_exports_expected_json_and_summary() {
    let mut by_guild = BTreeMap::new();
    by_guild.insert(
        GuildId::new(42),
        GuildScanResult {
            guild_name: "Test Server".to_string(),
            messages: vec![MatchedMessage {
                message_id: MessageId::new(999),
                channel_id: ChannelId::new(888),
                channel_name: "general".to_string(),
                author_id: UserId::new(777),
                guild_id: GuildId::new(42),
                guild_name: "Test Server".to_string(),
                created_at: "2026-12-26T00:00:00+00:00".to_string(),
                content_snippet: "sample".to_string(),
                matched_categories: vec!["threats".to_string()],
            }],
        },
    );

    let scan = ScanResult {
        target_user_id: UserId::new(777),
        total_checked: 10,
        total_matches: 1,
        by_guild,
    };

    let summary = format_scan_summary(&scan, "$");
    assert!(summary.contains("Detected 1 matching message(s)"));
    assert!(summary.contains("- Test Server: 1"));
    assert!(summary.contains("`$confirm_delete DELETE ALL`"));

    let json_bytes = scan.to_export_json().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&json_bytes).unwrap();
    assert_eq!(parsed["Test Server"][0]["message_id"], 999);
    assert_eq!(parsed["Test Server"][0]["channel_id"], 888);
    assert_eq!(parsed["Test Server"][0]["channel_name"], "general");
    assert_eq!(parsed["Test Server"][0]["content_snippet"], "sample");
    assert_eq!(parsed["Test Server"][0]["matched_categories"][0], "threats");
}

#[test]
fn keep_alive_builds_valid_http_responses() {
    let ok = build_http_response("GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(ok.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(ok.ends_with("\r\n\r\nRunning!"));

    let health = build_http_response("GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(health.starts_with("HTTP/1.1 200 OK\r\n"));

    let head = build_http_response("HEAD / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(head.ends_with("\r\n\r\n"));

    let not_found = build_http_response("GET /missing HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(not_found.starts_with("HTTP/1.1 404 Not Found\r\n"));

    let method = build_http_response("POST / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(method.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
}
