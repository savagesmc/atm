use std::fmt;

use ratatui::style::Color;
use ratatui::text::Text;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeName {
    #[default]
    Terminal,
    Midnight,
    TokyoNight,
    CatppuccinMocha,
    GruvboxDark,
    Nord,
    RosePine,
}

const ALL_THEMES: &[ThemeName] = &[
    ThemeName::Terminal,
    ThemeName::Midnight,
    ThemeName::TokyoNight,
    ThemeName::CatppuccinMocha,
    ThemeName::GruvboxDark,
    ThemeName::Nord,
    ThemeName::RosePine,
];

impl ThemeName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Midnight => "midnight",
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::GruvboxDark => "gruvbox-dark",
            Self::Nord => "nord",
            Self::RosePine => "rose-pine",
        }
    }

    pub fn next(self) -> Self {
        let idx = ALL_THEMES
            .iter()
            .position(|&candidate| candidate == self)
            .unwrap_or(0);
        ALL_THEMES[(idx + 1) % ALL_THEMES.len()]
    }

    pub fn all() -> &'static [Self] {
        ALL_THEMES
    }
}

impl fmt::Display for ThemeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewColorMode {
    #[default]
    Adapt,
    Theme,
    Passthrough,
}

impl PreviewColorMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Adapt => "adapt",
            Self::Theme => "theme",
            Self::Passthrough => "passthrough",
        }
    }
}

impl fmt::Display for PreviewColorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub name: ThemeName,
    pub bg: Color,
    pub preview_bg: Color,
    pub surface_bg: Color,
    pub header_bg: Color,
    pub modal_bg: Color,
    pub selected_bg: Color,
    pub border: Color,
    pub border_focus: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub badge_fg: Color,
    pub wait: Color,
    pub err: Color,
    pub done: Color,
    pub work: Color,
    pub idle: Color,
    pub preview_sel_bg: Color,
    pub preview_sel_fg: Color,
    pub diff_add_fg: Color,
    pub diff_add_bg: Color,
    pub diff_add_emphasis_bg: Color,
    pub diff_del_fg: Color,
    pub diff_del_bg: Color,
    pub diff_del_emphasis_bg: Color,
    pub diff_hunk_fg: Color,
    pub diff_hunk_bg: Color,
    pub diff_gutter_fg: Color,
}

