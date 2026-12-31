use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use tinydictate::audio::{command_exists, detect_audio_backend, read_wav_mono_16k};
use tinydictate::config::{
    Config, OutputMode, default_config_path, default_models_dir, default_socket_path,
};
use tinydictate::daemon::{DaemonStatus, query_status, run_daemon, send_command};
use tinydictate::engine::Engine;
use tinydictate::inject::{
    Injector, ResolvedOutput, find_ydotool_socket, is_wayland, resolve_output,
};
use tinydictate::models::{KNOWN_MODELS, asr_model_path, download_models, vad_model_path};
use tinydictate::ptt::{has_readable_input_devices, run_ptt};
use tinydictate::sound::detect_playback_backend;

#[derive(Parser)]
#[command(
    name = "tinydictate",
    version,
    about = "Fast, local, offline speech-to-text dictation for Linux powered by TinyASR"
)]
struct Cli {
    /// Path to config.toml (defaults to ~/.config/tinydictate/config.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Directory containing .tzf and silero_vad.onnx models
    #[arg(long, global = true)]
    models_dir: Option<PathBuf>,

    /// Daemon Unix socket path (defaults to $XDG_RUNTIME_DIR/tinydictate.sock)
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Download TinyASR model pack and Silero VAD from Hugging Face
    Download {
        /// Model pack name (e.g. en-es-it-pt, en-ru-uk, fr-de)
        #[arg(long)]
        model: Option<String>,

        /// Re-download even if files already exist
        #[arg(long)]
        force: bool,
    },

    /// List available TinyASR model packs and local install status
    Models,

    /// Verify models, microphone backend, Wayland/X11 injector, and daemon status
    Doctor,

    /// Run background daemon keeping TinyASR warm for instant shortcut toggles
    Daemon {
        #[arg(short, long)]
        language: Option<String>,

        #[arg(short, long)]
        model: Option<String>,

        #[arg(short, long, value_enum)]
        output: Option<OutputMode>,

        #[arg(short, long)]
        threads: Option<usize>,

        /// Disable desktop notifications on start/stop
        #[arg(long)]
        no_notifications: bool,

        /// Disable synthesized start/stop audio chimes
        #[arg(long)]
        no_sounds: bool,
    },

    /// Toggle dictation on/off via the running daemon
    Toggle,

    /// Start listening via the running daemon
    Start,

    /// Stop listening and flush remaining words via the running daemon
    Stop,

    /// Print daemon status (idle, listening, or stopped)
    Status {
        /// Output JSON formatted for Waybar custom modules
        #[arg(long)]
        waybar: bool,
    },

    /// Hold-to-talk listener using Linux evdev keyboard events (requires `input` group)
    Ptt {
        /// Key to hold for dictation (rightalt, rightctrl, f13, pause, scrolllock, capslock, insert, or keycode)
        #[arg(short, long, default_value = "rightalt")]
        key: String,
    },

    /// Run foreground live dictation (Ctrl+C to stop and flush)
    Listen {
        #[arg(short, long)]
        language: Option<String>,

        #[arg(short, long)]
        model: Option<String>,

        #[arg(short, long, value_enum)]
        output: Option<OutputMode>,

        #[arg(short, long)]
        threads: Option<usize>,

        /// Do not append a trailing space after each committed sentence
        #[arg(long)]
        no_trailing_space: bool,

        /// Disable live partial preview on stderr
        #[arg(long)]
        no_partials: bool,
    },

    /// Transcribe a WAV file offline and print text to stdout
    Transcribe {
        /// Path to a WAV file (automatically downmixed and resampled to 16 kHz mono)
        file: PathBuf,

        #[arg(short, long)]
        language: Option<String>,

        #[arg(short, long)]
        model: Option<String>,

        #[arg(short, long)]
        threads: Option<usize>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut config = Config::load(cli.config.as_deref())?;
    let models_dir = match cli.models_dir {
        Some(dir) => dir,
        None => default_models_dir()?,
    };
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);

