//! Global hotkey to show/hide the panel (Windows `RegisterHotKey`).
//!
//! The combination is configured as text (e.g. `Ctrl+Alt+M`) in settings.
//! Parsing is platform-independent and unit-tested; registration runs on a
//! dedicated thread with its own message loop, because `RegisterHotKey`
//! with a null window posts `WM_HOTKEY` to the registering thread's queue.
//! A failed registration (combination already owned by another app) is
//! reported as an event instead of failing startup: the tray icon remains
//! the fallback way to show the panel.

#[cfg(windows)]
use std::sync::mpsc;

// Values match the Win32 `MOD_*` flags so they can be passed through as-is.
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub spec: HotkeySpec,
    /// Normalized label, e.g. `Ctrl+Alt+M`.
    pub label: String,
}

/// Parse `Ctrl+Alt+M`-style text. At least one modifier is required so a
/// plain key is never hijacked system-wide.
pub fn parse_hotkey(input: &str) -> Result<ParsedHotkey, String> {
    let mut modifiers = 0u32;
    let mut key: Option<(u32, String)> = None;
    for part in input.split('+') {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("empty part in hotkey {input:?}"));
        }
        let lower = token.to_ascii_lowercase();
        let modifier = match lower.as_str() {
            "ctrl" | "control" => Some((MOD_CONTROL, "Ctrl")),
            "alt" => Some((MOD_ALT, "Alt")),
            "shift" => Some((MOD_SHIFT, "Shift")),
            "win" | "windows" | "meta" | "super" => Some((MOD_WIN, "Win")),
            _ => None,
        };
        if let Some((flag, _)) = modifier {
            if modifiers & flag != 0 {
                return Err(format!("duplicate modifier {token:?} in hotkey {input:?}"));
            }
            modifiers |= flag;
            continue;
        }
        if key.is_some() {
            return Err(format!("more than one key in hotkey {input:?}"));
        }
        key = Some(parse_key(token).ok_or_else(|| format!("unknown key {token:?}"))?);
    }
    if modifiers == 0 {
        return Err("hotkey needs at least one modifier (Ctrl/Alt/Shift/Win)".into());
    }
    let (vk, key_label) = key.ok_or_else(|| format!("no key in hotkey {input:?}"))?;
    let mut parts: Vec<&str> = Vec::new();
    // Canonical order regardless of how the user typed it.
    for (flag, name) in [
        (MOD_CONTROL, "Ctrl"),
        (MOD_ALT, "Alt"),
        (MOD_SHIFT, "Shift"),
        (MOD_WIN, "Win"),
    ] {
        if modifiers & flag != 0 {
            parts.push(name);
        }
    }
    Ok(ParsedHotkey {
        spec: HotkeySpec { modifiers, vk },
        label: format!("{}+{key_label}", parts.join("+")),
    })
}

