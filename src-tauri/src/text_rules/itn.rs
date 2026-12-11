//! Inverse text normalization (ITN) for German and English number words.
//!
//! Converts spoken numbers into digits, e.g. `fünfhundertneununddreißig` →
//! `539`, `five hundred thirty nine` → `539`, and decimal patterns
//! `zwei Komma fünf` → `2,5` / `five point three` → `5.3`.
//!
//! The engine is deliberately conservative to avoid false positives in normal
//! speech:
//! - German articles `ein` / `eine` are never converted on their own.
//! - A *standalone* simple number is only converted when its value is at least
//!   [`ITN_MIN_STANDALONE`] (German orthography convention). Compound German
//!   numbers and multi-word English numbers always convert, as do decimals.
//!   German numbers from two to twelve also convert before a listed unit.
//! - English number words only combine by cardinal grammar: separate numbers
//!   spoken back to back ("fifty fifty", "five six") stay words, and English
//!   number words in a German utterance are never converted.

use super::{lex, Token};

/// Standalone simple numbers below this value are left as words. German
/// orthography spells small numbers out; this constant is intentionally not a
/// user-facing setting.
const ITN_MIN_STANDALONE: u32 = 13;

const MEASUREMENT_UNITS: &[&str] = &[
    "volt",
    "millivolt",
    "kilovolt",
    "watt",
    "milliwatt",
    "kilowatt",
    "kilowattstunden",
    "wattstunden",
    "ampere",
    "milliampere",
    "amperestunden",
    "milliamperestunden",
    "ohm",
    "kiloohm",
    "hertz",
    "kilohertz",
    "megahertz",
    "gigahertz",
    "lumen",
    "lux",
    "kelvin",
    "prozent",
    "grad",
    "euro",
    "cent",
    "dollar",
    "meter",
    "zentimeter",
    "millimeter",
    "kilometer",
    "quadratmeter",
    "kubikmeter",
    "zoll",
    "kilo",
    "kilogramm",
    "gramm",
    "tonnen",
    "liter",
    "milliliter",
    "bit",
    "byte",
    "kilobyte",
    "megabyte",
    "gigabyte",
    "terabyte",
    "kilobit",
    "megabit",
    "gigabit",
    "kb",
    "mb",
    "gb",
    "tb",
    "pixel",
    "millisekunden",
    "mikrosekunden",
    "nanosekunden",
    "mm",
    "cm",
    "km",
    "kg",
    "ms",
    "ma",
    "kw",
    "kwh",
    "ghz",
    "mhz",
];

/// Which language's number vocabulary to use.
#[derive(Clone, Copy)]
enum Lang {
    German,
    English,
}

/// Whether a lowercase word belongs to either number vocabulary, regardless
/// of whether its value or its context would trigger digit conversion.
pub(crate) fn is_number_word(word: &str) -> bool {
    !word.is_empty()
        && (parse_german(word).is_some()
            || english_below_hundred(word).is_some()
            || matches!(word, "hundred" | "thousand"))
}

/// Apply inverse text normalization to `text`. `language` is the utterance's
/// language code if known; English number words stay words in German.
pub fn apply_itn(text: &str, language: Option<&str>) -> String {
    let english = !language.is_some_and(|lang| {
        lang.split(['-', '_'])
            .next()
            .is_some_and(|base| base.eq_ignore_ascii_case("de"))
    });
    let tokens = lex(text);
    let mut out = String::new();
    let mut i = 0;

    while i < tokens.len() {
        match &tokens[i] {
            Token::Word(word) => {
                if let Some((replacement, next)) = convert_at(&tokens, i, word, english) {
                    out.push_str(&replacement);
                    i = next;
                } else {
                    out.push_str(word);
                    i += 1;
                }
            }
            Token::Space(space) => {
                out.push_str(space);
                i += 1;
            }
            Token::Other(other) => {
                out.push_str(other);
                i += 1;
            }
        }
    }

    out
}

