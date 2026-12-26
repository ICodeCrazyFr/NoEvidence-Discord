use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use tracing::warn;

#[derive(Debug, Clone, Deserialize)]
pub struct RuleDefinition {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub patterns: Vec<String>,
    #[serde(default)]
    pub sample_triggers: Vec<String>,
    #[serde(default)]
    pub recommended_action: String,
}

#[derive(Debug, Clone)]
pub struct CompiledCategory {
    pub name: String,
    pub patterns: Vec<Regex>,
}

#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    categories: Vec<CompiledCategory>,
}

impl RuleSet {
    pub fn empty() -> Self {
        Self {
            categories: Vec::new(),
        }
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let raw = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                warn!(
                    path = %path.display(),
                    "Detection rules file not found; starting with empty rules"
                );
                return Ok(Self::empty());
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("Failed to read detection rules file '{}'", path.display())
                });
            }
        };

        Self::from_json_str(&raw)
            .with_context(|| format!("Failed to parse detection rules from '{}'", path.display()))
    }

    pub fn from_json_str(raw: &str) -> Result<Self> {
        let defs: BTreeMap<String, RuleDefinition> =
            serde_json::from_str(raw).context("Invalid JSON in detection rules")?;

        let mut categories = Vec::with_capacity(defs.len());
        for (name, def) in defs {
            let mut compiled = Vec::with_capacity(def.patterns.len());
            for (idx, pattern) in def.patterns.iter().enumerate() {
                let re = RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .build()
                    .with_context(|| {
                        format!("Invalid regex in category '{name}' pattern #{idx}: {pattern}")
                    })?;
                compiled.push(re);
            }
            categories.push(CompiledCategory {
                name,
                patterns: compiled,
            });
        }

        Ok(Self { categories })
    }

    pub fn detect(&self, content: &str) -> Vec<&str> {
        if content.is_empty() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        for cat in &self.categories {
            if cat.patterns.iter().any(|pat| pat.is_match(content)) {
                matches.push(cat.name.as_str());
            }
        }
        matches
    }

    pub fn category_count(&self) -> usize {
        self.categories.len()
    }

    pub fn pattern_count(&self) -> usize {
        self.categories.iter().map(|c| c.patterns.len()).sum()
    }
}

/// Truncate a string to at most `max_chars` Unicode scalar values, appending `…` if truncated.
pub fn truncate_snippet(content: &str, max_chars: usize) -> String {
    let mut iter = content.char_indices();
    if let Some((byte_idx, _)) = iter.nth(max_chars) {
        let mut out = String::with_capacity(byte_idx + '…'.len_utf8());
        out.push_str(&content[..byte_idx]);
        out.push('…');
        out
    } else {
        content.to_string()
    }
}
