use eframe::egui::Color32;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
        Self::minimal_light()
    }
}
impl Theme {
    /// Minimal light: clean neutral surfaces, one restrained accent.
    pub fn minimal_light() -> Self {
        Self {
            name: "Minimal Light".into(),
            background: "#FAFAFA".into(),
            panel: "#F0F0F0".into(),
            text: "#1A1A1A".into(),
            muted: "#8A8A8A".into(),
            accent: "#3B82C4".into(),
            safe: "#3E9B6B".into(),
            warn: "#D97706".into(),
            crit: "#DC2626".into(),
            bar_background: "#E4E4E4".into(),
            corner_radius: 6.0,
            row_height: 28.0,
            spacing: 8.0,
            font_size: 13.0,
            title_size: 15.0,
        }
    }
    /// Minimal dark: same rhythm, neutral dark surfaces.
    pub fn minimal_dark() -> Self {
        Self {
            name: "Minimal Dark".into(),
            background: "#161616".into(),
            panel: "#1F1F1F".into(),
            text: "#EDEDED".into(),
            muted: "#8F8F8F".into(),
            accent: "#5EA3D8".into(),
            safe: "#4CAF7D".into(),
            warn: "#E0A13E".into(),
            crit: "#E5534B".into(),
            bar_background: "#2C2C2C".into(),
            ..Self::minimal_light()
        }
    }
    /// Placeholder resolved per-frame against the OS theme in the app.
    pub fn minimal_system() -> Self {
        Self {
            name: "Minimal System".into(),
            ..Self::minimal_light()
        }
    }
    pub fn builtins() -> Vec<Self> {
        vec![
            Self::minimal_system(),
            Self::minimal_light(),
            Self::minimal_dark(),
        ]
    }
    /// Map any legacy/custom theme onto the minimal design: keep its name,
    /// its light/dark character and its accent colour; everything else
    /// becomes the neutral minimal palette so old gaudy themes cannot
    /// break the new look.
    pub fn minimalized(&self) -> Self {
        let bg = parse_color(&self.background);
        let luminance =
            (0.2126 * bg.r() as f32 + 0.7152 * bg.g() as f32 + 0.0722 * bg.b() as f32) / 255.0;
        let mut theme = if luminance < 0.5 {
            Self::minimal_dark()
        } else {
            Self::minimal_light()
        };
        theme.name = self.name.clone();
        if self.accent.starts_with('#') {
            theme.accent = self.accent.clone();
        }
        theme
    }
    /// Load bundled/legacy themes from `dir`, mapped onto the minimal
    /// design (name, light/dark character and accent kept).
    pub fn load_dir(dir: &Path) -> Vec<Self> {
        Self::load_dir_mapped(dir, true)
    }
    /// Load the user's own saved themes (the config directory the
    /// theme editor writes to) verbatim. Minimalizing those too made
    /// the editor a dead end: muted/safe/warn/crit/bar colours and
    /// the radius/row-height/font sliders were discarded on the next
    /// start, so a theme the user explicitly edited and saved never
    /// survived a restart. Only bundled/legacy themes are mapped;
    /// a theme the user saved is honoured as saved (numeric fields
    /// still sanitized so a hand-edited file cannot break layout).
    pub fn load_user_dir(dir: &Path) -> Vec<Self> {
        Self::load_dir_mapped(dir, false)
    }
    fn load_dir_mapped(dir: &Path, minimalize: bool) -> Vec<Self> {
        let mut themes = Self::builtins();
        if let Ok(entries) = std::fs::read_dir(dir) {
            // Sort for a stable winner when two files declare the
            // same theme name; read_dir order is filesystem-dependent.
            let mut paths: Vec<_> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
                .collect();
            paths.sort();
            for path in paths {
                if let Ok(text) = std::fs::read_to_string(&path)
                    && let Some(theme) = Self::from_json(&text)
                {
                    let theme = if minimalize {
                        theme.minimalized()
                    } else {
                        theme.sanitized()
                    };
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
    /// Clamp the numeric layout fields to ranges the UI can render,
    /// replacing non-finite values with the defaults (`f32::clamp`
    /// passes NaN through, and a NaN row height/font size would
    /// poison window geometry and text layout every frame).
    fn sanitized(mut self) -> Self {
        let defaults = Self::minimal_light();
        let sane = |value: f32, default: f32, lo: f32, hi: f32| {
            if value.is_finite() {
                value.clamp(lo, hi)
            } else {
                default
            }
        };
        self.corner_radius = sane(self.corner_radius, defaults.corner_radius, 0.0, 28.0);
        self.row_height = sane(self.row_height, defaults.row_height, 16.0, 80.0);
        self.spacing = sane(self.spacing, defaults.spacing, 0.0, 32.0);
        self.font_size = sane(self.font_size, defaults.font_size, 8.0, 32.0);
        self.title_size = sane(self.title_size, defaults.title_size, 8.0, 48.0);
        self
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
        let mut theme = Self::minimal_light();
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
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::util::write_file_atomically(&path, text.as_bytes()).map_err(|e| e.to_string())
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
/// Parse a `#RRGGBB` / `#RRGGBBAA` colour (CSS `#RGB` / `#RGBA`
/// shorthand also accepted). Anything else falls back to white.
///
/// The previous implementation sliced the string at fixed byte
/// offsets, so a malformed colour whose byte length happened to be
/// 6 or 8 but contained a multi-byte character (e.g. an accent
/// typed or hand-edited as `#aéabc`) panicked on a non-char-boundary
/// slice — every frame, since the accent is parsed while drawing.
/// Non-hex digits also silently became 0, turning a typo'd accent
/// black instead of falling back. Validate the whole string first;
/// only then is byte slicing safe (all-ASCII hex).
pub fn parse_color(value: &str) -> Color32 {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Color32::WHITE;
    }
    let pair = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0);
    let nibble = |i: usize| {
        let v = (hex.as_bytes()[i] as char).to_digit(16).unwrap_or(0) as u8;
        v * 17
    };
    match hex.len() {
        3 => Color32::from_rgb(nibble(0), nibble(1), nibble(2)),
        4 => Color32::from_rgba_unmultiplied(nibble(0), nibble(1), nibble(2), nibble(3)),
        6 => Color32::from_rgb(pair(0), pair(2), pair(4)),
        8 => Color32::from_rgba_unmultiplied(pair(0), pair(2), pair(4), pair(6)),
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
    fn malformed_colors_fall_back_instead_of_panicking() {
        // Byte length 6 with a multi-byte char: fixed-offset slicing
        // used to panic on a non-char-boundary.
        assert_eq!(parse_color("#aéabc"), Color32::WHITE);
        assert_eq!(parse_color("#éééé"), Color32::WHITE);
        // Non-hex digits used to become 0 (a typo'd accent turned
        // black); the whole colour now falls back.
        assert_eq!(parse_color("#GGGGGG"), Color32::WHITE);
        assert_eq!(parse_color("#12x456"), Color32::WHITE);
        assert_eq!(parse_color(""), Color32::WHITE);
        assert_eq!(parse_color("#12345"), Color32::WHITE);
        // Valid forms keep parsing, shorthand included.
        assert_eq!(parse_color("#112233"), Color32::from_rgb(0x11, 0x22, 0x33));
        assert_eq!(parse_color("112233"), Color32::from_rgb(0x11, 0x22, 0x33));
        assert_eq!(parse_color("#abc"), Color32::from_rgb(0xAA, 0xBB, 0xCC));
        assert_eq!(parse_color("#abcd").a(), 0xDD);
    }
    #[test]
    fn color_parse() {
        assert_eq!(parse_color("#11223344").a(), 0x44);
        assert_eq!(Theme::builtins().len(), 3);
        // Legacy themes keep name + accent but adopt the minimal palette.
        let legacy =
            Theme::from_json(r##"{"name":"Old","background":"#2A1230","accent":"#FB7185"}"##)
                .unwrap()
                .minimalized();
        assert_eq!(legacy.name, "Old");
        assert_eq!(legacy.accent, "#FB7185");
        assert_eq!(legacy.background, Theme::minimal_dark().background);
    }
    #[test]
    fn user_saved_themes_load_verbatim_bundled_themes_minimalize() {
        let dir = std::env::temp_dir().join(format!("rm-theme-load-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A theme as the editor saves it, with non-default muted/warn
        // colours and layout numbers, plus a hand-edited NaN font size
        // (serde_json cannot write NaN, so use an out-of-range value
        // and a huge row height instead).
        std::fs::write(
            dir.join("mine.json"),
            r##"{"name":"Mine","background":"#101418","panel":"#1B2129","text":"#E8EDF2","muted":"#7D8A99","accent":"#4CC2FF","safe":"#3FB68B","warn":"#E0A13E","crit":"#E5534B","bar_background":"#2A323C","corner_radius":12.0,"row_height":999.0,"spacing":8.0,"font_size":16.0,"title_size":18.0}"##,
        )
        .unwrap();
        let user = Theme::load_user_dir(&dir)
            .into_iter()
            .find(|t| t.name == "Mine")
            .unwrap();
        assert_eq!(user.muted, "#7D8A99");
        assert_eq!(user.warn, "#E0A13E");
        assert_eq!(user.corner_radius, 12.0);
        assert_eq!(user.font_size, 16.0);
        // Out-of-range layout numbers are clamped, not honoured raw.
        assert_eq!(user.row_height, 80.0);
        // The same file through the bundled path is still mapped onto
        // the minimal palette: only name, light/dark and accent stay.
        let bundled = Theme::load_dir(&dir)
            .into_iter()
            .find(|t| t.name == "Mine")
            .unwrap();
        assert_eq!(bundled.accent, "#4CC2FF");
        assert_eq!(bundled.muted, Theme::minimal_dark().muted);
        assert_eq!(bundled.corner_radius, Theme::minimal_dark().corner_radius);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
