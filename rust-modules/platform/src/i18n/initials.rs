//! The index letter a name is filed under, and the order that keeps one letter's names together:
//! what an A-Z strip beside a whole list needs.
//!
//! A name goes under the first letter of its romanized form, in every script. The television's ICU
//! romanizes it ([`super::romanize`]), and the interface language decides how: Х is K to a Russian
//! reader and H to an English one ([`super::Language::romanization`]). Leading punctuation and
//! symbols are passed over. A name that begins with a number, or that ICU has no letters for, goes
//! under `#`, which sorts first. A Chinese character gets the reading ICU gives it: names in kanji
//! file under the Chinese one, and a character with several readings may file under another than
//! the one meant.
//!
//! [`latin`] answers for the common Latin letters without ICU. [`PINYIN`] stands in on a television
//! whose ICU collates Chinese but was shipped without the transliteration rules.
use std::cell::OnceCell;
use std::cmp::Ordering;

use super::collate::Collation;
use super::romanize::Romanizer;
use super::LocaleContext;

/// For each initial that begins a Chinese syllable, its earliest common character in pinyin order
/// (same-syllable characters run by stroke count, so it is not the letter's best-known one). A
/// rare character sorting before it files one letter back.
const PINYIN: [(char, &str); 23] = [
    ('A', "阿"), ('B', "八"), ('C', "嚓"), ('D', "搭"), ('E', "婀"), ('F', "发"), ('G', "旮"),
    ('H', "哈"), ('J', "讥"), ('K', "咔"), ('L', "垃"), ('M', "妈"), ('N', "拿"), ('O', "喔"),
    ('P', "趴"), ('Q', "七"), ('R', "然"), ('S', "仨"), ('T', "他"), ('W', "挖"), ('X', "夕"),
    ('Y', "丫"), ('Z', "匝"),
];

/// The letter of everything that fits none.
pub const OTHER: char = '#';

/// How much of a name is romanized: enough for the first letter, and for the words by which ICU
/// tells some readings of a Chinese character apart. ICU's time grows with it.
const HEAD: usize = 4;

pub struct Initials {
    /// The interface language: its romanization, and the order within a letter.
    ui: &'static LocaleContext,
    /// Opened by the first name that needs it: its rules take megabytes, and a list in
    /// common Latin letters needs none.
    romanizer: OnceCell<Option<Romanizer>>,
    pinyin: Option<Collation>,
}

impl Default for Initials {
    fn default() -> Self {
        Self::new()
    }
}

impl Initials {
    pub fn new() -> Self {
        let collator = Collation::new("zh@collation=pinyin");
        // An ICU without the Chinese data opens the root collator instead, which orders Han by
        // radical: its boundaries would file names under wrong letters.
        let tailored = collator.is_system()
            && PINYIN.windows(2).all(|w| collator.compare(w[0].1, w[1].1) == Ordering::Less);
        Self { ui: super::current(), romanizer: OnceCell::new(), pinyin: tailored.then_some(collator) }
    }

    /// As on a television where no ICU opens.
    #[cfg(any(test, feature = "test-support"))]
    pub fn without_icu() -> Self {
        Self { ui: super::current(), romanizer: OnceCell::from(None), pinyin: None }
    }

    /// Whether Chinese names sort by pinyin.
    pub fn has_pinyin(&self) -> bool {
        self.pinyin.is_some()
    }

    /// `#` or `A`..`Z`.
    pub fn of(&self, name: &str) -> char {
        let name = significant(name);
        let Some(first) = name.chars().next() else { return OTHER };
        if first.is_numeric() {
            return OTHER;
        }
        latin(first).or_else(|| self.romanized(name)).or_else(|| self.by_pinyin(first)).unwrap_or(OTHER)
    }

