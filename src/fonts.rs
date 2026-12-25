//! System CJK font loading.
//!
//! egui's bundled fonts contain no CJK glyphs, so Chinese/Japanese/Korean
//! text renders as tofu boxes. We load a system CJK font at startup and
//! install it as the primary proportional font and a monospace fallback.
//! The font file itself is never bundled with the app (size and licensing);
//! if no candidate exists we simply keep egui's defaults.

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use std::path::PathBuf;
use std::sync::Arc;

const CJK_FONT_NAME: &str = "system-cjk";

/// Candidate system font files, in priority order per platform.
///
/// Single-face files (`.ttf`/`.otf`) are preferred where they look as good,
/// but `.ttc` collections are supported by epaint via the face index, so
/// Microsoft YaHei (the nicest Windows UI CJK font) stays first on Windows.
fn candidates() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        let fonts_dir = std::env::var_os("WINDIR")
            .map(|windir| PathBuf::from(windir).join("Fonts"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
        for name in [
            "msyh.ttc",   // Microsoft YaHei
            "msyhbd.ttc", // Microsoft YaHei Bold
            "simhei.ttf", // SimHei
            "Deng.ttf",   // DengXian
            "simsun.ttc", // SimSun
            "msjh.ttc",   // Microsoft JhengHei (Traditional)
            "msgothic.ttc",
            "malgun.ttf", // Malgun Gothic (Korean)
        ] {
            paths.push(fonts_dir.join(name));
        }
    } else if cfg!(target_os = "macos") {
        for path in [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/Library/Fonts/Arial Unicode.ttf",
        ] {
            paths.push(PathBuf::from(path));
        }
    } else {
        for path in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/arphic/uming.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            paths.push(PathBuf::from(path));
        }
    }
    paths
}

/// TrueType/OpenType magic numbers, including the `ttcf` collection header.
fn looks_like_font(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some([0x00, 0x01, 0x00, 0x00]) // TrueType
            | Some(b"OTTO") // OpenType/CFF
            | Some(b"true") // legacy Mac TrueType
            | Some(b"ttcf") // TrueType Collection
    )
}

/// Load the first usable system CJK font and install it into egui.
///
/// Returns the path that was loaded, or `None` when no candidate was usable
/// (the app then keeps egui's default fonts instead of crashing).
pub fn install_cjk_font(ctx: &Context) -> Option<PathBuf> {
    for path in candidates() {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.len() < 1024 || !looks_like_font(&bytes) {
            continue;
        }
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            CJK_FONT_NAME.to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        // Primary for proportional text so CJK renders in the system font,
        // fallback for monospace so numbers keep tabular alignment while
        // CJK labels still render.
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, CJK_FONT_NAME.to_owned());
        }
        if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
            family.push(CJK_FONT_NAME.to_owned());
        }
        ctx.set_fonts(fonts);
        return Some(path);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_magic_detection() {
        assert!(looks_like_font(&[0x00, 0x01, 0x00, 0x00, 0x00]));
        assert!(looks_like_font(b"OTTOxxxx"));
        assert!(looks_like_font(b"ttcfxxxx"));
        assert!(!looks_like_font(b"NOPE"));
        assert!(!looks_like_font(&[]));
    }

    #[test]
    fn candidates_are_nonempty() {
        assert!(!candidates().is_empty());
    }
}
