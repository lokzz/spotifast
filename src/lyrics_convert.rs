// TAG::AI generated code
//! The lyrics convert subsystem in native Rust: Japanese furigana, romaji,
//! hiragana and katakana from morphological readings; Korean romaja;
//! Chinese cn/hk/tw through a pure-Rust OpenCC; and pinyin with tone
//! marks. Conversion derives sub-lines at render time from the original
//! slot lines and is never stored as lyric text. Each piece uses an
//! existing library (see the dependency notes in `Cargo.toml`); there is
//! deliberately no JavaScript fallback anywhere in this module.

use std::sync::OnceLock;

use lindera::dictionary::load_dictionary;
use lindera::mode::Mode;
use lindera::segmenter::Segmenter;
use wana_kana::ConvertJapanese;

use crate::lyrics::SlotLine;
use crate::lyrics_view::{ConvertedLine, RichText, RubySeg};

/// The display-mode conversion a language family converts to. The view
/// maps its per-family setting strings (`furigana`, `romaji`, `cn`,
/// `pinyin`, …) onto these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertTarget {
    Furigana,
    Romaji,
    Hiragana,
    Katakana,
    Romaja,
    Cn,
    Hk,
    Tw,
    Pinyin,
}

impl ConvertTarget {
    /// The target a setting string names, if it is a known one.
    pub fn from_setting(name: &str) -> Option<Self> {
        Some(match name {
            "furigana" => Self::Furigana,
            "romaji" => Self::Romaji,
            "hiragana" => Self::Hiragana,
            "katakana" => Self::Katakana,
            "romaja" => Self::Romaja,
            "cn" => Self::Cn,
            "hk" => Self::Hk,
            "tw" => Self::Tw,
            "pinyin" => Self::Pinyin,
            _ => return None,
        })
    }
}

/// Holds the Japanese tokenizer, built once on first use (the embedded
/// dictionary loads lazily, on the render that first converts).
#[derive(Default)]
pub struct Converter {
    ja: Option<lindera::analysis::tokenizer::Tokenizer>,
}

impl Converter {
    /// Whether this (language, target) pair deterministically needs no
    /// conversion — an unknown combination, or converting a flavour of
    /// Chinese to itself. Such outcomes may be pinned by callers; an
    /// engine failure may not (it retries next time).
    pub fn is_noop(language: &str, target: ConvertTarget) -> bool {
        match language {
            "ja" => !matches!(
                target,
                ConvertTarget::Furigana
                    | ConvertTarget::Romaji
                    | ConvertTarget::Hiragana
                    | ConvertTarget::Katakana
            ),
            "ko" => target != ConvertTarget::Romaja,
            "zh-hans" => matches!(
                target,
                ConvertTarget::Cn
                    | ConvertTarget::Furigana
                    | ConvertTarget::Romaji
                    | ConvertTarget::Hiragana
                    | ConvertTarget::Katakana
                    | ConvertTarget::Romaja
            ),
            "zh-hant" => matches!(
                target,
                ConvertTarget::Tw
                    | ConvertTarget::Furigana
                    | ConvertTarget::Romaji
                    | ConvertTarget::Hiragana
                    | ConvertTarget::Katakana
                    | ConvertTarget::Romaja
            ),
            _ => true,
        }
    }

    /// Whether the Japanese dictionary tokenizer is loaded (building it
    /// on first ask). Callers treat a miss here as a retryable failure,
    /// never a pinned empty conversion.
    pub fn ja_available(&mut self) -> bool {
        self.tokenizer().is_some()
    }