    fn romanized(&self, name: &str) -> Option<char> {
        let head = name.char_indices().nth(HEAD).map_or(name, |(end, _)| &name[..end]);
        let romanizer = self.romanizer.get_or_init(|| Romanizer::new(self.ui.language().romanization()));
        let latin = romanizer.as_ref()?.romanize(head)?;
        // Only the first letter counts: one ICU has no rule for stays as it was, and a Latin word
        // after it must not answer in its place. Signs such as the ayin's `ʿ` are no letters here.
        latin.chars().find(|c| c.is_alphabetic() && !matches!(c, '\u{2B0}'..='\u{2FF}'))
            .filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase())
    }

    /// A Chinese character's letter, by its place among [`PINYIN`]'s boundary characters.
    fn by_pinyin(&self, first: char) -> Option<char> {
        let collator = self.pinyin.as_ref().filter(|_| is_han(first))?;
        let mut buffer = [0; 4];
        let first = first.encode_utf8(&mut buffer);
        let below = PINYIN.partition_point(|(_, bound)| collator.compare(bound, first) != Ordering::Greater);
        below.checked_sub(1).map(|i| PINYIN[i].0)
    }

    /// Order a whole list by letter, then by name, and answer each letter present with the index
    /// of its first item. Within a letter, names in other scripts come first in the interface
    /// language's order, then the Chinese names, in pinyin order under every interface language.
    pub fn order<T>(&self, items: &mut Vec<T>, name: impl Fn(&T) -> &str) -> Vec<(char, usize)> {
        let han = |item: &T| significant(name(item)).chars().next().is_some_and(is_han);
        let mut lettered: Vec<(char, bool, T)> = items.drain(..)
            .map(|item| (self.of(name(&item)), han(&item), item)).collect();
        lettered.sort_by(|a, b| {
            (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| match &self.pinyin {
                Some(collator) if a.1 => collator.compare(name(&a.2), name(&b.2)),
                _ => self.ui.collate(name(&a.2), name(&b.2)),
            })
        });
        let mut runs: Vec<(char, usize)> = Vec::new();
        for (letter, _, item) in lettered {
            if runs.last().is_none_or(|run| run.0 != letter) {
                runs.push((letter, items.len()));
            }
            items.push(item);
        }
        runs
    }
}

/// `name` from its first letter or digit on.
fn significant(name: &str) -> &str {
    name.trim_start_matches(|c: char| !c.is_alphanumeric())
}

