use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::engine::{Engine, SessionStats};
use crate::inject::{Injector, notify};
use crate::sound::{SoundCue, play_cue};

struct ActiveSession {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Result<SessionStats>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonStatus {
    Idle,
    Listening,
    Stopped,
}

impl DaemonStatus {
    /// Returns Waybar-compatible JSON output for custom status bar modules.
    pub fn waybar_json(self) -> &'static str {
        match self {
            Self::Idle => {
                r#"{"text":"󰍭","class":"idle","alt":"idle","tooltip":"tinydictate: idle (click to start)"}"#
            }
            Self::Listening => {
                r#"{"text":"󰍬","class":"listening","alt":"listening","tooltip":"tinydictate: listening (click to stop)"}"#
            }
            Self::Stopped => {
                r#"{"text":"󰍮","class":"stopped","alt":"stopped","tooltip":"tinydictate: daemon stopped"}"#
            }
        }
    }
}

impl std::fmt::Display for DaemonStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Idle => write!(f, "idle"),
            Self::Listening => write!(f, "listening"),
            Self::Stopped => write!(f, "stopped"),
        }
    }
}

pub fn run_daemon(models_dir: &Path, socket_path: &Path, config: Config) -> Result<()> {
    if socket_path.exists() {
        if UnixStream::connect(socket_path).is_ok() {
            bail!(
                "tinydictate daemon is already running on {}",
                socket_path.display()
            );
        }
        let _ = fs::remove_file(socket_path);
    }

    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent)?;
    }

    eprintln!(
        "Loading TinyASR model '{}' (lang={}, threads={})...",
        config.model,
        config.language,
        config.effective_threads()
    );
    let engine = Arc::new(Engine::load(models_dir, &config)?);
    let injector = Injector::from_config(&config);

    let listener = UnixListener::bind(socket_path)
        .with_context(|| format!("failed to bind socket {}", socket_path.display()))?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let shutdown = Arc::clone(&shutdown);
        ctrlc::set_handler(move || {
            shutdown.store(true, Ordering::SeqCst);
        })
        .context("failed to install signal handler")?;
    }

    eprintln!(
        "tinydictate daemon ready on {} (output: {}, languages: {})",
        socket_path.display(),
        injector.backend(),
        engine.langs().join(", ")
    );

    let mut active: Option<ActiveSession> = None;

    while !shutdown.load(Ordering::Relaxed) {
        reap_finished_session(&mut active);

        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let reply = handle_client(&mut stream, &mut active, &engine, &config, &injector);
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(40));
            }
            Err(e) => {
                eprintln!("daemon accept error: {e}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    eprintln!("Shutting down tinydictate daemon...");
    if let Some(session) = active.take() {
        stop_session(session, config.notifications, config.sound_cues);
    }
    let _ = fs::remove_file(socket_path);
    Ok(())
}

fn handle_client(
    stream: &mut UnixStream,
    active: &mut Option<ActiveSession>,
    engine: &Arc<Engine>,
    config: &Config,
    injector: &Injector,
) -> String {
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    if reader.read_line(&mut line).is_err() {
        return "ERR read failed\n".to_string();
    }

    reap_finished_session(active);
    let cmd = line.trim();

    match cmd {
        "toggle" => {
            if let Some(session) = active.take() {
                stop_session(session, config.notifications, config.sound_cues);
                "OK idle\n".to_string()
            } else {
                start_session(active, engine, config, injector);
                "OK listening\n".to_string()
            }
        }
        "start" => {
            if active.is_none() {
                start_session(active, engine, config, injector);
            }
            "OK listening\n".to_string()
        }
        "stop" => {
            if let Some(session) = active.take() {
                stop_session(session, config.notifications, config.sound_cues);
            }
            "OK idle\n".to_string()
        }
        "status" => {
            if active.is_some() {
                "OK listening\n".to_string()
            } else {
                "OK idle\n".to_string()
            }
        }
        "ping" => "OK pong\n".to_string(),
        other => format!("ERR unknown command '{other}'\n"),
    }
}

fn start_session(
    active: &mut Option<ActiveSession>,
    engine: &Arc<Engine>,
    config: &Config,
    injector: &Injector,
) {
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker_engine = Arc::clone(engine);
    let worker_config = config.clone();
    let worker_injector = injector.clone();

    play_cue(config.sound_cues, SoundCue::Start);
    notify(config.notifications, "Dictation started", "Listening...");
    eprintln!("Session started");

    let handle = thread::spawn(move || {
        worker_engine.stream_microphone(&worker_config, &worker_injector, worker_stop, false)
    });

    *active = Some(ActiveSession { stop, handle });
}

fn stop_session(session: ActiveSession, notifications: bool, sound_cues: bool) {
    session.stop.store(true, Ordering::SeqCst);
    play_cue(sound_cues, SoundCue::Stop);
    match session.handle.join() {
        Ok(Ok(stats)) => {
            eprintln!(
                "Session stopped ({:.1}s, {} commits, {} chars)",
                stats.duration_secs, stats.commits, stats.chars_injected
            );
            notify(notifications, "Dictation stopped", "Finished transcribing.");
        }
        Ok(Err(err)) => {
            eprintln!("Session ended with error: {err:#}");
            notify(notifications, "Dictation error", &err.to_string());
        }
        Err(_) => {
            eprintln!("Session worker thread panicked");
        }
    }
}

fn reap_finished_session(active: &mut Option<ActiveSession>) {
    let finished = active
        .as_ref()
        .is_some_and(|session| session.handle.is_finished());
    if finished && let Some(session) = active.take() {
        match session.handle.join() {
            Ok(Ok(stats)) => {
                eprintln!(
                    "Session ended ({:.1}s, {} commits)",
                    stats.duration_secs, stats.commits
                );
            }
            Ok(Err(err)) => eprintln!("Session failed: {err:#}"),
            Err(_) => eprintln!("Session worker panicked"),
        }
    }
}

pub fn send_command(socket_path: &Path, command: &str) -> Result<String> {
    let mut stream = UnixStream::connect(socket_path).with_context(|| {
        format!(
            "could not connect to tinydictate daemon at {}.\nStart it with `tinydictate daemon` or `systemctl --user start tinydictate`.",
            socket_path.display()
        )
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;

    writeln!(stream, "{command}")?;
    stream.flush()?;

    let mut reply = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut reply)?;
    let trimmed = reply.trim();
    if let Some(rest) = trimmed.strip_prefix("OK ") {
        Ok(rest.to_string())
    } else if let Some(err) = trimmed.strip_prefix("ERR ") {
        bail!("daemon error: {err}");
    } else {
        bail!("unexpected daemon response: '{trimmed}'");
    }
}

pub fn query_status(socket_path: &Path) -> DaemonStatus {
    match send_command(socket_path, "status") {
        Ok(state) if state == "listening" => DaemonStatus::Listening,
        Ok(state) if state == "idle" => DaemonStatus::Idle,
        _ => DaemonStatus::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waybar_json_contains_expected_class() {
        assert!(
            DaemonStatus::Idle
                .waybar_json()
                .contains(r#""class":"idle""#)
        );
        assert!(
            DaemonStatus::Listening
                .waybar_json()
                .contains(r#""class":"listening""#)
        );
        assert!(
            DaemonStatus::Stopped
                .waybar_json()
                .contains(r#""class":"stopped""#)
        );
    }
}
