//! Deterministic repairs for immediate repetitions and simple slot corrections.

use super::cues::{slot_kind, AnchorKind};
use super::disfluency::Span;
use super::guard;
use crate::text_rules::is_number_word;
use std::ops::Range;

const REDUPLICATIONS: &[&str] = &[
    "fifty", "test", "bla", "blah", "tick", "tack", "klick", "click", "toi", "bye", "ciao", "hip",
    "tschüss", "plus",
];

/// Frames are prepositions, optionally with their article. The replacement
/// may omit the frame (keep the original) or repeat it exactly (keep the new).
const FRAMES: &[&[&str]] = &[
    &["in", "den"],
    &["in", "der"],
    &["an", "den"],
    &["an", "der"],
    &["auf", "den"],
    &["auf", "der"],
    &["um"],
    &["am"],
    &["an"],
    &["im"],
    &["in"],
    &["auf"],
    &["für"],
    &["zu"],
    &["at"],
    &["on"],
    &["to"],
    &["for"],
];

struct Word<'a> {
    normalized: String,
    raw: &'a str,
    bytes: Range<usize>,
}

fn words(text: &str) -> Vec<Word<'_>> {
    guard::word_ranges(text)
        .into_iter()
        .map(|bytes| Word {
            normalized: text[bytes.clone()].to_lowercase(),
            raw: &text[bytes.clone()],
            bytes,
        })
        .collect()
}