impl Theme {
    pub fn from_name(name: ThemeName) -> Self {
        match name {
            ThemeName::Terminal => Self {
                name,
                bg: Color::Reset,
                preview_bg: Color::Reset,
                surface_bg: Color::Reset,
                header_bg: Color::Reset,
                modal_bg: Color::Black,
                selected_bg: Color::Black,
                border: Color::DarkGray,
                border_focus: Color::Cyan,
                text: Color::Reset,
                muted: Color::DarkGray,
                accent: Color::Yellow,
                badge_fg: Color::Black,
                wait: Color::Yellow,
                err: Color::Red,
                done: Color::Green,
                work: Color::Cyan,
                idle: Color::Gray,
                preview_sel_bg: Color::Blue,
                preview_sel_fg: Color::White,
                diff_add_fg: Color::Green,
                diff_add_bg: Color::Reset,
                diff_add_emphasis_bg: Color::DarkGray,
                diff_del_fg: Color::Red,
                diff_del_bg: Color::Reset,
                diff_del_emphasis_bg: Color::DarkGray,
                diff_hunk_fg: Color::Cyan,
                diff_hunk_bg: Color::Reset,
                diff_gutter_fg: Color::DarkGray,
            },
            ThemeName::Midnight => Self {
                name,
                bg: Color::Rgb(16, 20, 28),
                preview_bg: Color::Rgb(16, 20, 28),
                surface_bg: Color::Rgb(24, 30, 42),
                header_bg: Color::Rgb(20, 25, 34),
                modal_bg: Color::Rgb(22, 27, 37),
                selected_bg: Color::Rgb(34, 42, 56),
                border: Color::Rgb(68, 78, 96),
                border_focus: Color::Rgb(86, 182, 242),
                text: Color::Rgb(226, 232, 240),
                muted: Color::Rgb(118, 128, 146),
                accent: Color::Rgb(245, 178, 66),
                badge_fg: Color::Rgb(16, 20, 28),
                wait: Color::Rgb(245, 178, 66),
                err: Color::Rgb(235, 87, 87),
                done: Color::Rgb(78, 201, 134),
                work: Color::Rgb(86, 182, 242),
                idle: Color::Rgb(140, 150, 168),
                preview_sel_bg: Color::Rgb(58, 92, 148),
                preview_sel_fg: Color::Rgb(248, 250, 252),
                diff_add_fg: Color::Rgb(166, 232, 192),
                diff_add_bg: Color::Rgb(20, 46, 34),
                diff_add_emphasis_bg: Color::Rgb(34, 82, 56),
                diff_del_fg: Color::Rgb(247, 173, 173),
                diff_del_bg: Color::Rgb(56, 24, 28),
                diff_del_emphasis_bg: Color::Rgb(96, 38, 44),
                diff_hunk_fg: Color::Rgb(126, 196, 248),
                diff_hunk_bg: Color::Rgb(24, 34, 52),
                diff_gutter_fg: Color::Rgb(98, 110, 130),
            },
            ThemeName::TokyoNight => Self {
                name,
                bg: Color::Rgb(26, 27, 38),
                preview_bg: Color::Rgb(26, 27, 38),
                surface_bg: Color::Rgb(36, 40, 59),
                header_bg: Color::Rgb(22, 22, 30),
                modal_bg: Color::Rgb(31, 35, 53),
                selected_bg: Color::Rgb(41, 46, 66),
                border: Color::Rgb(59, 66, 97),
                border_focus: Color::Rgb(122, 162, 247),
                text: Color::Rgb(192, 202, 245),
                muted: Color::Rgb(86, 95, 137),
                accent: Color::Rgb(187, 154, 247),
                badge_fg: Color::Rgb(22, 22, 30),
                wait: Color::Rgb(224, 175, 104),
                err: Color::Rgb(247, 118, 142),
                done: Color::Rgb(158, 206, 106),
                work: Color::Rgb(125, 207, 255),
                idle: Color::Rgb(169, 177, 214),
                preview_sel_bg: Color::Rgb(51, 70, 124),
                preview_sel_fg: Color::Rgb(192, 202, 245),
                diff_add_fg: Color::Rgb(180, 224, 134),
                diff_add_bg: Color::Rgb(32, 48, 42),
                diff_add_emphasis_bg: Color::Rgb(50, 78, 62),
                diff_del_fg: Color::Rgb(255, 158, 174),
                diff_del_bg: Color::Rgb(58, 32, 44),
                diff_del_emphasis_bg: Color::Rgb(96, 46, 62),
                diff_hunk_fg: Color::Rgb(125, 207, 255),
                diff_hunk_bg: Color::Rgb(34, 42, 66),
                diff_gutter_fg: Color::Rgb(86, 95, 137),
            },
            ThemeName::CatppuccinMocha => Self {
                name,
                bg: Color::Rgb(30, 30, 46),
                preview_bg: Color::Rgb(30, 30, 46),
                surface_bg: Color::Rgb(49, 50, 68),
                header_bg: Color::Rgb(24, 24, 37),
                modal_bg: Color::Rgb(24, 24, 37),
                selected_bg: Color::Rgb(69, 71, 90),
                border: Color::Rgb(88, 91, 112),
                border_focus: Color::Rgb(137, 180, 250),
                text: Color::Rgb(205, 214, 244),
                muted: Color::Rgb(127, 132, 156),
                accent: Color::Rgb(203, 166, 247),
                badge_fg: Color::Rgb(17, 17, 27),
                wait: Color::Rgb(249, 226, 175),
                err: Color::Rgb(243, 139, 168),
                done: Color::Rgb(166, 227, 161),
                work: Color::Rgb(137, 220, 235),
                idle: Color::Rgb(166, 173, 200),
                preview_sel_bg: Color::Rgb(88, 91, 112),
                preview_sel_fg: Color::Rgb(205, 214, 244),
                diff_add_fg: Color::Rgb(166, 227, 161),
                diff_add_bg: Color::Rgb(35, 52, 46),
                diff_add_emphasis_bg: Color::Rgb(54, 84, 68),
                diff_del_fg: Color::Rgb(243, 139, 168),
                diff_del_bg: Color::Rgb(60, 34, 46),
                diff_del_emphasis_bg: Color::Rgb(96, 50, 68),
                diff_hunk_fg: Color::Rgb(137, 220, 235),
                diff_hunk_bg: Color::Rgb(38, 44, 66),
                diff_gutter_fg: Color::Rgb(108, 112, 134),
            },
            ThemeName::GruvboxDark => Self {
                name,
                bg: Color::Rgb(40, 40, 40),
                preview_bg: Color::Rgb(40, 40, 40),
                surface_bg: Color::Rgb(60, 56, 54),
                header_bg: Color::Rgb(29, 32, 33),
                modal_bg: Color::Rgb(50, 48, 47),
                selected_bg: Color::Rgb(80, 73, 69),
                border: Color::Rgb(102, 92, 84),
                border_focus: Color::Rgb(131, 165, 152),
                text: Color::Rgb(235, 219, 178),
                muted: Color::Rgb(146, 131, 116),
                accent: Color::Rgb(254, 128, 25),
                badge_fg: Color::Rgb(29, 32, 33),
                wait: Color::Rgb(250, 189, 47),
                err: Color::Rgb(251, 73, 52),
                done: Color::Rgb(184, 187, 38),
                work: Color::Rgb(131, 165, 152),
                idle: Color::Rgb(189, 174, 147),
                preview_sel_bg: Color::Rgb(102, 92, 84),
                preview_sel_fg: Color::Rgb(251, 241, 199),
                diff_add_fg: Color::Rgb(184, 187, 38),
                diff_add_bg: Color::Rgb(46, 54, 34),
                diff_add_emphasis_bg: Color::Rgb(70, 82, 44),
                diff_del_fg: Color::Rgb(251, 73, 52),
                diff_del_bg: Color::Rgb(64, 34, 32),
                diff_del_emphasis_bg: Color::Rgb(102, 48, 44),
                diff_hunk_fg: Color::Rgb(131, 165, 152),
                diff_hunk_bg: Color::Rgb(48, 52, 54),
                diff_gutter_fg: Color::Rgb(124, 111, 100),
            },
            ThemeName::Nord => Self {
                name,
                bg: Color::Rgb(46, 52, 64),
                preview_bg: Color::Rgb(46, 52, 64),
                surface_bg: Color::Rgb(59, 66, 82),
                header_bg: Color::Rgb(36, 41, 51),
                modal_bg: Color::Rgb(59, 66, 82),
                selected_bg: Color::Rgb(67, 76, 94),
                border: Color::Rgb(76, 86, 106),
                border_focus: Color::Rgb(136, 192, 208),
                text: Color::Rgb(236, 239, 244),
                muted: Color::Rgb(129, 142, 165),
                accent: Color::Rgb(136, 192, 208),
                badge_fg: Color::Rgb(46, 52, 64),
                wait: Color::Rgb(235, 203, 139),
                err: Color::Rgb(191, 97, 106),
                done: Color::Rgb(163, 190, 140),
                work: Color::Rgb(129, 161, 193),
                idle: Color::Rgb(216, 222, 233),
                preview_sel_bg: Color::Rgb(76, 86, 106),
                preview_sel_fg: Color::Rgb(236, 239, 244),
                diff_add_fg: Color::Rgb(163, 190, 140),
                diff_add_bg: Color::Rgb(46, 62, 56),
                diff_add_emphasis_bg: Color::Rgb(66, 92, 78),
                diff_del_fg: Color::Rgb(208, 120, 128),
                diff_del_bg: Color::Rgb(68, 46, 54),
                diff_del_emphasis_bg: Color::Rgb(102, 62, 72),
                diff_hunk_fg: Color::Rgb(136, 192, 208),
                diff_hunk_bg: Color::Rgb(54, 64, 82),
                diff_gutter_fg: Color::Rgb(106, 118, 140),
            },
            ThemeName::RosePine => Self {
                name,
                bg: Color::Rgb(25, 23, 36),
                preview_bg: Color::Rgb(25, 23, 36),
                surface_bg: Color::Rgb(31, 29, 46),
                header_bg: Color::Rgb(21, 19, 31),
                modal_bg: Color::Rgb(31, 29, 46),
                selected_bg: Color::Rgb(38, 35, 58),
                border: Color::Rgb(82, 79, 103),
                border_focus: Color::Rgb(196, 167, 231),
                text: Color::Rgb(224, 222, 244),
                muted: Color::Rgb(110, 106, 134),
                accent: Color::Rgb(235, 188, 186),
                badge_fg: Color::Rgb(25, 23, 36),
                wait: Color::Rgb(246, 193, 119),
                err: Color::Rgb(235, 111, 146),
                done: Color::Rgb(156, 207, 216),
                work: Color::Rgb(196, 167, 231),
                idle: Color::Rgb(144, 140, 170),
                preview_sel_bg: Color::Rgb(64, 61, 82),
                preview_sel_fg: Color::Rgb(224, 222, 244),
                diff_add_fg: Color::Rgb(156, 207, 216),
                diff_add_bg: Color::Rgb(34, 48, 56),
                diff_add_emphasis_bg: Color::Rgb(50, 74, 84),
                diff_del_fg: Color::Rgb(235, 111, 146),
                diff_del_bg: Color::Rgb(58, 32, 46),
                diff_del_emphasis_bg: Color::Rgb(92, 46, 66),
                diff_hunk_fg: Color::Rgb(196, 167, 231),
                diff_hunk_bg: Color::Rgb(38, 34, 58),
                diff_gutter_fg: Color::Rgb(110, 106, 134),
            },
        }
    }
}

