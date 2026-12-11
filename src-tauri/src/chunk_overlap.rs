//! fork(voice-control): long-form chunks decoded with shared audio.
//!
//! Upstream cuts long audio at pauses and decodes every chunk on its own. A
//! model ends each chunk like a sentence and starts the next one cold, so a
//! cut inside a sentence leaves "… wäre ja. die Taster …" in the text, and a
//! cut inside a compound splits the word. Handy's recordings have their
//! silence removed, so a pause inside a sentence looks like one between two.
//!
//! Each chunk is therefore decoded with [`OVERLAP_SAMPLES`] of its neighbours
//! on both sides, and the two texts are joined in the middle of the words
//! they agree on ([`stitch`]): the forced sentence end and the cold start
//! fall into the discarded halves.
//!
//! Qwen3-ASR also writes an occasional chunk without any punctuation or
//! capitals. The same audio decodes the same way, so such a chunk is decoded
//! again with its window moved ([`ATTEMPTS`]). A chunk at a recording's edge
//! has no other window to move to, and a dictation of one chunk has none at
//! all; those are decoded again without the audio after them or with silence
//! around them ([`windows`]).
//!
//! The context prompt (the text before the caret) tips a chunk into that
//! state three times as often: 15 % of the journal's prompted dictations came
//! back bare, 5 % of the others (224 dictations up to 2026-12-11). A dictation
//! that stayed bare under every window came back punctuated without its
//! prompt, so a prompted chunk's first retry is the same audio without it.
//!
//! Measured with `handy-bench longform` on 39 cuts of real dictations
//! (2026-11-21, Qwen3-ASR 1.7B Q5_K_M): 3 s per side leaves no cut artefact
//! and matches 5-20 words at every seam; 1 s matches too few, 6 s only costs
//! time. See docs/fork-patches.md.

use std::ops::Range;

use log::{debug, warn};
use transcribe_cpp::Transcript;

use crate::audio_toolkit::chunking::is_unspaced;

const RATE: usize = 16_000;
/// Audio of the neighbouring chunk decoded with a chunk, per side.
const OVERLAP_SAMPLES: usize = 3 * RATE;
/// How far a retry moves a window's edge.
const SHIFT_SAMPLES: usize = RATE * 3 / 2;
/// Audio before and after a chunk that each attempt adds to it. The first is
/// the normal decode; the rest only run for a chunk that came back bare.
const ATTEMPTS: [(usize, usize); 4] = [
    (OVERLAP_SAMPLES, OVERLAP_SAMPLES),
    (OVERLAP_SAMPLES + SHIFT_SAMPLES, OVERLAP_SAMPLES),
    (OVERLAP_SAMPLES, OVERLAP_SAMPLES + SHIFT_SAMPLES),
    (
        OVERLAP_SAMPLES + 2 * SHIFT_SAMPLES,
        OVERLAP_SAMPLES + SHIFT_SAMPLES,
    ),
];
/// The most audio any attempt takes from the chunk before.
const KEEP_SAMPLES: usize = OVERLAP_SAMPLES + 2 * SHIFT_SAMPLES;
/// A bare chunk is decoded again at most this often.
const MAX_RETRIES: usize = 3;
/// The fewest words a text needs to count as bare (see [`is_bare`]).
const MIN_BARE_WORDS: usize = 8;
/// Silence a retry puts in front of a window that has no other one to move to.
const LEAD_SILENCE_SAMPLES: usize = RATE * 3 / 10;
/// Silence a retry appends to a window that has no audio after it.
const TAIL_SILENCE_SAMPLES: usize = RATE;

/// One decode of a chunk: the neighbours' audio it takes and the silence
/// around that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    /// Samples of the chunk before.
    lead: usize,
    /// Samples of the audio after.
    trail: usize,
    silence_before: usize,
    silence_after: usize,
    /// Decode without the context prompt.
    plain: bool,
}

