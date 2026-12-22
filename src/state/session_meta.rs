use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::model::TrackedPane;

const MAX_GROUP_CHARS: usize = 40;
const MAX_NOTE_CHARS: usize = 120;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    #[serde(default)]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl SessionMeta {
    pub fn is_empty(&self) -> bool {
        !self.favorite && self.group.is_none() && self.note.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetaStore {
    #[serde(default)]
    pub entries: BTreeMap<String, SessionMeta>,
    #[serde(default)]
    pub collapsed_groups: BTreeSet<String>,
}

/// Computes a stable persistence key for a tracked pane based on host,
/// tmux session name, and working directory (falling back to pane ID if empty).
pub fn session_meta_key(pane: &TrackedPane) -> String {
    let path = pane.raw.pane_current_path.trim();
    let suffix = if path.is_empty() {
        pane.key.pane_id.as_str()
    } else {
        path
    };
    format!("{}|{}|{suffix}", pane.key.host, pane.raw.session_name)
}

pub fn sanitize_meta_text(raw: &str, max_chars: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len().min(max_chars));
    let mut last_was_space = true;
    for ch in raw.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' || ch == ' ' {
            if !last_was_space {
                cleaned.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        cleaned.push(ch);
        last_was_space = false;
        if cleaned.chars().count() >= max_chars {
            break;
        }
    }
    let trimmed = cleaned.trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl SessionMetaStore {
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "failed to create session metadata directory {}",
                    parent.display()
                )
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .context("failed to serialize session metadata store")?;
        let tmp_path = path.with_extension(format!("json.tmp.{}", std::process::id()));
        fs::write(&tmp_path, json).with_context(|| {
            format!(
                "failed to write temporary session metadata file {}",
                tmp_path.display()
            )
        })?;
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "failed to persist session metadata store to {}",
                path.display()
            )
        })?;
        Ok(())
    }

    pub fn get_for_pane(&self, pane: &TrackedPane) -> Option<&SessionMeta> {
        self.entries.get(&session_meta_key(pane))
    }

    pub fn is_favorite(&self, pane: &TrackedPane) -> bool {
        self.get_for_pane(pane).is_some_and(|m| m.favorite)
    }

    pub fn group_for(&self, pane: &TrackedPane) -> Option<&str> {
        self.get_for_pane(pane).and_then(|m| m.group.as_deref())
    }

    pub fn note_for(&self, pane: &TrackedPane) -> Option<&str> {
        self.get_for_pane(pane).and_then(|m| m.note.as_deref())
    }

    pub fn toggle_favorite(&mut self, pane: &TrackedPane) -> bool {
        let key = session_meta_key(pane);
        let entry = self.entries.entry(key.clone()).or_default();
        entry.favorite = !entry.favorite;
        let is_fav = entry.favorite;
        if entry.is_empty() {
            self.entries.remove(&key);
        }
        is_fav
    }

    pub fn set_group(&mut self, pane: &TrackedPane, group: Option<String>) {
        let key = session_meta_key(pane);
        let clean = group
            .as_deref()
            .and_then(|s| sanitize_meta_text(s, MAX_GROUP_CHARS));
        let entry = self.entries.entry(key.clone()).or_default();
        entry.group = clean;
        if entry.is_empty() {
            self.entries.remove(&key);
        }
    }

    pub fn set_note(&mut self, pane: &TrackedPane, note: Option<String>) {
        let key = session_meta_key(pane);
        let clean = note
            .as_deref()
            .and_then(|s| sanitize_meta_text(s, MAX_NOTE_CHARS));
        let entry = self.entries.entry(key.clone()).or_default();
        entry.note = clean;
        if entry.is_empty() {
            self.entries.remove(&key);
        }
    }

    pub fn is_group_collapsed(&self, group: &str) -> bool {
        self.collapsed_groups.contains(group)
    }

    pub fn toggle_group_collapsed(&mut self, group: &str) -> bool {
        if self.collapsed_groups.contains(group) {
            self.collapsed_groups.remove(group);
            false
        } else {
            self.collapsed_groups.insert(group.to_string());
            true
        }
    }

    pub fn expand_all_groups(&mut self) -> usize {
        let count = self.collapsed_groups.len();
        self.collapsed_groups.clear();
        count
    }
}