/// Attempt a number conversion starting at word token `i`.
///
/// Returns the replacement text plus the token index just past the consumed
/// tokens, or `None` when nothing should be converted here.
fn convert_at(tokens: &[Token], i: usize, word: &str, english: bool) -> Option<(String, usize)> {
    let lower = word.to_lowercase();
    let german = parse_german(&lower);
    let whole = match lower.as_str() {
        "einen" | "einem" => Some(1),
        "eine" => None,
        _ => german.or_else(|| word.parse().ok()),
    };
    let unit_tail = whole.and_then(|_| parse_spoken_unit_tail(tokens, i + 1));
    if let (Some(whole), Some((unit, fraction @ 10..=99, after))) = (whole, unit_tail) {
        let follows_numeric_separator = matches!(&tokens[..i], [.., Token::Word(left), Token::Other(mark)]
            if matches!(mark.as_str(), "." | ",") && left.chars().all(char::is_numeric));
        if !follows_numeric_separator && !unit_tail_continues(&tokens[after..]) {
            return Some((format!("{whole},{fraction} {unit}"), after));
        }
    }

    // Never convert the standalone German article.
    if lower == "ein" || lower == "eine" {
        return None;
    }

    // German numbers are a single compound token.
    if let Some(int_value) = german {
        if let Some((fraction, after)) = parse_decimal_tail(tokens, i + 1, "komma", Lang::German) {
            return Some((format!("{},{}", int_value, fraction), after));
        }
        if int_value >= ITN_MIN_STANDALONE {
            return Some((int_value.to_string(), i + 1));
        }
        // A single-digit tail is ambiguous ("zwei Meter fünf").
        if (2..ITN_MIN_STANDALONE).contains(&int_value)
            && !matches!(unit_tail, Some((_, 0..=9, _)))
            && matches!(&tokens[i + 1..], [Token::Space(space), Token::Word(unit), ..]
                if space == " " && MEASUREMENT_UNITS.contains(&unit.to_lowercase().as_str()))
        {
            return Some((int_value.to_string(), i + 1));
        }
        return None;
    }

    // English numbers span multiple words. In a German utterance they are an
    // idiom or a quote ("fifty fifty"), not a quantity.
    if !english {
        return None;
    }
    match parse_english_run(tokens, i)? {
        EnglishRun::Number(value, run_end, word_count) => {
            if let Some((fraction, after)) =
                parse_decimal_tail(tokens, run_end, "point", Lang::English)
            {
                return Some((format!("{}.{}", value, fraction), after));
            }
            if word_count >= 2 || value >= ITN_MIN_STANDALONE {
                return Some((value.to_string(), run_end));
            }
            None
        }
        // Consume the whole run verbatim so its later words are not
        // converted on their own.
        EnglishRun::Separate(run_end) => Some((verbatim(&tokens[i..run_end]), run_end)),
    }
}

/// Parse the unit and final number in a phrase such as "Meter sechzig".
fn parse_spoken_unit_tail(tokens: &[Token], start: usize) -> Option<(&'static str, u32, usize)> {
    let [Token::Space(before), Token::Word(unit), Token::Space(after), Token::Word(fraction), ..] =
        &tokens[start..]
    else {
        return None;
    };
    if before.contains('\n') || after.contains('\n') {
        return None;
    }
    let unit = match unit.to_ascii_lowercase().as_str() {
        "meter" => "Meter",
        "euro" => "Euro",
        _ => return None,
    };
    let value = fraction
        .parse()
        .ok()
        .or_else(|| parse_german(&fraction.to_lowercase()))?;
    Some((unit, value, start + 4))
}

/// Keep explicit units, counts and longer numbers such as "30 Zentimeter",
/// "30 Stück" or "30,5" out of the spoken decimal rule.
fn unit_tail_continues(tokens: &[Token]) -> bool {
    match tokens {
        [Token::Space(space), Token::Word(word), ..] if !space.contains('\n') => {
            let lower = word.to_lowercase();
            MEASUREMENT_UNITS.contains(&lower.as_str())
                || matches!(lower.as_str(), "stück" | "mal" | "einen" | "einem")
                || is_number_word(&lower)
                || word.chars().all(char::is_numeric)
        }
        [Token::Other(mark), Token::Word(word), ..] if matches!(mark.as_str(), "." | ",") => {
            word.chars().all(char::is_numeric)
        }
        _ => false,
    }
}

/// The original text of `tokens`.
fn verbatim(tokens: &[Token]) -> String {
    tokens
        .iter()
        .map(|token| match token {
            Token::Word(s) | Token::Space(s) | Token::Other(s) => s.as_str(),
        })
        .collect()
}

/// Parse the fractional tail of a decimal: a connective word (`komma` /
/// `point`) followed by one or more single-digit words. Returns the digit
/// string and the token index just past the last digit word.
fn parse_decimal_tail(
    tokens: &[Token],
    start: usize,
    connective: &str,
    lang: Lang,
) -> Option<(String, usize)> {
    let mut ti = skip_spaces(tokens, start);

    match tokens.get(ti) {
        Some(Token::Word(word)) if word.to_lowercase() == connective => ti += 1,
        _ => return None,
    }

    ti = skip_spaces(tokens, ti);

    let mut digits = String::new();
    let mut end = ti;
    while let Some(Token::Word(word)) = tokens.get(ti) {
        match single_digit(&word.to_lowercase(), lang) {
            Some(d) => {
                digits.push((b'0' + d as u8) as char);
                end = ti + 1;
                ti = skip_spaces(tokens, ti + 1);
            }
            None => break,
        }
    }

    if digits.is_empty() {
        None
    } else {
        Some((digits, end))
    }
}