/// The windows a chunk is decoded with: the normal one, then the retries for
/// a chunk that came back bare. `before` and `after` are the samples there
/// are on each side; `prompted` says that the runs carry a context prompt.
///
/// At a recording's edges a moved window is the same window, and a dictation
/// of one chunk has no neighbour at all. Those chunks get what changed a bare
/// decode in the measurements (see the module docs): the window without the
/// audio after it, silence in front and silence behind. A prompted chunk
/// first gets its normal window again without the prompt.
fn windows(before: usize, after: usize, prompted: bool) -> Vec<Window> {
    let mut windows: Vec<Window> = Vec::new();
    let mut add = |window: Window| {
        if windows.len() <= MAX_RETRIES && !windows.contains(&window) {
            windows.push(window);
        }
    };
    let first = Window {
        lead: OVERLAP_SAMPLES.min(before),
        trail: OVERLAP_SAMPLES.min(after),
        silence_before: 0,
        silence_after: 0,
        plain: false,
    };
    add(first);
    if prompted {
        add(Window {
            plain: true,
            ..first
        });
    }
    for (earlier, later) in ATTEMPTS {
        add(Window {
            lead: earlier.min(before),
            trail: later.min(after),
            ..first
        });
    }
    add(Window { trail: 0, ..first });
    add(Window {
        silence_before: LEAD_SILENCE_SAMPLES,
        ..first
    });
    if first.trail == 0 {
        add(Window {
            silence_after: TAIL_SILENCE_SAMPLES,
            ..first
        });
    }
    windows
}

/// Whether a bare chunk of this model is worth decoding again. Only where it
/// was measured: a model that never punctuates would retry every chunk.
fn retries_bare(model_id: &str) -> bool {
    model_id.to_ascii_lowercase().contains("qwen3-asr")
}

/// One transcription's chunks, decoded in order with shared audio.
pub struct OverlapDecode {
    retry_bare: bool,
    /// The end of the chunk before.
    before: Vec<f32>,
    /// Samples past its own end the chunk before was decoded with.
    trail: usize,
}

impl OverlapDecode {
    pub fn new(model_id: &str) -> Self {
        Self {
            retry_bare: retries_bare(model_id),
            before: Vec::new(),
            trail: 0,
        }
    }

    /// Decode `chunk` with the audio around it and join it to `previous`, the
    /// chunk before: both texts are cut at their seam, so the chunks' texts
    /// still join with a plain space. `after` is the audio that follows the
    /// chunk, as far as it is known. `prompted` says that the runs carry a
    /// context prompt. `run` decodes one window; its flag asks for a run
    /// without that prompt.
    pub fn decode<E>(
        &mut self,
        chunk: Vec<f32>,
        after: &[f32],
        previous: Option<&mut Transcript>,
        prompted: bool,
        mut run: impl FnMut(Vec<f32>, bool) -> Result<Transcript, E>,
    ) -> Result<Transcript, E> {
        let windows = windows(self.before.len(), after.len(), prompted);
        let mut decode = |window: Window| {
            let Window {
                lead,
                trail,
                silence_before,
                silence_after,
                plain,
            } = window;
            let mut pcm =
                Vec::with_capacity(silence_before + lead + chunk.len() + trail + silence_after);
            pcm.resize(silence_before, 0.0);
            pcm.extend_from_slice(&self.before[self.before.len() - lead..]);
            pcm.extend_from_slice(&chunk);
            pcm.extend_from_slice(&after[..trail]);
            pcm.resize(pcm.len() + silence_after, 0.0);
            run(pcm, plain)
        };
        let (mut lead, mut trail) = (windows[0].lead, windows[0].trail);
        let mut transcript = decode(windows[0])?;
        if self.retry_bare && is_bare(&transcript.text) {
            // If every window comes back bare, the speech may simply have no
            // sentences: the first decode stays.
            for &window in &windows[1..] {
                debug!("Chunk came back without punctuation; decoding it again ({window:?})");
                let again = decode(window)?;
                if !is_bare(&again.text) {
                    (transcript, (lead, trail)) = (again, (window.lead, window.trail));
                    break;
                }
            }
        }

        if let Some(previous) = previous {
            let shared = self.trail + lead;
            let window = lead + chunk.len() + trail;
            trim_seam(&mut previous.text, &mut transcript.text, shared, window);
        }

        self.trail = trail;
        self.before
            .extend_from_slice(&chunk[chunk.len().saturating_sub(KEEP_SAMPLES)..]);
        let excess = self.before.len().saturating_sub(KEEP_SAMPLES);
        self.before.drain(..excess);
        Ok(transcript)
    }
}

