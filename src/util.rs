/// TLS configuration for every outbound HTTPS request.
///
/// ureq defaults to the Rustls provider, but this crate only enables the
/// native-tls feature (smaller binary, OS certificate store). Without
/// explicitly selecting NativeTls, every HTTPS call panics at runtime
/// with "provider is Rustls but feature is not enabled".
pub fn tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .build()
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
pub fn format_rate(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec < 0.0 {
        return "—".into();
    }
    format!("{}/s", format_bytes(bytes_per_sec.round() as u64))
}
pub fn format_duration(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}
pub fn opt_f32(v: Option<f32>, digits: usize) -> String {
    v.map(|x| format!("{x:.digits$}"))
        .unwrap_or_else(|| "—".into())
}
pub fn clamp_percent(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 100.0)
    } else {
        0.0
    }
}
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    // The length difference must not be truncated: folding it into a
    // u8 made lengths differing by a multiple of 256 compare equal
    // when the extra bytes were NUL, so the web token check accepted
    // `<token>` followed by 256 percent-decoded `%00` bytes.
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as usize;
    }
    diff == 0
}
/// Read a text file holding at most `max_bytes` in memory.
///
/// The state/asset loaders used `read_to_string`, which loads the
/// whole file before any size check can run: a `history.json` a log
/// got appended to, a multi-gigabyte JSON dropped into the plugins
/// folder, or a theme/language file replaced by the wrong file
/// entirely was allocated in full at startup (and again on every
/// plugin reload) before the parser could reject it. Reading at
/// most `max_bytes + 1` proves oversize without ever holding more
/// than the cap. Oversize and invalid UTF-8 both surface as
/// `InvalidData`, so existing callers keep their behaviour: the
/// settings/history loaders preserve the file aside as `.corrupt`
/// and fall back to defaults, theme/language loaders skip the file,
/// and the plugin loader reports it in the load-error list. A
/// missing file still reports `NotFound`.
pub fn read_text_file_bounded(path: &std::path::Path, max_bytes: u64) -> std::io::Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes} byte limit"),
        ));
    }
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Parse a JSON document into a `Value` for the entry-by-entry
/// loaders (settings, history, themes, language packs, the sensor
/// bridge) and plugin JSON responses. One overflow number (`1e999`, valid JSON) anywhere in
/// the document made the `Value` parse itself fail ("number out
/// of range") before any per-entry degrade could run, so the whole
/// file counted as corrupt / unusable and everything reset or went
/// unavailable because of one impossible value — even in a field
/// nobody reads. On a failed parse, retry once with overflow
/// literals replaced by `null`: an optional field becomes
/// unavailable, a plain field drops its entry alone, and the rest
/// loads. A document that still does not parse is corrupt as
/// before (`None`).
pub fn parse_json_value(text: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .or_else(|| {
            let neutralized = neutralize_overflow_numbers(text)?;
            serde_json::from_str::<serde_json::Value>(&neutralized).ok()
        })
}

