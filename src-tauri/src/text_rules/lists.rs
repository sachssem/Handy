//! Spoken lists → one item per line.
//!
//! Recognized markers (each family is a built-in key that can be disabled):
//! - **numbered** — `Punkt eins|1 … Punkt zwei|2 …` (DE), `number|item|point
//!   one|1 …` (EN) → `1. …`;
//! - **ordinals** — `erstens … zweitens …` (DE), `first|firstly … second …`
//!   (EN) → `1. …`;
//! - **bullets** — `nächster|neuer Punkt` (DE), `next point|item` (EN) → `- …`.
//!   An optional `neue Liste` / `new list` before the first item is dropped.
//!
//! False-positive guards (precision over recall):
//! - at least **two** markers of one family, numbered/ordinal ones in order
//!   starting at 1 (`1, 2, 3 …`, no gaps);
//! - a marker directly after a determiner/preposition is prose (`um Punkt 1`,
//!   `ein neuer Punkt`), see [`super::context::is_veto_word`];
//! - ordinals must open an ASR segment (text start or after punctuation) and
//!   every ordinal item may hold at most [`ORDINAL_MAX_ITEM_WORDS`] words, so
//!   flowing prose ("Erstens habe ich keine Zeit, zweitens …") stays prose.
//!   They additionally require a preceding label/colon or at least three
//!   items; two standalone rhetorical reasons remain prose;
//! - numbered and ordinal items starting with common finite verbs, pronouns
//!   or particles are prose (`Punkt eins ist erledigt`, `erstens bin ich müde`).
//!   Imperative tasks (`fix tests`, `ship it`) remain valid list items.
//!
//! Output: the text before the first marker becomes a label line (a trailing
//! `:` is added when it ends without punctuation), then one item per line with
//! the recognizer's trailing `. , ;` stripped. The last item ends at its first
//! sentence end; any remaining text follows on its own line. For bullets the
//! first item is the text right before the first marker: after `neue Liste`,
//! after a `:` label, or else the last clause of the preceding text (which may
//! be a whole short sentence: `Ich brauche Milch, nächster Punkt …` →
//! `- Ich brauche Milch`).
//!
//! **Prefix bullets** (checked first, keys `Stichpunkt`, `bullet`, `newdash`):
//! each marker *opens* a `- ` item, for Markdown lists dictated piecewise.
//! - `Stichpunkt`, `bullet [point|Punkt]` and `bulletpoint` at the text start,
//!   after punctuation / a line break, or mid-sentence when text follows and the
//!   word is no noun use (`als Stichpunkt notieren`, `ein guter Stichpunkt`,
//!   `bullet points` and a quoted `„Stichpunkt“` stay text);
//! - a misheard `bullet` opening a sentence with the pause's punctuation after
//!   it: `Bullets.`, `Im Bullet,` and `Am Bullet,` (see [`misheard_bullet`]);
//! - the code word `newdash` (`new dash`, `New-Dash`) and `Newline Dash` /
//!   `neue Zeile Bindestrich` anywhere except after a veto word;
//! - a lone `Dash` / `Bindestrich` opening the whole text, when ASR
//!   punctuation or at least two words follow (`Bindestrich v` stays a flag).
//!
//! A single marker suffices; one with nothing after it gives `- `. An item runs
//! to the next marker, a `neuer Absatz` / `new paragraph` (after which normal
//! text follows) or the end, keeps its sentences and their punctuation, loses
//! the ASR `, .` after the marker and `, ;` before the next one, and starts with
//! a capital. Text before the first marker stays on its own line, no `:` added.

use super::context::{self, After, Before};
use super::{builtin_active, lex, TextRule, Token};

pub(crate) const KEY_NUMBERED_DE: &str = "Punkt eins";
pub(crate) const KEY_NUMBERED_EN: &str = "number one";
pub(crate) const KEY_ORDINAL_DE: &str = "erstens";
pub(crate) const KEY_ORDINAL_EN: &str = "first";
pub(crate) const KEY_BULLET_DE: &str = "nächster Punkt";
pub(crate) const KEY_BULLET_EN: &str = "next item";
pub(crate) const KEY_PREFIX_BULLET_DE: &str = "Stichpunkt";
pub(crate) const KEY_PREFIX_BULLET_EN: &str = "bullet";
pub(crate) const KEY_NEW_DASH: &str = "newdash";

/// Quote characters that turn a following marker word into a mention.
const QUOTE_CHARS: [char; 8] = ['"', '\'', '„', '“', '‚', '‘', '«', '»'];

/// Ordinal list items longer than this are treated as prose.
const ORDINAL_MAX_ITEM_WORDS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Numbered,
    Ordinal,
    Bullet,
}