/// Cut `first` and `second` at their seam. `second` was decoded from `window`
/// samples, the first `shared` of which `first` heard too.
fn trim_seam(first: &mut String, second: &mut String, shared: usize, window: usize) {
    // A chunk without text (silence) has no seam to find.
    if shared == 0 || first.trim().is_empty() || second.trim().is_empty() {
        return;
    }
    let rate = tokens(second).len() as f64 / window as f64;
    let expected = (rate * shared as f64).round() as usize;
    let seam = stitch(first, second, expected);
    if seam.run == 0 {
        warn!("Long-form chunks share no words at their seam; joined by the expected overlap");
    }
    first.truncate(seam.keep_first);
    *second = second.split_off(seam.skip_second);
}

/// Where two chunk texts that share audio are joined.
#[derive(Debug, PartialEq)]
struct Seam {
    /// Bytes of the first text to keep.
    keep_first: usize,
    /// Bytes of the second text to drop.
    skip_second: usize,
    /// Words in the run both texts agree on; 0 when they share none and the
    /// seam was placed by the expected overlap alone.
    run: usize,
}

/// A word, or one character of a script written without spaces.
struct Token {
    range: Range<usize>,
    /// What has to match: its letters and digits in lowercase. Empty for
    /// punctuation.
    key: String,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut open: Option<usize> = None;
    let close = |open: &mut Option<usize>, end: usize, tokens: &mut Vec<Token>| {
        if let Some(start) = open.take() {
            let key = text[start..end]
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            tokens.push(Token {
                range: start..end,
                key,
            });
        }
    };
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            close(&mut open, at, &mut tokens);
        } else if is_unspaced(c) {
            close(&mut open, at, &mut tokens);
            open = Some(at);
            close(&mut open, at + c.len_utf8(), &mut tokens);
        } else if open.is_none() {
            open = Some(at);
        }
    }
    close(&mut open, text.len(), &mut tokens);
    tokens
}

/// A chunk the model wrote (nearly) without punctuation: under one mark per
/// 25 words. From 8 words on, because a punctuated dictation of that length
/// ends in a mark at least: of the journal's 53 dictations of 5 to 19 words,
/// the 5 without any mark were all bare (dictation 1797003321605, 19 words).
pub fn is_bare(text: &str) -> bool {
    let tokens = tokens(text);
    let marks = tokens
        .iter()
        .filter(|token| {
            text[token.range.clone()]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric())
        })
        .count();
    tokens.len() >= MIN_BARE_WORDS && marks * 25 < tokens.len()
}