/// Replace JSON number literals that overflow `f64` (`1e999`,
/// `-1e999`) with `null`, returning `None` when there are none.
/// Only literals outside strings are touched, and only ones that
/// scan as a complete JSON number — anything else is left for the
/// real parser to reject as corrupt.
fn neutralize_overflow_numbers(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut replaced = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                // Copy the string verbatim, honouring escapes so
                // a `\"` does not end it early.
                let start = i;
                i += 1;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                out.push_str(&text[start..i.min(text.len())]);
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                if bytes[i] == b'-' {
                    i += 1;
                }
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let literal = &text[start..i];
                if literal.parse::<f64>().is_ok_and(|v| !v.is_finite()) {
                    out.push_str("null");
                    replaced = true;
                } else {
                    out.push_str(literal);
                }
            }
            _ => {
                // Copy one UTF-8 char, not one byte.
                let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[i..i + ch_len]);
                i += ch_len;
            }
        }
    }
    replaced.then_some(out)
}
/// Move an unparseable state file aside instead of letting the next
/// save overwrite it. A truncated or hand-edited `settings.json` /
/// `history.json` used to load as defaults and then be destroyed by
/// the first save (settings are re-saved on startup), taking alert
/// rules, metric layout and 7 days of history with it. The original
/// bytes are kept next to the file as `<name>.corrupt` (then
/// `-1`, `-2`, … on collision) so the user can recover them by hand.
/// Returns the path the file was moved to, or `None` if it could not
/// be moved (the caller still falls back to defaults).
pub fn preserve_corrupt_file(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let file_name = path.file_name()?.to_os_string();
    for attempt in 0..100 {
        let mut name = file_name.clone();
        if attempt == 0 {
            name.push(".corrupt");
        } else {
            name.push(format!(".corrupt-{attempt}"));
        }
        let candidate = path.with_file_name(name);
        if candidate.exists() {
            continue;
        }
        return std::fs::rename(path, &candidate).ok().map(|()| candidate);
    }
    None
}
/// Write `contents` to `path` so a crash or power loss cannot leave a
/// torn file behind: write a sibling temp file, fsync it, rename over
/// the target, then fsync the directory (Unix) so the rename itself
/// is durable. The previous write-temp-then-rename saves skipped both
/// fsyncs, so the OS was free to persist the rename before the data —
/// after a power cut `settings.json`/`history.json` could come back
/// empty or half-written and load as "corrupt" defaults, losing alert
/// rules and history even though the save had reported success.
/// A failed write removes the temp file and leaves the old target
/// untouched.
pub fn write_file_atomically(path: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "state".into());
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    let write_tmp = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()
    };
    if let Err(e) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // Best effort: some filesystems reject directory fsync, and the
    // file contents are already durable either way.
    #[cfg(unix)]
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', '_']);
    if trimmed.is_empty() {
        "theme".into()
    } else {
        trimmed.to_string()
    }
}
/// Join argv into one command line using Windows quoting rules
/// (`CommandLineToArgvW`): quote arguments containing whitespace or quotes,
/// doubling backslashes that precede a quote or the closing quote, so the
/// result can be pasted back into a shell/shortcut and re-parsed identically.
/// Returns `None` when argv is empty (command line unknown, never guessed).
pub fn format_command_line(args: &[std::ffi::OsString]) -> Option<String> {
    if args.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let arg = arg.to_string_lossy();
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            out.push_str(&arg);
            continue;
        }
        out.push('"');
        let mut backslashes = 0usize;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    out.extend(std::iter::repeat_n('\\', backslashes));
                    backslashes = 0;
                    out.push(c);
                }
            }
        }
        out.extend(std::iter::repeat_n('\\', backslashes * 2));
        out.push('"');
    }
    Some(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats() {
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_duration(90061), "1d 01:01:01");
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
        assert!(!constant_time_eq("", "a"));
        // Lengths differing by a multiple of 256 with NUL padding
        // must not compare equal (the length diff was once folded
        // into a u8, which truncated 256/512 to 0).
        for extra in [256, 512] {
            let padded = format!("abc{}", "\0".repeat(extra));
            assert!(!constant_time_eq(&padded, "abc"));
            assert!(!constant_time_eq("abc", &padded));
        }
    }
    #[test]
    fn json_value_parse_survives_overflow_numbers() {
        // Overflow literals outside strings become null so the
        // entry-by-entry loaders can degrade that field/entry
        // alone; inside strings they are data, and a document
        // with none (or still unparseable) is left as it was.
        let value = parse_json_value(r#"{"a":1e999,"b":-1e999,"c":"1e999","d":42.5}"#).unwrap();
        assert!(value["a"].is_null());
        assert!(value["b"].is_null());
        assert_eq!(value["c"], "1e999");
        assert_eq!(value["d"], 42.5);
        assert_eq!(neutralize_overflow_numbers(r#"{"a":"1e999"}"#), None);
        assert_eq!(neutralize_overflow_numbers(r#"{"a":42.5}"#), None);
        assert_eq!(
            neutralize_overflow_numbers(r#"{"a":-1e999,"b":"x\"1e999"}"#).as_deref(),
            Some(r#"{"a":null,"b":"x\"1e999"}"#)
        );
        assert!(parse_json_value("{broken").is_none());
        assert!(parse_json_value(r#"{"a":1e999"#).is_none());
    }
    #[test]
    fn bounded_read_caps_oversize_and_keeps_error_kinds() {
        let dir = std::env::temp_dir().join(format!("rm-bounded-read-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        // Exactly at the cap loads; one byte past it is InvalidData
        // (so settings/history preserve it as corrupt instead of
        // loading it, and plugin load errors can name the limit).
        std::fs::write(&path, "12345").unwrap();
        assert_eq!(read_text_file_bounded(&path, 5).unwrap(), "12345");
        let err = read_text_file_bounded(&path, 4).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("exceeds 4 byte limit"), "{err}");
        // Invalid UTF-8 is InvalidData too, as with read_to_string.
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert_eq!(
            read_text_file_bounded(&path, 16).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        // Missing stays NotFound: first run is not corruption.
        assert_eq!(
            read_text_file_bounded(&dir.join("absent.json"), 16)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn preserve_corrupt_file_moves_aside_without_clobbering() {
        let dir =
            std::env::temp_dir().join(format!("rm-preserve-corrupt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "{broken").unwrap();
        let kept = preserve_corrupt_file(&path).unwrap();
        assert_eq!(kept, dir.join("settings.json.corrupt"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{broken");
        // A second corruption must not overwrite the first preserved copy.
        std::fs::write(&path, "{broken again").unwrap();
        let kept2 = preserve_corrupt_file(&path).unwrap();
        assert_eq!(kept2, dir.join("settings.json.corrupt-1"));
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{broken");
        // Nothing to move: no file is created.
        assert_eq!(preserve_corrupt_file(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn atomic_write_replaces_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("rm-atomic-write-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Parent directories are created; content lands verbatim.
        let path = dir.join("nested").join("settings.json");
        write_file_atomically(&path, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":1}");
        // Replacing an existing file works and no temp file remains
        // for a later save (or the corrupt-file preservation) to trip
        // over.
        write_file_atomically(&path, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":2}");
        assert!(!dir.join("nested").join("settings.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn command_line_quoting() {
        use std::ffi::OsString;
        let argv = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(format_command_line(&[]), None);
        assert_eq!(
            format_command_line(&argv(&["app.exe", "--flag", "plain"])).as_deref(),
            Some("app.exe --flag plain")
        );
        assert_eq!(
            format_command_line(&argv(&[r"C:\Program Files\app.exe", "a b", ""])).as_deref(),
            Some(r#""C:\Program Files\app.exe" "a b" """#)
        );
        // Embedded quote is escaped; backslashes before it are doubled.
        assert_eq!(
            format_command_line(&argv(&[r#"say "hi""#, r#"a\"b"#])).as_deref(),
            Some(r#""say \"hi\"" "a\\\"b""#)
        );
        // Trailing backslash inside quotes is doubled so it cannot escape
        // the closing quote; unquoted backslashes stay literal.
        assert_eq!(
            format_command_line(&argv(&[r"C:\dir with space\", r"C:\plain\path"])).as_deref(),
            Some(r#""C:\dir with space\\" C:\plain\path"#)
        );
    }
}