fn skip_spaces(tokens: &[Token], mut ti: usize) -> usize {
    while let Some(Token::Space(_)) = tokens.get(ti) {
        ti += 1;
    }
    ti
}

/// A run of consecutive English number words.
enum EnglishRun {
    /// One well-formed cardinal: `(value, end_index, word_count)` where
    /// `end_index` is the token index just past the last number word
    /// (trailing whitespace is left intact) and `word_count` excludes the
    /// `and` connective.
    Number(u32, usize, usize),
    /// Number words that do not form one cardinal ("fifty fifty", "five six",
    /// "nine eleven"): separate numbers spoken back to back. They stay words
    /// up to this end index — summing them is wrong, and turning each into
    /// digits would mangle idioms, dates and digit-by-digit dictation.
    Separate(usize),
}

/// Grammatical class of a word in an English number run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EnglishWord {
    Zero,
    Unit,
    Teen,
    Tens,
    Hundred,
    Thousand,
}

/// Parse a run of consecutive English number words starting at token `start`.
///
/// Only cardinal grammar combines words: a tens word takes one unit
/// ("twenty one"), `hundred` follows a unit or teen ("one hundred",
/// "fifteen hundred"), `thousand` closes the leading group once, and `and`
/// connects only after `hundred` / `thousand`.
fn parse_english_run(tokens: &[Token], start: usize) -> Option<EnglishRun> {
    use EnglishWord::*;

    let mut result: u32 = 0;
    let mut current: u32 = 0;
    let mut count = 0;
    let mut end = start;
    let mut last: Option<EnglishWord> = None;
    let mut valid = true;
    let mut ti = start;

    while let Some(Token::Word(raw)) = tokens.get(ti) {
        let word = raw.to_lowercase();

        let value = english_below_hundred(&word);
        let kind = match (word.as_str(), value) {
            ("hundred", _) => Hundred,
            ("thousand", _) => Thousand,
            (_, Some(0)) => Zero,
            (_, Some(1..=9)) => Unit,
            (_, Some(10..=19)) => Teen,
            (_, Some(_)) => Tens,
            ("and", None) if matches!(last, Some(Hundred | Thousand)) => {
                // Connective: `end` is left untouched so a trailing `and` is
                // not included.
                ti = skip_spaces(tokens, ti + 1);
                continue;
            }
            _ => break,
        };

        valid &= match kind {
            Zero => last.is_none(),
            Unit => matches!(last, None | Some(Tens | Hundred | Thousand)),
            Teen | Tens => matches!(last, None | Some(Hundred | Thousand)),
            Hundred => matches!(last, None | Some(Unit | Teen)) && current < 100,
            Thousand => result == 0 && last != Some(Zero),
        };
        if valid {
            match kind {
                Hundred => current = current.max(1) * 100,
                Thousand => {
                    result = current.max(1) * 1000;
                    current = 0;
                }
                _ => current += value.unwrap_or(0),
            }
        }

        last = Some(kind);
        count += 1;
        end = ti + 1;
        ti = skip_spaces(tokens, ti + 1);
    }

    match last {
        None => None,
        Some(_) if valid => Some(EnglishRun::Number(result + current, end, count)),
        Some(_) => Some(EnglishRun::Separate(end)),
    }
}

/// Parse a German number word (up to 999_999) as a single token.
fn parse_german(word: &str) -> Option<u32> {
    if let Some(pos) = word.find("tausend") {
        let left = &word[..pos];
        let right = &word[pos + "tausend".len()..];
        let thousands = if left.is_empty() {
            1
        } else {
            parse_below_thousand(left)?
        };
        let rest = parse_below_thousand(right)?;
        return Some(thousands * 1000 + rest);
    }

    parse_below_thousand(word)
}

fn parse_below_thousand(word: &str) -> Option<u32> {
    if word.is_empty() {
        return Some(0);
    }

    if let Some(pos) = word.find("hundert") {
        let left = &word[..pos];
        let right = &word[pos + "hundert".len()..];
        let hundreds = if left.is_empty() {
            1
        } else {
            german_unit(left)?
        };
        let rest = parse_below_hundred(right)?;
        return Some(hundreds * 100 + rest);
    }

    parse_below_hundred(word)
}

