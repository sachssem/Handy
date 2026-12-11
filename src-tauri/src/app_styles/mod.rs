//! Per-app output styles (fork feature: voice-control). Deterministic, keyed
//! on the bundle id captured at dictation start (`dictation_context`), and
//! applied as the very last text stage — after learned corrections and the
//! self-correction LLM pass.
//!
//! Categories (each switchable; unknown apps stay unchanged):
//! - **chat** (Slack, Messages, WhatsApp, Telegram, Discord, Signal, Teams): a
//!   one-sentence message loses its single trailing period; `?`/`!` stay.
//! - **terminal** (Terminal, iTerm2, Warp, Ghostty, kitty, Alacritty,
//!   WezTerm): no trailing period, no ASR capital on the first word (same
//!   lowercase rule as below). Newlines are kept — TUI prompts (Claude Code)
//!   take multi-line input and shells receive a bracketed paste. The caret
//!   context is not trusted here (terminal AX text is the screen buffer), so
//!   context matching is off.
//! - **code** (VS Code, Cursor, Zed, JetBrains IDEs, Android Studio, Xcode,
//!   Sublime, Nova): a result that is a single token (identifier, path) loses
//!   its trailing period. Prose (commit messages, chat panels) is untouched.
//! - **mail/docs** (Mail, Outlook, Notes, Pages, Word): sentence style —
//!   unchanged. Browsers are not classified (the web app is unknown).
//!
//! Context matching (`match_context`, every app but terminals), from the text
//! before the caret:
//! - **Casing:** when that text ends mid-sentence (its last character is a
//!   letter, digit, `,` or `;` on the same line), the dictation's first word
//!   is lowercased — but only if it is a known German/English function word
//!   (article, pronoun, conjunction, preposition, auxiliary, particle). German
//!   capitalises nouns, so a blanket lowercase would be wrong; "Sie"/"Ihr"
//!   (formal address) are deliberately absent. Acronyms, words with inner
//!   capitals, "I" and capitalised words of the custom-word / learned
//!   dictionary are never touched. With a detected language the matching
//!   list is used, otherwise both.
//! - **Sentence start:** when the caret is at the start of the field, after
//!   blank text, or after `.`/`?`/`!`/`…` (plus closing quote/bracket) and
//!   whitespace, a plain lowercase first word is capitalised — not in code
//!   editors (a line start is code), and not for technical tokens, words
//!   with capitals or lowercase dictionary words. Without a capture the text
//!   is unchanged.
//! - **Spacing:** when that text ends in a word or punctuation (`, . ; : ! ? )
//!   ] }`) without whitespace and the dictation starts with a word, a space is
//!   prepended. Upstream only appends a trailing space
//!   (`append_trailing_space`), which leaves whitespace before the caret, so
//!   the two never double up.
//!
//! Snippet expansions are protected: a text starting with one keeps its
//! casing, a text ending with one keeps its last character.

pub(crate) mod commands;

use serde::{Deserialize, Serialize};
use specta::Type;
use std::ops::Range;

/// Which per-app styles are active.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Type)]
pub struct AppStyleCategories {
    #[serde(default = "crate::settings::default_true")]
    pub chat: bool,
    #[serde(default = "crate::settings::default_true")]
    pub terminal: bool,
    #[serde(default = "crate::settings::default_true")]
    pub code: bool,
    /// Casing and spacing matched to the text before the caret.
    #[serde(default = "crate::settings::default_true")]
    pub match_context: bool,
}

impl Default for AppStyleCategories {
    fn default() -> Self {
        Self {
            chat: true,
            terminal: true,
            code: true,
            match_context: true,
        }
    }
}

/// App categories with a distinct output style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppCategory {
    Chat,
    Terminal,
    Code,
    /// Mail and documents: sentence style, unchanged.
    Prose,
    Unknown,
}

