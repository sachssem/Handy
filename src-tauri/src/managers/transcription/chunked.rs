//! Long-form chunked decoding, shared by a live recording and a batch clip:
//! both cut the same audio at the same pauses and decode it the same way.

use std::time::Instant;

use log::info;
use tauri::Emitter;
use transcribe_cpp::{RunOptions, Transcript};

use super::{RunSetup, TranscriptionManager};
use crate::audio_toolkit::chunking::Chunker;
use crate::engine_supervisor::{CancelMark, EngineError, LoadedInfo};
use crate::language_detection::Plan;
use crate::managers::audio::create_detector;
use crate::settings::{AppSettings, VadBackend};

/// fork(voice-control): the overlay's progress event, sent when a chunk's
/// decode starts.
const PROGRESS_EVENT: &str = "transcription-progress";
/// fork(voice-control): audio shorter than this shows no progress; its decode
/// is over before a meter could say anything.
const PROGRESS_MIN_SAMPLES: usize = 15 * 16_000;
/// fork(voice-control): decode seconds per second of audio, assumed until the
/// first chunk is measured (the app measures 4x to 10x real time).
const DEFAULT_DECODE_RATE: f64 = 0.15;

/// fork(voice-control): the share of the audio that is decoded (`from`), the
/// share that will be once the chunk in work is done (`to`), both between 0
/// and 1, and how long that chunk probably takes. The overlay moves its meter
/// from one to the other over that time.
#[derive(Clone, serde::Serialize)]
struct Progress {
    from: f64,
    to: f64,
    eta_ms: u64,
}

/// How a chunked decode's runs are set up: known up front (a whole clip), or
/// once the first chunk's audio can pick the language (a live recording).
pub(super) enum ChunkSetup {
    Ready(Box<RunSetup>),
    Pending(Box<PendingSetup>),
}

/// What a chunked decode's setup is resolved from.
pub(super) struct PendingSetup {
    pub plan: Plan,
    pub info: LoadedInfo,
    pub settings: AppSettings,
}

impl ChunkSetup {
    /// The setup, resolving a pending one with `audio`.
    fn resolve(&mut self, tm: &TranscriptionManager, audio: &[f32]) -> &RunSetup {
        if let Self::Pending(pending) = self {
            let setup = tm.setup_for(&pending.info, &pending.settings, &pending.plan, audio);
            *self = Self::Ready(Box::new(setup));
        }
        match self {
            Self::Ready(setup) => setup,
            Self::Pending(_) => unreachable!("resolved above"),
        }
    }
}

/// Cuts audio at pauses as it arrives and decodes each chunk once its cut is
/// certain, so a recording has only its last chunk left when it stops.
pub(super) struct ChunkedDecode<'a> {
    tm: &'a TranscriptionManager,
    /// Every chunk's run stops with one cancel.
    mark: CancelMark,
    setup: ChunkSetup,
    model_id: String,
    chunker: Chunker,
    /// fork(voice-control): chunks are decoded with their neighbours' audio.
    overlap: crate::chunk_overlap::OverlapDecode,
    /// fork(voice-control): samples decoded, and the whole length once it is
    /// known, for the overlay's progress.
    decoded_samples: usize,
    total_samples: Option<usize>,
    /// fork(voice-control): decode seconds per second of audio, from the
    /// chunk decoded last.
    decode_rate: f64,
    transcripts: Vec<Transcript>,
    /// The first run that failed or was cancelled; nothing more is decoded
    /// after it.
    failure: Option<EngineError>,
}

impl<'a> ChunkedDecode<'a> {
    pub(super) fn new(
        tm: &'a TranscriptionManager,
        mark: CancelMark,
        setup: ChunkSetup,
        model_id: &str,
        backend: VadBackend,
    ) -> Self {
        // The VAD is only loaded if the audio turns out long enough to cut.
        let app_handle = tm.app_handle.clone();
        Self {
            tm,
            mark,
            setup,
            model_id: model_id.to_string(),
            chunker: Chunker::new(Box::new(move || create_detector(backend, &app_handle))),
            overlap: crate::chunk_overlap::OverlapDecode::new(model_id),
            decoded_samples: 0,
            total_samples: None,
            decode_rate: DEFAULT_DECODE_RATE,
            transcripts: Vec::new(),
            failure: None,
        }
    }

    /// A whole clip's chunks, decoded in order, and the setup they ran with.
    pub(super) fn decode_clip(
        tm: &'a TranscriptionManager,
        mark: CancelMark,
        setup: ChunkSetup,
        audio: Vec<f32>,
        model_id: &str,
        backend: VadBackend,
    ) -> Result<(Vec<Transcript>, RunSetup), EngineError> {
        let mut decode = Self::new(tm, mark, setup, model_id, backend);
        // fork(voice-control): a clip's length is known up front.
        decode.total_samples = Some(audio.len());
        decode.push(audio);
        decode.finish()
    }

    /// Samples pushed so far.
    pub(super) fn samples(&self) -> usize {
        self.chunker.samples()
    }

