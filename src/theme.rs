use eframe::egui::Color32;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    pub background: String,
    pub panel: String,
    pub text: String,
    pub muted: String,
    pub accent: String,
    pub safe: String,
    pub warn: String,
    pub crit: String,
    pub bar_background: String,
    pub corner_radius: f32,
    pub row_height: f32,
    pub spacing: f32,
    pub font_size: f32,
    pub title_size: f32,
}
impl Default for Theme {
    fn default() -> Self {
        Self::midnight()
    }
}
impl Theme {
    pub fn midnight() -> Self {
        Self {
            name: "Midnight Glass".into(),
            background: "#111827E6".into(),
            panel: "#1F2937CC".into(),
            text: "#F9FAFB".into(),
            muted: "#9CA3AF".into(),
            accent: "#38BDF8".into(),
            safe: "#22C55E".into(),
            warn: "#F59E0B".into(),
            crit: "#EF4444".into(),
            bar_background: "#374151".into(),
            corner_radius: 12.0,
            row_height: 34.0,
            spacing: 8.0,
            font_size: 13.0,
            title_size: 17.0,
        }
    }
    pub fn builtins() -> Vec<Self> {
        vec![
            Self::midnight(),
            Self {
                name: "Arctic Light".into(),
                background: "#F8FAFCF2".into(),
                panel: "#FFFFFFE6".into(),
                text: "#0F172A".into(),
                muted: "#64748B".into(),
                accent: "#0284C7".into(),
                safe: "#16A34A".into(),
                warn: "#D97706".into(),
                crit: "#DC2626".into(),
                bar_background: "#E2E8F0".into(),
                ..Self::midnight()
            },
            Self {
                name: "Terminal Green".into(),
                background: "#020617F0".into(),
                panel: "#052E16CC".into(),
                text: "#BBF7D0".into(),
                muted: "#4ADE80".into(),
                accent: "#22C55E".into(),
                safe: "#22C55E".into(),
                warn: "#EAB308".into(),
                crit: "#F87171".into(),
                bar_background: "#14532D".into(),
                corner_radius: 4.0,
                ..Self::midnight()
            },
            Self {
                name: "Sunset Compact".into(),
                background: "#2A1230E8".into(),
                panel: "#431407CC".into(),
                text: "#FFF7ED".into(),
                muted: "#FDBA74".into(),
                accent: "#FB7185".into(),
                safe: "#34D399".into(),
                warn: "#FBBF24".into(),
                crit: "#F43F5E".into(),
                bar_background: "#7C2D12".into(),
                corner_radius: 16.0,
                row_height: 30.0,
                ..Self::midnight()
            },
        ]
    }
    pub fn load_dir(dir: &Path) -> Vec<Self> {
        let mut themes = Self::builtins();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("json")
                    && let Ok(text) = std::fs::read_to_string(&path)
                    && let Some(theme) = Self::from_json(&text)
                {
                    if let Some(existing) = themes.iter_mut().find(|t| t.name == theme.name) {
                        *existing = theme;
                    } else {
                        themes.push(theme);
                    }
                }
            }
        }
        themes
    }
    pub fn from_json(text: &str) -> Option<Self> {
        if let Ok(theme) = serde_json::from_str::<Self>(text) {
            // Flat schema used by the in-app editor.
            if theme.background.starts_with('#') {
                return Some(theme);
            }
        }
        // Nested schema used by bundled asset themes.
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let get = |path: &[&str]| {
            let mut cur = &v;
            for key in path {
                cur = cur.get(*key)?;
            }
            cur.as_str().map(|s| s.to_string())
        };
        let num = |path: &[&str], fallback: f32| {
            let mut cur = &v;
            for key in path {
                match cur.get(*key) {
                    Some(next) => cur = next,
                    None => return fallback,
                }
            }
            cur.as_f64().map(|n| n as f32).unwrap_or(fallback)
        };
        let mut theme = Self::midnight();
        theme.name = get(&["name"])?;
        theme.background = get(&["colors", "background"]).unwrap_or(theme.background);
        theme.panel = get(&["colors", "surface"]).unwrap_or(theme.panel);
        theme.text = get(&["colors", "textPrimary"]).unwrap_or(theme.text);
        theme.muted = get(&["colors", "textMuted"]).unwrap_or(theme.muted);
        theme.accent = get(&["colors", "accent"]).unwrap_or(theme.accent);
        theme.safe = get(&["colors", "success"]).unwrap_or(theme.safe);
        theme.warn = get(&["colors", "warning"]).unwrap_or(theme.warn);
        theme.crit = get(&["colors", "danger"]).unwrap_or(theme.crit);
        theme.bar_background = get(&["colors", "border"]).unwrap_or(theme.bar_background);
        theme.corner_radius = num(&["layout", "cornerRadiusPx"], theme.corner_radius);
        theme.spacing = num(&["layout", "gapPx"], theme.spacing);
        theme.font_size = num(&["typography", "baseSizePx"], theme.font_size);
        theme.title_size = num(&["typography", "titleSizePx"], theme.title_size);
        Some(theme)
    }
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!(
            "{}.json",
            crate::util::sanitize_filename(&self.name)
        ));
        std::fs::write(
            path,
            serde_json::to_string_pretty(self).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
    pub fn bg(&self) -> Color32 {
        parse_color(&self.background)
    }
    pub fn panel_color(&self) -> Color32 {
        parse_color(&self.panel)
    }
    pub fn text_color(&self) -> Color32 {
        parse_color(&self.text)
    }
    pub fn muted_color(&self) -> Color32 {
        parse_color(&self.muted)
    }
    pub fn accent_color(&self) -> Color32 {
        parse_color(&self.accent)
    }
    pub fn safe_color(&self) -> Color32 {
        parse_color(&self.safe)
    }
    pub fn warn_color(&self) -> Color32 {
        parse_color(&self.warn)
    }
    pub fn crit_color(&self) -> Color32 {
        parse_color(&self.crit)
    }
    pub fn bar_bg(&self) -> Color32 {
        parse_color(&self.bar_background)
    }
}
pub fn parse_color(value: &str) -> Color32 {
    let hex = value.trim().trim_start_matches('#');
    let parse = |s: &str| u8::from_str_radix(s, 16).unwrap_or(0);
    match hex.len() {
        6 => Color32::from_rgb(parse(&hex[0..2]), parse(&hex[2..4]), parse(&hex[4..6])),
        8 => Color32::from_rgba_unmultiplied(
            parse(&hex[0..2]),
            parse(&hex[2..4]),
            parse(&hex[4..6]),
            parse(&hex[6..8]),
        ),
        _ => Color32::WHITE,
    }
}
pub fn color_to_hex(c: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}{:02X}", c.r(), c.g(), c.b(), c.a())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_parse() {
        assert_eq!(parse_color("#11223344").a(), 0x44);
        assert_eq!(Theme::builtins().len(), 4);
    }
}