const CHAT: &[&str] = &[
    "com.tinyspeck.slackmacgap",
    "com.apple.MobileSMS",
    "net.whatsapp.WhatsApp",
    "desktop.WhatsApp",
    "ru.keepcoder.Telegram",
    "org.telegram.desktop",
    "com.hnc.Discord",
    "org.whispersystems.signal-desktop",
    "com.microsoft.teams2",
    "com.microsoft.teams",
];
const TERMINAL: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "dev.warp.Warp",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "io.alacritty",
    "com.github.wez.wezterm",
];
const CODE: &[&str] = &[
    "com.microsoft.VSCode",
    "com.microsoft.VSCodeInsiders",
    "com.todesktop.230313mzl4w4u92", // Cursor
    "dev.zed.Zed",
    "dev.zed.Zed-Preview",
    "com.apple.dt.Xcode",
    "com.sublimetext.4",
    "com.sublimetext.3",
    "com.panic.Nova",
    "com.google.android.studio",
];
/// Bundle-id prefixes of code editors (every JetBrains IDE).
const CODE_PREFIXES: &[&str] = &["com.jetbrains."];
const PROSE: &[&str] = &[
    "com.apple.mail",
    "com.microsoft.Outlook",
    "com.apple.Notes",
    "com.apple.iWork.Pages",
    "com.microsoft.Word",
];

pub(crate) fn categorize(bundle_id: &str) -> AppCategory {
    let is = |list: &[&str]| list.iter().any(|id| id.eq_ignore_ascii_case(bundle_id));
    if is(CHAT) {
        AppCategory::Chat
    } else if is(TERMINAL) {
        AppCategory::Terminal
    } else if is(CODE) || CODE_PREFIXES.iter().any(|p| bundle_id.starts_with(p)) {
        AppCategory::Code
    } else if is(PROSE) {
        AppCategory::Prose
    } else {
        AppCategory::Unknown
    }
}

/// German words that are lowercase mid-sentence (never nouns). Formal
/// "Sie"/"Ihr"/"Ihnen" are deliberately absent.
const FUNCTION_WORDS_DE: &[&str] = &[
    "ab",
    "aber",
    "acht",
    "alle",
    "allenfalls",
    "alles",
    "also",
    "am",
    "an",
    "auch",
    "auf",
    "aus",
    "außer",
    "außerdem",
    "außerhalb",
    "bei",
    "bereits",
    "bevor",
    "beziehungsweise",
    "bin",
    "bis",
    "bist",
    "bitte",
    "bloß",
    "da",
    "dabei",
    "dafür",
    "daher",
    "damit",
    "danach",
    "dann",
    "das",
    "dass",
    "davor",
    "dein",
    "deine",
    "dem",
    "den",
    "denn",
    "der",
    "des",
    "deshalb",
    "deswegen",
    "dich",
    "die",
    "dir",
    "doch",
    "dort",
    "du",
    "durch",
    "eigentlich",
    "ein",
    "eine",
    "einfach",
    "einem",
    "einen",
    "einer",
    "eines",
    "entgegen",
    "entlang",
    "entweder",
    "er",
    "es",
    "etwas",
    "euch",
    "falls",
    "fast",
    "für",
    "gegen",
    "gemäß",
    "genau",
    "gerade",
    "gibt",
    "hab",
    "habe",
    "haben",
    "hast",
    "hat",
    "hatte",
    "häufig",
    "hier",
    "hinter",
    "ich",
    "ihm",
    "ihn",
    "im",
    "immer",
    "in",
    "indem",
    "innerhalb",
    "ist",
    "ja",
    "jedenfalls",
    "jedoch",
    "jetzt",
    "kann",
    "kannst",
    "kaum",
    "können",
    "mal",
    "man",
    "mein",
    "meine",
    "meinem",
    "meinen",
    "meistens",
    "mich",
    "mir",
    "mit",
    "muss",
    "müssen",
    "nach",
    "nachdem",
    "neben",
    "nein",
    "nicht",
    "nichts",
    "noch",
    "nur",
    "ob",
    "obwohl",
    "oder",
    "öfter",
    "ohne",
    "quasi",
    "schon",
    "sehr",
    "sein",
    "seine",
    "seit",
    "seitdem",
    "seitens",
    "selten",
    "sind",
    "so",
    "sobald",
    "sodass",
    "sofern",
    "solange",
    "soll",
    "sollte",
    "sondern",
    "sowie",
    "sozusagen",
    "trotzdem",
    "um",
    "und",
    "uns",
    "unser",
    "unsere",
    "unter",
    "viel",
    "vielleicht",
    "von",
    "vor",
    "war",
    "waren",
    "während",
    "was",
    "weder",
    "weil",
    "wenn",
    "wenigstens",
    "wer",
    "werden",
    "wie",
    "wider",
    "wieder",
    "wir",
    "wird",
    "wo",
    "wobei",
    "wollte",
    "würde",
    "ziemlich",
    "zu",
    "zudem",
    "zufolge",
    "zum",
    "zumal",
    "zumindest",
    "zur",
    "zwar",
    "zwischen",
    "über",
    "übrigens",
];

