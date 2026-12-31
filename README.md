<p align="center">
  <img src="assets/banner.jpg" alt="tinydictate — Local offline Linux dictation powered by TinyASR" width="100%">
</p>

# tinydictate

Fast, local, offline speech-to-text dictation for Linux powered by [TinyASR](https://github.com/dkaraush/tinyasr) (`TelegramMessenger/TinyASR`).

Speak into your terminal, editor, browser, or any desktop text input—100% locally on CPU with ~100 MiB RAM, built-in Silero VAD, punctuation, and instant toggle via a background daemon.

## Features

- **Tiny & fast on CPU:** Quantized INT4 Zipformer models (~30–38 MiB on disk) with zero GPU requirement and near-zero idle CPU.
- **Instant toggle daemon:** `tinydictate daemon` keeps the model warm in memory; `tinydictate toggle` starts/stops live dictation in milliseconds over a local Unix socket.
- **Live sentence streaming:** Commits punctuated sentences as you speak using TinyASR's built-in Silero VAD + end-of-turn detector, and flushes remaining words when you stop.
- **Wayland & X11 support:** Auto-detects `ydotool` (GNOME Wayland / KDE / universal), `wtype` (wlroots compositors like Sway/Hyprland), `xdotool` (X11), `clipboard` (`wl-copy`/`xclip`), or `stdout`.
- **Custom vocabulary biasing:** Boost recognition of CLI flags, repo names, and technical terms via `context_phrases` in `config.toml`.
- **Built-in diagnostics & offline mode:** `tinydictate doctor` verifies your environment; `tinydictate transcribe <file.wav>` transcribes 16 kHz mono WAV files offline.

## Requirements

- **Rust** 1.85+ (for building from source)
- **Audio capture:** PipeWire (`pw-record`, default), PulseAudio (`parec`), or ALSA (`arecord`)
- **Text injection (pick one):**
  - **GNOME Wayland / universal:** `ydotool` + `ydotoold` (with read/write access to `/dev/uinput`)
  - **wlroots Wayland (Sway, Hyprland):** `wtype` or `ydotool`
  - **X11:** `xdotool` or `ydotool`
  - **Clipboard only:** `wl-copy` (Wayland) or `xclip` (X11)
- **Optional notifications:** `notify-send` (`libnotify`)

## Quickstart

### 1. Build and install

```bash
cargo build --release
install -Dm755 target/release/tinydictate ~/.local/bin/tinydictate
```

### 2. Download models

Downloads the default English/Spanish/Italian/Portuguese model pack (`en-es-it-pt`, ~31 MiB) and Silero VAD (~1.9 MiB) from [`TelegramMessenger/TinyASR`](https://huggingface.co/TelegramMessenger/TinyASR) into `~/.local/share/tinydictate/models/`:

```bash
tinydictate download
```

To download a different language pack (see `tinydictate models`):

```bash
tinydictate download --model fr-de
```

### 3. Check your environment

```bash
tinydictate doctor
```

### 4. Try live dictation in your terminal

```bash
# Print transcribed speech to stdout (Ctrl+C to stop)
tinydictate listen --output stdout

# Or type directly into the focused window
tinydictate listen
```

## Background Daemon & Global Shortcut (GNOME Wayland)

Running `tinydictate` as a user systemd service keeps the model warm so your keyboard shortcut starts listening immediately.

### 1. Enable `ydotoold` and `tinydictate` user services

```bash
mkdir -p ~/.config/systemd/user
cp systemd/ydotoold.service ~/.config/systemd/user/
cp systemd/tinydictate.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now ydotoold.service tinydictate.service
```

> **Note on `/dev/uinput`:** Your user must have read/write permission on `/dev/uinput` to run `ydotoold` as a user service. Check with `test -r /dev/uinput && test -w /dev/uinput && echo ok`. On distros where `/dev/uinput` is root-only, add a udev rule (`KERNEL=="uinput", GROUP="input", MODE="0660"`) and add your user to the `input` group.

### 2. Bind a keyboard shortcut

Open **GNOME Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts** and add:

- **Name:** `Toggle Dictation`
- **Command:** `/var/home/<you>/.local/bin/tinydictate toggle` (or `~/.local/bin/tinydictate toggle` using the full path)
- **Shortcut:** e.g. `Super + Shift + D`

Press once to start speaking into any terminal or text box; press again to stop and flush the final words.

## CLI Reference

```text
tinydictate download [--model <pack>] [--force]   Download ASR & Silero VAD models
tinydictate models                                List available model packs and install status
tinydictate doctor                                Check models, audio capture, and text injection
tinydictate daemon                                Run background dictation daemon
tinydictate toggle                                Toggle dictation on/off via the daemon
tinydictate start                                 Start listening via the daemon
tinydictate stop                                  Stop listening and flush via the daemon
tinydictate status                                Print daemon state (idle, listening, stopped)
tinydictate listen [OPTIONS]                      Run foreground live dictation
tinydictate transcribe <FILE.WAV> [OPTIONS]       Transcribe a 16 kHz mono WAV file offline
```

## Configuration

Create `~/.config/tinydictate/config.toml` (see [`config.example.toml`](config.example.toml)):

```toml
language = "en"
model = "en-es-it-pt"
output = "auto"
threads = 0
beam = 4
trailing_space = true
notifications = true
ydotool_key_delay_ms = 4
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
  Text Formatter (join-aware spacing + optional ASCII normalization)
        │
        ▼
  Injector (ydotool / wtype / xdotool / clipboard / stdout)
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Underlying speech recognition engine and models are from [TinyASR](https://github.com/dkaraush/tinyasr) / [`TelegramMessenger/TinyASR`](https://huggingface.co/TelegramMessenger/TinyASR).