/// Find the seam of `first` and `second`, whose shared audio is about
/// `expected` words long: the middle of the longest word run the end of
/// `first` and the start of `second` agree on.
fn stitch(first: &str, second: &str, expected: usize) -> Seam {
    let a = tokens(first);
    let b = tokens(second);
    // The estimate comes from the speaking rate, so look somewhat further.
    let window = expected + expected / 2 + 4;
    let tail_from = a.len().saturating_sub(window);
    let tail = &a[tail_from..];
    let head = &b[..b.len().min(window)];

    // (score, start in tail, start in head, length) of the best run. `runs`
    // holds the length of the common run ending at each pair, row by row.
    let mut best: Option<(f64, usize, usize, usize)> = None;
    let mut runs = vec![0usize; head.len() + 1];
    for (i, tail_token) in tail.iter().enumerate() {
        let mut row = vec![0usize; head.len() + 1];
        for (j, head_token) in head.iter().enumerate() {
            if tail_token.key.is_empty() || tail_token.key != head_token.key {
                continue;
            }
            let len = runs[j] + 1;
            row[j + 1] = len;
            // Only a whole run is scored.
            let continues = tail.get(i + 1).is_some_and(|next| {
                !next.key.is_empty() && head.get(j + 1).is_some_and(|other| other.key == next.key)
            });
            if continues {
                continue;
            }
            let (start_a, start_b) = (i + 1 - len, j + 1 - len);
            let chars: usize = tail[start_a..=i]
                .iter()
                .map(|token| token.key.chars().count())
                .sum();
            // One short word agrees by chance.
            if len < 2 && chars < 6 {
                continue;
            }
            // A true match lies where the shared audio is: the words from the
            // run to the first text's end plus those before it in the second
            // add up to the shared words. A phrase repeated elsewhere does not.
            let spans = (tail.len() - start_a) + start_b;
            let off = spans.abs_diff(expected) as f64;
            let score = len as f64 + chars as f64 / 100.0 - 0.25 * off;
            if best.is_none_or(|(best, ..)| score > best) {
                best = Some((score, start_a, start_b, len));
            }
        }
        runs = row;
    }

    let (keep, skip, run) = match best {
        Some((_, start_a, start_b, len)) => {
            let half = len / 2;
            (tail_from + start_a + half, start_b + half, len)
        }
        // Nothing agrees: split the expected overlap between the two.
        None => {
            let half = expected / 2;
            (
                a.len().saturating_sub(half),
                (expected - half).min(b.len()),
                0,
            )
        }
    };
    Seam {
        keep_first: if keep == 0 { 0 } else { a[keep - 1].range.end },
        skip_second: b.get(skip).map_or(second.len(), |token| token.range.start),
        run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_toolkit::chunking::join_transcripts;

    fn joined(first: &str, second: &str, expected: usize) -> (String, usize) {
        let seam = stitch(first, second, expected);
        let text = join_transcripts(&[&first[..seam.keep_first], &second[seam.skip_second..]]);
        (text, seam.run)
    }

    #[test]
    fn joins_in_the_middle_of_the_shared_run() {
        // The first chunk's forced period and the second's lowercase start
        // both fall into the discarded halves.
        let (text, run) = joined(
            "wir legen die Taster dann auf mehrere Inputs bei.",
            "taster dann auf mehrere Inputs bei den Shellys, ohne Skript.",
            6,
        );
        assert_eq!(
            text,
            "wir legen die Taster dann auf mehrere Inputs bei den Shellys, ohne Skript."
        );
        assert_eq!(run, 6);
    }

    #[test]
    fn prefers_the_run_where_the_overlap_is() {
        // "die Shelly" also occurs earlier in the first text.
        let (text, _) = joined(
            "wenn die Shelly schaltet, dann wartet die Shelly quasi kurz.",
            "Die Shelly quasi kurz, bis der zweite Druck kommt.",
            4,
        );
        assert_eq!(
            text,
            "wenn die Shelly schaltet, dann wartet die Shelly quasi kurz, bis der zweite Druck kommt."
        );
    }

    #[test]
    fn without_a_shared_word_splits_the_expected_overlap() {
        let (text, run) = joined("eins zwei drei vier", "fünf sechs sieben acht", 2);
        assert_eq!(run, 0);
        assert_eq!(text, "eins zwei drei sechs sieben acht");
    }

    #[test]
    fn unspaced_script_is_matched_by_character() {
        let (text, run) = joined("今天天气很好我们去", "很好我们去公园吧。", 5);
        assert_eq!(text, "今天天气很好我们去公园吧。");
        assert_eq!(run, 5);
    }

    #[test]
    fn bare_is_a_long_text_without_marks() {
        let bare = "das ist ein text ohne jedes satzzeichen ".repeat(4);
        assert!(is_bare(&bare));
        assert!(is_bare(
            "hier geht der satz dann weiter und bleibt ganz ohne zeichen"
        ));
        assert!(!is_bare(
            "Hier geht der Satz dann weiter und endet mit einem Punkt."
        ));
        assert!(!is_bare("Kurz und ohne Punkt"));
        let punctuated = "Das ist ein Text, der Satzzeichen hat. ".repeat(4);
        assert!(!is_bare(&punctuated));
    }

    fn transcript(text: &str) -> Transcript {
        Transcript {
            text: text.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn each_chunk_is_decoded_with_its_neighbours_audio() {
        let mut decode = OverlapDecode::new("parakeet");
        let chunk = |value: f32| vec![value; 10 * RATE];
        let mut windows: Vec<Vec<f32>> = Vec::new();

        let first = decode
            .decode::<()>(chunk(1.0), &chunk(2.0), None, false, |pcm, _| {
                windows.push(pcm);
                Ok(transcript("eins zwei drei vier fünf sechs."))
            })
            .unwrap();
        let mut texts = vec![first];
        let second = decode
            .decode::<()>(chunk(2.0), &[], texts.last_mut(), false, |pcm, _| {
                windows.push(pcm);
                Ok(transcript(
                    "drei vier fünf sechs sieben acht neun zehn elf zwölf.",
                ))
            })
            .unwrap();
        texts.push(second);

        // First: the chunk plus 3 s of the next. Second: 3 s of the first,
        // then the chunk.
        assert_eq!(windows[0].len(), 13 * RATE);
        assert_eq!(windows[0][10 * RATE], 2.0);
        assert_eq!(windows[1].len(), 13 * RATE);
        assert_eq!(windows[1][3 * RATE - 1], 1.0);
        assert_eq!(
            join_transcripts(&[&texts[0].text, &texts[1].text]),
            "eins zwei drei vier fünf sechs sieben acht neun zehn elf zwölf."
        );
    }

    #[test]
    fn a_bare_chunk_is_decoded_again_with_a_moved_window() {
        let mut decode = OverlapDecode::new("handy-computer/Qwen3-ASR-1.7B-gguf");
        let bare = "ein text ohne satzzeichen und ohne ende ".repeat(4);
        let mut lengths = Vec::new();
        let result = decode
            .decode::<()>(
                vec![0.0; 10 * RATE],
                &vec![0.0; 10 * RATE],
                None,
                false,
                |pcm, _| {
                    lengths.push(pcm.len());
                    Ok(transcript(if lengths.len() == 1 {
                        &bare
                    } else {
                        "Jetzt mit Punkt."
                    }))
                },
            )
            .unwrap();
        assert_eq!(result.text, "Jetzt mit Punkt.");
        // No audio before the first chunk, so the second attempt is the same
        // window and is skipped; the third reaches 1.5 s further.
        assert_eq!(lengths, [13 * RATE, 13 * RATE + RATE * 3 / 2]);
    }

    #[test]
    fn a_chunk_that_stays_bare_keeps_its_first_decode() {
        let mut decode = OverlapDecode::new("qwen3-asr");
        let bare = "ein text ohne satzzeichen und ohne ende ".repeat(4);
        let mut runs = 0;
        let result = decode
            .decode::<()>(
                vec![0.0; 10 * RATE],
                &vec![0.0; 10 * RATE],
                None,
                false,
                |_, _| {
                    runs += 1;
                    Ok(transcript(&format!("{bare}{runs}")))
                },
            )
            .unwrap();
        assert_eq!(runs, 1 + MAX_RETRIES);
        assert!(result.text.ends_with('1'));
    }

    /// The decodes of a chunk of 10 s that stays bare: the length in seconds
    /// and whether the run was asked to leave the context prompt out.
    fn bare_runs(before: usize, after: usize, prompted: bool) -> Vec<(f64, bool)> {
        let mut decode = OverlapDecode::new("qwen3-asr");
        decode.before = vec![0.0; before * RATE];
        let bare = "ein text ohne satzzeichen und ohne ende ".repeat(4);
        let mut runs = Vec::new();
        decode
            .decode::<()>(
                vec![0.0; 10 * RATE],
                &vec![0.0; after * RATE],
                None,
                prompted,
                |pcm, plain| {
                    runs.push((pcm.len() as f64 / RATE as f64, plain));
                    Ok(transcript(&bare))
                },
            )
            .unwrap();
        runs
    }

    fn bare_attempts(before: usize, after: usize) -> Vec<f64> {
        let runs = bare_runs(before, after, false);
        assert!(runs.iter().all(|(_, plain)| !plain));
        runs.into_iter().map(|(secs, _)| secs).collect()
    }

    #[test]
    fn a_bare_chunk_with_a_context_prompt_is_first_decoded_again_without_it() {
        // A dictation of one chunk: the same audio without the prompt, then
        // silence around it, with the prompt again.
        assert_eq!(
            bare_runs(0, 0, true),
            [(10.0, false), (10.0, true), (10.3, false), (11.0, false)]
        );
        // A chunk between two others: the retry without the prompt takes the
        // place of the last moved window.
        assert_eq!(
            bare_runs(10, 10, true),
            [(16.0, false), (16.0, true), (17.5, false), (17.5, false)]
        );
    }

    #[test]
    fn a_bare_chunk_at_an_edge_is_decoded_again_without_a_window_to_move() {
        // A dictation of one chunk: silence in front, then silence behind.
        assert_eq!(bare_attempts(0, 0), [10.0, 10.3, 11.0]);
        // The first chunk: one moved window, then without the audio after it,
        // then with silence in front.
        assert_eq!(bare_attempts(0, 10), [13.0, 14.5, 10.0, 13.3]);
        // The last chunk has three windows to move to before it.
        assert_eq!(bare_attempts(10, 0), [13.0, 14.5, 16.0, 13.3]);
        // A chunk between two others keeps the four moved windows.
        assert_eq!(bare_attempts(10, 10), [16.0, 17.5, 17.5, 20.5]);
    }
}