/// The CJK ideograph blocks (and the ideographic zero).
fn is_han(c: char) -> bool {
    matches!(c, '\u{3007}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

/// A Latin letter's base letter: ASCII, the fullwidth forms, and the accented letters of Latin-1
/// and Latin Extended-A (and Romanian's comma-below pair).
fn latin(c: char) -> Option<char> {
    let c = match c {
        '\u{FF21}'..='\u{FF3A}' => char::from(b'A' + (u32::from(c) - 0xFF21) as u8),
        '\u{FF41}'..='\u{FF5A}' => char::from(b'A' + (u32::from(c) - 0xFF41) as u8),
        _ => c.to_uppercase().next().unwrap_or(c),
    };
    Some(match c {
        'A'..='Z' => c,
        'À'..='Æ' | 'Ā' | 'Ă' | 'Ą' => 'A',
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => 'C',
        'Ð' | 'Ď' | 'Đ' => 'D',
        'È'..='Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => 'E',
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => 'G',
        'Ĥ' | 'Ħ' => 'H',
        'Ì'..='Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => 'I',
        'Ĵ' => 'J',
        'Ķ' => 'K',
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => 'L',
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => 'N',
        'Ò'..='Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' | 'Œ' => 'O',
        'Ŕ' | 'Ŗ' | 'Ř' => 'R',
        'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => 'S',
        'Ţ' | 'Ť' | 'Ŧ' | 'Ț' => 'T',
        'Ù'..='Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => 'U',
        'Ŵ' => 'W',
        'Ý' | 'Ŷ' | 'Ÿ' => 'Y',
        'Ź' | 'Ż' | 'Ž' => 'Z',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{language_on_this_thread_for_test, Preference, SHIPPED};

    /// Says so past the test runner's capture: a passing test's own output is not shown.
    fn skipped(why: &str) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "SKIPPED (i18n::initials): {why}");
    }

    /// The initials to test with, or None where this host's ICU cannot romanize for want of data.
    /// Opening [`Romanizer`] must not fail for another reason: `Lower` needs no data.
    fn romanizing() -> Option<Initials> {
        let lower = Romanizer::open("Lower").and_then(|lower| lower.romanize("DRAMA"));
        assert_eq!(lower.as_deref(), Some("drama"), "the transliterator does not work on this host");
        if Romanizer::open("Latin-ASCII").is_some() {
            assert!(Romanizer::new(None).is_some(), "the romanizing rule does not open");
        }
        let initials = Initials::new();
        // One script from each family of rules: a trimmed ICU opens and leaves the text alone.
        let complete = ["动", "ア", "한", "Д", "Ε", "د"].iter().all(|name| initials.romanized(name).is_some());
        if !complete {
            skipped("this host's ICU has no complete transliteration data");
        }
        complete.then_some(initials)
    }

    fn assert_letters(initials: &Initials, cases: &[(&str, char)]) {
        for &(name, letter) in cases {
            assert_eq!(initials.of(name), letter, "{name}");
        }
    }

    const CHINESE: [(&str, char); 24] = [("阿凡达", 'A'), ("悬疑", 'X'), ("动作", 'D'), ("剧情", 'J'),
        ("喜剧", 'X'), ("恐怖", 'K'), ("爱情", 'A'), ("战争", 'Z'), ("纪录片", 'J'),
        ("动画", 'D'), ("科幻", 'K'), ("奇幻", 'Q'), ("冒险", 'M'), ("匝", 'Z'), ("阿", 'A'),
        // characters that sort early within their letter: same syllable, fewer strokes
        ("八点档", 'B'), ("俄罗斯", 'E'), ("咖啡", 'K'), ("七", 'Q'), ("他", 'T'), ("西部", 'X'),
        ("吸血鬼", 'X'), ("丫", 'Y'), ("「动作」", 'D')];

    #[test]
    fn latin_names_file_under_their_letter_with_or_without_icu() {
        for initials in [Initials::new(), Initials::without_icu()] {
            assert_letters(&initials, &[("Drama", 'D'), ("anime", 'A'), ("Élite", 'E'), ("ürün", 'U'),
                ("Łódź", 'L'), ("Ｄｒａｍａ", 'D'), ("  Western", 'W'), ("(Cult)", 'C'), ("¡Olé!", 'O')]);
        }
    }

    #[test]
    fn numbers_punctuation_and_empty_names_file_under_hash() {
        for initials in [Initials::new(), Initials::without_icu()] {
            assert_letters(&initials, &[("4K", '#'), ("４Ｋ", '#'), ("(1990s)", '#'), ("٣", '#'), ("½", '#'),
                ("...", '#'), ("「」", '#'), ("★", '#'), ("   ", '#'), ("", '#')]);
        }
    }

    #[test]
    fn every_script_files_under_its_romanized_initial() {
        let Some(initials) = romanizing() else { return };
        assert_letters(&initials, &CHINESE);
        assert_letters(&initials, &[("動作", 'D'), ("アニメ", 'A'), ("ドラマ", 'D'), ("恋愛", 'L'),
            ("「懐かしい」", 'H'), ("한국 영화", 'H'), ("Драма", 'D'), ("Ελλάδα", 'E'), ("دراما", 'D'),
            ("דרמה", 'D'), ("ละคร", 'L'), ("नाटक", 'N'), ("عائلي", 'A')]);
    }

    /// Words as one character per letter, and with the letter's mark as a character of its own.
    const DECOMPOSED: [(&str, &str); 2] = [("Йога", "И\u{306}ога"), ("Ўзвышша", "У\u{306}звышша")];

    /// A name and the letters it may file under: under most interface languages, Russian and
    /// Belarusian. More than one letter where the ICU versions differ.
    const BY_LANGUAGE: [(&str, &str, &str, &str); 25] = [
        ("Хоррор", "HK", "K", "K"), ("Щит", "S", "S", "S"), ("Цирк", "C", "T", "T"),
        ("Ельник", "E", "Y", "Y"), ("Ёлка", "E", "Y", "Y"), ("Юмор", "U", "Y", "Y"),
        ("Ясли", "A", "Y", "Y"), ("Йога", "J", "Y", "YJ"), ("Драма", "D", "D", "D"),
        ("Гісторыя", "G", "G", "H"), ("Ўзвышша", "U", "U", "WU"),
        (DECOMPOSED[0].1, "J", "Y", "YJ"), (DECOMPOSED[1].1, "U", "U", "WU"),
        ("動作", "D", "D", "D"), ("科幻", "K", "K", "K"), ("アニメ", "A", "A", "A"),
        ("드라마", "D", "D", "D"), ("دراما", "D", "D", "D"), ("Ελλάδα", "E", "E", "E"),
        ("Ñandú", "N", "N", "N"), ("Česko", "C", "C", "C"), ("Chléb", "C", "C", "C"),
        ("4K", "#", "#", "#"), ("...", "#", "#", "#"), ("", "#", "#", "#"),
    ];

    #[test]
    fn a_name_files_by_the_interface_languages_romanization() {
        if romanizing().is_none() {
            return;
        }
        // One thread takes every language in turn, so nothing of one may stay for the next.
        for language in SHIPPED {
            let _ui = language_on_this_thread_for_test(language);
            let initials = Initials::new();
            for (name, most, russian, belarusian) in BY_LANGUAGE {
                let letters = match language {
                    Preference::Ru => russian,
                    Preference::Be => belarusian,
                    _ => most,
                };
                let letter = initials.of(name);
                assert!(letters.contains(letter), "{language:?}: {name} under {letter}, not {letters}");
            }
            for (composed, decomposed) in DECOMPOSED {
                assert_eq!(initials.of(decomposed), initials.of(composed), "{language:?}: {composed}");
            }
        }
    }

    #[test]
    fn a_language_rule_this_icu_lacks_leaves_the_general_one() {
        let Some(general) = romanizing() else { return };
        const MISSING: &str = "Nowhere-Latin/BGN";
        assert!(Romanizer::open(&format!("{MISSING}; Lower")).is_none());
        let trimmed = Initials { romanizer: OnceCell::from(Romanizer::new(Some(MISSING))), ..Initials::new() };
        for (name, ..) in BY_LANGUAGE {
            assert_eq!(trimmed.of(name), general.of(name), "{name}");
        }
    }

    #[test]
    fn without_icu_every_interface_language_keeps_the_latin_letters() {
        for language in SHIPPED {
            let _ui = language_on_this_thread_for_test(language);
            for (name, letter, ..) in BY_LANGUAGE {
                let known = name.chars().next().is_some_and(|c| latin(c).is_some());
                let letter = if known { letter } else { "#" };
                assert_eq!(Initials::without_icu().of(name).to_string(), letter, "{language:?}: {name}");
            }
        }
    }

    /// Several Cyrillic letters share a Latin one: they run in the alphabet's order within it.
    #[test]
    fn russian_names_under_one_letter_run_in_cyrillic_order() {
        let _ui = language_on_this_thread_for_test(Preference::Ru);
        let Some(initials) = romanizing() else { return };
        let mut names = vec!["Ясли", "科幻", "Хоррор", "Цирк", "Комедия", "Юмор", "Триллер", "Криминал", "Ельник", "Йога"];
        assert_eq!(initials.order(&mut names, |n| n), [('K', 0), ('T', 4), ('Y', 6)]);
        assert_eq!(names, ["Комедия", "Криминал", "Хоррор", "科幻", "Триллер", "Цирк", "Ельник", "Йога", "Юмор", "Ясли"]);
    }

    #[test]
    fn a_latin_word_after_a_letter_without_a_rule_does_not_answer_for_it() {
        // `Lower` alone stands for an ICU whose data has no rule for these scripts.
        let trimmed = Initials { romanizer: OnceCell::from(Romanizer::open("Lower")), ..Initials::new() };
        assert_letters(&trimmed, &[("Да TV", '#'), ("Élite", 'E')]);
        if trimmed.has_pinyin() {
            assert_letters(&trimmed, &[("动作 Action", 'D')]);
        }
    }

    #[test]
    fn without_transliteration_chinese_files_by_pinyin_order_and_other_scripts_under_hash() {
        let initials = Initials { romanizer: OnceCell::from(None), ..Initials::new() };
        assert_letters(&initials, &[("Élite", 'E'), ("Драма", '#'), ("アニメ", '#'), ("한국", '#')]);
        if !initials.has_pinyin() {
            skipped("no pinyin collator on this host");
            return;
        }
        assert_letters(&initials, &CHINESE);
    }

    #[test]
    fn without_icu_chinese_files_under_hash() {
        assert_letters(&Initials::without_icu(), &[("动作", '#'), ("Драма", '#')]);
    }

    #[test]
    fn order_groups_each_letter_and_reports_where_it_starts() {
        let initials = Initials::new();
        let mut names = vec!["Drama", "4K", "动作", "action", "Documentary", "爱情"];
        let runs = initials.order(&mut names, |n| n);
        let letters: Vec<char> = names.iter().map(|n| initials.of(n)).collect();
        assert!(letters.windows(2).all(|w| w[0] <= w[1]), "{names:?}");
        for &(letter, start) in &runs {
            assert_eq!(letters.iter().position(|&l| l == letter), Some(start));
        }
        // without ICU the two Chinese names join `4K` under `#`
        assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), ['#', 'A', 'D']);
    }

    #[test]
    fn one_letter_holds_every_script_with_chinese_last() {
        let Some(initials) = romanizing() else { return };
        let mut names = vec!["动作", "Драма", "Drama", "ドラマ", "4K"];
        assert_eq!(initials.order(&mut names, |n| n), [('#', 0), ('D', 1)]);
        assert_eq!((names[0], names[4]), ("4K", "动作"));
    }

    #[test]
    fn names_in_latin_letters_do_not_open_the_transliterator() {
        let initials = Initials::new();
        assert_letters(&initials, &[("Élite", 'E'), ("Łódź", 'L'), ("Drama", 'D'), ("4K", '#')]);
        assert!(initials.romanizer.get().is_none());
    }

    /// Value lists are ordered on a [`nj_base::task::spawn_small`] worker, and ICU parses its rules
    /// on that stack the first time a process uses them: hence a process of its own. An overflow
    /// kills it.
    #[test]
    fn the_first_use_fits_a_small_workers_stack() {
        const CHILD: &str = "NJ_TEST_INITIALS_FIRST_USE";
        if std::env::var_os(CHILD).is_none() {
            if romanizing().is_none() {
                return;
            }
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "i18n::initials::tests::the_first_use_fits_a_small_workers_stack"])
                .env(CHILD, "1").output().unwrap();
            assert!(run.status.success(), "{run:?}");
            assert!(String::from_utf8_lossy(&run.stdout).contains("1 passed"), "{run:?}");
            return;
        }
        let worker = nj_base::task::spawn_small_keeping("initials-test", || {
            // a language with a rule of its own loads that one too
            let _ui = language_on_this_thread_for_test(Preference::Ru);
            let mut names = vec!["动作", "アニメ", "한국 영화", "Драма", "Ελλάδα", "دراما", "ละคร", "नाटक"];
            let runs = Initials::new().order(&mut names, |n| n);
            assert_eq!(runs.iter().map(|r| r.0).collect::<String>(), "ADEHLN");
        });
        worker.unwrap().join().unwrap();
    }

    /// The size of a large tag list; `--nocapture` prints what ordering it costs: without the
    /// transliterator, then with it, the second time with its rules already loaded.
    #[test]
    fn a_list_of_5500_names_orders_completely() {
        let words = ["动作", "アニメ", "剧情", "한국 영화", "科幻", "Драма", "喜剧", "Ελλάδα", "战争", "دراما", "悬疑", "ละคร"];
        for (language, romanized) in [(Preference::En, false), (Preference::En, true), (Preference::En, true),
            (Preference::Ru, true), (Preference::Ru, true)] {
            let _ui = language_on_this_thread_for_test(language);
            let initials = if romanized { Initials::new() } else {
                Initials { romanizer: OnceCell::from(None), ..Initials::new() }
            };
            let mut names: Vec<String> = (0..5500usize)
                .map(|i| if i % 2 == 0 { format!("{} {i}", words[i / 2 % 12]) } else { format!("{}tag {i}", char::from(b'a' + (i % 26) as u8)) })
                .collect();
            let started = std::time::Instant::now();
            let runs = initials.order(&mut names, |n| n);
            eprintln!("{language:?}: ordered {} names (romanized: {}) in {:?}", names.len(), initials.romanizer.get().is_some_and(Option::is_some), started.elapsed());
            assert_eq!(names.len(), 5500);
            assert!(runs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
        }
    }
}
