use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;

pub const HF_MODELS_BASE_URL: &str =
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";

pub const VAD_FILENAME: &str = "silero_vad.onnx";

/// Model packs published in `TelegramMessenger/TinyASR`.
pub const KNOWN_MODELS: &[(&str, &str)] = &[
    (
        "en-es-it-pt",
        "English, Spanish, Italian, Portuguese (~31 MiB)",
    ),
    ("en-ru-uk", "English, Russian, Ukrainian (~32 MiB)"),
    ("fr-de", "French, German (~31 MiB)"),
    (
        "nl-sv-no-da-is-af",
        "Dutch, Swedish, Norwegian, Danish, Icelandic, Afrikaans (~37 MiB)",
    ),
    ("pl-cs-sk", "Polish, Czech, Slovak (~30 MiB)"),
    (
        "bg-sr-hr-bs-sl-mk",
        "Bulgarian, Serbian, Croatian, Bosnian, Slovenian, Macedonian (~35 MiB)",
    ),
    ("ro-sq", "Romanian, Albanian (~35 MiB)"),
    ("hu-fi-et", "Hungarian, Finnish, Estonian (~36 MiB)"),
    ("lt-lv", "Lithuanian, Latvian (~35 MiB)"),
    ("el", "Greek (~34 MiB)"),
    ("tr-az", "Turkish, Azerbaijani (~30 MiB)"),
    ("ar", "Arabic (~30 MiB)"),
    ("he", "Hebrew (~36 MiB)"),
    ("fa", "Persian (~34 MiB)"),
    ("hi-mr-ur", "Hindi, Marathi, Urdu (~30 MiB)"),
    ("bn", "Bengali (~34 MiB)"),
    ("ja", "Japanese (~37 MiB)"),
    ("ko", "Korean (~36 MiB)"),
    ("zh", "Chinese (~36 MiB)"),
    ("yue", "Cantonese (~38 MiB)"),
    ("vi", "Vietnamese (~35 MiB)"),
    ("id-ms", "Indonesian, Malay (~30 MiB)"),
    ("th-lo", "Thai, Lao (~35 MiB)"),
];

pub fn validate_model_name(name: &str) -> Result<String> {
    let clean = name.trim().trim_end_matches(".gz").trim_end_matches(".tzf");

    if clean.is_empty() {
        bail!("model name cannot be empty");
    }
    if !clean
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("invalid model name '{name}': only ASCII letters, digits, '-' and '_' are allowed");
    }
    Ok(clean.to_string())
}

pub fn asr_model_path(models_dir: &Path, model_name: &str) -> Result<PathBuf> {
    let clean = validate_model_name(model_name)?;
    Ok(models_dir.join(format!("{clean}.tzf")))
}

pub fn vad_model_path(models_dir: &Path) -> PathBuf {
    models_dir.join(VAD_FILENAME)
}

pub fn ensure_models_present(models_dir: &Path, model_name: &str) -> Result<(PathBuf, PathBuf)> {
    let clean = validate_model_name(model_name)?;
    let asr = asr_model_path(models_dir, &clean)?;
    let vad = vad_model_path(models_dir);

    if !asr.exists() || !vad.exists() {
        let mut missing = Vec::new();
        if !asr.exists() {
            missing.push(asr.display().to_string());
        }
        if !vad.exists() {
            missing.push(vad.display().to_string());
        }
        bail!(
            "missing required model file(s):\n  - {}\nRun `tinydictate download --model {}` to fetch them.",
            missing.join("\n  - "),
            clean
        );
    }

    Ok((asr, vad))
}

pub fn download_models(
    models_dir: &Path,
    model_name: &str,
    force: bool,
) -> Result<(PathBuf, PathBuf)> {
    let clean = validate_model_name(model_name)?;
    fs::create_dir_all(models_dir)
        .with_context(|| format!("failed to create models directory {}", models_dir.display()))?;

    let asr_dest = asr_model_path(models_dir, &clean)?;
    let vad_dest = vad_model_path(models_dir);

    let asr_url = format!("{HF_MODELS_BASE_URL}/{clean}.tzf.gz");
    let vad_url = format!("{HF_MODELS_BASE_URL}/{VAD_FILENAME}.gz");

    download_and_gunzip(&asr_url, &asr_dest, force)?;
    download_and_gunzip(&vad_url, &vad_dest, force)?;

    Ok((asr_dest, vad_dest))
}

fn download_and_gunzip(url: &str, dest: &Path, force: bool) -> Result<()> {
    if dest.exists() && !force {
        eprintln!("Already present: {}", dest.display());
        return Ok(());
    }

    eprintln!("Downloading {url} ...");
    let response = ureq::get(url)
        .set(
            "User-Agent",
            concat!("tinydictate/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .with_context(|| format!("failed to download {url}"))?;

    let tmp_path = dest.with_extension("download.tmp");
    let mut decoder = GzDecoder::new(response.into_reader());
    let mut out = File::create(&tmp_path)
        .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;

    let written = match io::copy(&mut decoder, &mut out) {
        Ok(n) => n,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| format!("failed while decompressing {url}"));
        }
    };
    out.flush()?;
    drop(out);

    fs::rename(&tmp_path, dest)
        .with_context(|| format!("failed to move downloaded model to {}", dest.display()))?;

    eprintln!(
        "Saved {} ({:.1} MiB uncompressed)",
        dest.display(),
        written as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_strips_model_extensions() {
        assert_eq!(validate_model_name("en-es-it-pt").unwrap(), "en-es-it-pt");
        assert_eq!(
            validate_model_name("en-es-it-pt.tzf.gz").unwrap(),
            "en-es-it-pt"
        );
        assert_eq!(validate_model_name("fr-de.tzf").unwrap(), "fr-de");
    }

    #[test]
    fn rejects_invalid_model_names() {
        assert!(validate_model_name("").is_err());
        assert!(validate_model_name("../secret").is_err());
        assert!(validate_model_name("a/b").is_err());
        assert!(validate_model_name("en ru").is_err());
    }
}