fn whitespace(text: &str, words: &[Word<'_>], start: usize, end: usize) -> bool {
    (start..end).all(|i| {
        text[words[i].bytes.end..words[i + 1].bytes.start]
            .chars()
            .all(char::is_whitespace)
    })
}

fn frame_before(text: &str, words: &[Word<'_>], slot: usize) -> usize {
    FRAMES
        .iter()
        .find_map(|frame| {
            let start = slot.checked_sub(frame.len())?;
            (words[start..slot]
                .iter()
                .map(|w| w.normalized.as_str())
                .eq(frame.iter().copied())
                && whitespace(text, words, start, slot))
            .then_some(start)
        })
        .unwrap_or(slot)
}

struct Cut {
    bytes: Range<usize>,
    deleted_words: Range<usize>,
    replacement: String,
}

fn cut(text: &str, words: &[Word<'_>], span: &Span) -> Option<Cut> {
    if span.label == "repetition" {
        let repeated = words.get(span.words.clone())?;
        if repeated.iter().any(|word| {
            let w = word.normalized.as_str();
            REDUPLICATIONS.contains(&w)
                || w.chars().any(char::is_numeric)
                || slot_kind(w) == Some(AnchorKind::Number)
                || is_number_word(w)
        }) || !whitespace(text, words, span.words.start, span.words.end - 1)
        {
            return None;
        }
        let second = span.words.start + repeated.len() / 2;
        return Some(Cut {
            bytes: words[second - 1].bytes.end..words[span.words.end - 1].bytes.end,
            deleted_words: second..span.words.end,
            replacement: String::new(),
        });
    }
    if span.label != "restart" && !span.label.starts_with("cue:") {
        return None;
    }
    let old = span.words.start.checked_sub(1)?;
    let next = span.words.end;
    let kind = slot_kind(&words.get(old)?.normalized)?;
    let frame = frame_before(text, words, old);
    // Retraction must be precisely a slot and its optional frame, with no
    // trailing words. Broad explicit cues may start at zero.
    let from = span.retract_from?;
    if from != 0 && from != old && from != frame {
        return None;
    }
    // A tokenizer splits clock times at ':'. Never repair only the minutes.
    if old > 0 && text[words[old - 1].bytes.end..words[old].bytes.start].contains(':') {
        return None;
    }
    if old > 0 && words[old - 1].normalized == "guten" && words[old].normalized == "morgen" {
        return None;
    }
    let new_frame = FRAMES.iter().find(|f| {
        words.get(next..next + f.len()).is_some_and(|ws| {
            ws.iter()
                .map(|w| w.normalized.as_str())
                .eq(f.iter().copied())
        })
    });
    let (remove, replacement) = if let Some(new_frame) = new_frame {
        let new_slot = next + new_frame.len();
        if frame == old
            || new_frame.len() != old - frame
            || !words[frame..old]
                .iter()
                .map(|w| &w.normalized)
                .eq(words[next..new_slot].iter().map(|w| &w.normalized))
            || !whitespace(text, words, next, new_slot)
        {
            return None;
        }
        (frame, new_slot)
    } else {
        (old, next)
    };
    let replacement_word = words.get(replacement)?;
    if slot_kind(&replacement_word.normalized) != Some(kind)
        || replacement_word.normalized == words[old].normalized
    {
        return None;
    }
    if kind == AnchorKind::Number
        && [words[old].raw, replacement_word.raw].iter().any(|w| {
            w.chars().any(|c| c.is_ascii_digit()) && !w.chars().all(|c| c.is_ascii_digit())
        })
    {
        return None;
    }
    // Questions/quotes are never a cue boundary for deterministic edits.
    if text[words[old].bytes.end..words[next].bytes.start].contains(['?', '"', '„', '“', '«', '»'])
    {
        return None;
    }
    let prefix = text[..words[remove].bytes.start].trim_end_matches([' ', '\t', '\r']);
    let sentence_start = prefix.is_empty() || prefix.ends_with(['.', '!', '?', '\n']);
    let kept = &words[next];
    let mut leading = kept.raw.to_string();
    if let Some(first) = leading.chars().next() {
        let capital = if sentence_start {
            first.to_uppercase().collect::<String>()
        } else if next != replacement
            || matches!(kind, AnchorKind::RelativeDay | AnchorKind::Number)
        {
            first.to_lowercase().collect()
        } else {
            first.to_string()
        };
        leading.replace_range(..first.len_utf8(), &capital);
    }
    Some(Cut {
        bytes: words[remove].bytes.start..kept.bytes.end,
        deleted_words: remove..next,
        replacement: leading,
    })
}

/// Apply non-overlapping cuts and check them against the original detection.
pub(super) fn repair(text: &str, spans: &[Span]) -> Option<String> {
    let words = words(text);
    let mut cuts = spans
        .iter()
        .filter_map(|s| cut(text, &words, s))
        .collect::<Vec<_>>();
    if cuts.is_empty() {
        return None;
    }
    cuts.sort_by_key(|cut| cut.bytes.start);
    let mut end = 0;
    cuts.retain(|cut| {
        if cut.bytes.start < end {
            return false;
        }
        end = cut.bytes.end;
        true
    });

    let deleted_words = cuts
        .iter()
        .map(|cut| cut.deleted_words.clone())
        .collect::<Vec<_>>();
    let mut result = text.to_string();
    for cut in cuts.into_iter().rev() {
        result.replace_range(cut.bytes, &cut.replacement);
    }
    guard::check(text, &result, spans, Some(&deleted_words)).ok()?;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::super::disfluency::detect;
    use super::*;

    const CASES: &[(&str, &str)] = &[
        ("Ich komme morgen. Ne, übermorgen.", "Ich komme übermorgen."),
        (
            "Ich komme morgen. Korrigiere übermorgen.",
            "Ich komme übermorgen.",
        ),
        (
            "Treffen am Montag beziehungsweise Dienstag.",
            "Treffen am Dienstag.",
        ),
        ("Treffen am Montag bzw. Dienstag.", "Treffen am Dienstag."),
        (
            "Verschieb das in den März. Nein in den April.",
            "Verschieb das in den April.",
        ),
        (
            "Wir treffen uns um drei, nein warte, um vier.",
            "Wir treffen uns um vier.",
        ),
        ("Schick das an Tom. Nein an Tim.", "Schick das an Tim."),
        ("Ich komme morgen übermorgen.", "Ich komme übermorgen."),
        ("See you at five, make that six.", "See you at six."),
        (
            "Treffen am Montag, beziehungsweise Dienstag.",
            "Treffen am Dienstag.",
        ),
        ("Am Montag. Nein am Dienstag!", "Am Dienstag!"),
        ("Morgen. Ne, übermorgen.", "Übermorgen."),
        ("Ich komme morgen. Ne, Übermorgen", "Ich komme übermorgen"),
        (
            "Wir treffen uns um drei, nein warte, um vier Uhr.",
            "Wir treffen uns um vier Uhr.",
        ),
        (
            "Meet at five, make that six. Ship on Monday, no wait, on Tuesday.",
            "Meet at six. Ship on Tuesday.",
        ),
        (
            "Meet in the afternoon at five, make that six.",
            "Meet in the afternoon at six.",
        ),
        (
            "Öhm, ich komme morgen. Ne, übermorgen.",
            "Öhm, ich komme übermorgen.",
        ),
    ];

    #[test]
    fn slot_repair_table() {
        for &(input, output) in CASES {
            assert_eq!(
                repair(input, &detect(input, Some("de"))).as_deref(),
                Some(output),
                "{input}"
            );
        }
    }

    #[test]
    fn repetitions_keep_the_first_copy() {
        for (input, output) in [
            ("um den um den Verlust", "um den Verlust"),
            ("dann dann auch", "dann auch"),
            (
                "unsere Custom unsere Custom Erweiterung",
                "unsere Custom Erweiterung",
            ),
            ("für für Gimmicks", "für Gimmicks"),
            ("kleine kleine Animation", "kleine Animation"),
            (
                "würde gleichzeitig dann dann auch",
                "würde gleichzeitig dann auch",
            ),
            (
                "verkaufen dann jetzt, um den um den Verlust zu realisieren?",
                "verkaufen dann jetzt, um den Verlust zu realisieren?",
            ),
            ("Dann dann gehen wir", "Dann gehen wir"),
            ("wir UM  den um den Verlust", "wir UM  den Verlust"),
            ("dann dann gehen wir wir", "dann gehen wir"),
            ("ich bin ich bin ich hier", "ich bin ich hier"),
        ] {
            assert_eq!(
                repair(input, &detect(input, Some("de"))).as_deref(),
                Some(output),
                "{input}"
            );
        }
    }

    #[test]
    fn numbers_and_legitimate_doubles_stay_as_spoken() {
        for input in [
            "das halt fifty fifty zu mischen",
            "eins eins zwei",
            "zwei zwei eins",
            "siebenundzwanzig siebenundzwanzig",
            "one one two",
            "hundred hundred",
            "7 7 1",
            "dann 7 dann 7",
            "dann eins dann eins",
            "test test",
            "tschüss tschüss",
            "plus plus",
            "die die",
            "had had",
        ] {
            assert_eq!(repair(input, &detect(input, Some("de"))), None, "{input}");
        }
    }

    #[test]
    fn ambiguous_and_complex_repairs_stay_with_the_llm() {
        for input in [
            "Ich komme morgen und übermorgen.",
            "Montag oder Dienstag?",
            "drei, vier Tage",
            "Ne, das passt schon.",
            "Korrigiere bitte den Text.",
            "Ich nehme Tee bzw. Kaffee.",
            "Meet at five tonight, make that six.",
            "Meet at five, make that on Monday.",
            "Meet at 15:30, no wait, at 16:45.",
            "Ich wollte – ich muss jetzt los.",
            "Guten Morgen, nein warte, übermorgen.",
            "Meet at five, no wait, on six.",
            "Ich komme morgen, beziehungsweise erst übermorgen.",
        ] {
            assert_eq!(repair(input, &detect(input, Some("de"))), None, "{input}");
        }
    }
}