/// English words that are lowercase mid-sentence. "I" is never lowercased.
const FUNCTION_WORDS_EN: &[&str] = &[
    "a", "about", "after", "all", "also", "an", "and", "are", "as", "at", "be", "because", "been",
    "but", "by", "can", "could", "did", "do", "does", "for", "from", "had", "has", "have", "he",
    "her", "his", "how", "if", "in", "is", "it", "its", "just", "maybe", "me", "my", "no", "not",
    "of", "on", "or", "our", "please", "she", "so", "that", "the", "their", "them", "then",
    "there", "these", "they", "this", "those", "to", "too", "us", "was", "we", "were", "what",
    "when", "where", "which", "while", "who", "why", "will", "with", "would", "yes", "you", "your",
];

/// Whether the first word `word` (as dictated, capitalised by the ASR) may be
/// lowercased. See the module docs.
fn may_lowercase(word: &str, lang: Option<&str>, dictionary: &[String]) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    // Only a plain capitalised word: no acronym, no inner capital (iPhone,
    // GitHub), no "I" / "I'm".
    if !first.is_uppercase() || chars.any(char::is_uppercase) || word == "I" {
        return false;
    }
    if dictionary
        .iter()
        .flat_map(|entry| entry.split_whitespace())
        .any(|entry| entry == word)
    {
        return false;
    }
    let lower = word.to_lowercase();
    let in_de = FUNCTION_WORDS_DE.contains(&lower.as_str());
    let in_en = FUNCTION_WORDS_EN.contains(&lower.as_str());
    match lang {
        Some("de") => in_de,
        Some("en") => in_en,
        None => in_de || in_en,
        Some(_) => false,
    }
}

/// Lowercase the first word of `text` when [`may_lowercase`] allows it.
fn lowercase_first_word(text: &str, lang: Option<&str>, dictionary: &[String]) -> String {
    let start = text.len() - text.trim_start().len();
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '\''))
        .unwrap_or(rest.len());
    let word = &rest[..end];
    // "I'm" and other apostrophe forms of "I" stay.
    if word.starts_with("I'") || !may_lowercase(word, lang, dictionary) {
        return text.to_string();
    }
    let mut chars = word.chars();
    let first: String = chars
        .next()
        .map(|c| c.to_lowercase().collect())
        .unwrap_or_default();
    format!(
        "{}{}{}{}",
        &text[..start],
        first,
        chars.as_str(),
        &rest[end..]
    )
}

/// `text` without its single trailing period (an ellipsis stays).
fn strip_trailing_period(text: &str) -> Option<String> {
    let trimmed = text.trim_end();
    let without = trimmed.strip_suffix('.')?;
    if without.ends_with('.') || without.trim_end().is_empty() {
        return None;
    }
    Some(without.to_string())
}

/// One sentence on one line: no `.`/`!`/`?` followed by whitespace before the
/// end, no line break.
fn is_single_sentence(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.contains('\n') {
        return false;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    !chars
        .windows(2)
        .any(|w| matches!(w[0], '.' | '!' | '?') && w[1].is_whitespace())
}

/// The text before the caret ends mid-sentence on the current line.
fn ends_mid_sentence(before: &str) -> bool {
    let trimmed = before.trim_end();
    if before[trimmed.len()..].contains('\n') {
        return false;
    }
    trimmed
        .chars()
        .last()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, ',' | ';'))
}

