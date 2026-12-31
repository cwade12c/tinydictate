use std::f32::consts::PI;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;

use crate::audio::command_exists;

const CUE_SAMPLE_RATE: u32 = 16_000;
const CUE_AMPLITUDE: f32 = 0.16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundCue {
    Start,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackBackend {
    PipeWire,
    PulseAudio,
    Alsa,
}

impl PlaybackBackend {
    pub fn binary(self) -> &'static str {
        match self {
            Self::PipeWire => "pw-play",
            Self::PulseAudio => "paplay",
            Self::Alsa => "aplay",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PipeWire => "PipeWire (pw-play)",
            Self::PulseAudio => "PulseAudio (paplay)",
            Self::Alsa => "ALSA (aplay)",
        }
    }
}

pub fn detect_playback_backend() -> Option<PlaybackBackend> {
    [
        PlaybackBackend::PipeWire,
        PlaybackBackend::PulseAudio,
        PlaybackBackend::Alsa,
    ]
    .into_iter()
    .find(|b| command_exists(b.binary()))
}

/// Synthesizes a short, click-free 16 kHz mono s16le two-tone chime.
pub fn synthesize_cue_pcm(cue: SoundCue) -> Vec<u8> {
    let notes: &[(f32, usize)] = match cue {
        // Gentle ascending C5 -> E5 chime
        SoundCue::Start => &[(523.25, 60), (659.25, 70)],
        // Gentle descending D5 -> A4 chime
        SoundCue::Stop => &[(587.33, 60), (440.00, 70)],
    };

    let mut pcm = Vec::new();
    for &(freq_hz, duration_ms) in notes {
        let total_samples = (CUE_SAMPLE_RATE as usize * duration_ms) / 1000;
        let fade_samples = (total_samples / 5).max(1);
        for i in 0..total_samples {
            let t = (i as f32) / (CUE_SAMPLE_RATE as f32);
            let env = if i < fade_samples {
                0.5 * (1.0 - (PI * (i as f32) / (fade_samples as f32)).cos())
            } else if i >= total_samples - fade_samples {
                let rem = (total_samples - 1 - i) as f32;
                0.5 * (1.0 - (PI * rem / (fade_samples as f32)).cos())
            } else {
                1.0
            };
            let sample = (2.0 * PI * freq_hz * t).sin() * CUE_AMPLITUDE * env;
            let s16 = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            pcm.extend_from_slice(&s16.to_le_bytes());
        }
    }
    pcm
}

/// Plays a subtle start/stop chime asynchronously so it never blocks recording.
pub fn play_cue(enabled: bool, cue: SoundCue) {
    if !enabled {
        return;
    }
    let Some(backend) = detect_playback_backend() else {
        return;
    };
    let pcm = synthesize_cue_pcm(cue);
    thread::spawn(move || {
        let mut cmd = Command::new(backend.binary());
        match backend {
            PlaybackBackend::PipeWire => {
                cmd.args([
                    "--raw",
                    "--rate",
                    "16000",
                    "--channels",
                    "1",
                    "--format",
                    "s16",
                    "--media-role",
                    "Notification",
                    "-",
                ]);
            }
            PlaybackBackend::PulseAudio => {
                cmd.args(["--raw", "--rate=16000", "--channels=1", "--format=s16le"]);
            }
            PlaybackBackend::Alsa => {
                cmd.args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"]);
            }
        }

        if let Ok(mut child) = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(&pcm);
            }
            let _ = child.wait();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_smooth_non_empty_chimes() {
        for cue in [SoundCue::Start, SoundCue::Stop] {
            let pcm = synthesize_cue_pcm(cue);
            // 130 ms @ 16 kHz * 2 bytes = 4160 bytes
            assert_eq!(pcm.len(), 4160);
            let samples: Vec<i16> = pcm
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect();
            assert_eq!(samples[0], 0);
            assert_eq!(*samples.last().unwrap(), 0);
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(peak > 1000 && peak <= 6000, "unexpected peak: {peak}");
        }
    }
}