/// A list marker spanning tokens `start..end`, with its number (0 = bullet).
#[derive(Debug, Clone, Copy)]
struct Marker {
    start: usize,
    end: usize,
    family: Family,
    number: u32,
}

struct Enabled {
    numbered_de: bool,
    numbered_en: bool,
    ordinal_de: bool,
    ordinal_en: bool,
    bullet_de: bool,
    bullet_en: bool,
}

/// Apply list formatting to `text` (first valid list only).
pub fn apply_lists(text: &str, custom: &[TextRule], disabled: &[String]) -> String {
    let active = |key| builtin_active(key, custom, disabled);
    let enabled = Enabled {
        numbered_de: active(KEY_NUMBERED_DE),
        numbered_en: active(KEY_NUMBERED_EN),
        ordinal_de: active(KEY_ORDINAL_DE),
        ordinal_en: active(KEY_ORDINAL_EN),
        bullet_de: active(KEY_BULLET_DE),
        bullet_en: active(KEY_BULLET_EN),
    };

    let prefix_enabled = PrefixEnabled {
        stichpunkt: active(KEY_PREFIX_BULLET_DE),
        bullet: active(KEY_PREFIX_BULLET_EN),
        new_dash: active(KEY_NEW_DASH),
        lone_dash: true,
        paragraph_de: active("neuer Absatz"),
        paragraph_en: active("new paragraph"),
    };
    if let Some(formatted) = prefix_bullets(text, &prefix_enabled) {
        return formatted;
    }

    let tokens = lex(text);
    let markers = find_markers(&tokens, &enabled);

    for family in [Family::Numbered, Family::Ordinal, Family::Bullet] {
        let run = longest_run(&markers, family);
        if run.len() < 2 {
            continue;
        }
        if let Some(formatted) = format_list(&tokens, &run, family) {
            return formatted;
        }
    }

    text.to_string()
}

#[derive(Clone, Copy)]
struct PrefixEnabled {
    stichpunkt: bool,
    bullet: bool,
    new_dash: bool,
    /// Whether a lone `Dash` may open the text (not after a paragraph command).
    lone_dash: bool,
    paragraph_de: bool,
    paragraph_en: bool,
}

/// Format prefix bullets (`Stichpunkt …`, `newdash …`): each marker opens a
/// `- ` item that runs to the next marker, a paragraph command or the end.
/// `None` when `text` holds no marker.
fn prefix_bullets(text: &str, enabled: &PrefixEnabled) -> Option<String> {
    let tokens = lex(text);

    // Item boundaries: marker spans, then at most one paragraph command.
    let mut markers: Vec<(usize, usize)> = Vec::new();
    let mut paragraph: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < tokens.len() {
        if let Some(end) = prefix_marker(&tokens, i, enabled) {
            markers.push((i, end));
            i = end;
            continue;
        }
        if !markers.is_empty() {
            if let Some(end) = paragraph_command(&tokens, i, enabled) {
                paragraph = Some((i, end));
                break;
            }
        }
        i += 1;
    }
    let first = markers.first()?;

    let mut lines: Vec<String> = Vec::new();
    // The text before the first marker stays as it is and ends its line.
    let intro = concat(&tokens[..first.0]);
    let intro = intro.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';'));
    if !intro.is_empty() {
        lines.push(intro.to_string());
    }
    let list_end = paragraph.map_or(tokens.len(), |(start, _)| start);
    for (k, &(_, end)) in markers.iter().enumerate() {
        let next = markers.get(k + 1).map_or(list_end, |&(start, _)| start);
        lines.push(format!(
            "- {}",
            clean_prefix_item(&concat(&tokens[end..next]))
        ));
    }
    let mut out = lines.join("\n");

    if let Some((_, end)) = paragraph {
        out.push_str("\n\n");
        let rest = concat(&tokens[end..]);
        let rest = capitalize_first(
            rest.trim_start_matches(|c: char| c.is_whitespace() || context::is_prosody_char(c)),
        );
        let enabled = PrefixEnabled {
            lone_dash: false,
            ..*enabled
        };
        out.push_str(&prefix_bullets(&rest, &enabled).unwrap_or(rest));
    }
    Some(out)
}