fn parse_key(token: &str) -> Option<(u32, String)> {
    let upper = token.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    if bytes.len() == 1 {
        let b = bytes[0];
        // VK codes for letters/digits equal their ASCII codes.
        if b.is_ascii_alphanumeric() {
            return Some((b as u32, upper));
        }
        let vk = match b {
            b'`' => 0xC0,  // VK_OEM_3
            b'-' => 0xBD,  // VK_OEM_MINUS
            b'=' => 0xBB,  // VK_OEM_PLUS
            b'[' => 0xDB,  // VK_OEM_4
            b']' => 0xDD,  // VK_OEM_6
            b'\\' => 0xDC, // VK_OEM_5
            b';' => 0xBA,  // VK_OEM_1
            b'\'' => 0xDE, // VK_OEM_7
            b',' => 0xBC,  // VK_OEM_COMMA
            b'.' => 0xBE,  // VK_OEM_PERIOD
            b'/' => 0xBF,  // VK_OEM_2
            _ => return None,
        };
        return Some((vk, upper));
    }
    // Named keys are matched with spaces, underscores and hyphens
    // removed, so `Page Down`, `page-down` and `PageDown` are one
    // key. The single-character punctuation forms above stay
    // first: `-` alone is the minus key, not a separator.
    let name: String = upper
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    if let Some(rest) = name.strip_prefix('F')
        && let Ok(n) = rest.parse::<u32>()
        && (1..=24).contains(&n)
    {
        return Some((0x70 + n - 1, name)); // VK_F1..=VK_F24
    }
    // Numpad digits: `Numpad0`..=`Numpad9`, also spelled `Num0`..
    for prefix in ["NUMPAD", "NUM"] {
        if let Some(rest) = name.strip_prefix(prefix)
            && rest.len() == 1
            && let Some(digit) = rest.chars().next().and_then(|c| c.to_digit(10))
        {
            return Some((0x60 + digit, format!("Numpad{digit}"))); // VK_NUMPAD0..=9
        }
    }
    let (vk, label) = match name.as_str() {
        "SPACE" => (0x20, "Space"),
        "TAB" => (0x09, "Tab"),
        "ENTER" | "RETURN" => (0x0D, "Enter"),
        "ESC" | "ESCAPE" => (0x1B, "Esc"),
        "HOME" => (0x24, "Home"),
        "END" => (0x23, "End"),
        "PAGEUP" | "PGUP" => (0x21, "PageUp"),
        "PAGEDOWN" | "PGDN" => (0x22, "PageDown"),
        "INSERT" | "INS" => (0x2D, "Insert"),
        "DELETE" | "DEL" => (0x2E, "Delete"),
        "LEFT" => (0x25, "Left"),
        "UP" => (0x26, "Up"),
        "RIGHT" => (0x27, "Right"),
        "DOWN" => (0x28, "Down"),
        "BACKTICK" | "GRAVE" => (0xC0, "`"),
        // Keys with no single-character spelling in a `+`-joined
        // combination — above all `Plus` itself, which cannot be
        // typed as `Ctrl+Alt++` — plus the editing/lock keys a
        // user names in words. These used to be rejected as
        // unknown, so e.g. `Ctrl+Alt+Backspace` in Settings left
        // the hotkey invalid with no hint which part was wrong.
        "BACKSPACE" => (0x08, "Backspace"),
        "PAUSE" => (0x13, "Pause"),
        "CAPSLOCK" | "CAPITAL" => (0x14, "CapsLock"),
        "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => (0x2C, "PrintScreen"),
        "MENU" | "APPS" => (0x5D, "Menu"),
        "NUMLOCK" => (0x90, "NumLock"),
        "SCROLLLOCK" | "SCROLL" => (0x91, "ScrollLock"),
        "PLUS" => (0xBB, "Plus"),             // VK_OEM_PLUS
        "MINUS" => (0xBD, "Minus"),           // VK_OEM_MINUS
        "COMMA" => (0xBC, "Comma"),           // VK_OEM_COMMA
        "PERIOD" | "DOT" => (0xBE, "Period"), // VK_OEM_PERIOD
        "SEMICOLON" => (0xBA, "Semicolon"),   // VK_OEM_1
        "SLASH" => (0xBF, "Slash"),           // VK_OEM_2
        "LEFTBRACKET" | "OPENBRACKET" => (0xDB, "LeftBracket"), // VK_OEM_4
        "BACKSLASH" => (0xDC, "Backslash"),   // VK_OEM_5
        "RIGHTBRACKET" | "CLOSEBRACKET" => (0xDD, "RightBracket"), // VK_OEM_6
        "APOSTROPHE" | "QUOTE" => (0xDE, "Apostrophe"), // VK_OEM_7
        "NUMPADMULTIPLY" | "MULTIPLY" => (0x6A, "NumpadMultiply"),
        "NUMPADADD" | "NUMPADPLUS" => (0x6B, "NumpadAdd"),
        "NUMPADSUBTRACT" | "NUMPADMINUS" => (0x6D, "NumpadSubtract"),
        "NUMPADDECIMAL" | "DECIMAL" => (0x6E, "NumpadDecimal"),
        "NUMPADDIVIDE" | "DIVIDE" => (0x6F, "NumpadDivide"),
        _ => return None,
    };
    Some((vk, label.into()))
}

#[derive(Clone, Debug)]
pub enum HotkeyEvent {
    Pressed,
    /// Registration succeeded; carries the normalized label.
    Registered(String),
    /// Registration failed (e.g. another app owns the combination).
    Failed(String),
}