pub fn adapt_preview_colors(text: &mut Text<'static>, theme: &Theme, mode: PreviewColorMode) {
    if mode == PreviewColorMode::Passthrough {
        return;
    }

    let dominant_bg = detect_dominant_canvas_bg(text);
    let mapped_canvas_bg = if theme.preview_bg == Color::Reset {
        None
    } else {
        Some(theme.preview_bg)
    };
    let mapped_surface_bg = if theme.surface_bg == Color::Reset {
        None
    } else {
        Some(theme.surface_bg)
    };

    for line in &mut text.lines {
        let orig_line_bg = line.style.bg;
        let orig_line_fg = line.style.fg;
        let mut line_has_vivid_bg = false;

        if let Some(bg) = orig_line_bg {
            if bg != Color::Reset {
                if dominant_bg.is_some_and(|dom| color_close(bg, dom)) {
                    line.style.bg = mapped_canvas_bg;
                } else if is_neutral_dark_surface(bg) {
                    line.style.bg = mapped_surface_bg;
                } else {
                    line_has_vivid_bg = true;
                }
            }
        }

        if mode == PreviewColorMode::Theme && !line_has_vivid_bg {
            if let Some(fg) = orig_line_fg {
                if fg != Color::Reset {
                    line.style.fg = Some(remap_fg_to_theme(fg, theme));
                }
            }
        }

        for span in &mut line.spans {
            let eff_bg = span.style.bg.or(orig_line_bg);
            let mut kept_vivid_bg = false;

            if let Some(bg) = eff_bg {
                if bg != Color::Reset {
                    if dominant_bg.is_some_and(|dom| color_close(bg, dom)) {
                        span.style.bg = mapped_canvas_bg;
                    } else if is_neutral_dark_surface(bg) {
                        span.style.bg = mapped_surface_bg;
                    } else {
                        kept_vivid_bg = true;
                    }
                }
            }

            if mode == PreviewColorMode::Theme && !kept_vivid_bg {
                if let Some(fg) = span.style.fg.or(orig_line_fg) {
                    if fg != Color::Reset {
                        span.style.fg = Some(remap_fg_to_theme(fg, theme));
                    }
                }
            }
        }
    }
}