/// A prefix-bullet marker at token `i`; returns the token index past it.
fn prefix_marker(tokens: &[Token], i: usize, enabled: &PrefixEnabled) -> Option<usize> {
    let Token::Word(word) = &tokens[i] else {
        return None;
    };
    let lower = word.to_lowercase();
    let prev = context::before(tokens, i);

    if enabled.bullet {
        if let Some(end) = misheard_bullet(tokens, i, &lower) {
            return Some(end);
        }
    }

    // `Stichpunkt` / `bullet` open an ASR segment; right after an
    // opening quote the word is a mention.
    let quoted = tokens[..i]
        .iter()
        .rev()
        .find(|t| !matches!(t, Token::Space(_)))
        .is_some_and(|t| t.text().ends_with(QUOTE_CHARS));
    // Recognizers often drop all punctuation, so mid-sentence the word also
    // opens an item when text follows and nothing marks it as a noun
    // (`ein guter Stichpunkt`, `bullet points`).
    let next_word = match context::after(tokens, i + 1) {
        After::Word(j) => Some(tokens[j].text().to_lowercase()),
        _ => None,
    };
    let opens_item = match prev {
        Before::Start | Before::Punct => !quoted,
        // The adjective walk-back fits the German noun only; lowercase German
        // before an English `bullet` (`am ende bullet`) would trip it.
        Before::Word(p) => {
            next_word.is_some()
                && if lower == "bullet" {
                    !context::is_veto_word(tokens[p].text())
                } else {
                    !context::is_prose_use(tokens, i, true)
                }
        }
    } && next_word.as_deref() != Some("points");
    if opens_item {
        if enabled.stichpunkt && lower == "stichpunkt" {
            return Some(i + 1);
        }
        if enabled.bullet {
            if let Some(end) = context::match_phrase(tokens, i, &["bullet", "point"], true) {
                return (!context::is_prose_use(tokens, i, true)).then_some(end);
            }
            if lower == "bullet" {
                if matches!(&tokens[i + 1..], [Token::Space(space), Token::Word(point), ..]
                    if space == " " && point.eq_ignore_ascii_case("punkt"))
                {
                    return Some(i + 3);
                }
                return Some(i + 1);
            }
        }
    }

    if !enabled.new_dash {
        return None;
    }
    // The code word `newdash` and `Newline Dash`, anywhere but after a veto word.
    let vetoed = matches!(prev, Before::Word(p) if context::is_veto_word(tokens[p].text()));
    if !vetoed {
        if let Some(end) = context::match_phrase(tokens, i, &["new", "dash"], true) {
            return Some(end);
        }
        for line_break in [["new", "line"], ["neue", "zeile"]] {
            let Some(mut j) = context::match_phrase(tokens, i, &line_break, true) else {
                continue;
            };
            while tokens.get(j).is_some_and(|token| match token {
                Token::Space(_) => true,
                Token::Other(text) => text.chars().all(context::is_prosody_char),
                Token::Word(_) => false,
            }) {
                j += 1;
            }
            if matches!(tokens.get(j), Some(Token::Word(dash)) if is_dash_word(dash)) {
                return Some(j + 1);
            }
        }
    }

    // A lone `Dash` / `Bindestrich` opening the whole text.
    let at_text_start = tokens[..i].iter().all(|t| matches!(t, Token::Space(_)));
    (enabled.lone_dash
        && at_text_start
        && is_dash_word(word)
        && lone_dash_opens_item(tokens, i + 1))
    .then_some(i + 1)
}

/// A lone `Bullet` the recognizer misheard (journal samples, Qwen3-ASR on
/// German speech); returns the token index past the marker.
/// - `Bullets.` as a one-word sentence: `Bullets. Die Platinen wären …`;
/// - `Im Bullet,` or `Am Bullet,` opening a sentence.
///
/// Both must open a sentence and carry the ASR punctuation of the pause after
/// the marker, which prose about bullets lacks (`Listen, Bullets, Nummern`,
/// `Bullets sind schöner`, `im Bullet Journal`).
fn misheard_bullet(tokens: &[Token], i: usize, lower: &str) -> Option<usize> {
    let opens_sentence = tokens[..i]
        .iter()
        .rev()
        .find(|t| !matches!(t, Token::Space(_)))
        .is_none_or(|t| matches!(t, Token::Other(text) if text.ends_with(['.', '!', '?', ':'])))
        || matches!(context::before(tokens, i), Before::Start);
    if !opens_sentence {
        return None;
    }
    let pause_follows = |end: usize, marks: &[char]| matches!(tokens.get(end), Some(Token::Other(text)) if text.starts_with(marks));
    match lower {
        "bullets" => pause_follows(i + 1, &['.']).then_some(i + 1),
        "im" | "am" => {
            let end = context::match_phrase(tokens, i, &[lower, "bullet"], false)?;
            pause_follows(end, &[',', '.']).then_some(end)
        }
        _ => None,
    }
}

fn is_dash_word(word: &str) -> bool {
    matches!(word.to_lowercase().as_str(), "dash" | "bindestrich")
}