    match cli.command {
        Commands::Download { model, force } => {
            let model_name = model.as_deref().unwrap_or(&config.model);
            download_models(&models_dir, model_name, force)?;
        }
        Commands::Models => {
            list_models(&models_dir, &config.model)?;
        }
        Commands::Doctor => {
            run_doctor(&models_dir, &socket_path, &config)?;
        }
        Commands::Daemon {
            language,
            model,
            output,
            threads,
            no_notifications,
            no_sounds,
        } => {
            apply_overrides(&mut config, language, model, output, threads);
            if no_notifications {
                config.notifications = false;
            }
            if no_sounds {
                config.sound_cues = false;
            }
            run_daemon(&models_dir, &socket_path, config)?;
        }
        Commands::Toggle => {
            let state = send_command(&socket_path, "toggle")?;
            println!("{state}");
        }
        Commands::Start => {
            let state = send_command(&socket_path, "start")?;
            println!("{state}");
        }
        Commands::Stop => {
            let state = send_command(&socket_path, "stop")?;
            println!("{state}");
        }
        Commands::Status { waybar } => {
            let status = query_status(&socket_path);
            if waybar {
                println!("{}", status.waybar_json());
            } else {
                println!("{status}");
            }
        }
        Commands::Ptt { key } => {
            run_ptt(&socket_path, &key)?;
        }
        Commands::Listen {
            language,
            model,
            output,
            threads,
            no_trailing_space,
            no_partials,
        } => {
            apply_overrides(&mut config, language, model, output, threads);
            if no_trailing_space {
                config.trailing_space = false;
            }

            let engine = Engine::load(&models_dir, &config)?;
            let injector = Injector::from_config(&config);

            let stop = Arc::new(AtomicBool::new(false));
            {
                let stop = Arc::clone(&stop);
                ctrlc::set_handler(move || {
                    stop.store(true, Ordering::SeqCst);
                })
                .context("failed to install Ctrl+C handler")?;
            }

            eprintln!(
                "Listening (model={}, lang={}, output={}, threads={}). Press Ctrl+C to stop.",
                engine.model_name(),
                config.language,
                injector.backend(),
                engine.threads()
            );

            let stats = engine.stream_microphone(&config, &injector, stop, !no_partials)?;
            if injector.backend() == ResolvedOutput::Stdout && stats.chars_injected > 0 {
                println!();
            }
            eprintln!(
                "Stopped ({:.1}s, {} commits, {} chars).",
                stats.duration_secs, stats.commits, stats.chars_injected
            );
        }
        Commands::Transcribe {
            file,
            language,
            model,
            threads,
        } => {
            apply_overrides(&mut config, language, model, None, threads);
            let engine = Engine::load(&models_dir, &config)?;
            let samples = read_wav_mono_16k(&file)?;
            let text = engine.transcribe_samples(&config, &samples)?;
            println!("{text}");
        }
    }

    Ok(())
}

fn apply_overrides(
    config: &mut Config,
    language: Option<String>,
    model: Option<String>,
    output: Option<OutputMode>,
    threads: Option<usize>,
) {
    if let Some(lang) = language {
        config.language = lang;
    }
    if let Some(m) = model {
        config.model = m;
    }
    if let Some(out) = output {
        config.output = out;
    }
    if let Some(t) = threads {
        config.threads = t;
    }
}

fn list_models(models_dir: &Path, active_model: &str) -> Result<()> {
    let vad_ok = vad_model_path(models_dir).exists();
    println!("Models directory: {}", models_dir.display());
    println!(
        "Silero VAD:       {}\n",
        if vad_ok { "installed" } else { "missing" }
    );
    println!("{:<22} {:<11} LANGUAGES", "MODEL PACK", "STATUS");
    println!("{}", "-".repeat(76));
    for (name, desc) in KNOWN_MODELS {
        let installed = asr_model_path(models_dir, name)?.exists();
        let status = match (installed, *name == active_model) {
            (true, true) => "installed*",
            (true, false) => "installed",
            (false, true) => "default",
            (false, false) => "-",
        };
        println!("{name:<22} {status:<11} {desc}");
    }
    Ok(())
}