/// Handle to the registration thread. Dropping or `stop()` unregisters.
#[cfg(windows)]
pub struct HotkeyHandle {
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl HotkeyHandle {
    pub fn stop(mut self) {
        self.shutdown();
    }
    fn shutdown(&mut self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        if let Some(join) = self.join.take() {
            // SAFETY: posting WM_QUIT to our own message-loop thread; if it
            // already exited (registration failure) the call just fails.
            let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = join.join();
        }
    }
}

#[cfg(windows)]
impl Drop for HotkeyHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Register `parsed` on a dedicated message-loop thread. `wake` is called
/// after every event is queued so a hidden window still repaints and can
/// react (the egui repaint timer does not run while invisible).
#[cfg(windows)]
pub fn spawn(
    parsed: ParsedHotkey,
    tx: mpsc::Sender<HotkeyEvent>,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
) -> HotkeyHandle {
    let (tid_tx, tid_rx) = mpsc::channel::<u32>();
    let join = std::thread::spawn(move || {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
        };
        use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

        // SAFETY: plain Win32 calls on this thread; the message loop below
        // is the documented way to receive WM_HOTKEY for a null window.
        let thread_id = unsafe { GetCurrentThreadId() };
        let _ = tid_tx.send(thread_id);
        const HOTKEY_ID: i32 = 1;
        let modifiers = HOT_KEY_MODIFIERS(parsed.spec.modifiers | MOD_NOREPEAT.0);
        match unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, parsed.spec.vk) } {
            Ok(()) => {
                let _ = tx.send(HotkeyEvent::Registered(parsed.label.clone()));
                wake();
            }
            Err(e) => {
                let _ = tx.send(HotkeyEvent::Failed(format!(
                    "hotkey {} unavailable (already in use?): {e}",
                    parsed.label
                )));
                wake();
                return;
            }
        }
        loop {
            let mut msg = MSG::default();
            let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if result.0 <= 0 {
                break; // WM_QUIT (0) or error (-1)
            }
            if msg.message == WM_HOTKEY {
                if tx.send(HotkeyEvent::Pressed).is_err() {
                    break;
                }
                wake();
            }
        }
        let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID) };
    });
    let thread_id = tid_rx.recv().unwrap_or(0);
    HotkeyHandle {
        thread_id,
        join: Some(join),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_combination() {
        let parsed = parse_hotkey("Ctrl+Alt+M").unwrap();
        assert_eq!(parsed.spec.modifiers, MOD_CONTROL | MOD_ALT);
        assert_eq!(parsed.spec.vk, b'M' as u32);
        assert_eq!(parsed.label, "Ctrl+Alt+M");
    }

    #[test]
    fn normalizes_case_order_and_spacing() {
        let parsed = parse_hotkey(" alt + shift + f9 ").unwrap();
        assert_eq!(parsed.label, "Alt+Shift+F9");
        assert_eq!(parsed.spec.vk, 0x70 + 8);
        let parsed = parse_hotkey("win+`").unwrap();
        assert_eq!(parsed.label, "Win+`");
        assert_eq!(parsed.spec.vk, 0xC0);
    }

    #[test]
    fn parses_named_keys() {
        // Keys named in words: `Plus` cannot be typed in a
        // `+`-joined combination at all, and Backspace / CapsLock /
        // PrintScreen / numpad keys have no punctuation spelling.
        for (input, vk, label) in [
            ("Ctrl+Alt+Backspace", 0x08, "Ctrl+Alt+Backspace"),
            ("Ctrl+Alt+Plus", 0xBB, "Ctrl+Alt+Plus"),
            ("Ctrl+Minus", 0xBD, "Ctrl+Minus"),
            ("Alt+PrintScreen", 0x2C, "Alt+PrintScreen"),
            ("Ctrl+CapsLock", 0x14, "Ctrl+CapsLock"),
            ("Ctrl+Numpad0", 0x60, "Ctrl+Numpad0"),
            ("Ctrl+Num9", 0x69, "Ctrl+Numpad9"),
            ("Ctrl+NumpadAdd", 0x6B, "Ctrl+NumpadAdd"),
            // Spaced / hyphenated spellings are the same key, and
            // `Windows` names the Win modifier.
            ("Ctrl+Page Down", 0x22, "Ctrl+PageDown"),
            ("ctrl+page-down", 0x22, "Ctrl+PageDown"),
            ("Windows+Alt+M", b'M' as u32, "Alt+Win+M"),
            // The punctuation form still wins for `-` itself.
            ("Ctrl+-", 0xBD, "Ctrl+-"),
        ] {
            let parsed = parse_hotkey(input).unwrap();
            assert_eq!(parsed.spec.vk, vk, "{input}");
            assert_eq!(parsed.label, label, "{input}");
        }
        // A separator-only token is still not a key.
        assert!(parse_hotkey("Ctrl+--").is_err());
        assert!(parse_hotkey("Ctrl+Numpad").is_err());
    }

    #[test]
    fn rejects_unsafe_or_invalid_combinations() {
        // No modifier would hijack the key system-wide.
        assert!(parse_hotkey("M").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Ctrl+Alt").is_err());
        assert!(parse_hotkey("Ctrl+Ctrl+M").is_err());
        assert!(parse_hotkey("Ctrl+M+N").is_err());
        assert!(parse_hotkey("Ctrl+Banana").is_err());
        assert!(parse_hotkey("").is_err());
    }
}
