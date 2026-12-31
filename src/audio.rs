use std::env;
use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use anyhow::{Context, Result, bail};

/// 40 ms at 16 kHz — matches TinyASR's internal frame size.
pub const FRAME_SAMPLES: usize = 640;
pub const SAMPLE_RATE: u32 = tinyasr::SAMPLE_RATE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioBackend {
    PipeWire,
    PulseAudio,
    Alsa,
}

impl AudioBackend {
    pub fn binary(self) -> &'static str {
        match self {
            Self::PipeWire => "pw-record",
            Self::PulseAudio => "parec",
            Self::Alsa => "arecord",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PipeWire => "PipeWire (pw-record)",
            Self::PulseAudio => "PulseAudio (parec)",
            Self::Alsa => "ALSA (arecord)",
        }
    }
}

pub fn command_exists(name: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(name);
        candidate.is_file()
    })
}

pub fn detect_audio_backend() -> Result<AudioBackend> {
    for backend in [
        AudioBackend::PipeWire,
        AudioBackend::PulseAudio,
        AudioBackend::Alsa,
    ] {
        if command_exists(backend.binary()) {
            return Ok(backend);
        }
    }
    bail!("no supported audio capture binary found in PATH (tried pw-record, parec, arecord)");
}

pub struct AudioStream {
    backend: AudioBackend,
    child: Child,
    stdout: ChildStdout,
    byte_buf: Vec<u8>,
}

impl AudioStream {
    pub fn open(target: &str) -> Result<Self> {
        let backend = detect_audio_backend()?;
        let mut cmd = Command::new(backend.binary());

        match backend {
            AudioBackend::PipeWire => {
                cmd.args([
                    "--raw",
                    "--rate",
                    "16000",
                    "--channels",
                    "1",
                    "--format",
                    "s16",
                    "--latency",
                    "40ms",
                ]);
                if !target.trim().is_empty() {
                    cmd.args(["--target", target.trim()]);
                }
                cmd.arg("-");
            }
            AudioBackend::PulseAudio => {
                cmd.args([
                    "--raw",
                    "--rate=16000",
                    "--channels=1",
                    "--format=s16le",
                    "--latency-msec=40",
                ]);
                if !target.trim().is_empty() {
                    cmd.arg(format!("--device={}", target.trim()));
                }
            }
            AudioBackend::Alsa => {
                cmd.args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"]);
                if !target.trim().is_empty() {
                    cmd.args(["-D", target.trim()]);
                }
                cmd.arg("-");
            }
        }

        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn {}", backend.binary()))?;

        let stdout = child
            .stdout
            .take()
            .context("audio capture stdout was not piped")?;

        Ok(Self {
            backend,
            child,
            stdout,
            byte_buf: vec![0u8; FRAME_SAMPLES * 2],
        })
    }

    pub fn backend(&self) -> AudioBackend {
        self.backend
    }

    /// Reads up to `frames` mono 16 kHz samples into `out` (normalized to `[-1.0, 1.0]`).
    /// Returns `Ok(0)` on EOF.
    pub fn read_chunk(&mut self, out: &mut Vec<f32>, frames: usize) -> Result<usize> {
        let want_bytes = frames * 2;
        if self.byte_buf.len() < want_bytes {
            self.byte_buf.resize(want_bytes, 0);
        }

        let mut filled = 0;
        while filled < want_bytes {
            match self.stdout.read(&mut self.byte_buf[filled..want_bytes]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("failed reading audio from {}", self.backend.binary())
                    });
                }
            }
        }

        let usable_bytes = filled - (filled % 2);
        s16le_to_f32(&self.byte_buf[..usable_bytes], out);
        Ok(out.len())
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn s16le_to_f32(bytes: &[u8], out: &mut Vec<f32>) {
    out.clear();
    out.reserve(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
        out.push(f32::from(sample) / 32768.0);
    }
}

/// Reads a WAV file and converts it to mono 16 kHz `f32` audio in `[-1.0, 1.0]`.
pub fn read_wav_mono_16k(path: &Path) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("failed to open WAV file {}", path.display()))?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels.max(1));

    let raw_samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("failed to read float WAV samples")?,
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample.saturating_sub(1))) as f32;
            reader
                .samples::<i32>()
                .map(|res| res.map(|s| (s as f32) / max_val))
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("failed to read integer WAV samples")?
        }
    };

    let mono = downmix_to_mono(&raw_samples, channels);
    if spec.sample_rate == SAMPLE_RATE {
        Ok(mono)
    } else {
        Ok(resample_linear(&mono, spec.sample_rate, SAMPLE_RATE))
    }
}

pub fn downmix_to_mono(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }
    let scale = 1.0 / (channels as f32);
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() * scale)
        .collect()
}

pub fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 || from_rate == to_rate {
        return input.to_vec();
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let out_len = ((input.len() as f64) / ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = (i as f64) * ratio;
        let idx = (pos.floor() as usize).min(input.len() - 1);
        let next = (idx + 1).min(input.len() - 1);
        let frac = (pos - (idx as f64)) as f32;
        out.push(input[idx] * (1.0 - frac) + input[next] * frac);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_s16le_to_normalized_f32() {
        let samples: [i16; 3] = [0, 16384, -32768];
        let mut bytes = Vec::new();
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let mut out = Vec::new();
        s16le_to_f32(&bytes, &mut out);
        assert_eq!(out.len(), 3);
        assert!((out[0] - 0.0).abs() < 1e-6);
        assert!((out[1] - 0.5).abs() < 1e-6);
        assert!((out[2] - (-1.0)).abs() < 1e-6);
    }

    #[test]
    fn downmixes_stereo_to_mono() {
        let stereo = vec![1.0, -1.0, 0.5, 0.5];
        assert_eq!(downmix_to_mono(&stereo, 2), vec![0.0, 0.5]);
    }

    #[test]
    fn resamples_to_16k() {
        let input = vec![0.0, 0.5, 1.0, 0.5];
        let out = resample_linear(&input, 32_000, 16_000);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.0).abs() < 1e-6);
        assert!((out[1] - 1.0).abs() < 1e-6);
    }
}
