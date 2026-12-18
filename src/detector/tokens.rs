use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use regex::Regex;

use crate::config::Config;
use crate::detector::parsers::tail_non_empty;
use crate::model::{parse_human_token_count, AgentKind, RawPane, TokenUsage};

/// Resolves token usage by combining Tier-1 `@atm_tokens` hook data (when fresh)
/// with Tier-2 footer parsing from captured pane text.
pub fn resolve_tokens(
    pane: &RawPane,
    agent: &AgentKind,
    config: &Config,
    now: DateTime<Utc>,
    plain_lines: Option<&[String]>,
) -> Option<TokenUsage> {
    let hook_usage = parse_hook_tokens(pane, config, now);
    let footer_usage = plain_lines.and_then(|lines| parse_footer_tokens(agent, lines));

    match (hook_usage, footer_usage) {
        (Some(hook), Some(footer)) => {
            let merged = hook.merge_fallback(&footer);
            (!merged.is_empty()).then_some(merged)
        }
        (Some(hook), None) => Some(hook),
        (None, Some(footer)) => Some(footer),
        (None, None) => None,
    }
}

fn parse_hook_tokens(pane: &RawPane, config: &Config, now: DateTime<Utc>) -> Option<TokenUsage> {
    let raw = pane.hook_tokens.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(hook_ts) = pane.hook_ts {
        let age_secs = now.timestamp().saturating_sub(hook_ts);
        if age_secs > config.hook_stale_secs as i64 {
            return None;
        }
    }
    TokenUsage::parse_wire(raw)
}

pub fn parse_footer_tokens(agent: &AgentKind, plain_lines: &[String]) -> Option<TokenUsage> {
    // Pi extensions/widgets can render 10+ lines below its status bar.
    let scan_lines = match agent {
        AgentKind::Pi => 22,
        _ => 6,
    };
    let tail = tail_non_empty(plain_lines, scan_lines);
    if tail.is_empty() {
        return None;
    }

    let mut usage = TokenUsage::default();

    for line in tail.iter().rev() {
        extract_from_line(line, &mut usage);
        if usage.context_used.is_some()
            && (usage.context_limit.is_some() || usage.context_percent.is_some())
            && (usage.input_tokens.is_some() || usage.output_tokens.is_some())
        {
            break;
        }
    }

    (!usage.is_empty()).then_some(usage)
}