    /// Converts `lines` (the original slot lines) into display lines for
    /// `language` (`ja`, `ko`, `zh-hans`, `zh-hant`) at `target`, or
    /// `None` when this language and target need no conversion (unknown
    /// combinations, and converting a flavour of Chinese to itself).
    pub fn convert_lines(
        &mut self,
        lines: &[SlotLine],
        language: &str,
        target: ConvertTarget,
    ) -> Option<Vec<ConvertedLine>> {
        let texts: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        let converted: Vec<RichText> = match language {
            "ja" => match target {
                ConvertTarget::Furigana => texts
                    .iter()
                    .map(|text| RichText::Ruby(self.furigana_segments(text)))
                    .collect(),
                ConvertTarget::Hiragana => texts
                    .iter()
                    .map(|text| RichText::plain(self.ja_reading(text, Script::Hiragana)))
                    .collect(),
                ConvertTarget::Katakana => texts
                    .iter()
                    .map(|text| RichText::plain(self.ja_reading(text, Script::Katakana)))
                    .collect(),
                ConvertTarget::Romaji => texts
                    .iter()
                    .map(|text| RichText::plain(self.ja_romaji(text)))
                    .collect(),
                _ => return None,
            },
            "ko" if target == ConvertTarget::Romaja => texts
                .iter()
                .map(|text| RichText::plain(romaja(text)))
                .collect(),
            "zh-hans" | "zh-hant" => match target {
                ConvertTarget::Pinyin => texts
                    .iter()
                    .map(|text| RichText::plain(pinyin(text)))
                    .collect(),
                ConvertTarget::Cn if language == "zh-hans" => return None,
                ConvertTarget::Tw if language == "zh-hant" => return None,
                ConvertTarget::Cn | ConvertTarget::Hk | ConvertTarget::Tw => {
                    let converter = opencc_for(language, target)?;
                    texts
                        .iter()
                        .map(|text| RichText::plain(converter.convert(text)))
                        .collect()
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(
            lines
                .iter()
                .zip(converted)
                .map(|(line, text)| ConvertedLine {
                    text,
                    original_text: line.text.clone(),
                })
                .collect(),
        )
    }

    fn tokenizer(&mut self) -> Option<&lindera::analysis::tokenizer::Tokenizer> {
        if self.ja.is_none() {
            let dictionary = load_dictionary("embedded://ipadic").ok()?;
            let segmenter = Segmenter::new(Mode::Normal, dictionary, None);
            self.ja = Some(lindera::analysis::tokenizer::Tokenizer::new(segmenter));
        }
        self.ja.as_ref()
    }

    /// One token's (surface, reading) pairs. The reading is IPADIC's
    /// katakana reading; unknown tokens read as their surface.
    fn tokens(&mut self, text: &str) -> Vec<(String, String)> {
        let Some(tokenizer) = self.tokenizer() else {
            return vec![(text.to_string(), text.to_string())];
        };
        let Ok(mut tokens) = tokenizer.tokenize(text) else {
            return vec![(text.to_string(), text.to_string())];
        };
        tokens
            .iter_mut()
            .map(|token| {
                let reading = token
                    .details()
                    .get(7)
                    .filter(|reading| **reading != "*")
                    .map(|reading| reading.to_string());
                (
                    token.surface.to_string(),
                    reading.unwrap_or_else(|| token.surface.to_string()),
                )
            })
            .collect()
    }

    /// Ruby segments for furigana mode: kanji stretches carry their reading
    /// (hiragana), kana and everything else pass through plain. Okurigana
    /// stays outside the ruby, as the reference's converter emits it.
    fn furigana_segments(&mut self, text: &str) -> Vec<RubySeg> {
        let mut segments = Vec::new();
        for (surface, reading) in self.tokens(text) {
            segments.extend(align(&surface, &reading.to_hiragana()));
        }
        segments
    }

    /// The whole line read in one kana script (hiragana or katakana mode).
    fn ja_reading(&mut self, text: &str, script: Script) -> String {
        let mut out = String::new();
        for (surface, reading) in self.tokens(text) {
            for segment in align(&surface, &reading.to_hiragana()) {
                match (&segment.reading, script) {
                    (Some(reading), Script::Hiragana) => out.push_str(reading),
                    (Some(reading), Script::Katakana) => out.push_str(&reading.to_katakana()),
                    (None, Script::Hiragana) => out.push_str(&segment.text),
                    (None, Script::Katakana) => out.push_str(&segment.text.to_katakana()),
                }
            }
        }
        out
    }

    /// The whole line in spaced romaji: each token's reading romanized,
    /// punctuation hugging the word before it.
    fn ja_romaji(&mut self, text: &str) -> String {
        let mut out = String::new();
        for (surface, reading) in self.tokens(text) {
            if surface.trim().is_empty() {
                continue;
            }
            // With okurigana: prefix kana + reading + suffix kana, romanized
            // as one word so the verb ending lands inside it.
            let mut word = String::new();
            for segment in align(&surface, &reading.to_hiragana()) {
                match &segment.reading {
                    Some(reading) => word.push_str(reading),
                    None => word.push_str(&segment.text),
                }
            }
            let word = word.to_romaji();
            let punctuation = surface
                .chars()
                .all(|c| !c.is_alphanumeric() && !is_kana_char(c));
            if punctuation {
                out.push_str(&word);
            } else {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(&word);
            }
        }
        out.trim().to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Hiragana,
    Katakana,
}

/// Aligns a token's surface with its hiragana reading: leading and trailing
/// kana the surface already carries stay plain (okurigana), the kanji
/// stretch between them takes the matching slice of the reading as ruby.
/// A token with no kanji is plain throughout, and one whose kana cannot
/// align falls back to a single ruby over the whole token.
fn align(surface: &str, reading_hira: &str) -> Vec<RubySeg> {
    let plain = |text: &str| RubySeg {
        text: text.to_string(),
        reading: None,
    };
    if !surface.chars().any(is_han_char) {
        return vec![plain(surface)];
    }
    let reading: Vec<char> = reading_hira.chars().collect();
    let surface_chars: Vec<char> = surface.chars().collect();
    fn hira(c: char) -> char {
        c.to_string().to_hiragana().chars().next().unwrap_or(c)
    }
    // Leading kana of the surface, widened to hiragana for comparison.
    let mut lead = 0;
    while lead < surface_chars.len()
        && is_kana_char(surface_chars[lead])
        && reading
            .get(lead)
            .is_some_and(|r| hira(surface_chars[lead]) == *r)
    {
        lead += 1;
    }
    // Trailing kana, matched against the reading's tail.
    let mut trail = 0;
    while trail < surface_chars.len() - lead
        && reading.len() > lead + trail
        && is_kana_char(surface_chars[surface_chars.len() - 1 - trail])
        && reading[reading.len() - 1 - trail]
            == hira(surface_chars[surface_chars.len() - 1 - trail])
    {
        trail += 1;
    }
    let mid_surface: String = surface_chars[lead..surface_chars.len() - trail]
        .iter()
        .collect();
    let mid_reading: String = reading[lead..reading.len() - trail].iter().collect();
    if mid_surface.is_empty() || mid_reading.is_empty() {
        return vec![plain(surface)];
    }
    let mut segments = Vec::new();
    if lead > 0 {
        segments.push(plain(&surface_chars[..lead].iter().collect::<String>()));
    }
    segments.push(RubySeg {
        text: mid_surface,
        reading: Some(mid_reading),
    });
    if trail > 0 {
        segments.push(plain(
            &surface_chars[surface_chars.len() - trail..]
                .iter()
                .collect::<String>(),
        ));
    }
    segments
}

fn is_kana_char(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{ff66}'..='\u{ff9f}')
}

fn is_han_char(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{2a6df}' | '\u{2a700}'..='\u{2b73f}' | '\u{2b740}'..='\u{2b81f}'
        | '\u{2b820}'..='\u{2ceaf}' | '\u{2ceb0}'..='\u{2ebef}' | '\u{30000}'..='\u{3134f}')
}

/// Korean romaja: Revised Romanization through the transliterator's Korean
/// rules, which title-case each word; the reference's converter is
/// lowercase throughout, so a word-initial capital before lowercase
/// letters folds back down (acronyms keep their capitals).
fn romaja(text: &str) -> String {
    let transliterated = text_transliterate::transliterate(text).into_owned();
    let mut out = String::with_capacity(transliterated.len());
    let mut word_start = true;
    let mut chars = transliterated.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            word_start = true;
            out.push(c);
            continue;
        }
        let fold = word_start
            && c.is_ascii_uppercase()
            && chars.peek().is_some_and(|next| next.is_ascii_lowercase());
        out.push(if fold { c.to_ascii_lowercase() } else { c });
        word_start = false;
    }
    out
}

/// Tone-marked pinyin, syllable by syllable; non-Han runs (latin, digits,
/// punctuation) stay consecutive and hug the syllable before them.
fn pinyin(text: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut run = String::new();
    for c in text.chars() {
        if is_han_char(c) {
            if !run.is_empty() {
                tokens.push(std::mem::take(&mut run));
            }
            tokens.push(readings_of(c));
        } else {
            run.push(c);
        }
    }
    if !run.is_empty() {
        tokens.push(run);
    }
    let mut out = String::new();
    for token in tokens {
        let punctuation = token.chars().all(|c| !c.is_alphanumeric());
        if punctuation {
            out.push_str(&token);
        } else {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(&token);
        }
    }
    out.trim().to_string()
}

fn readings_of(c: char) -> String {
    use pinyin::ToPinyin;
    let text = c.to_string();
    match text.as_str().to_pinyin().flatten().next() {
        Some(reading) => reading.with_tone().to_string(),
        None => text,
    }
}

/// Caches a fallible construction: the first attempt wins, a failure is
/// remembered as `None`, and callers degrade instead of panicking.
fn cached<T>(
    slot: &'static OnceLock<Option<T>>,
    init: impl FnOnce() -> Option<T>,
) -> Option<&'static T> {
    slot.get_or_init(init).as_ref()
}