/// A lone dash at the text start is a bullet when ASR punctuation follows it
/// (`Dash, wenn …`) or at least two words do; `Bindestrich v` stays a flag.
fn lone_dash_opens_item(tokens: &[Token], end: usize) -> bool {
    if matches!(context::after(tokens, end), context::After::Punct) {
        return true;
    }
    tokens[end..]
        .iter()
        .take_while(|t| !matches!(t, Token::Space(s) if s.contains('\n')))
        .filter(|t| matches!(t, Token::Word(_)))
        .nth(1)
        .is_some()
}

/// `neuer Absatz` / `new paragraph` at token `i` (also `NewParagraph`).
fn paragraph_command(tokens: &[Token], i: usize, enabled: &PrefixEnabled) -> Option<usize> {
    let phrase = |on: bool, words: &[&str]| {
        on.then(|| context::match_phrase(tokens, i, words, true))
            .flatten()
    };
    phrase(enabled.paragraph_de, &["neuer", "absatz"])
        .or_else(|| phrase(enabled.paragraph_en, &["new", "paragraph"]))
}

/// A prefix-bullet item: the ASR punctuation hugging the markers (`, .` after
/// the opening one, `, ;` before the next) dropped, the item's own sentence
/// punctuation kept, the first letter capitalized.
fn clean_prefix_item(text: &str) -> String {
    let mut item = text.trim_start();
    // ASR punctuation stands alone; a mark glued to a word (`.env`) is content.
    loop {
        let run = item.trim_start_matches(context::is_prosody_char);
        if run.len() == item.len() || !(run.is_empty() || run.starts_with(char::is_whitespace)) {
            break;
        }
        item = run.trim_start();
    }
    let item = item.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';'));
    capitalize_first(item)
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn find_markers(tokens: &[Token], enabled: &Enabled) -> Vec<Marker> {
    let mut markers = Vec::new();

    for (i, token) in tokens.iter().enumerate() {
        let Token::Word(word) = token else { continue };
        let lower = word.to_lowercase();
        let prev = context::before(tokens, i);
        let vetoed = matches!(prev, Before::Word(p) if context::is_veto_word(tokens[p].text()));

        // Two-word markers: "<head> <number>" and "<adjective> <noun>".
        let next = match context::after(tokens, i + 1) {
            After::Word(j) => Some(j),
            _ => None,
        };
        let next_lower = next.map(|j| tokens[j].text().to_lowercase());

        let numbered_head = (enabled.numbered_de && lower == "punkt")
            || (enabled.numbered_en && matches!(lower.as_str(), "number" | "item" | "point"));
        if numbered_head && !vetoed {
            if let (Some(j), Some(n)) = (next, next_lower.as_deref().and_then(list_number)) {
                markers.push(Marker {
                    start: i,
                    end: j + 1,
                    family: Family::Numbered,
                    number: n,
                });
                continue;
            }
        }

        let bullet = match (lower.as_str(), next_lower.as_deref()) {
            ("nächster" | "neuer", Some("punkt" | "stichpunkt")) => enabled.bullet_de,
            ("next" | "new", Some("point" | "item")) => enabled.bullet_en,
            _ => false,
        };
        if bullet && !vetoed {
            if let Some(j) = next {
                markers.push(Marker {
                    start: i,
                    end: j + 1,
                    family: Family::Bullet,
                    number: 0,
                });
                continue;
            }
        }

        // Ordinals must open an ASR segment (start or after punctuation).
        if !matches!(prev, Before::Word(_)) {
            let ordinal = ordinal_de(&lower)
                .filter(|_| enabled.ordinal_de)
                .or_else(|| ordinal_en(&lower).filter(|_| enabled.ordinal_en));
            if let Some(n) = ordinal {
                markers.push(Marker {
                    start: i,
                    end: i + 1,
                    family: Family::Ordinal,
                    number: n,
                });
            }
        }
    }

    markers
}

/// The longest run of `family` markers: bullets in any number, numbered and
/// ordinal markers counting 1, 2, 3 … without gaps.
fn longest_run(markers: &[Marker], family: Family) -> Vec<Marker> {
    let of_family: Vec<Marker> = markers
        .iter()
        .filter(|m| m.family == family)
        .copied()
        .collect();
    if family == Family::Bullet {
        return of_family;
    }

    let mut best: Vec<Marker> = Vec::new();
    let mut current: Vec<Marker> = Vec::new();
    for marker in of_family {
        let expected = current.last().map_or(1, |m| m.number + 1);
        if marker.number == expected {
            current.push(marker);
        } else {
            if current.len() > best.len() {
                best = std::mem::take(&mut current);
            }
            current.clear();
            if marker.number == 1 {
                current.push(marker);
            }
        }
    }
    if current.len() > best.len() {
        best = current;
    }
    best
}