fn detect_dominant_canvas_bg(text: &Text<'_>) -> Option<Color> {
    let mut bg_counts: Vec<(Color, usize)> = Vec::new();
    let mut total_chars: usize = 0;
    let mut total_bg_chars: usize = 0;

    for line in &text.lines {
        for span in &line.spans {
            let count = span.content.chars().count();
            if count == 0 {
                continue;
            }
            total_chars += count;

            let Some(bg) = span.style.bg.or(line.style.bg) else {
                continue;
            };
            if bg == Color::Reset {
                continue;
            }
            total_bg_chars += count;

            if let Some((_, existing)) = bg_counts.iter_mut().find(|(c, _)| *c == bg) {
                *existing += count;
            } else {
                bg_counts.push((bg, count));
            }
        }
    }

    let (dom_bg, dom_count) = bg_counts.into_iter().max_by_key(|&(_, count)| count)?;

    if dom_count == 0 || !is_neutral_canvas_color(dom_bg) {
        return None;
    }

    let dom_scaled = (dom_count as u128) * 100;
    let covers_enough_total = dom_scaled >= (total_chars as u128) * 20;
    let covers_enough_bg = dom_scaled >= (total_bg_chars as u128) * 40;
    if covers_enough_total || covers_enough_bg {
        Some(dom_bg)
    } else {
        None
    }
}