fn extract_from_line(line: &str, usage: &mut TokenUsage) {
    // 1. Ratio with suffixed denominator: e.g. `126k/1.1M (12.0%)`, `~58.5K/131.1K`, `45.2k/200k`
    if usage.context_used.is_none() || usage.context_limit.is_none() {
        if let Some(caps) = re_ratio_with_pct().captures(line) {
            if let (Some(used), Some(limit)) = (
                caps.get(1)
                    .and_then(|m| parse_human_token_count(m.as_str())),
                caps.get(2)
                    .and_then(|m| parse_human_token_count(m.as_str())),
            ) {
                if limit > 0 {
                    usage.context_used.get_or_insert(used);
                    usage.context_limit.get_or_insert(limit);
                    if let Some(pct_m) = caps.get(3) {
                        if let Some(pct) = parse_percent(pct_m.as_str()) {
                            usage.context_percent.get_or_insert(pct);
                        }
                    }
                }
            }
        }
    }

    // 2. Suffixed count with percent: e.g. OpenCode `323.8K (31%)`
    if usage.context_used.is_none() {
        if let Some(caps) = re_used_with_pct().captures(line) {
            if let (Some(used), Some(pct)) = (
                caps.get(1)
                    .and_then(|m| parse_human_token_count(m.as_str())),
                caps.get(2).and_then(|m| parse_percent(m.as_str())),
            ) {
                usage.context_used.get_or_insert(used);
                usage.context_percent.get_or_insert(pct);
            }
        }
    }

    // 3. Remaining context percent: e.g. `Context left until auto-compact: 82%` or `85% context left`
    if usage.context_percent.is_none() {
        if let Some(caps) = re_context_left_after()
            .captures(line)
            .or_else(|| re_context_left_before().captures(line))
        {
            if let Some(left_pct) = caps.get(1).and_then(|m| parse_percent(m.as_str())) {
                usage.context_percent = Some(100u8.saturating_sub(left_pct));
            }
        }
    }

    // 4. Explicit labeled context percent: e.g. `ctx 45%` or `context: 45%`
    if usage.context_percent.is_none() {
        if let Some(caps) = re_ctx_label_pct().captures(line) {
            if let Some(pct) = caps.get(1).and_then(|m| parse_percent(m.as_str())) {
                usage.context_percent = Some(pct);
            }
        }
    }

    // 5. Cache read tokens: e.g. Pi `cache in: 347M`
    if usage.cache_read_tokens.is_none() {
        if let Some(caps) = re_cache_in().captures(line) {
            if let Some(v) = caps
                .get(1)
                .and_then(|m| parse_human_token_count(m.as_str()))
            {
                usage.cache_read_tokens = Some(v);
            }
        }
    }

    // 6. Paired arrow token counts: e.g. `↑12.3k ↓4.5k` (avoids throughput like `↑ 94 t/s`)
    if usage.input_tokens.is_none() && usage.output_tokens.is_none() {
        if let Some(caps) = re_arrow_pair().captures(line) {
            if let (Some(inp), Some(out)) = (
                caps.get(1)
                    .and_then(|m| parse_human_token_count(m.as_str())),
                caps.get(2)
                    .and_then(|m| parse_human_token_count(m.as_str())),
            ) {
                usage.input_tokens = Some(inp);
                usage.output_tokens = Some(out);
            }
        }
    }

    // 7. Single labeled output count: e.g. Claude working `↓ 1.2k tokens`
    if usage.output_tokens.is_none() {
        if let Some(caps) = re_down_tokens().captures(line) {
            if let Some(out) = caps
                .get(1)
                .and_then(|m| parse_human_token_count(m.as_str()))
            {
                usage.output_tokens = Some(out);
            }
        }
    }
}

fn parse_percent(raw: &str) -> Option<u8> {
    let val = raw.trim().parse::<f64>().ok()?;
    if val.is_finite() && (0.0..=100.0).contains(&val) {
        Some(val.round() as u8)
    } else {
        None
    }
}

fn re_ratio_with_pct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"~?(\d[\d,]*(?:\.\d+)?[kKmMbB]?)\s*/\s*(\d[\d,]*(?:\.\d+)?[kKmMbB])(?:\s*\(\s*~?(\d+(?:\.\d+)?)\s*%\s*\))?",
        )
        .expect("valid ratio regex")
    })
}

fn re_used_with_pct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"~?(\d[\d,]*(?:\.\d+)?[kKmMbB])\s*\(\s*(\d+(?:\.\d+)?)\s*%\s*\)")
            .expect("valid used+pct regex")
    })
}

fn re_context_left_after() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:context\s+left(?:\s+until\s+auto-compact)?|auto-compact)\s*[:\-]?\s*(\d+(?:\.\d+)?)\s*%")
            .expect("valid context-left-after regex")
    })
}

fn re_context_left_before() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*%\s*(?:context\s+left|left\s+until\s+auto-compact)")
            .expect("valid context-left-before regex")
    })
}

fn re_ctx_label_pct() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:ctx|context)\s*[:=]?\s*~?(\d+(?:\.\d+)?)\s*%")
            .expect("valid ctx-label regex")
    })
}

fn re_cache_in() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\bcache\s*(?:in|read)\s*[:=]\s*(\d[\d,]*(?:\.\d+)?[kKmMbB])")
            .expect("valid cache-in regex")
    })
}

fn re_arrow_pair() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"↑\s*(\d[\d,]*(?:\.\d+)?[kKmMbB])\s+↓\s*(\d[\d,]*(?:\.\d+)?[kKmMbB])")
            .expect("valid arrow-pair regex")
    })
}

fn re_down_tokens() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)↓\s*(\d[\d,]*(?:\.\d+)?[kKmMbB]?)\s+tokens?\b")
            .expect("valid down-tokens regex")
    })
}