fn format_list(tokens: &[Token], run: &[Marker], family: Family) -> Option<String> {
    let first = run[0];
    let prefix = &tokens[..first.start];

    // Items between markers; the last runs to the first sentence end.
    let mut items: Vec<String> = Vec::new();
    for pair in run.windows(2) {
        items.push(clean_item(&concat(&tokens[pair[0].end..pair[1].start])));
    }
    let tail = concat(&tokens[run[run.len() - 1].end..]);
    let (last, suffix) = split_first_sentence(&tail);
    items.push(clean_item(&last));

    let (label, leading_item) = split_prefix(prefix, family == Family::Bullet);
    if let Some(item) = leading_item {
        items.insert(0, item);
    }

    if items.iter().any(String::is_empty) {
        return None;
    }
    if family != Family::Bullet && items.iter().any(|item| starts_prose_clause(item)) {
        return None;
    }
    if family == Family::Ordinal
        && ((label.is_none() && run.len() < 3)
            || items
                .iter()
                .any(|item| item.split_whitespace().count() > ORDINAL_MAX_ITEM_WORDS))
    {
        return None;
    }

    let mut lines: Vec<String> = Vec::new();
    if let Some(label) = label {
        lines.push(label);
    }
    for (idx, item) in items.iter().enumerate() {
        lines.push(match family {
            Family::Bullet => format!("- {}", item),
            _ => format!("{}. {}", idx + 1, item),
        });
    }
    let mut out = lines.join("\n");
    if let Some(suffix) = suffix {
        out.push('\n');
        out.push_str(&suffix);
    }
    Some(out)
}

/// A small bilingual guard for clauses rather than item fragments/tasks.
fn starts_prose_clause(item: &str) -> bool {
    let Some(Token::Word(first)) = lex(item).into_iter().next() else {
        return false;
    };
    matches!(
        first.to_lowercase().as_str(),
        "bin"
            | "bist"
            | "ist"
            | "sind"
            | "seid"
            | "war"
            | "waren"
            | "habe"
            | "hast"
            | "hat"
            | "haben"
            | "habt"
            | "wird"
            | "werden"
            | "kann"
            | "können"
            | "muss"
            | "müssen"
            | "soll"
            | "sollen"
            | "will"
            | "wollen"
            | "ich"
            | "du"
            | "er"
            | "sie"
            | "es"
            | "wir"
            | "ihr"
            | "man"
            | "zu"
            | "auch"
            | "aber"
            | "doch"
            | "ja"
            | "weil"
            | "dass"
            | "am"
            | "is"
            | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "does"
            | "did"
            | "can"
            | "could"
            | "would"
            | "should"
            | "must"
            | "i"
            | "you"
            | "he"
            | "she"
            | "it"
            | "we"
            | "they"
            | "too"
            | "also"
            | "but"
            | "so"
            | "because"
            | "that"
            | "of"
    )
}

/// Split the text before the first marker into an optional label line and,
/// for bullet lists, the first item.
fn split_prefix(prefix: &[Token], bullets: bool) -> (Option<String>, Option<String>) {
    // "neue Liste" / "new list" is a command: drop it, it ends the label.
    if let Some((start, end)) = find_list_start(prefix) {
        let label = make_label(&concat(&prefix[..start]));
        let rest = clean_item(&concat(&prefix[end..]));
        let leading = if bullets && !rest.is_empty() {
            Some(rest)
        } else {
            if !rest.is_empty() {
                // Numbered list with text after "neue Liste": it is the label.
                return (make_label(&rest), None);
            }
            None
        };
        return (label, leading);
    }

    let text = concat(prefix);
    // The recognizer's comma/period right before the first marker is not a
    // clause boundary to cut at.
    let text = text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ';'));
    if !bullets {
        return (make_label(text), None);
    }

    // Bullets: the first item follows the label colon or the last clause end.
    let cut = text
        .rfind(':')
        .or_else(|| text.rfind(['.', '!', '?', ',', ';']))
        .map(|pos| pos + 1);
    match cut {
        Some(pos) => {
            let item = clean_item(&text[pos..]);
            let label = make_label(&text[..pos]);
            (label, (!item.is_empty()).then_some(item))
        }
        None => {
            let item = clean_item(text);
            (None, (!item.is_empty()).then_some(item))
        }
    }
}

fn find_list_start(tokens: &[Token]) -> Option<(usize, usize)> {
    tokens.iter().enumerate().find_map(|(i, token)| {
        let Token::Word(word) = token else {
            return None;
        };
        let After::Word(j) = context::after(tokens, i + 1) else {
            return None;
        };
        let pair = format!(
            "{} {}",
            word.to_lowercase(),
            tokens[j].text().to_lowercase()
        );
        matches!(pair.as_str(), "neue liste" | "new list").then_some((i, j + 1))
    })
}

