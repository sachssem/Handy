//! `punctuation`: which dictations come back without punctuation?
//!
//! Qwen3-ASR writes an occasional chunk without punctuation or capitals. Which
//! chunk depends on the audio window, the vocabulary and the context prompt,
//! and a small change to any of them moves it. The retries in
//! [`crate::chunk_overlap`], a new model file or a new engine version are
//! therefore measured on real dictations: this command decodes every recording
//! of the corpus as the app does (the app's cuts, [`OverlapDecode`], the
//! vocabulary and the context prompt the dictation had) and counts the chunks
//! that stay bare. It fails when a recording has more of them than its
//! manifest entry allows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use clap::Parser;
use serde::Deserialize;

use super::engine::{load_wav_16k, LoadedModel, ModelSpec};
use super::longform::{cut_in_child, decode_overlapped};
use crate::audio_toolkit::chunking::join_transcripts;
use crate::chunk_overlap::is_bare;

#[derive(Parser, Debug)]
pub struct PunctuationArgs {
    /// Directory with `manifest.toml`.
    #[arg(long, default_value = "bench/corpus/punctuation")]
    pub corpus: PathBuf,
    /// Directory with the local files, the recordings (`<id>.wav`) and
    /// `context.toml`, if not the corpus directory.
    #[arg(long)]
    pub audio: Option<PathBuf>,
    /// Model spec: `[name=][engine:]path` (same grammar as `run --models`).
    #[arg(long)]
    pub model: String,
    /// Base dir for a relative model path (default: the HF hub cache).
    #[arg(long)]
    pub models_dir: Option<PathBuf>,
    /// The Silero VAD model that scores the pauses.
    #[arg(
        long,
        default_value = "src-tauri/resources/models/silero-vad-v6.2-F32.gguf"
    )]
    pub vad: PathBuf,
    /// Report recordings over their allowance without a failing exit status.
    #[arg(long)]
    pub no_fail: bool,
    /// Write every recording's text to `<dir>/<id>.txt`, to compare two models
    /// on the same dictations. The texts quote the user: keep the directory
    /// out of the repository.
    #[arg(long)]
    pub texts: Option<PathBuf>,
}

/// The committed list of recordings. It holds no text of a dictation.
#[derive(Debug, Deserialize)]
struct Manifest {
    #[serde(rename = "case")]
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
struct Case {
    /// The recording's file name without `.wav`.
    id: String,
    /// Chunks that may stay bare: the count measured when the case was added.
    #[serde(default)]
    bare: usize,
}

/// What the dictations were decoded with. It quotes the user's text, so the
/// file stays local (gitignored).
#[derive(Debug, Default, Deserialize)]
struct LocalContext {
    /// The vocabulary of every run.
    #[serde(default)]
    vocab: Vec<String>,
    /// The context prompt of a recording, by case id.
    #[serde(default)]
    prompts: HashMap<String, String>,
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
}

pub(super) fn run(args: PunctuationArgs) -> Result<()> {
    if !args.vad.exists() {
        bail!("VAD model not found: {} (pass --vad)", args.vad.display());
    }
    let manifest: Manifest = read_toml(&args.corpus.join("manifest.toml"))?;
    let audio_dir = args.audio.as_ref().unwrap_or(&args.corpus);
    let context_path = audio_dir.join("context.toml");
    let context: LocalContext = if context_path.exists() {
        read_toml(&context_path)?
    } else {
        println!(
            "No {}: decoding without vocabulary and context prompts",
            context_path.display()
        );
        LocalContext::default()
    };

    let spec = ModelSpec::parse(
        &args.model,
        &args.models_dir.unwrap_or_else(super::default_hf_hub_dir),
    )?;
    println!("Loading {} from {}", spec.name, spec.path.display());
    let mut model = LoadedModel::load(&spec)?;
    model.warm_up();

    println!(
        "\n{:<20} {:>6} {:>6} {:>5} {:>6}  bare (allowed)",
        "recording", "audio", "chunks", "runs", "time"
    );
    let (mut missing, mut over, mut under) = (Vec::new(), Vec::new(), Vec::new());
    let (mut chunks_total, mut runs_total, mut bare_total) = (0, 0, 0);
    let started = Instant::now();
    for case in &manifest.cases {
        let wav = audio_dir.join(format!("{}.wav", case.id));
        if !wav.exists() {
            missing.push(case.id.as_str());
            continue;
        }
        let audio = load_wav_16k(&wav)?;
        let chunks = cut_in_child(std::slice::from_ref(&wav), &args.vad, &audio)?;
        let prompt = context.prompts.get(&case.id);
        let case_started = Instant::now();
        let (texts, runs) = decode_overlapped(
            &spec.name,
            &audio,
            &chunks,
            prompt.is_some(),
            |pcm, plain| {
                model.set_prompt(prompt.cloned().filter(|_| !plain));
                Ok(model.transcribe(pcm, None, &context.vocab)?.text)
            },
        )?;
        let bare = texts.iter().filter(|text| is_bare(text)).count();
        if let Some(dir) = &args.texts {
            std::fs::create_dir_all(dir)?;
            std::fs::write(
                dir.join(format!("{}.txt", case.id)),
                join_transcripts(&texts) + "\n",
            )?;
        }
        println!(
            "{:<20} {:>5.1}s {:>6} {:>5} {:>5.1}s  {bare} ({}){}",
            case.id,
            audio.len() as f64 / 16_000.0,
            chunks.len(),
            runs,
            case_started.elapsed().as_secs_f64(),
            case.bare,
            match bare.cmp(&case.bare) {
                std::cmp::Ordering::Greater => "  FAIL",
                std::cmp::Ordering::Less => "  better",
                std::cmp::Ordering::Equal => "",
            }
        );
        if bare > case.bare {
            over.push(case.id.as_str());
        } else if bare < case.bare {
            under.push(case.id.as_str());
        }
        chunks_total += chunks.len();
        runs_total += runs;
        bare_total += bare;
    }

    println!(
        "\n{chunks_total} chunks, {runs_total} runs, {bare_total} without punctuation, {:.1}s",
        started.elapsed().as_secs_f64()
    );
    if !under.is_empty() {
        println!(
            "Fewer bare chunks than allowed (lower `bare` in the manifest): {}",
            under.join(", ")
        );
    }
    if !missing.is_empty() {
        println!("No recording for: {}", missing.join(", "));
    }
    if chunks_total == 0 {
        bail!(
            "no recording of the corpus found in {}",
            audio_dir.display()
        );
    }
    if !over.is_empty() && !args.no_fail {
        bail!(
            "more chunks without punctuation than allowed: {}",
            over.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_committed_manifest_parses_and_holds_no_text() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../bench/corpus/punctuation/manifest.toml"
        );
        let manifest: Manifest = read_toml(Path::new(path)).unwrap();
        assert!(!manifest.cases.is_empty());
        for case in &manifest.cases {
            assert!(
                case.id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-'),
                "{} is not a recording name",
                case.id
            );
        }
    }

    #[test]
    fn a_local_context_gives_vocabulary_and_prompts() {
        let context: LocalContext = toml::from_str(
            "vocab = [\"Tailscale\"]\n[prompts]\nhandy-1 = \"Text before cursor: hallo\"\n",
        )
        .unwrap();
        assert_eq!(context.vocab, ["Tailscale"]);
        assert_eq!(context.prompts["handy-1"], "Text before cursor: hallo");
    }
}
