<p align="center">
  <img src="assets/banner.jpg" alt="tinydictate — Local offline Linux dictation powered by TinyASR" width="100%">
</p>

# tinydictate

Fast, local, offline speech-to-text dictation for Linux powered by [TinyASR](https://github.com/dkaraush/tinyasr) (`TelegramMessenger/TinyASR`).

Speak into your terminal, editor, browser, or any desktop text input—100% locally on CPU with ~50 MiB RAM, zero GPU usage, built-in Silero VAD, punctuation, and instant toggle or push-to-talk via a background daemon.

<p align="center">
  <img src="assets/demo.gif" alt="tinydictate terminal dictation demo" width="820">
</p>

## Features

- **Tiny & fast on CPU:** Quantized INT4 Zipformer models (~30–38 MiB on disk, ~51 MiB RAM resident) with zero GPU requirement and near-zero idle CPU.
- **Instant toggle & push-to-talk daemon:** `tinydictate daemon` keeps the model warm in memory; `tinydictate toggle` / `start` / `stop` respond in milliseconds over a local Unix socket, or hold a key with `tinydictate ptt`.
- **Live sentence streaming:** Commits punctuated sentences as you speak using TinyASR's built-in Silero VAD + end-of-turn detector, and flushes remaining words when you stop.
- **Wayland & X11 support with Unicode fallback:** Auto-detects `ydotool` (GNOME/KDE Wayland & universal), `wtype` (wlroots compositors like Sway/Hyprland), `xdotool` (X11), `paste`, `clipboard`, or `stdout`. On GNOME/KDE Wayland, `ydotool` automatically falls back to clipboard + paste for non-ASCII sentences (`ñ`, `é`, `ü`, `日本語`, `привет`) so all 75 TinyASR languages work cleanly.
- **Subtle start/stop chimes & Waybar status:** Built-in synthesized PipeWire/PulseAudio/ALSA audio cues (no sound theme files required) plus `tinydictate status --waybar` JSON output.
- **Custom vocabulary biasing:** Boost recognition of CLI flags, repo names, and technical terms via `context_phrases` in `config.toml`.
- **Built-in diagnostics & offline mode:** `tinydictate doctor` verifies your entire setup; `tinydictate transcribe <file.wav>` transcribes WAV files offline.

## Install

### Option A: Prebuilt Linux binary (recommended)

Download the latest `x86_64` or `aarch64` archive from [GitHub Releases](https://github.com/cwade12c/tinydictate/releases):

```bash
tar -xzf tinydictate-*-x86_64-unknown-linux-gnu.tar.gz
cd tinydictate-*-x86_64-unknown-linux-gnu
install -Dm755 tinydictate ~/.local/bin/tinydictate
```

### Option B: Build from source (Rust 1.85+)

```bash
cargo install --git https://github.com/cwade12c/tinydictate
```

Or clone and build locally:

```bash
git clone https://github.com/cwade12c/tinydictate.git
cd tinydictate
cargo build --release
install -Dm755 target/release/tinydictate ~/.local/bin/tinydictate
```

## Distro Setup (Audio + Wayland/X11 Injection)

`tinydictate` uses PipeWire (`pw-record` / `pw-play`), PulseAudio, or ALSA for audio and `ydotool` / `wtype` / `xdotool` + `wl-copy` / `xclip` for text injection—no C audio dev headers needed at build time.

### Fedora / Bluefin / Silverblue

```bash
# Fedora Workstation (Bluefin already ships pw-record, ydotool, wl-copy)
sudo dnf install pipewire-utils ydotool wl-clipboard libnotify
```

### Arch Linux

```bash
sudo pacman -S pipewire ydotool wl-clipboard libnotify
# Optional for Hyprland/Sway:
sudo pacman -S wtype
```

### Ubuntu / Debian

```bash
sudo apt install pipewire-bin ydotool ydotoold wl-clipboard libnotify-bin
```

### `/dev/uinput` permissions (required for user-mode `ydotoold`)

Some distros (like Bluefin) grant your logged-in user ACL access to `/dev/uinput` automatically. Test it with:

```bash
test -r /dev/uinput && test -w /dev/uinput && echo "OK" || echo "Needs udev rule"
```

If it prints `Needs udev rule` (common on vanilla Ubuntu, Debian, and Arch), grant the `input` group access once:

```bash
echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' \
  | sudo tee /etc/udev/rules.d/80-uinput.rules
sudo usermod -aG input "$USER"
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Log out and back in for the new group membership to take effect.

## Quickstart

### 1. Download models

Downloads the default English/Spanish/Italian/Portuguese model pack (`en-es-it-pt`, ~31 MiB) and Silero VAD (~1.9 MiB) from [`TelegramMessenger/TinyASR`](https://huggingface.co/TelegramMessenger/TinyASR) into `~/.local/share/tinydictate/models/`:

```bash
tinydictate download
```

To download another language pack (run `tinydictate models` to list packs):

```bash
tinydictate download --model fr-de
```

### 2. Verify your environment

```bash
tinydictate doctor
```

### 3. Test live dictation in your terminal

```bash
# Print transcribed speech to stdout (Ctrl+C to stop)
tinydictate listen --output stdout

# Or type directly into the focused window
tinydictate listen
```

## Background Daemon & Global Shortcuts

Running `tinydictate` as a user systemd service keeps the model warm (~51 MiB RAM, 0% idle CPU) so shortcuts start listening immediately.

### Enable `ydotoold` and `tinydictate` user services

```bash
mkdir -p ~/.config/systemd/user
cp systemd/ydotoold.service ~/.config/systemd/user/
cp systemd/tinydictate.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now ydotoold.service tinydictate.service
```

### GNOME Wayland (Toggle Shortcut)

Open **GNOME Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts** and add:

- **Name:** `Toggle Dictation`
- **Command:** `/home/<you>/.local/bin/tinydictate toggle` *(use your full home path, e.g. `/var/home/<you>/...` on Silverblue/Bluefin)*
- **Shortcut:** e.g. `Super + Shift + D`

Press once to start speaking into any terminal or text box; press again to stop and flush the final words.

### Hyprland / Sway (Toggle or Hold-to-Talk)

Compositors with key-release bindings can trigger push-to-talk directly with zero extra daemons:

```ini
# Hyprland (~/.config/hypr/hyprland.conf)
# Toggle:
bind = SUPER SHIFT, D, exec, tinydictate toggle

# Or Push-to-Talk (hold Right Alt):
bind  = , Alt_R, exec, tinydictate start
bindr = , Alt_R, exec, tinydictate stop
```

```text
# Sway (~/.config/sway/config)
bindsym $mod+Shift+d exec tinydictate toggle

# Or Push-to-Talk (hold F13):
bindsym           F13 exec tinydictate start
bindsym --release F13 exec tinydictate stop
```

### Universal Push-to-Talk (`evdev`, works on GNOME too)

If your user is in the `input` group, `tinydictate ptt` listens for hold/release on any key across GNOME, KDE, Sway, Hyprland, or X11:

```bash
tinydictate ptt --key rightalt   # also: rightctrl, f13, pause, scrolllock, capslock, insert, or keycode
```

### Waybar Status Module

`tinydictate status --waybar` outputs Waybar-ready JSON (`idle`, `listening`, `stopped`):

```jsonc
// ~/.config/waybar/config.jsonc
"custom/tinydictate": {
  "exec": "tinydictate status --waybar",
  "return-type": "json",
  "interval": 1,
  "on-click": "tinydictate toggle"
}
```

```css
/* ~/.config/waybar/style.css */
#custom-tinydictate.listening {
  color: #f97316;
}
#custom-tinydictate.idle {
  color: #94a3b8;
}
```

## CLI Reference

```text
tinydictate download [--model <pack>] [--force]   Download ASR & Silero VAD models
tinydictate models                                List available model packs and install status
tinydictate doctor                                Check models, audio, injector, PTT, and daemon
tinydictate daemon [OPTIONS]                      Run background dictation daemon
tinydictate toggle                                Toggle dictation on/off via the daemon
tinydictate start                                 Start listening via the daemon
tinydictate stop                                  Stop listening and flush via the daemon
tinydictate status [--waybar]                     Print daemon state (plain text or Waybar JSON)
tinydictate ptt [--key <key>]                     Hold-to-talk evdev listener (default: rightalt)
tinydictate listen [OPTIONS]                      Run foreground live dictation
tinydictate transcribe <FILE.WAV> [OPTIONS]       Transcribe a WAV file offline
```

## Configuration

Create `~/.config/tinydictate/config.toml` (see [`config.example.toml`](config.example.toml)):

```toml
language = "en"
model = "en-es-it-pt"
output = "auto"                # auto | ydotool | wtype | xdotool | paste | clipboard | stdout
threads = 0                    # 0 = auto (up to 4 threads)
beam = 4
trailing_space = true
notifications = true
sound_cues = true              # subtle ascending/descending PipeWire chime on start/stop
ydotool_key_delay_ms = 4
ydotool_unicode_fallback = true # auto clipboard+paste for non-ASCII sentences on ydotool
paste_shortcut = "shift-insert" # shift-insert | ctrl-v | ctrl-shift-v
context_phrases = ["systemd", "Wayland", "Cargo"]
```

## Architecture

```text
Microphone (pw-record / parec / arecord, 16 kHz mono s16le)
        │
        ▼
  TinyASR Session (Zipformer2 INT4 + Silero VAD + End-of-Turn)
        │  Event::Commit(words)
        ▼
  Text Formatter (join-aware spacing + ASCII normalization)
        │
        ▼
  Injector (ydotool + Unicode paste fallback / wtype / xdotool / clipboard / stdout)
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Underlying speech recognition engine and models are from [TinyASR](https://github.com/dkaraush/tinyasr) / [`TelegramMessenger/TinyASR`](https://huggingface.co/TelegramMessenger/TinyASR).
