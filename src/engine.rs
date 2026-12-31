use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Result, anyhow};

use crate::audio::{AudioStream, FRAME_SAMPLES};
use crate::config::Config;
use crate::inject::Injector;
use crate::models::ensure_models_present;
use crate::text::{format_words, prepare_commit_text};

#[derive(Debug, Default)]
pub struct SessionStats {
    pub commits: usize,
    pub chars_injected: usize,
    pub duration_secs: f64,
}

pub struct Engine {
    models: tinyasr::Models,
    model_name: String,
    threads: usize,
}

impl Engine {
    pub fn load(models_dir: &Path, config: &Config) -> Result<Self> {
        let (asr_path, vad_path) = ensure_models_present(models_dir, &config.model)?;
        let mut models = tinyasr::Models::load_file(&asr_path, &vad_path)
            .map_err(|e| anyhow!("failed to load TinyASR models: {e}"))?;

        let threads = config.effective_threads();
        models.set_threads(threads);

        Ok(Self {
            models,
            model_name: config.model.clone(),
            threads,
        })
    }

    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    pub fn threads(&self) -> usize {
        self.threads
    }

    pub fn langs(&self) -> Vec<&str> {
        self.models.langs()
    }

    fn create_session(&self, config: &Config) -> Result<tinyasr::Session<'_>> {
        let start = Instant::now();
        let options = tinyasr::Options {
            clock: Some(Box::new(move || start.elapsed().as_secs_f64())),
            beam: config.effective_beam(),
            low_cpu: config.low_cpu,
            ..tinyasr::Options::default()
        };

        let mut session = tinyasr::Session::new(&self.models, &config.language, options)
            .map_err(|e| anyhow!("failed to start TinyASR session: {e}"))?;

        if !config.context_phrases.is_empty() {
            let refs: Vec<&str> = config.context_phrases.iter().map(String::as_str).collect();
            session.set_context_phrases(&refs, tinyasr::DEFAULT_CONTEXT_SCORE);
        }

        Ok(session)
    }

    /// Streams live audio from the system microphone until `stop` becomes `true`,
    /// injecting committed sentences as they finish and flushing the tail on stop.
    pub fn stream_microphone(
        &self,
        config: &Config,
        injector: &Injector,
        stop: Arc<AtomicBool>,
        show_partials: bool,
    ) -> Result<SessionStats> {
        let started = Instant::now();
        let mut session = self.create_session(config)?;
        let mut audio = AudioStream::open(&config.audio_target)?;

        let mut samples = Vec::with_capacity(FRAME_SAMPLES);
        let mut stats = SessionStats::default();
        let mut last_partial_len = 0usize;

        while !stop.load(Ordering::Relaxed) {
            let n = audio.read_chunk(&mut samples, FRAME_SAMPLES)?;
            if n == 0 {
                break;
            }
            for event in session.push(&samples) {
                handle_event(
                    event,
                    config.trailing_space,
                    injector,
                    show_partials,
                    &mut last_partial_len,
                    &mut stats,
                )?;
            }
        }

        // Release microphone immediately before running the final flush pass.
        drop(audio);

        for event in session.finish() {
            handle_event(
                event,
                config.trailing_space,
                injector,
                show_partials,
                &mut last_partial_len,
                &mut stats,
            )?;
        }

        if show_partials && last_partial_len > 0 {
            clear_partial_line(last_partial_len);
        }

        stats.duration_secs = started.elapsed().as_secs_f64();
        Ok(stats)
    }

    /// Transcribes an in-memory 16 kHz mono audio buffer using the same streaming
    /// session pipeline used for live dictation.
    pub fn transcribe_samples(&self, config: &Config, samples: &[f32]) -> Result<String> {
        let mut session = self.create_session(config)?;
        let mut parts = Vec::new();

        for chunk in samples.chunks(FRAME_SAMPLES) {
            for event in session.push(chunk) {
                if let tinyasr::Event::Commit(words) = event {
                    let s = format_words(&words);
                    if !s.is_empty() {
                        parts.push(s);
                    }
                }
            }
        }

        for event in session.finish() {
            if let tinyasr::Event::Commit(words) = event {
                let s = format_words(&words);
                if !s.is_empty() {
                    parts.push(s);
                }
            }
        }

        Ok(parts.join(" "))
    }
}

fn handle_event(
    event: tinyasr::Event,
    trailing_space: bool,
    injector: &Injector,
    show_partials: bool,
    last_partial_len: &mut usize,
    stats: &mut SessionStats,
) -> Result<()> {
    match event {
        tinyasr::Event::Commit(words) => {
            if let Some(text) = prepare_commit_text(&words, trailing_space) {
                if show_partials && *last_partial_len > 0 {
                    clear_partial_line(*last_partial_len);
                    *last_partial_len = 0;
                }
                injector.inject(&text)?;
                stats.commits += 1;
                stats.chars_injected += text.chars().count();
            }
        }
        tinyasr::Event::Partial { open, tail } if show_partials => {
            let mut combined = open;
            combined.extend(tail);
            let preview = format_words(&combined);
            let display = truncate_tail(&preview, 79);
            let mut stderr = std::io::stderr().lock();
            let pad = last_partial_len.saturating_sub(display.len());
            let _ = write!(stderr, "\r> {display}{}", " ".repeat(pad));
            let _ = stderr.flush();
            *last_partial_len = display.len() + 2;
        }
        tinyasr::Event::Partial { .. }
        | tinyasr::Event::Replace(_)
        | tinyasr::Event::Eou { .. } => {}
    }
    Ok(())
}

fn truncate_tail(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let skip = total - max_chars;
    let tail: String = s.chars().skip(skip).collect();
    format!("…{tail}")
}

fn clear_partial_line(len: usize) {
    let mut stderr = std::io::stderr().lock();
    let _ = write!(stderr, "\r{}\r", " ".repeat(len + 2));
    let _ = stderr.flush();
}