/// Multi-letter DE/EN abbreviations whose period is not a sentence end
/// (matched case-insensitively, without the period).
const ABBREVIATIONS: &[&str] = &[
    "bzw", "ca", "ggf", "vgl", "inkl", "usw", "etc", "evtl", "bspw", "sog", "zzgl", "nr", "dr",
    "hr", "fr", "mr", "mrs", "ms", "vs", "approx", "incl",
];

/// The text before the caret leaves the caret at a sentence start: it is
/// empty or blank, or ends with `.`/`?`/`!`/`…` (plus optional closing quotes
/// or brackets) followed by whitespace. A period after a single letter, an
/// inner-dot abbreviation or a bare number ("z. B. ", "e.g. ", "am 3. ") is
/// not a sentence end.
/// Neither is one of the common [`ABBREVIATIONS`] ("bzw. ", "Dr. ").
fn starts_sentence(before: &str) -> bool {
    let trimmed = before.trim_end();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.len() == before.len() {
        return false;
    }
    let closed = trimmed.trim_end_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | ')' | ']' | '}' | '»' | '«' | '“' | '”' | '’'
        )
    });
    let Some(end) = closed.chars().last() else {
        return false;
    };
    if matches!(end, '?' | '!' | '…') {
        return true;
    }
    if end != '.' {
        return false;
    }
    let last_word = closed
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or_default()
        .trim_end_matches('.');
    // `...` is an ellipsis; an empty word is a lone `.`.
    if closed.ends_with("..") || last_word.is_empty() {
        return true;
    }
    let word = last_word.trim_start_matches(|c: char| !c.is_alphanumeric());
    !(word.chars().count() == 1
        || word.contains('.')
        || word.chars().all(|c| c.is_ascii_digit())
        || ABBREVIATIONS.iter().any(|a| a.eq_ignore_ascii_case(word)))
}

/// Capitalise the first word of `text` when it is a plain lowercase word: no
/// capitals anywhere (iPhone, eBay), not part of a technical token (path,
/// URL, identifier) and not a dictionary word spelled lowercase (`npm`).
fn capitalize_first_word(text: &str, dictionary: &[String]) -> String {
    let start = text.len() - text.trim_start().len();
    let rest = &text[start..];
    let token = rest.split(char::is_whitespace).next().unwrap_or_default();
    let word = token.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | '…' | '"' | '\'' | ')' | ']' | '}'
        )
    });
    let plain = word
        .chars()
        .all(|c| (c.is_alphabetic() && !c.is_uppercase()) || matches!(c, '\'' | '-'));
    let in_dictionary = dictionary
        .iter()
        .flat_map(|entry| entry.split_whitespace())
        .any(|entry| entry == word);
    let mut chars = rest.chars();
    let Some(first) = chars.next().filter(|c| c.is_lowercase()) else {
        return text.to_string();
    };
    if !plain || in_dictionary {
        return text.to_string();
    }
    format!(
        "{}{}{}",
        &text[..start],
        first.to_uppercase(),
        chars.as_str()
    )
}

/// A space is needed between the text before the caret and the dictation.
fn needs_leading_space(before: &str, text: &str) -> bool {
    let joins_after = before.chars().last().is_some_and(|c| {
        c.is_alphanumeric() || matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
    });
    joins_after && text.chars().next().is_some_and(char::is_alphanumeric)
}

/// Where the dictation goes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Target<'a> {
    pub bundle_id: Option<&'a str>,
    /// `None`: unknown (not captured). `Some("")`: the caret is at the start
    /// of the field.
    pub text_before_caret: Option<&'a str>,
}