/// A label line: trimmed, a dangling `,`/`;` dropped, `:` added when the label
/// ends in a word. Empty → none.
fn make_label(text: &str) -> Option<String> {
    let mut label = text
        .trim()
        .trim_end_matches([',', ';'])
        .trim_end()
        .to_string();
    if label.is_empty() {
        return None;
    }
    if label.chars().last().is_some_and(char::is_alphanumeric) {
        label.push(':');
    }
    Some(label)
}

/// Strip whitespace and the recognizer's `. , ; :` from both ends of an item.
fn clean_item(text: &str) -> String {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':'))
        .to_string()
}

/// Split `text` after its first sentence end (`.` `!` `?` followed by
/// whitespace or the end). Returns the first sentence and the trimmed rest.
fn split_first_sentence(text: &str) -> (String, Option<String>) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (k, &(pos, c)) in chars.iter().enumerate() {
        if matches!(c, '.' | '!' | '?') {
            let next = chars.get(k + 1).map(|&(_, n)| n);
            if next.is_none_or(char::is_whitespace) {
                let rest = text[pos + c.len_utf8()..].trim();
                return (
                    text[..pos].to_string(),
                    (!rest.is_empty()).then(|| rest.to_string()),
                );
            }
        }
    }
    (text.to_string(), None)
}

fn concat(tokens: &[Token]) -> String {
    tokens.iter().map(Token::text).collect()
}

/// A list number: digits 1–20 or a number word up to ten (DE/EN).
pub(crate) fn list_number(word: &str) -> Option<u32> {
    if let Ok(n) = word.parse::<u32>() {
        return (1..=20).contains(&n).then_some(n);
    }
    Some(match word {
        "eins" | "one" => 1,
        "zwei" | "two" => 2,
        "drei" | "three" => 3,
        "vier" | "four" => 4,
        "fünf" | "five" => 5,
        "sechs" | "six" => 6,
        "sieben" | "seven" => 7,
        "acht" | "eight" => 8,
        "neun" | "nine" => 9,
        "zehn" | "ten" => 10,
        _ => return None,
    })
}

fn ordinal_de(word: &str) -> Option<u32> {
    Some(match word {
        "erstens" => 1,
        "zweitens" => 2,
        "drittens" => 3,
        "viertens" => 4,
        "fünftens" => 5,
        "sechstens" => 6,
        "siebtens" => 7,
        "achtens" => 8,
        "neuntens" => 9,
        "zehntens" => 10,
        _ => return None,
    })
}