fn is_neutral_canvas_color(color: Color) -> bool {
    match color {
        Color::Black | Color::DarkGray => true,
        Color::Indexed(n) => matches!(n, 0 | 8 | 16 | 232..=241),
        Color::Rgb(r, g, b) => {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let chroma = max - min;
            (chroma <= 32 && max <= 72) || (min >= 210 && chroma <= 24)
        }
        _ => false,
    }
}

fn is_neutral_dark_surface(color: Color) -> bool {
    match color {
        Color::Black => true,
        Color::Indexed(n) => matches!(n, 0 | 16 | 232..=240),
        Color::Rgb(r, g, b) => {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            (max - min) <= 28 && max <= 64
        }
        _ => false,
    }
}

fn color_close(a: Color, b: Color) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            r1.abs_diff(r2) <= 8 && g1.abs_diff(g2) <= 8 && b1.abs_diff(b2) <= 8
        }
        _ => false,
    }
}

fn remap_fg_to_theme(fg: Color, theme: &Theme) -> Color {
    match fg {
        Color::Reset => Color::Reset,
        Color::Black | Color::DarkGray => theme.muted,
        Color::Gray | Color::White => theme.text,
        Color::Red | Color::LightRed => theme.err,
        Color::Green | Color::LightGreen => theme.done,
        Color::Yellow | Color::LightYellow => theme.wait,
        Color::Blue | Color::LightBlue | Color::Cyan | Color::LightCyan => theme.work,
        Color::Magenta | Color::LightMagenta => theme.accent,
        Color::Indexed(idx) => remap_indexed_fg_to_theme(idx, theme),
        Color::Rgb(r, g, b) => remap_rgb_fg_to_theme(r, g, b, theme),
    }
}

fn remap_indexed_fg_to_theme(idx: u8, theme: &Theme) -> Color {
    match idx {
        0 | 8 => theme.muted,
        1 | 9 => theme.err,
        2 | 10 => theme.done,
        3 | 11 => theme.wait,
        4 | 6 | 12 | 14 => theme.work,
        5 | 13 => theme.accent,
        7 | 15 => theme.text,
        16..=231 => {
            let offset = idx - 16;
            let r_idx = offset / 36;
            let g_idx = (offset % 36) / 6;
            let b_idx = offset % 6;
            let to_level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            remap_rgb_fg_to_theme(to_level(r_idx), to_level(g_idx), to_level(b_idx), theme)
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            remap_rgb_fg_to_theme(gray, gray, gray, theme)
        }
    }
}

fn remap_rgb_fg_to_theme(r: u8, g: u8, b: u8, theme: &Theme) -> Color {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;

    if chroma <= 28 {
        let luma = (299u32 * r as u32 + 587u32 * g as u32 + 114u32 * b as u32) / 1000;
        return if luma < 155 { theme.muted } else { theme.text };
    }

    let delta = chroma as f32;
    let mut hue = if max == r {
        60.0 * (((g as f32 - b as f32) / delta).rem_euclid(6.0))
    } else if max == g {
        60.0 * (((b as f32 - r as f32) / delta) + 2.0)
    } else {
        60.0 * (((r as f32 - g as f32) / delta) + 4.0)
    };
    if hue < 0.0 {
        hue += 360.0;
    }

    if !(25.0..335.0).contains(&hue) {
        theme.err
    } else if hue < 75.0 {
        theme.wait
    } else if hue < 165.0 {
        theme.done
    } else if hue < 255.0 {
        theme.work
    } else {
        theme.accent
    }
}