fn run_doctor(models_dir: &Path, socket_path: &Path, config: &Config) -> Result<()> {
    let mut all_ok = true;
    let cfg_path = default_config_path()?;
    println!(
        "[INFO] Config:       {} ({})",
        cfg_path.display(),
        if cfg_path.exists() {
            "loaded"
        } else {
            "using defaults"
        }
    );

    let asr_path = asr_model_path(models_dir, &config.model)?;
    let vad_path = vad_model_path(models_dir);
    if asr_path.exists() && vad_path.exists() {
        let asr_mb = asr_path.metadata()?.len() as f64 / (1024.0 * 1024.0);
        let vad_mb = vad_path.metadata()?.len() as f64 / (1024.0 * 1024.0);
        println!(
            "[OK]   Models:       {} ({asr_mb:.1} MiB) + silero_vad.onnx ({vad_mb:.1} MiB)",
            config.model
        );
    } else {
        all_ok = false;
        println!(
            "[FAIL] Models:       missing in {} (run `tinydictate download --model {}`)",
            models_dir.display(),
            config.model
        );
    }

    match detect_audio_backend() {
        Ok(backend) => println!("[OK]   Audio input:  {}", backend.label()),
        Err(err) => {
            all_ok = false;
            println!("[FAIL] Audio input:  {err}");
        }
    }

    match detect_playback_backend() {
        Some(pb) => println!(
            "[INFO] Sound cues:   {} ({})",
            pb.label(),
            if config.sound_cues {
                "enabled"
            } else {
                "disabled"
            }
        ),
        None => println!("[INFO] Sound cues:   no playback binary found (pw-play/paplay/aplay)"),
    }

    let session_type = if is_wayland() { "wayland" } else { "x11/other" };
    let resolved = resolve_output(config.output);
    println!(
        "[INFO] Session:      {session_type} (resolved output: {resolved}, configured: {})",
        config.output
    );

    if matches!(resolved, ResolvedOutput::Ydotool | ResolvedOutput::Paste) {
        let uinput_ok = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uinput")
            .is_ok();
        if uinput_ok {
            println!("[OK]   /dev/uinput:  readable & writable");
        } else {
            println!(
                "[WARN] /dev/uinput:  not writable by current user (ydotoold may need udev rule or system service)"
            );
        }

        if let Some(sock) = find_ydotool_socket() {
            println!("[OK]   ydotoold:     reachable at {}", sock.display());
        } else {
            all_ok = false;
            println!(
                "[FAIL] ydotoold:     not reachable (enable ydotoold.service or run `ydotoold`)"
            );
        }
    }

    let daemon = query_status(socket_path);
    match daemon {
        DaemonStatus::Idle | DaemonStatus::Listening => {
            println!(
                "[OK]   Daemon:       running ({daemon}) at {}",
                socket_path.display()
            );
        }
        DaemonStatus::Stopped => {
            println!(
                "[INFO] Daemon:       not running (start with `tinydictate daemon` or `systemctl --user start tinydictate`)"
            );
        }
    }

    println!(
        "[INFO] Evdev PTT:    {}",
        if has_readable_input_devices() {
            "ready (/dev/input keyboard readable)"
        } else {
            "not configured (add user to `input` group for `tinydictate ptt`, or use compositor bind/bindr)"
        }
    );

    println!(
        "[INFO] Notify:       {}",
        if command_exists("notify-send") {
            "notify-send available"
        } else {
            "notify-send not found (optional)"
        }
    );

    if !all_ok {
        std::process::exit(1);
    }
    Ok(())
}