fn parse_below_hundred(word: &str) -> Option<u32> {
    if word.is_empty() {
        return Some(0);
    }
    if let Some(value) = german_unit(word) {
        return Some(value);
    }
    if let Some(value) = german_teen(word) {
        return Some(value);
    }
    if let Some(value) = german_tens(word) {
        return Some(value);
    }

    // Compound: <unit> "und" <tens>, e.g. "einundzwanzig" → 21.
    if let Some(pos) = word.find("und") {
        let unit_part = &word[..pos];
        let tens_part = &word[pos + "und".len()..];
        if let (Some(unit), Some(tens)) = (german_unit(unit_part), german_tens(tens_part)) {
            if (1..=9).contains(&unit) {
                return Some(unit + tens);
            }
        }
    }

    None
}

fn german_unit(word: &str) -> Option<u32> {
    Some(match word {
        "null" => 0,
        "eins" | "ein" | "eine" => 1,
        "zwei" => 2,
        "drei" => 3,
        "vier" => 4,
        "fünf" => 5,
        "sechs" => 6,
        "sieben" => 7,
        "acht" => 8,
        "neun" => 9,
        _ => return None,
    })
}

fn german_teen(word: &str) -> Option<u32> {
    Some(match word {
        "zehn" => 10,
        "elf" => 11,
        "zwölf" => 12,
        "dreizehn" => 13,
        "vierzehn" => 14,
        // "fünzehn" is how Qwen3-ASR sometimes spells the spoken word.
        "fünfzehn" | "fünzehn" => 15,
        "sechzehn" => 16,
        "siebzehn" => 17,
        "achtzehn" => 18,
        "neunzehn" => 19,
        _ => return None,
    })
}

fn german_tens(word: &str) -> Option<u32> {
    Some(match word {
        "zwanzig" => 20,
        "dreißig" => 30,
        "vierzig" => 40,
        "fünfzig" => 50,
        "sechzig" => 60,
        "siebzig" => 70,
        "achtzig" => 80,
        "neunzig" => 90,
        _ => return None,
    })
}

