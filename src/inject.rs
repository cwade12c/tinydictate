use std::env;
use std::io::Write;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::audio::command_exists;
use crate::config::{Config, OutputMode, PasteShortcut};
use crate::text::normalize_for_ydotool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedOutput {
    Ydotool,
    Wtype,
    Xdotool,
    Paste,
    Clipboard,
    Stdout,
}

impl std::fmt::Display for ResolvedOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ydotool => write!(f, "ydotool"),
            Self::Wtype => write!(f, "wtype"),
            Self::Xdotool => write!(f, "xdotool"),
            Self::Paste => write!(f, "paste"),
            Self::Clipboard => write!(f, "clipboard"),
            Self::Stdout => write!(f, "stdout"),
        }
    }
}

pub fn is_wayland() -> bool {
    env::var("XDG_SESSION_TYPE")
        .map(|s| s.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        || env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn is_gnome_or_kde() -> bool {
    env::var("XDG_CURRENT_DESKTOP")
        .map(|d| {
            let lower = d.to_ascii_lowercase();
            lower.contains("gnome") || lower.contains("kde") || lower.contains("plasma")
        })
        .unwrap_or(false)
}

pub fn resolve_output(mode: OutputMode) -> ResolvedOutput {
    match mode {
        OutputMode::Ydotool => ResolvedOutput::Ydotool,
        OutputMode::Wtype => ResolvedOutput::Wtype,
        OutputMode::Xdotool => ResolvedOutput::Xdotool,
        OutputMode::Paste => ResolvedOutput::Paste,
        OutputMode::Clipboard => ResolvedOutput::Clipboard,
        OutputMode::Stdout => ResolvedOutput::Stdout,
        OutputMode::Auto => {
            if is_wayland() {
                // GNOME/Mutter and KDE do not support the wlroots virtual-keyboard
                // protocol used by wtype, so prefer ydotool there.
                if is_gnome_or_kde() {
                    if command_exists("ydotool") {
                        return ResolvedOutput::Ydotool;
                    }
                } else if command_exists("wtype") {
                    return ResolvedOutput::Wtype;
                } else if command_exists("ydotool") {
                    return ResolvedOutput::Ydotool;
                }
                if command_exists("wl-copy") {
                    return ResolvedOutput::Clipboard;
                }
            } else {
                if command_exists("xdotool") {
                    return ResolvedOutput::Xdotool;
                }
                if command_exists("ydotool") {
                    return ResolvedOutput::Ydotool;
                }
                if command_exists("xclip") || command_exists("xsel") {
                    return ResolvedOutput::Clipboard;
                }
            }
            ResolvedOutput::Stdout
        }
    }
}

/// Discovers an active `ydotoold` socket, checking `YDOTOOL_SOCKET`,
/// `$XDG_RUNTIME_DIR/.ydotool_socket`, and `/tmp/.ydotool_socket`.
pub fn find_ydotool_socket() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_sock) = env::var_os("YDOTOOL_SOCKET").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(env_sock));
    }
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(runtime).join(".ydotool_socket"));
    }
    candidates.push(PathBuf::from("/tmp/.ydotool_socket"));

    candidates
        .into_iter()
        .find(|p| p.exists() && is_socket_reachable(p))
}

fn is_socket_reachable(path: &Path) -> bool {
    if UnixStream::connect(path).is_ok() {
        return true;
    }
    UnixDatagram::unbound()
        .and_then(|sock| sock.connect(path))
        .is_ok()
}

pub fn needs_unicode_paste_fallback(normalized: &str) -> bool {
    !normalized.is_ascii()
}

#[derive(Clone, Debug)]
pub struct Injector {
    output: ResolvedOutput,
    ydotool_key_delay_ms: u32,
    ydotool_unicode_fallback: bool,
    paste_shortcut: PasteShortcut,
}

impl Injector {
    pub fn from_config(config: &Config) -> Self {
        Self {
            output: resolve_output(config.output),
            ydotool_key_delay_ms: config.ydotool_key_delay_ms,
            ydotool_unicode_fallback: config.ydotool_unicode_fallback,
            paste_shortcut: config.paste_shortcut,
        }
    }

    pub fn backend(&self) -> ResolvedOutput {
        self.output
    }

    pub fn inject(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }

        match self.output {
            ResolvedOutput::Stdout => {
                let mut stdout = std::io::stdout().lock();
                stdout.write_all(text.as_bytes())?;
                stdout.flush()?;
                Ok(())
            }
            ResolvedOutput::Ydotool => self.inject_ydotool(text),
            ResolvedOutput::Wtype => self.inject_wtype(text),
            ResolvedOutput::Xdotool => self.inject_xdotool(text),
            ResolvedOutput::Paste => self.inject_paste(text),
            ResolvedOutput::Clipboard => self.inject_clipboard(text),
        }
    }

    fn ydotool_command(&self) -> Command {
        let mut cmd = Command::new("ydotool");
        if env::var_os("YDOTOOL_SOCKET").is_none()
            && let Some(sock) = find_ydotool_socket()
        {
            cmd.env("YDOTOOL_SOCKET", sock);
        }
        cmd
    }

    fn inject_ydotool(&self, text: &str) -> Result<()> {
        let normalized = normalize_for_ydotool(text);
        if self.ydotool_unicode_fallback && needs_unicode_paste_fallback(&normalized) {
            return self.inject_paste(text);
        }

        let mut cmd = self.ydotool_command();
        cmd.args([
            "type",
            "--key-delay",
            &self.ydotool_key_delay_ms.to_string(),
            "--file",
            "-",
        ]);

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to spawn ydotool")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(normalized.as_bytes())?;
        }

        let output = child.wait_with_output()?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            bail!(
                "ydotool failed ({}): {}. Is ydotoold running?",
                output.status,
                err.trim()
            );
        }
        Ok(())
    }

    /// Copies full Unicode text to the clipboard and triggers a paste keystroke.
    fn inject_paste(&self, text: &str) -> Result<()> {
        self.inject_clipboard(text)?;
        // Brief pause so clipboard ownership settles before sending paste keys.
        thread::sleep(Duration::from_millis(20));

        if command_exists("ydotool") {
            let output = self
                .ydotool_command()
                .arg("key")
                .args(self.paste_shortcut.ydotool_key_args())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .context("failed to spawn ydotool key for paste")?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                bail!(
                    "ydotool paste failed ({}): {}. Is ydotoold running?",
                    output.status,
                    err.trim()
                );
            }
            return Ok(());
        }

        if !is_wayland() && command_exists("xdotool") {
            let combo = match self.paste_shortcut {
                PasteShortcut::ShiftInsert => "shift+Insert",
                PasteShortcut::CtrlV => "ctrl+v",
                PasteShortcut::CtrlShiftV => "ctrl+shift+v",
            };
            let output = Command::new("xdotool")
                .args(["key", "--clearmodifiers", combo])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .context("failed to spawn xdotool key for paste")?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                bail!("xdotool paste failed ({}): {}", output.status, err.trim());
            }
            return Ok(());
        }

        bail!("paste mode requires ydotool (Wayland/X11) or xdotool (X11) to trigger paste")
    }

    fn inject_wtype(&self, text: &str) -> Result<()> {
        let output = Command::new("wtype")
            .args(["--", text])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .context("failed to spawn wtype")?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            bail!("wtype failed ({}): {}", output.status, err.trim());
        }
        Ok(())
    }

    fn inject_xdotool(&self, text: &str) -> Result<()> {
        let output = Command::new("xdotool")
            .args([
                "type",
                "--clearmodifiers",
                "--delay",
                &self.ydotool_key_delay_ms.to_string(),
                "--",
                text,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .context("failed to spawn xdotool")?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            bail!("xdotool failed ({}): {}", output.status, err.trim());
        }
        Ok(())
    }

    fn inject_clipboard(&self, text: &str) -> Result<()> {
        let mut cmd = if is_wayland() && command_exists("wl-copy") {
            Command::new("wl-copy")
        } else if command_exists("xclip") {
            let mut c = Command::new("xclip");
            c.args(["-selection", "clipboard"]);
            c
        } else if command_exists("xsel") {
            let mut c = Command::new("xsel");
            c.args(["--clipboard", "--input"]);
            c
        } else {
            bail!("no clipboard tool found (install wl-copy, xclip, or xsel)");
        };

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to spawn clipboard command")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }

        let output = child.wait_with_output()?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            bail!("clipboard copy failed ({}): {}", output.status, err.trim());
        }
        Ok(())
    }
}

/// Best-effort desktop notification using `notify-send` with synchronous replacement
/// so rapid dictation toggles replace instead of stacking.
pub fn notify(enabled: bool, summary: &str, body: &str) {
    if !enabled || !command_exists("notify-send") {
        return;
    }
    let _ = Command::new("notify-send")
        .args([
            "-a",
            "tinydictate",
            "-t",
            "1500",
            "-h",
            "string:x-canonical-private-synchronous:tinydictate",
            summary,
            body,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_unix_datagram_socket_like_ydotoold() {
        let sock_path = std::env::temp_dir().join(format!(
            "tinydictate-test-ydotool-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let _listener = UnixDatagram::bind(&sock_path).unwrap();
        assert!(is_socket_reachable(&sock_path));
        let _ = std::fs::remove_file(&sock_path);
        assert!(!is_socket_reachable(&sock_path));
    }

    #[test]
    fn triggers_unicode_fallback_only_for_non_ascii_after_normalization() {
        let english = normalize_for_ydotool("It\u{2019}s working\u{2014}fast!");
        assert!(!needs_unicode_paste_fallback(&english));

        let spanish = normalize_for_ydotool("¡Hola, España!");
        assert!(needs_unicode_paste_fallback(&spanish));

        let japanese = normalize_for_ydotool("こんにちは");
        assert!(needs_unicode_paste_fallback(&japanese));
    }

    #[test]
    fn paste_shortcuts_emit_valid_evdev_sequences() {
        assert_eq!(
            PasteShortcut::ShiftInsert.ydotool_key_args(),
            &["42:1", "110:1", "110:0", "42:0"]
        );
        assert_eq!(
            PasteShortcut::CtrlV.ydotool_key_args(),
            &["29:1", "47:1", "47:0", "29:0"]
        );
        assert_eq!(
            PasteShortcut::CtrlShiftV.ydotool_key_args(),
            &["29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]
        );
    }
}