fn opencc_for(language: &str, target: ConvertTarget) -> Option<&'static ferrous_opencc::OpenCC> {
    use ferrous_opencc::config::BuiltinConfig;
    let config = match (language, target) {
        ("zh-hans", ConvertTarget::Tw) => BuiltinConfig::S2tw,
        ("zh-hans", ConvertTarget::Hk) => BuiltinConfig::S2hk,
        ("zh-hant", ConvertTarget::Cn) => BuiltinConfig::Tw2s,
        ("zh-hant", ConvertTarget::Hk) => BuiltinConfig::T2hk,
        _ => return None,
    };
    static S2TW: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    static S2HK: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    static TW2S: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    static T2HK: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    let slot = match config {
        BuiltinConfig::S2tw => &S2TW,
        BuiltinConfig::S2hk => &S2HK,
        BuiltinConfig::Tw2s => &TW2S,
        _ => &T2HK,
    };
    // A failed construction is remembered as None and conversions pass the
    // text through: an OpenCC failure must degrade, never abort the app
    // (release builds panic = "abort").
    cached(slot, || ferrous_opencc::OpenCC::from_config(config).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(texts: &[&str]) -> Vec<SlotLine> {
        texts
            .iter()
            .map(|text| SlotLine {
                text: text.to_string(),
                ..SlotLine::default()
            })
            .collect()
    }

    #[test]
    fn a_failed_opencc_construction_degrades_to_no_conversion() {
        static SLOT: OnceLock<Option<u8>> = OnceLock::new();
        assert_eq!(cached(&SLOT, || None), None);
        // The failure stays cached: a later good init does not replace it
        // and nothing panics.
        assert_eq!(cached(&SLOT, || Some(7)), None);
        // The real conversions still load.
        assert!(opencc_for("zh-hans", ConvertTarget::Tw).is_some());
        assert!(opencc_for("ja", ConvertTarget::Tw).is_none());
    }

    #[test]
    fn japanese_modes_read_the_same_tokenization() {
        let mut converter = Converter::default();
        let input = lines(&["\u{685c}\u{306e}\u{82b1}\u{304c}\u{54b2}\u{304f}\u{3001}"]);
        let romaji = converter
            .convert_lines(&input, "ja", ConvertTarget::Romaji)
            .unwrap();
        assert_eq!(romaji[0].text.plain_text(), "sakura no hana ga saku,");
        let hiragana = converter
            .convert_lines(&input, "ja", ConvertTarget::Hiragana)
            .unwrap();
        assert_eq!(
            hiragana[0].text.plain_text(),
            "\u{3055}\u{304f}\u{3089}\u{306e}\u{306f}\u{306a}\u{304c}\u{3055}\u{304f}\u{3001}"
        );
        let katakana = converter
            .convert_lines(&input, "ja", ConvertTarget::Katakana)
            .unwrap();
        assert_eq!(
            katakana[0].text.plain_text(),
            "\u{30b5}\u{30af}\u{30e9}\u{30ce}\u{30cf}\u{30ca}\u{30ac}\u{30b5}\u{30af}\u{3001}"
        );
        let furigana = converter
            .convert_lines(&input, "ja", ConvertTarget::Furigana)
            .unwrap();
        match &furigana[0].text {
            RichText::Ruby(segments) => {
                let ruby: Vec<(String, Option<String>)> = segments
                    .iter()
                    .map(|seg| (seg.text.clone(), seg.reading.clone()))
                    .collect();
                assert_eq!(
                    ruby,
                    [
                        (
                            "\u{685c}".to_string(),
                            Some("\u{3055}\u{304f}\u{3089}".to_string())
                        ),
                        ("\u{306e}".to_string(), None),
                        ("\u{82b1}".to_string(), Some("\u{306f}\u{306a}".to_string())),
                        ("\u{304c}".to_string(), None),
                        ("\u{54b2}".to_string(), Some("\u{3055}".to_string())),
                        ("\u{304f}".to_string(), None),
                        ("\u{3001}".to_string(), None),
                    ]
                );
            }
            other => panic!("expected ruby, got {other:?}"),
        }
    }

    #[test]
    fn korean_romaja_and_chinese_modes_convert() {
        let mut converter = Converter::default();
        let ko = lines(&["\u{d55c}\u{ad6d}\u{c758} \u{bc24}\u{c740} \u{ae4a}\u{ace0}"]);
        let romaja = converter
            .convert_lines(&ko, "ko", ConvertTarget::Romaja)
            .unwrap();
        assert_eq!(romaja[0].text.plain_text(), "hangugui bameun gipgo");
        let hans = lines(&["\u{6211}\u{7231}\u{8fd9}\u{9996}\u{6b4c}"]);
        let tw = converter
            .convert_lines(&hans, "zh-hans", ConvertTarget::Tw)
            .unwrap();
        assert_eq!(
            tw[0].text.plain_text(),
            "\u{6211}\u{611b}\u{9019}\u{9996}\u{6b4c}"
        );
        assert!(
            converter
                .convert_lines(&hans, "zh-hans", ConvertTarget::Cn)
                .is_none()
        );
        let pinyin = converter
            .convert_lines(&hans, "zh-hans", ConvertTarget::Pinyin)
            .unwrap();
        assert_eq!(
            pinyin[0].text.plain_text(),
            "w\u{01d2} \u{00e0}i zh\u{00e8} sh\u{01d2}u g\u{113}"
        );
        let hant = lines(&["\u{6211}\u{611b}\u{9019}\u{9996}\u{6b4c}"]);
        let cn = converter
            .convert_lines(&hant, "zh-hant", ConvertTarget::Cn)
            .unwrap();
        assert_eq!(
            cn[0].text.plain_text(),
            "\u{6211}\u{7231}\u{8fd9}\u{9996}\u{6b4c}"
        );
        assert!(
            converter
                .convert_lines(&hant, "zh-hant", ConvertTarget::Tw)
                .is_none()
        );
        assert!(
            converter
                .convert_lines(&ko, "ko", ConvertTarget::Pinyin)
                .is_none()
        );
    }

    #[test]
    fn noop_pairs_are_the_deterministic_ones() {
        use ConvertTarget::*;
        // Engine-backed pairs are never no-ops.
        for target in [Furigana, Romaji, Hiragana, Katakana] {
            assert!(!Converter::is_noop("ja", target), "ja {target:?}");
        }
        assert!(!Converter::is_noop("ko", Romaja));
        assert!(!Converter::is_noop("zh-hans", Tw));
        assert!(!Converter::is_noop("zh-hans", Pinyin));
        assert!(!Converter::is_noop("zh-hant", Cn));
        // Same-flavour Chinese and mismatched families are no-ops.
        assert!(Converter::is_noop("zh-hans", Cn));
        assert!(Converter::is_noop("zh-hant", Tw));
        assert!(Converter::is_noop("ja", Romaja));
        assert!(Converter::is_noop("ko", Pinyin));
        assert!(Converter::is_noop("en", Romaji));
    }

    #[test]
    fn alignment_keeps_okurigana_outside_the_ruby() {
        let segments = align("\u{54b2}\u{304f}", "\u{3055}\u{304f}");
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].text, "\u{54b2}");
        assert_eq!(segments[0].reading.as_deref(), Some("\u{3055}"));
        assert_eq!(segments[1].text, "\u{304f}");
        assert_eq!(segments[1].reading, None);
    }
}