    /// Chunks decoded so far.
    pub(super) fn decoded(&self) -> usize {
        self.transcripts.len()
    }

    /// Whether a failure already ended the decode; [`finish`](Self::finish)
    /// reports it.
    pub(super) fn failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Adds audio, decoding each chunk it makes certain.
    pub(super) fn push(&mut self, pcm: Vec<f32>) {
        if self.failure.is_some() {
            return;
        }
        let chunks = self.chunker.push(pcm);
        self.decode(chunks);
    }

    /// Decodes what is left. Every chunk's transcript in order and the setup
    /// they ran with, or the run that failed or was cancelled.
    pub(super) fn finish(mut self) -> Result<(Vec<Transcript>, RunSetup), EngineError> {
        if self.failure.is_none() {
            // fork(voice-control): a recording's length is known once it stops.
            self.total_samples = Some(self.chunker.samples());
            let chunks = self.chunker.finish();
            self.decode(chunks);
        }
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        if self.transcripts.len() > 1 {
            info!(
                "Decoded {:.1}s of audio in {} chunks",
                self.samples() as f64 / 16_000.0,
                self.transcripts.len()
            );
        }
        // No chunk at all (no audio) still needs a setup to finish with.
        self.setup.resolve(self.tm, &[]);
        let ChunkSetup::Ready(setup) = self.setup else {
            unreachable!("resolved above")
        };
        Ok((self.transcripts, *setup))
    }

    /// fork(voice-control): tell the overlay that the decode of a chunk of
    /// `chunk_samples` starts. Nothing while the length is unknown (a
    /// recording that still runs shows its levels) or for short audio.
    fn report_progress(&self, chunk_samples: usize) {
        let Some(total) = self.total_samples else {
            return;
        };
        if total < PROGRESS_MIN_SAMPLES {
            return;
        }
        let share = |samples: usize| (samples as f64 / total as f64).min(1.0);
        let progress = Progress {
            from: share(self.decoded_samples),
            to: share(self.decoded_samples + chunk_samples),
            eta_ms: (chunk_samples as f64 / 16.0 * self.decode_rate) as u64,
        };
        let _ = self.tm.app_handle.emit(PROGRESS_EVENT, progress);
    }

    fn decode(&mut self, chunks: Vec<Vec<f32>>) {
        let mut chunks = chunks.into_iter().peekable();
        while let Some(chunk) = chunks.next() {
            if self.failure.is_some() {
                return;
            }
            // The first chunk picks the language for every chunk.
            let setup = self.setup.resolve(self.tm, &chunk);
            let run_options = setup.run_options.clone();
            // fork(voice-control): the setup's ASR bias state.
            let bias = std::sync::Arc::clone(&setup.bias);
            let chunk_samples = chunk.len();
            let audio_secs = chunk_samples as f64 / 16_000.0;
            let started = Instant::now();
            self.report_progress(chunk_samples);
            // fork(voice-control): decoded with the audio around the chunk
            // and cut at the seam to the chunk before (see `chunk_overlap`).
            let after = chunks
                .peek()
                .map_or(self.chunker.upcoming(), |next| next.as_slice());
            let (tm, mark, model_id) = (self.tm, self.mark, &self.model_id);
            // A chunk that comes back without punctuation is decoded again
            // without the context prompt (`plain`).
            let prompted = run_options.prompt.is_some();
            match self.overlap.decode(
                chunk,
                after,
                self.transcripts.last_mut(),
                prompted,
                |pcm, plain| {
                    if plain {
                        tm.run_batch(
                            mark,
                            pcm,
                            &RunOptions {
                                prompt: None,
                                ..run_options.clone()
                            },
                            &bias,
                            model_id,
                        )
                    } else {
                        tm.run_batch(mark, pcm, &run_options, &bias, model_id)
                    }
                },
            ) {
                Ok(transcript) => {
                    // fork(voice-control): the engine's own stage times tell
                    // a slow model run from time lost around it.
                    let (mel_ms, encode_ms, decode_ms) = (
                        transcript.timings.mel_ms,
                        transcript.timings.encode_ms,
                        transcript.timings.decode_ms,
                    );
                    self.transcripts.push(transcript);
                    self.decoded_samples += chunk_samples;
                    // Real-time factor: audio seconds decoded per second of
                    // wall clock. Floored so a near-instant decode reports a
                    // large factor instead of infinity.
                    let elapsed_secs = started.elapsed().as_secs_f64().max(1e-6);
                    if audio_secs > 0.0 {
                        self.decode_rate = elapsed_secs / audio_secs;
                    }
                    info!(
                        "Decoded long-form chunk {} ({:.1}s of audio) in {:.2}s ({:.0}x real time; \
                         engine mel {:.0} ms, encode {:.0} ms, decode {:.0} ms)",
                        self.transcripts.len(),
                        audio_secs,
                        elapsed_secs,
                        audio_secs / elapsed_secs,
                        mel_ms,
                        encode_ms,
                        decode_ms
                    );
                }
                Err(e) => {
                    info!("Chunk decoding stopped: {}", e);
                    self.failure = Some(e);
                }
            }
        }
    }
}
