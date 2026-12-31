use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::daemon::send_command;

const EV_KEY: u16 = 1;

#[cfg(target_pointer_width = "64")]
const INPUT_EVENT_SIZE: usize = 24;
#[cfg(target_pointer_width = "32")]
const INPUT_EVENT_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub code: u16,
    /// 0 = release, 1 = press, 2 = autorepeat
    pub value: i32,
}

/// Parses a human-friendly key name or raw Linux evdev keycode.
pub fn parse_key_code(spec: &str) -> Result<u16> {
    let normalized = spec
        .trim()
        .to_ascii_lowercase()
        .replace(['-', '_', ' '], "");
    let code = match normalized.as_str() {
        "rightalt" | "ralt" | "altgr" => 100,
        "rightctrl" | "rctrl" => 97,
        "f13" => 183,
        "pause" => 119,
        "scrolllock" | "scrlk" => 70,
        "capslock" | "caps" => 58,
        "insert" | "ins" => 110,
        other => other.parse::<u16>().map_err(|_| {
            anyhow::anyhow!(
                "unknown push-to-talk key '{spec}'. Use rightalt, rightctrl, f13, pause, scrolllock, capslock, insert, or a numeric Linux evdev keycode."
            )
        })?,
    };
    Ok(code)
}

/// Decodes a single Linux `struct input_event` buffer into a `KeyEvent` if `type == EV_KEY`.
pub fn decode_key_event(buf: &[u8]) -> Option<KeyEvent> {
    if buf.len() < INPUT_EVENT_SIZE {
        return None;
    }
    let offset = INPUT_EVENT_SIZE - 8;
    let ev_type = u16::from_ne_bytes([buf[offset], buf[offset + 1]]);
    if ev_type != EV_KEY {
        return None;
    }
    let code = u16::from_ne_bytes([buf[offset + 2], buf[offset + 3]]);
    let value = i32::from_ne_bytes([
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ]);
    Some(KeyEvent { code, value })
}

/// Returns `/dev/input/event*` paths that look like keyboards (support `EV_KEY` and regular keys).
pub fn discover_keyboard_devices() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("event") {
            continue;
        }
        let caps_dir = entry.path().join("device").join("capabilities");
        if is_keyboard_caps(&caps_dir) {
            let dev_path = PathBuf::from("/dev/input").join(name);
            if dev_path.exists() {
                devices.push(dev_path);
            }
        }
    }
    devices.sort();
    devices
}

fn is_keyboard_caps(caps_dir: &Path) -> bool {
    let Ok(ev_hex) = fs::read_to_string(caps_dir.join("ev")) else {
        return false;
    };
    let ev_bits = u64::from_str_radix(ev_hex.trim(), 16).unwrap_or(0);
    if (ev_bits & (1 << EV_KEY)) == 0 {
        return false;
    }

    // Standard keyboards expose at least keys 1..=31 (ESC through 'S') in the lowest word.
    let Ok(key_hex) = fs::read_to_string(caps_dir.join("key")) else {
        return false;
    };
    let last_word = key_hex.split_whitespace().last().unwrap_or("0");
    let low_bits = u64::from_str_radix(last_word, 16).unwrap_or(0);
    (low_bits & 0x001e_0000) == 0x001e_0000
}

pub fn has_readable_input_devices() -> bool {
    discover_keyboard_devices()
        .into_iter()
        .any(|p| File::open(p).is_ok())
}

/// Runs a push-to-talk listener that watches Linux keyboard evdev devices and sends
/// `start` on key-down and `stop` on key-up to the running `tinydictate` daemon.
pub fn run_ptt(socket_path: &Path, key_spec: &str) -> Result<()> {
    let target_code = parse_key_code(key_spec)?;
    let device_paths = discover_keyboard_devices();
    if device_paths.is_empty() {
        bail!("no keyboard input devices found under /dev/input/event*");
    }

    let mut files: Vec<(PathBuf, File)> = Vec::new();
    for path in device_paths {
        if let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x800) // O_NONBLOCK on Linux
            .open(&path)
        {
            files.push((path, file));
        }
    }

    if files.is_empty() {
        bail!(
            "cannot read /dev/input/event* keyboard devices (permission denied).\n\
             To use evdev push-to-talk, add your user to the `input` group and re-login:\n  \
             sudo usermod -aG input $USER\n\
             Or bind `tinydictate start` / `tinydictate stop` in your compositor (Hyprland/Sway)."
        );
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let shutdown = Arc::clone(&shutdown);
        ctrlc::set_handler(move || {
            shutdown.store(true, Ordering::SeqCst);
        })
        .context("failed to install Ctrl+C handler")?;
    }

    eprintln!(
        "Push-to-talk active (key={key_spec} [code {target_code}], watching {} keyboard(s)). Hold key to dictate; Ctrl+C to exit.",
        files.len()
    );

    let mut held = false;
    let mut buf = [0u8; INPUT_EVENT_SIZE];

    while !shutdown.load(Ordering::Relaxed) {
        let mut saw_any = false;
        for (path, file) in &mut files {
            loop {
                match file.read_exact(&mut buf) {
                    Ok(()) => {
                        saw_any = true;
                        if let Some(ev) = decode_key_event(&buf)
                            && ev.code == target_code
                        {
                            if ev.value == 1 && !held {
                                held = true;
                                if let Err(err) = send_command(socket_path, "start") {
                                    eprintln!("ptt start failed: {err:#}");
                                    held = false;
                                }
                            } else if ev.value == 0 && held {
                                held = false;
                                if let Err(err) = send_command(socket_path, "stop") {
                                    eprintln!("ptt stop failed: {err:#}");
                                }
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        eprintln!("input read warning on {}: {e}", path.display());
                        break;
                    }
                }
            }
        }

        if !saw_any {
            thread::sleep(Duration::from_millis(10));
        }
    }

    if held {
        let _ = send_command(socket_path, "stop");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_and_numeric_keys() {
        assert_eq!(parse_key_code("rightalt").unwrap(), 100);
        assert_eq!(parse_key_code("Right-Alt").unwrap(), 100);
        assert_eq!(parse_key_code("F13").unwrap(), 183);
        assert_eq!(parse_key_code("right_ctrl").unwrap(), 97);
        assert_eq!(parse_key_code("119").unwrap(), 119);
        assert!(parse_key_code("notakey").is_err());
    }

    #[test]
    fn decodes_ev_key_press_and_release() {
        let mut raw = [0u8; INPUT_EVENT_SIZE];
        let offset = INPUT_EVENT_SIZE - 8;
        raw[offset..offset + 2].copy_from_slice(&EV_KEY.to_ne_bytes());
        raw[offset + 2..offset + 4].copy_from_slice(&100u16.to_ne_bytes());
        raw[offset + 4..offset + 8].copy_from_slice(&1i32.to_ne_bytes());

        assert_eq!(
            decode_key_event(&raw),
            Some(KeyEvent {
                code: 100,
                value: 1
            })
        );

        // Non-key event is ignored
        raw[offset..offset + 2].copy_from_slice(&0u16.to_ne_bytes());
        assert_eq!(decode_key_event(&raw), None);
    }
}