fn ordinal_en(word: &str) -> Option<u32> {
    Some(match word {
        "first" | "firstly" => 1,
        "second" | "secondly" => 2,
        "third" | "thirdly" => 3,
        "fourth" | "fourthly" => 4,
        "fifth" | "fifthly" => 5,
        "sixth" => 6,
        "seventh" => 7,
        "eighth" => 8,
        "ninth" => 9,
        "tenth" => 10,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists(text: &str) -> String {
        apply_lists(text, &[], &[])
    }

    #[test]
    fn user_sample_numbered_punkt() {
        // Sample 1: "Einkaufsliste Doppelpunkt Punkt eins Milch Punkt zwei Eier
        // Punkt drei Brot" as Parakeet wrote it.
        assert_eq!(
            lists("Einkaufsliste: Punkt 1 Milch. Punkt 2 Eier und. Punkt drei Brot."),
            "Einkaufsliste:\n1. Milch\n2. Eier und\n3. Brot"
        );
    }

    #[test]
    fn numbered_without_asr_punctuation_gets_label_colon() {
        assert_eq!(
            lists("Einkaufsliste Punkt eins Milch Punkt zwei Eier"),
            "Einkaufsliste:\n1. Milch\n2. Eier"
        );
    }

    #[test]
    fn user_sample_ordinals() {
        assert_eq!(
            lists("Erstens Milch, zweitens Eier, drittens Brot."),
            "1. Milch\n2. Eier\n3. Brot"
        );
    }

    #[test]
    fn user_sample_bullets_with_neue_liste() {
        assert_eq!(
            lists("Neue Liste Milch, nächster Punkt Eier, nächster Punkt Brot."),
            "- Milch\n- Eier\n- Brot"
        );
    }

    #[test]
    fn bullets_without_list_start_use_last_clause() {
        assert_eq!(
            lists("Gut. Milch, nächster Punkt Eier, nächster Punkt Brot."),
            "Gut.\n- Milch\n- Eier\n- Brot"
        );
        assert_eq!(
            lists("Zutaten: Milch, nächster Punkt Eier, nächster Punkt Brot."),
            "Zutaten:\n- Milch\n- Eier\n- Brot"
        );
    }

    #[test]
    fn english_lists() {
        assert_eq!(
            lists("Groceries: first, milk. Second, eggs. Third, bread."),
            "Groceries:\n1. milk\n2. eggs\n3. bread"
        );
        assert_eq!(
            lists("New list milk, next item eggs, next item bread."),
            "- milk\n- eggs\n- bread"
        );
        assert_eq!(
            lists("Todo number one fix tests number two ship it"),
            "Todo:\n1. fix tests\n2. ship it"
        );
    }

    #[test]
    fn text_after_last_item_moves_to_its_own_line() {
        assert_eq!(
            lists("Punkt 1 Milch. Punkt 2 Brot. Danach gehe ich heim."),
            "1. Milch\n2. Brot\nDanach gehe ich heim."
        );
    }

    #[test]
    fn ordinals_in_flowing_prose_stay_prose() {
        let prose = "Erstens habe ich keine Zeit, zweitens habe ich keine Lust.";
        assert_eq!(lists(prose), prose);
        let prose = "First of all, I think the second option is better.";
        assert_eq!(lists(prose), prose);
    }

    #[test]
    fn ordinal_lists_require_label_or_three_fragment_items() {
        for text in [
            "erstens bin ich müde, zweitens hungrig",
            "Erstens zu teuer, zweitens zu spät.",
            "Erstens Milch, zweitens Eier.",
            "First too expensive, second too late.",
            "Gründe: erstens bin ich müde, zweitens hungrig",
            "First I am tired, second hungry, third sleepy.",
        ] {
            assert_eq!(lists(text), text, "input: {text}");
        }
        assert_eq!(
            lists("Zutaten: erstens Milch, zweitens Eier."),
            "Zutaten:\n1. Milch\n2. Eier"
        );
        assert_eq!(
            lists("First milk, second eggs, third bread."),
            "1. milk\n2. eggs\n3. bread"
        );
    }

    #[test]
    fn numbered_finite_verb_items_stay_prose() {
        for text in [
            "Punkt eins ist erledigt, Punkt zwei ist offen.",
            "Item 1 is done, item 2 is open.",
            "Status: Punkt eins ist erledigt, Punkt zwei ist offen.",
        ] {
            assert_eq!(lists(text), text, "input: {text}");
        }
    }

    #[test]
    fn single_or_out_of_order_markers_stay_prose() {
        let one = "Der nächste Punkt ist wichtig. Nächster Punkt Budget.";
        assert_eq!(lists(one), one);
        let gap = "Punkt 1 Milch, Punkt 3 Brot.";
        assert_eq!(lists(gap), gap);
        let vetoed = "Wir treffen uns um Punkt 1 und gehen um Punkt 2.";
        assert_eq!(lists(vetoed), vetoed);
    }

    #[test]
    fn disabled_family_stays_prose() {
        let disabled = vec![KEY_ORDINAL_DE.to_string()];
        let text = "Erstens Milch, zweitens Eier.";
        assert_eq!(apply_lists(text, &[], &disabled), text);
    }

    #[test]
    fn prefix_bullets_open_an_item_per_marker() {
        for (input, expected) in [
            (
                "Stichpunkt Milch kaufen. Stichpunkt, Brot holen.",
                "- Milch kaufen.\n- Brot holen.",
            ),
            (
                "Bullet buy milk. Bullet point get bread.",
                "- Buy milk.\n- Get bread.",
            ),
            ("newdash Milch newdash Brot", "- Milch\n- Brot"),
            ("new dash Milch. New Dash. Brot.", "- Milch.\n- Brot."),
            ("Newdash, Milch, New-Dash Brot", "- Milch\n- Brot"),
            ("Neue Zeile Bindestrich Milch", "- Milch"),
            ("Stichpunkt nur einer", "- Nur einer"),
            ("New dash.", "- "),
            ("newdash", "- "),
            (
                "Meine Liste: Stichpunkt Milch. Stichpunkt Brot",
                "Meine Liste:\n- Milch.\n- Brot",
            ),
            ("Das brauche ich, newdash Milch", "Das brauche ich\n- Milch"),
        ] {
            assert_eq!(lists(input), expected, "input: {input}");
        }
    }

    #[test]
    fn bullet_point_spellings_open_items() {
        for (input, expected) in [
            ("Bullet Punkt Nummer eins.", "- Nummer eins."),
            ("Bullet Point Nummer eins.", "- Nummer eins."),
            (
                "Bulletpoint Milch kaufen. Bulletpoint Brot holen.",
                "- Milch kaufen.\n- Brot holen.",
            ),
            ("Bullet, Punkt Nummer eins.", "- Punkt Nummer eins."),
        ] {
            assert_eq!(lists(input), expected, "input: {input}");
        }
        let prose = "Das ist ein guter Bullet Point.";
        assert_eq!(lists(prose), prose);
    }

    #[test]
    fn paragraph_command_ends_the_prefix_list() {
        assert_eq!(
            lists("Stichpunkt Milch. Stichpunkt Brot. Neuer Absatz. danach normal."),
            "- Milch.\n- Brot.\n\nDanach normal."
        );
        assert_eq!(lists("newdash eins NewParagraph zwei"), "- Eins\n\nZwei");
    }

    #[test]
    fn lone_dash_opens_only_the_whole_text() {
        assert_eq!(lists("Dash, wenn ich gehe."), "- Wenn ich gehe.");
        assert_eq!(lists("Bindestrich Milch kaufen"), "- Milch kaufen");
        for text in ["Bindestrich v", "Er sagt, Dash wenn ich gehe."] {
            assert_eq!(lists(text), text, "input: {text}");
        }
    }

    #[test]
    fn prefix_bullet_prose_stays_text() {
        for text in [
            "Notiere das als Stichpunkt.",
            "Das ist ein guter Stichpunkt.",
            "Zwei saubere Stichpunkte in Markdown.",
            "I made a mad dash for the door.",
            "Press the new dash button.",
        ] {
            assert_eq!(lists(text), text, "input: {text}");
        }
    }

    #[test]
    fn unpunctuated_markers_open_items_mid_sentence() {
        assert_eq!(
            lists("so dann wollen wir das ganze mal mit einleitung testen stichpunkt tagesordnungspunkt eins stichpunkt wird dann der einkauf stichpunkt prüfen wir am ende bullet guten tag"),
            "so dann wollen wir das ganze mal mit einleitung testen\n- Tagesordnungspunkt eins\n- Wird dann der einkauf\n- Prüfen wir am ende\n- Guten tag"
        );
        for text in [
            "Dann machen wir die Gegenprobe. Notiere das mal als Stichpunkt.",
            "Das war der zweite Stichpunkt heute",
            "Mach mir daraus Bullet Points bitte",
            "Wir nutzen bullet points im Text",
            "Das ist nur ein Stichpunkt",
        ] {
            assert_eq!(lists(text), text, "input: {text}");
        }
    }

    /// Journal samples (Qwen3-ASR, German, 2026-12-06 and 2026-12-11).
    #[test]
    fn misheard_bullet_opens_an_item() {
        assert_eq!(
            lists("Bullets. Die Platinen wären kein Problem. Die könnte man anfertigen lassen."),
            "- Die Platinen wären kein Problem. Die könnte man anfertigen lassen."
        );
        assert_eq!(
            lists("Gleich gesetzt, oder? Bullet, kannst mal Renders bauen. Im Bullet, im Wohnraum kannst du es auch umbauen."),
            "Gleich gesetzt, oder?\n- Kannst mal Renders bauen.\n- Im Wohnraum kannst du es auch umbauen."
        );
        assert_eq!(
            lists("Am Bullet, dann testen wir mal das Einfügen hier in T Three."),
            "- Dann testen wir mal das Einfügen hier in T Three."
        );
        for text in [
            "Ich mag Listen, Bullets, Nummern.",
            "Bullets sind schöner als Nummern.",
            "Wir nehmen Bullets. Die sind schöner.",
            "Bullets?",
            "Im Bullet Journal steht das.",
            "Das steht im Bullet, den du geschrieben hast.",
            "Am Bullet Journal arbeite ich noch.",
            "Das steht am Bullet, den du meinst.",
        ] {
            assert_eq!(lists(text), text, "input: {text}");
        }
        let disabled = vec![KEY_PREFIX_BULLET_EN.to_string()];
        let text = "Bullets. Die Platinen wären kein Problem.";
        assert_eq!(apply_lists(text, &[], &disabled), text);
    }

    #[test]
    fn prefix_bullet_review_cases() {
        assert_eq!(lists("newdash .env bearbeiten"), "- .env bearbeiten");
        let quoted = "Der Begriff „Stichpunkt“ ist kurz.";
        assert_eq!(lists(quoted), quoted);
        assert_eq!(
            lists("newdash milk. new paragraph Dash to the car."),
            "- Milk.\n\nDash to the car."
        );
        let disabled = vec!["new paragraph".to_string()];
        assert_eq!(
            apply_lists("newdash milk new paragraph bread", &[], &disabled),
            "- Milk new paragraph bread"
        );
    }

    #[test]
    fn disabled_prefix_keys_stay_text() {
        let disabled = vec![KEY_PREFIX_BULLET_DE.to_string(), KEY_NEW_DASH.to_string()];
        let text = "Stichpunkt Milch newdash Brot";
        assert_eq!(apply_lists(text, &[], &disabled), text);
    }
}