fn english_below_hundred(word: &str) -> Option<u32> {
    Some(match word {
        "zero" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

/// Map a single-digit number word (0–9) to its value for the given language.
fn single_digit(word: &str, lang: Lang) -> Option<u32> {
    match lang {
        Lang::German => german_unit(word).filter(|d| *d <= 9),
        Lang::English => english_below_hundred(word).filter(|d| *d <= 9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_compound() {
        assert_eq!(apply_itn("fünfhundertneununddreißig", None), "539");
    }

    #[test]
    fn german_compound_mixed_case() {
        assert_eq!(apply_itn("Einundzwanzig Katzen", None), "21 Katzen");
    }

    #[test]
    fn english_multi_word() {
        assert_eq!(apply_itn("five hundred thirty nine", None), "539");
    }

    #[test]
    fn article_guard() {
        assert_eq!(apply_itn("ein Haus", None), "ein Haus");
        assert_eq!(apply_itn("eine Katze", None), "eine Katze");
    }

    #[test]
    fn standalone_threshold() {
        assert_eq!(apply_itn("zwei Äpfel", None), "zwei Äpfel");
        assert_eq!(apply_itn("dreizehn", None), "13");
    }

    #[test]
    fn german_small_numbers_before_listed_units() {
        for (input, expected) in [
            ("für die zwölf Volt LEDs", "für die 12 Volt LEDs"),
            (
                "statt zwei Gigabyte fünfzig Gigabyte",
                "statt 2 Gigabyte 50 Gigabyte",
            ),
            ("fünf Prozent", "5 Prozent"),
            ("drei Meter lang", "3 Meter lang"),
            ("vier gB, sechs mA, sieben GHz", "4 gB, 6 mA, 7 GHz"),
            (
                "acht Lux, neun Ohm, zehn Pixel, elf mm",
                "8 Lux, 9 Ohm, 10 Pixel, 11 mm",
            ),
            ("zwei Volt-Meter", "2 Volt-Meter"),
            (
                "daran hängen zwei dreißig Zoll Monitore",
                "daran hängen zwei 30 Zoll Monitore",
            ),
        ] {
            assert_eq!(apply_itn(input, Some("de")), expected, "input: {input}");
        }
        for input in [
            "in zwei Minuten",
            "ein Volt",
            "eine Volt",
            "einen Volt",
            "einem Volt",
            "einer Volt",
            "eins Volt",
            "null Volt",
            "die zwei großen Meter",
            "O zwei",
            "zwei Voltmeter",
            "zwei  Volt",
            "zwei, Volt",
        ] {
            assert_eq!(apply_itn(input, Some("de")), input);
        }
    }

    #[test]
    fn german_spoken_meter_decimals() {
        for (input, expected) in [
            ("mit einem Meter sechzig Breite", "mit 1,60 Meter Breite"),
            ("auf einen Meter vierzig.", "auf 1,40 Meter."),
            (
                "sieht es dann ein Meter dreißig aus",
                "sieht es dann 1,30 Meter aus",
            ),
            ("zwei Meter zehn hoch", "2,10 Meter hoch"),
            ("eins Meter 95", "1,95 Meter"),
        ] {
            assert_eq!(apply_itn(input, Some("de")), expected, "input: {input}");
        }
        for input in [
            "ein Meter 30 Zentimeter",
            "ein Meter",
            "zwei Meter fünf",
            "zwei Meter 5",
            "ein Meter 30 vier",
            "ein Meter 30 40",
            "ein Meter 30,5",
            "ein Meter 100",
        ] {
            assert_eq!(apply_itn(input, Some("de")), input);
        }
    }

    #[test]
    fn german_spoken_unit_decimals_with_larger_heads_and_euros() {
        for (input, expected) in [
            (
                "Fünfzehn Meter fünfundfünfzig bestellen.",
                "15,55 Meter bestellen.",
            ),
            (
                "Das wären dann tausendsechshundertneununddreißig Euro fünfzehn.",
                "Das wären dann 1639,15 Euro.",
            ),
            (
                "Fünzehn Meter fünfundfünfzig bestellen.",
                "15,55 Meter bestellen.",
            ),
            ("zwölf Euro fünfzig", "12,50 Euro"),
            ("drei Euro neunundneunzig im Monat", "3,99 Euro im Monat"),
            ("ein Euro fünfzig", "1,50 Euro"),
            ("120 Meter 50 Kabel", "120,50 Meter Kabel"),
            ("ein Meter dreißig lang", "1,30 Meter lang"),
        ] {
            assert_eq!(apply_itn(input, Some("de")), expected, "input: {input}");
        }
        for input in [
            "drei Euro fünf",
            "15 Meter 55 Zentimeter",
            "10 Euro 50 Cent",
            "für 20 Euro 30 Stück kaufen",
            "für 20 Euro 30 Mal kaufen",
            "20 Euro 30 Prozent Rabatt",
            "2024 Euro",
            "Meter 55",
            "1,20 Meter 50 Kabel",
        ] {
            assert_eq!(apply_itn(input, Some("de")), input);
        }
    }

    #[test]
    fn german_decimal() {
        assert_eq!(apply_itn("zwei Komma fünf", None), "2,5");
    }

    #[test]
    fn english_decimal() {
        assert_eq!(apply_itn("five point three", None), "5.3");
    }

    #[test]
    fn english_compounds_follow_cardinal_grammar() {
        assert_eq!(apply_itn("twenty one", None), "21");
        assert_eq!(apply_itn("one hundred twenty three", None), "123");
        assert_eq!(apply_itn("one hundred and five", None), "105");
        assert_eq!(apply_itn("two thousand twenty four", None), "2024");
        assert_eq!(apply_itn("fifteen hundred", None), "1500");
    }

    #[test]
    fn separate_english_numbers_are_not_summed() {
        assert_eq!(apply_itn("fifty fifty", None), "fifty fifty");
        assert_eq!(apply_itn("five six", None), "five six");
        assert_eq!(apply_itn("nine eleven", None), "nine eleven");
        assert_eq!(
            apply_itn("one hundred one hundred", None),
            "one hundred one hundred"
        );
        // `and` between two complete numbers ends the run instead.
        assert_eq!(apply_itn("thirty and forty", None), "30 and 40");
        assert_eq!(
            apply_itn("we split it fifty fifty.", Some("en")),
            "we split it fifty fifty."
        );
    }

    #[test]
    fn english_number_words_stay_in_german() {
        assert_eq!(
            apply_itn("quasi fifty fifty", Some("de")),
            "quasi fifty fifty"
        );
        assert_eq!(
            apply_itn("direkt fifty-fifty fahren", Some("de-DE")),
            "direkt fifty-fifty fahren"
        );
        assert_eq!(
            apply_itn("Seite twenty one", Some("de")),
            "Seite twenty one"
        );
        // German number words still convert.
        assert_eq!(apply_itn("fünfhundert Euro", Some("de")), "500 Euro");
    }

    #[test]
    fn komma_not_decimal_when_not_number() {
        // "Komma" that is not between numbers is left for the substitution pass.
        assert_eq!(
            apply_itn("Ende Komma dann weiter", None),
            "Ende Komma dann weiter"
        );
    }
}