/// Apply the per-app style to `text`. `lang` is the transcription's base
/// language (if known), `dictionary` the user's custom / learned words,
/// `protected` the byte ranges of actual snippet insertions in `text`.
pub(crate) fn style(
    text: &str,
    target: Target,
    toggles: &AppStyleCategories,
    lang: Option<&str>,
    dictionary: &[String],
    protected: &[Range<usize>],
) -> String {
    if text.trim().is_empty() {
        return text.to_string();
    }
    let category = target
        .bundle_id
        .map(categorize)
        .unwrap_or(AppCategory::Unknown);
    let first = text.len() - text.trim_start().len();
    let last = text.trim_end().len();
    let starts_protected = protected.iter().any(|p| p.contains(&first));
    let ends_protected = last > 0 && protected.iter().any(|p| p.contains(&(last - 1)));
    let mut out = text.to_string();

    let strip_period = !ends_protected
        && match category {
            AppCategory::Chat => toggles.chat && is_single_sentence(&out),
            AppCategory::Terminal => toggles.terminal,
            AppCategory::Code => toggles.code && !out.trim().contains(char::is_whitespace),
            AppCategory::Prose | AppCategory::Unknown => false,
        };
    if strip_period {
        if let Some(stripped) = strip_trailing_period(&out) {
            out = stripped;
        }
    }

    if category == AppCategory::Terminal {
        if toggles.terminal && !starts_protected {
            out = lowercase_first_word(&out, lang, dictionary);
        }
        return out;
    }

    if toggles.match_context {
        if let Some(before) = target.text_before_caret {
            if !starts_protected && ends_mid_sentence(before) {
                out = lowercase_first_word(&out, lang, dictionary);
            } else if !starts_protected && category != AppCategory::Code && starts_sentence(before)
            {
                // Code editors are left alone: a line start there is code,
                // not a sentence start.
                out = capitalize_first_word(&out, dictionary);
            }
            if needs_leading_space(before, &out) {
                out.insert(0, ' ');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: AppStyleCategories = AppStyleCategories {
        chat: true,
        terminal: true,
        code: true,
        match_context: true,
    };

    fn in_app(bundle_id: &str, text: &str) -> String {
        style(
            text,
            Target {
                bundle_id: Some(bundle_id),
                text_before_caret: None,
            },
            &ALL,
            None,
            &[],
            &[],
        )
    }

    fn after(before: &str, text: &str, lang: Option<&str>) -> String {
        style(
            text,
            Target {
                bundle_id: Some("com.apple.Notes"),
                text_before_caret: Some(before),
            },
            &ALL,
            lang,
            &["Und".to_string()],
            &[],
        )
    }

    #[test]
    fn categorizes_bundle_ids() {
        assert_eq!(categorize("com.tinyspeck.slackmacgap"), AppCategory::Chat);
        assert_eq!(categorize("com.googlecode.iterm2"), AppCategory::Terminal);
        assert_eq!(categorize("com.jetbrains.intellij"), AppCategory::Code);
        assert_eq!(categorize("com.apple.mail"), AppCategory::Prose);
        assert_eq!(categorize("com.google.Chrome"), AppCategory::Unknown);
    }

    #[test]
    fn chat_drops_the_period_of_one_sentence_only() {
        let slack = "com.tinyspeck.slackmacgap";
        assert_eq!(
            in_app(slack, "Bin in fünf Minuten da."),
            "Bin in fünf Minuten da"
        );
        assert_eq!(in_app(slack, "Kommst du mit?"), "Kommst du mit?");
        assert_eq!(in_app(slack, "Super!"), "Super!");
        assert_eq!(in_app(slack, "Mal sehen..."), "Mal sehen...");
        assert_eq!(in_app(slack, "Ja. Bin gleich da."), "Ja. Bin gleich da.");
        assert_eq!(in_app(slack, "Liste:\n- Milch."), "Liste:\n- Milch.");
    }

    #[test]
    fn terminal_drops_period_and_function_word_capital() {
        let term = "com.apple.Terminal";
        assert_eq!(in_app(term, "Git status."), "Git status");
        assert_eq!(
            in_app(term, "Was macht dieser Befehl."),
            "was macht dieser Befehl"
        );
        assert_eq!(
            in_app(term, "The build failed.\nWhy?"),
            "the build failed.\nWhy?"
        );
        assert_eq!(in_app(term, "Datei löschen."), "Datei löschen");
    }

    #[test]
    fn code_drops_the_period_of_a_single_token() {
        let code = "com.microsoft.VSCode";
        assert_eq!(in_app(code, "getUserName."), "getUserName");
        assert_eq!(in_app(code, "src/main.rs."), "src/main.rs");
        assert_eq!(in_app(code, "Fix the parser."), "Fix the parser.");
    }

    #[test]
    fn unknown_and_prose_apps_are_unchanged() {
        assert_eq!(in_app("com.google.Chrome", "Hallo."), "Hallo.");
        assert_eq!(in_app("com.apple.mail", "Hallo."), "Hallo.");
    }

    #[test]
    fn mid_sentence_continuation_lowercases_function_words_only() {
        assert_eq!(
            after("Ich komme morgen,", "Weil ich Zeit habe.", None),
            " weil ich Zeit habe."
        );
        assert_eq!(
            after("Ich komme morgen, ", "Weil ich.", Some("de")),
            "weil ich."
        );
        // German noun, formal address, acronym, "I", dictionary word stay.
        assert_eq!(after("Wir brauchen ", "Kaffee.", Some("de")), "Kaffee.");
        assert_eq!(after("Danke, ", "Sie sind toll.", None), "Sie sind toll.");
        assert_eq!(after("Check the ", "API docs.", None), "API docs.");
        assert_eq!(after("and then ", "I left.", Some("en")), "I left.");
        assert_eq!(after("Tom ", "Und Jerry.", None), "Und Jerry.");
        // English list only for English.
        assert_eq!(after("and ", "The rest.", Some("en")), "the rest.");
        assert_eq!(after("und ", "The rest.", Some("de")), "The rest.");
    }

    #[test]
    fn mid_sentence_continuation_lowercases_german_prepositions_and_connectives() {
        assert_eq!(
            after(
                "diesen satz habe ich schon manuell begonnen",
                "Ab hier übernimmt das Diktat und soll den Satz zu Ende führen.",
                Some("de"),
            ),
            " ab hier übernimmt das Diktat und soll den Satz zu Ende führen."
        );
        for (before, dictated, expected) in [
            ("Das gilt auch ", "Während der Pause.", "während der Pause."),
            ("Ich gehe, ", "Sobald du da bist.", "sobald du da bist."),
            ("Es gilt ", "Außerdem für Gäste.", "außerdem für Gäste."),
            ("Ich frage mein ", "Gegenüber.", "Gegenüber."),
            ("Das gilt auf allen ", "Wegen.", "Wegen."),
        ] {
            assert_eq!(after(before, dictated, Some("de")), expected);
        }
    }

    #[test]
    fn sentence_end_or_new_line_keeps_the_capital() {
        assert_eq!(after("Fertig. ", "Weil ich.", None), "Weil ich.");
        assert_eq!(after("Hallo Marc,\n\n", "Weil ich.", None), "Weil ich.");
        assert_eq!(after("", "Weil ich.", None), "Weil ich.");
    }

    #[test]
    fn sentence_start_capitalises_a_lowercase_first_word() {
        // Journal cases: after a finished sentence, and in an empty field.
        assert_eq!(
            after(
                "kann ich mir noch untersuchen. ",
                "und ja das Melden.",
                Some("de")
            ),
            "Und ja das Melden."
        );
        assert_eq!(after("", "aber dass wir.", Some("de")), "Aber dass wir.");
        assert_eq!(after("  \n", "aber dass wir.", None), "Aber dass wir.");
        assert_eq!(after("Wirklich?\n", "ja.", None), "Ja.");
        assert_eq!(after("Super!» ", "und dann.", None), "Und dann.");
        assert_eq!(after("Er sagte: \"Fertig.\" ", "dann.", None), "Dann.");
        assert_eq!(after("Mal sehen… ", "ok.", None), "Ok.");
        assert_eq!(after("Mal sehen... ", "ok.", None), "Ok.");
    }

    #[test]
    fn non_sentence_starts_and_special_words_stay_lowercase() {
        // Mid-sentence, after a comma line break, or glued to the period.
        assert_eq!(after("Hallo Marc,\n\n", "weil ich.", None), "weil ich.");
        assert_eq!(after("und ", "dann.", None), "dann.");
        assert_eq!(after("Ende.", "neu.", None), " neu.");
        // Abbreviations and ordinals are not sentence ends.
        assert_eq!(after("Obst, z. B. ", "äpfel.", None), "äpfel.");
        assert_eq!(after("Obst, z.B. ", "äpfel.", None), "äpfel.");
        assert_eq!(after("am 3. ", "oktober.", None), "oktober.");
        assert_eq!(after("heute bzw. ", "morgen.", None), "morgen.");
        assert_eq!(after("Termin bei Dr. ", "müller.", None), "müller.");
        assert_eq!(after("Äpfel (vgl. ", "oben).", None), "oben).");
        assert_eq!(after("cats VS. ", "dogs.", None), "dogs.");
        assert_eq!(after("Apples, pears etc. ", "and more.", None), "and more.");
        // A longer word ending in an abbreviation is a sentence end.
        assert_eq!(
            after("Das ist ein Problem. ", "aber gut.", None),
            "Aber gut."
        );
        // Technical tokens, inner capitals, lowercase dictionary words.
        assert_eq!(after("", "src/main.rs", None), "src/main.rs");
        assert_eq!(after("", "iPhone kaufen.", None), "iPhone kaufen.");
        let style_with = |text: &str, dictionary: &[String]| {
            style(
                text,
                Target {
                    bundle_id: Some("com.apple.Notes"),
                    text_before_caret: Some(""),
                },
                &ALL,
                None,
                dictionary,
                &[],
            )
        };
        assert_eq!(style_with("npm install.", &["npm".into()]), "npm install.");
    }

    #[test]
    fn sentence_start_respects_app_and_capture() {
        let target = |bundle_id: &'static str, before: Option<&'static str>| Target {
            bundle_id: Some(bundle_id),
            text_before_caret: before,
        };
        let run = |t: Target| style("aber dass wir.", t, &ALL, None, &[], &[]);
        // No capture: unchanged.
        assert_eq!(run(target("com.apple.Notes", None)), "aber dass wir.");
        // Code editors and terminals keep the lowercase start.
        assert_eq!(
            run(target("com.microsoft.VSCode", Some(""))),
            "aber dass wir."
        );
        assert_eq!(run(target("com.apple.Terminal", Some(""))), "aber dass wir");
        // Chat capitalises (it only drops the period of one sentence).
        assert_eq!(
            run(target("com.tinyspeck.slackmacgap", Some(""))),
            "Aber dass wir"
        );
        let off = AppStyleCategories {
            match_context: false,
            ..ALL
        };
        assert_eq!(
            style(
                "aber dass wir.",
                target("com.apple.Notes", Some("")),
                &off,
                None,
                &[],
                &[]
            ),
            "aber dass wir."
        );
    }

    #[test]
    fn prepends_a_space_only_when_glued() {
        assert_eq!(after("Hallo", "Welt.", Some("de")), " Welt.");
        assert_eq!(after("Ende.", "Neu.", None), " Neu.");
        assert_eq!(after("Hallo ", "Welt.", None), "Welt.");
        assert_eq!(after("(", "Welt.", None), "Welt.");
    }

    #[test]
    fn snippet_expansions_are_protected() {
        let link = "https://calendly.com/marc.";
        let out = style(
            link,
            Target {
                bundle_id: Some("com.tinyspeck.slackmacgap"),
                text_before_caret: Some("Hier, "),
            },
            &ALL,
            None,
            &[],
            std::slice::from_ref(&(0..link.len())),
        );
        assert_eq!(out, link);
    }

    #[test]
    fn coincidental_expansion_at_another_edge_is_not_protected() {
        let text = "The rest. The rest.";
        let out = style(
            text,
            Target {
                bundle_id: Some("com.apple.Notes"),
                text_before_caret: Some("and "),
            },
            &ALL,
            Some("en"),
            &[],
            std::slice::from_ref(&(10..19)),
        );
        assert_eq!(out, "the rest. The rest.");
    }

    #[test]
    fn disabled_toggles_leave_text_alone() {
        let none = AppStyleCategories {
            chat: false,
            terminal: false,
            code: false,
            match_context: false,
        };
        let out = style(
            "Weil ich da bin.",
            Target {
                bundle_id: Some("com.tinyspeck.slackmacgap"),
                text_before_caret: Some("Ja,"),
            },
            &none,
            None,
            &[],
            &[],
        );
        assert_eq!(out, "Weil ich da bin.");
    }
}
