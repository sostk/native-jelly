use super::*;
#[test]
fn the_webos_release_line_reads_unknown_rather_than_inventing_a_release() {
    let known = crate::tv::device::Info { release: "4.10.2".into(), major: 4, ..Default::default() };
    assert_eq!(webos_release_line(&known), "webOS 4.10.2");
    assert_eq!(webos_release_line(&crate::tv::device::Info::default()), msg::browse_diagnostics_unknown_os());
}
/// A chosen interface language writes the dates and numbers. The television's format region counts
/// while it names that language.
#[test]
fn formats_follow_the_chosen_interface_language() {
    let resolve = |chosen, fmt| LocaleContext::resolve(chosen, Some("en-GB"), Some(fmt), None, None);
    for (chosen, fmt, format_locale, date, number) in [
        (Preference::ZhHans, "en-GB", "zh-CN", "1921/2/1", "12,345"),
        (Preference::ZhHant, "en-GB", "zh-TW", "1921/2/1", "12,345"),
        (Preference::Es, "en-US", "es-ES", "1/2/1921", "12.345"),
        (Preference::Be, "ru-RU", "be-BY", "1.02.1921", "12\u{a0}345"),
        (Preference::Ru, "en-US", "ru-RU", "01.02.1921", "12\u{a0}345"),
        (Preference::PtBr, "en-US", "pt-BR", "01/02/1921", "12.345"),
        (Preference::Cs, "de-DE", "cs-CZ", "01. 02. 1921", "12\u{a0}345"),
        (Preference::En, "de-DE", "en-US", "2/1/1921", "12,345"),
        // The region of the interface language stays.
        (Preference::Es, "es-MX", "es-MX", "01/02/1921", "12,345"),
        (Preference::En, "en-GB", "en-GB", "01/02/1921", "12,345"),
    ] {
        let cx = resolve(chosen, fmt);
        assert_eq!((cx.format_locale(), cx.date(1921, 2, 1).as_deref(), cx.number(12_345).as_str()),
            (format_locale, Some(date), number), "{} on a set with {fmt}", chosen.tag());
    }
}
/// "System" leaves the choice to the television, so its formats stay as they are: beside English when
/// the app has no catalog for its language, and beside any language when it is set up that way.
#[test]
fn under_system_the_televisions_formats_stay() {
    for (ui, fmt, language, format_locale, date) in [
        ("fr-FR", Some("fr-FR"), Language::En, "fr-FR", "01/02/1921"),
        ("fr-FR", Some("en-GB"), Language::En, "en-GB", "01/02/1921"),
        ("zh-CN", Some("en-GB"), Language::ZhHans, "en-GB", "01/02/1921"),
        ("en-GB", Some("en-US"), Language::En, "en-US", "2/1/1921"),
        // What the faces cannot draw stays out: digits other than Latin, and direction marks.
        ("fa-IR", Some("fa-IR"), Language::En, "fa-IR", "1921/2/1"),
        ("bn-BD", Some("bn-BD"), Language::En, "bn-BD", "1/2/1921"),
        ("ar-EG", Some("ar-EG"), Language::En, "ar-EG", "1/2/1921"),
        // No format locale: the region of the UI language, or the default of the one shown instead.
        ("en-GB", None, Language::En, "en-GB", "01/02/1921"),
        ("fr-FR", None, Language::En, "en-US", "2/1/1921"),
    ] {
        let cx = LocaleContext::resolve(Preference::System, Some(ui), fmt, None, None);
        assert_eq!((cx.language(), cx.format_locale(), cx.date(1921, 2, 1).as_deref()),
            (language, format_locale, Some(date)), "a {ui} set with {fmt:?}");
    }
    let negative = |fmt| LocaleContext::resolve(Preference::System, Some(fmt), Some(fmt), None, None).decimal(-15, 1);
    assert_eq!([negative("he-IL"), negative("ar-EG"), negative("fa-IR")], ["-1.5", "-1.5", "\u{2212}1.5"]);
}
/// The television's clock setting decides, and "locale" leaves it to the region of the formats.
#[test]
fn the_clock_setting_decides_between_12_and_24_hours() {
    for (preference, fmt, by_locale) in [
        (Preference::En, "en-US", true),
        (Preference::En, "en-GB", false),
        (Preference::En, "de-DE", true),
        (Preference::Es, "es-ES", false),
        (Preference::Es, "es-CO", true),
        (Preference::ZhHans, "en-US", false),
        (Preference::ZhHant, "zh-TW", true),
        (Preference::Ru, "en-US", false),
        (Preference::System, "fr-FR", false),
        (Preference::System, "en-US", true),
        // Digits of its own: 24 hours in Iran, 12 in Egypt.
        (Preference::System, "fa-IR", false),
        (Preference::System, "ar-EG", true),
    ] {
        let twelve = |clock| LocaleContext::resolve(preference, None, Some(fmt), clock, None).twelve_hour();
        assert_eq!([twelve(Some("12")), twelve(Some("24")), twelve(Some("locale")), twelve(None)],
            [true, false, by_locale, by_locale], "{} on a set with {fmt}", preference.tag());
    }
}
#[test]
fn locale_resolution_separates_language_from_region() {
    let regional = LocaleContext::resolve(Preference::System, Some("en-GB"), None, None, None);
    assert_eq!(regional.format_locale(), "en-GB");
    assert_eq!(regional.date(2026, 9, 27).as_deref(), Some("27/09/2026"));
    let cx = LocaleContext::resolve(
        Preference::Be,
        Some("es-ES"),
        Some("be-BY"),
        Some("24"),
        None,
    );
    assert_eq!(cx.format_locale(), "be-BY");
    assert_eq!(cx.language(), Language::Be);
    assert_eq!(cx.preference(), Preference::Be);
    assert_eq!(cx.decimal(45, 1), "4,5");
    assert_eq!(cx.clock(), Clock::H24);
    assert_eq!(cx.date(2026, 9, 27).as_deref(), Some("27.09.2026"));
    assert_eq!(
        LocaleContext::resolve(Preference::System, Some("es_MX"), None, None, None).language(),
        Language::Es
    );
    assert_eq!(
        LocaleContext::resolve(Preference::System, None, None, None, Some("be_BY.UTF-8"))
            .language(),
        Language::Be
    );
    assert_eq!(
        LocaleContext::resolve(Preference::System, None, None, None, Some("ru_RU.UTF-8"))
            .language(),
        Language::Ru
    );
    for tag in ["fr-FR", "be-Latn", "ru-Latn", "garbage\r\nheader", "C"] {
        assert_eq!(
            LocaleContext::resolve(Preference::System, Some(tag), None, None, None).language(),
            Language::En
        );
    }
}
#[test]
fn plural_rules_follow_the_message_language() {
    let be = LocaleContext::resolve(Preference::Be, None, Some("en-US"), None, None);
    for n in [1, 21, 101] {
        assert_eq!(be.plural(n), PluralCategory::One);
    }
    for n in [2, 3, 4, 22, 103] {
        assert_eq!(be.plural(n), PluralCategory::Few);
    }
    for n in [0, 5, 11, 12, 14, 20, 111] {
        assert_eq!(be.plural(n), PluralCategory::Many);
    }
    let mut fraction = Decimal::from(15);
    fraction.multiply_pow10(-1);
    assert_eq!(be.plural.category_for(&fraction), PluralCategory::Other);
    let es = LocaleContext::resolve(Preference::Es, None, None, None, None);
    assert_eq!(es.plural(1), PluralCategory::One);
    assert_eq!(es.plural(2), PluralCategory::Other);
    assert_eq!(es.plural(1_000_000), PluralCategory::Many);
    // Russian shares Belarusian's East-Slavic cardinal rules.
    let ru = LocaleContext::resolve(Preference::Ru, None, Some("en-US"), None, None);
    for n in [1, 21, 101] {
        assert_eq!(ru.plural(n), PluralCategory::One);
    }
    for n in [2, 3, 4, 22, 103] {
        assert_eq!(ru.plural(n), PluralCategory::Few);
    }
    for n in [0, 5, 11, 12, 14, 20, 111] {
        assert_eq!(ru.plural(n), PluralCategory::Many);
    }
}

#[test]
fn belarusian_library_count_messages_render_the_reviewed_forms() {
    let locale = LocaleContext::resolve(Preference::Be, None, Some("en-GB"), None, None);
    for (count, expected) in [
        (1, "1 фільм"),
        (2, "2 фільмы"),
        (5, "5 фільмаў"),
        (11, "11 фільмаў"),
        (21, "21 фільм"),
    ] {
        assert_eq!(msg::browse_person_films_in(&locale, count), expected);
    }
}
#[test]
fn settings_replies_are_typed_and_refusals_do_not_look_like_success() {
    let s=parse_reply(r#"{"returnValue":true,"settings":{"localeInfo":{"locales":{"UI":"be_BY","FMT":"es-ES"},"clock":"12"}}}"#).unwrap();
    assert_eq!(s.ui.as_deref(), Some("be-BY"));
    assert_eq!(s.fmt.as_deref(), Some("es-ES"));
    assert_eq!(s.clock.as_deref(), Some("12"));
    for s in [
        "",
        "not json",
        r#"{"returnValue":false}"#,
        r#"{"returnValue":true,"settings":{}}"#,
    ] {
        assert!(parse_reply(s).is_none());
    }
    assert!(normalize("es-ES\r\nX-Test: injected").is_none());
    assert!(normalize("POSIX").is_none());
}
/// Every catalog character is drawn by a bundled face: Inter (regular and bold) for everything
/// Inter carries, and the bundled `appfont-cjk.ttc` only for CJK ideographs, CJK punctuation and
/// fullwidth forms. Anything else outside Inter would silently fall back to the CJK face's Latin,
/// Cyrillic or symbol glyphs, which is a wrong-typeface defect rather than coverage.
#[test]
fn all_catalog_glyphs_exist_in_the_bundled_faces() {
    // Deliberately narrower than `ui::text_view::is_wide` (a width rule in the app crate): this is
    // the set a catalog may take from the CJK face, so Hangul, kana and Yi are not in it.
    fn cjk(cp: u32) -> bool {
        matches!(cp, 0x3000..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
    }
    let fallback = nj_base::fontcov::shipped("appfont-cjk.ttc").as_ref().unwrap();
    for name in ["appfont.ttf", "appfont-bold.ttf"] {
        let cov = nj_base::fontcov::shipped(name).as_ref().unwrap();
        for s in msg::CORPUS.iter().copied().chain(["ІіЎўЁё’", "简体中文"]) {
            for ch in s.chars().filter(|c| !c.is_control()) {
                let cp = ch as u32;
                assert!(
                    cov.contains(cp) || (cjk(cp) && fallback.contains(cp)),
                    "{name}: no bundled face draws {ch:?} U+{cp:04X}"
                );
            }
        }
    }
}

#[test]
fn chinese_resolves_by_script_then_by_region() {
    for tag in ["zh-CN", "zh_CN.UTF-8", "zh-Hans", "zh-Hans-TW", "zh", "zh-SG"] {
        let cx = LocaleContext::resolve(Preference::System, Some(tag), None, None, None);
        assert_eq!(cx.language(), Language::ZhHans, "{tag}");
    }
    for tag in ["zh-TW", "zh_TW.UTF-8", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-CN"] {
        let cx = LocaleContext::resolve(Preference::System, Some(tag), None, None, None);
        assert_eq!(cx.language(), Language::ZhHant, "{tag}");
    }
    // A script neither form names is not guessed at.
    let latn = LocaleContext::resolve(Preference::System, Some("zh-Latn"), None, None, None);
    assert_eq!(latn.language(), Language::En);
    let cx = LocaleContext::resolve(Preference::ZhHans, None, None, None, None);
    assert_eq!(cx.format_locale(), "zh-CN");
    assert_eq!(cx.plural(1), PluralCategory::Other);
    assert_eq!(cx.plural(2), PluralCategory::Other);
    let tw = LocaleContext::resolve(Preference::ZhHant, None, None, None, None);
    assert_eq!(tw.format_locale(), "zh-TW");
    assert_eq!(tw.plural(1), PluralCategory::Other);
    assert_eq!(tw.ui_region(), None, "an explicit choice names no region");
    // …so the television's own UI region stands in: 繁體中文 chosen on a Hong Kong set is HK.
    let chosen_on_hk = LocaleContext::resolve(Preference::ZhHant, Some("zh-HK"), None, None, None);
    assert_eq!(chosen_on_hk.ui_region(), Some("HK"));
    // A Chinese TV locale with a region supplies the formatting region, and keeps the region.
    let sg = LocaleContext::resolve(Preference::System, Some("zh-SG"), None, None, None);
    assert_eq!(sg.format_locale(), "zh-SG");
    let hk = LocaleContext::resolve(Preference::System, Some("zh-HK"), None, None, None);
    assert_eq!((hk.format_locale(), hk.ui_region()), ("zh-HK", Some("HK")));
    for p in [Preference::ZhHans, Preference::ZhHant] {
        assert_eq!(Preference::from_tag(p.tag()), p);
        assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!(p.tag()));
        assert_eq!(serde_json::from_value::<Preference>(serde_json::json!(p.tag())).unwrap(), p);
    }
}

#[test]
fn portuguese_resolves_to_the_brazilian_catalog() {
    for tag in ["pt-BR", "pt_BR.UTF-8", "pt", "pt-PT", "pt-Latn-BR"] {
        let cx = LocaleContext::resolve(Preference::System, Some(tag), None, None, None);
        assert_eq!(cx.language(), Language::PtBr, "{tag}");
    }
    let cx = LocaleContext::resolve(Preference::PtBr, None, None, None, None);
    assert_eq!(cx.format_locale(), "pt-BR");
    assert_eq!(cx.plural(1), PluralCategory::One);
    assert_eq!(cx.plural(2), PluralCategory::Other);
    assert_eq!(cx.plural(1_000_000), PluralCategory::Many);
    let p = Preference::PtBr;
    assert_eq!(Preference::from_tag(p.tag()), p);
    assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!("pt-BR"));
    assert_eq!(serde_json::from_value::<Preference>(serde_json::json!("pt-BR")).unwrap(), p);
}

#[test]
fn czech_resolves_with_four_plural_forms() {
    for tag in ["cs", "cs-CZ", "cs_CZ.UTF-8", "cs-Latn-CZ"] {
        let cx = LocaleContext::resolve(Preference::System, Some(tag), None, None, None);
        assert_eq!(cx.language(), Language::Cs, "{tag}");
    }
    let cx = LocaleContext::resolve(Preference::Cs, None, None, None, None);
    assert_eq!(cx.format_locale(), "cs-CZ");
    for (n, category) in [
        (0, PluralCategory::Other), (1, PluralCategory::One), (2, PluralCategory::Few),
        (4, PluralCategory::Few), (5, PluralCategory::Other), (22, PluralCategory::Other),
    ] {
        assert_eq!(cx.plural(n), category, "{n}");
    }
    let p = Preference::Cs;
    assert_eq!(Preference::from_tag(p.tag()), p);
    assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!("cs"));
    assert_eq!(serde_json::from_value::<Preference>(serde_json::json!("cs")).unwrap(), p);
}

#[test]
fn pseudo_locale_exercises_expansion_without_changing_arguments() {
    let mut cx = LocaleContext::resolve(Preference::En, None, None, None, None);
    cx.language = Language::Pseudo;
    let text = msg::browse_search_no_results_in(&cx, "name {literal}");
    assert!(text.starts_with("[!! "));
    assert!(text.contains("name {literal}"));
    assert!(msg::core_system_default_in(&cx).len() > "System default".len());
    assert!(!msg::settings_language_contribute_body_in(&cx).contains("github.com"),
        "only the guide caption belongs to the translated catalog, never its address");
}

fn sorted(preference: Preference, names: &[&'static str]) -> Vec<&'static str> {
    let cx = LocaleContext::resolve(preference, None, None, None, None);
    let mut v = names.to_vec();
    v.sort_by(|a, b| cx.collate(a, b));
    v
}

#[test]
fn names_collate_in_the_ui_language() {
    // Every television carries ICU; a host running these tests needs it too (libicui18n on Linux,
    // libicucore on macOS), or the orders below are the code-point fallback's.
    assert!(
        LocaleContext::resolve(Preference::En, None, None, None, None).collates_by_locale(),
        "no system ICU on this host"
    );
    // Pinyin, numbers by value, and CLDR's Chinese reordering of Han before Latin.
    assert_eq!(
        sorted(Preference::ZhHans, &["中国", "Anime", "长安", "10号", "阿凡达", "八佰", "9号"]),
        ["9号", "10号", "阿凡达", "八佰", "长安", "中国", "Anime"]
    );
    // Traditional Chinese takes CLDR's default for zh-Hant, which is not pinyin: 一 人 大 中 by
    // stroke, where pinyin would give 大 人 一 中.
    assert_eq!(sorted(Preference::ZhHant, &["中", "大", "人", "一"]), ["一", "人", "大", "中"]);
    assert_eq!(sorted(Preference::ZhHans, &["中", "大", "人", "一"]), ["大", "人", "一", "中"]);
    // The Cyrillic alphabet, Ё between Е and Ж.
    assert_eq!(
        sorted(Preference::Ru, &["Яблоко", "Жмурки", "Ёлки", "Бой", "Аватар", "Еда"]),
        ["Аватар", "Бой", "Еда", "Ёлки", "Жмурки", "Яблоко"]
    );
    // Belarusian letters І and Ў in their alphabet places.
    assert_eq!(
        sorted(Preference::Be, &["Яма", "Ўзор", "Іван", "Бой", "Аватар"]),
        ["Аватар", "Бой", "Іван", "Ўзор", "Яма"]
    );
    // Spanish Ñ is its own letter after N.
    assert_eq!(
        sorted(Preference::Es, &["Ñandú", "Nadie", "Mañana", "Manzana"]),
        ["Manzana", "Mañana", "Nadie", "Ñandú"]
    );
    // Numbers by value; case and accents ignored.
    assert_eq!(
        sorted(Preference::En, &["Episode 10", "Zeta", "episode 2", "Épée", "apple"]),
        ["apple", "Épée", "episode 2", "Episode 10", "Zeta"]
    );
    // Every shipped language has a collator (none falls over at boot).
    for preference in SHIPPED {
        let cx = LocaleContext::resolve(preference, None, None, None, None);
        assert_eq!(cx.collate("Episode 2", "episode 10"), Ordering::Less, "{preference:?}");
    }
    let pseudo = LocaleContext::pseudo_for_test();
    assert_eq!(pseudo.collate("b", "A"), Ordering::Greater);
}

#[test]
fn languages_are_named_in_the_ui_language() {
    use language_names::{name, name_from};
    for (preference, german, brazilian) in [
        (Preference::Es, "Alemán", "Portugués (Brasil)"),
        (Preference::Be, "Нямецкая", "Партугальская (Бразілія)"),
        (Preference::Ru, "Немецкий", "Португальский (Бразилия)"),
        (Preference::ZhHans, "德语", "葡萄牙语（巴西）"),
        (Preference::ZhHant, "德文", "葡萄牙文（巴西）"),
        (Preference::PtBr, "Alemão", "Português (Brasil)"),
        (Preference::Cs, "Němčina", "Portugalština (Brazílie)"),
    ] {
        let cx = LocaleContext::resolve(preference, None, None, None, None);
        // In Simplified Chinese ICU 50 calls a language 文, as Traditional Chinese does; 67 calls it 语.
        let named = |tag, english| {
            let name = cx.language_name(tag, english);
            if preference == Preference::ZhHans { name.replace('文', "语") } else { name }
        };
        assert_eq!((named("de", "German"), named("pt-br", "Portuguese (Brazil)")),
            (german.into(), brazilian.into()), "{}", preference.tag());
        // Unknown to ICU, or no language at all.
        assert_eq!((cx.language_name("ze", "Chinese (Bilingual)"), cx.language_name("", "")),
            ("Chinese (Bilingual)".into(), String::new()), "{}", preference.tag());
    }
    // English names come with the caller; ICU is not asked.
    let en = LocaleContext::resolve(Preference::En, None, None, None, None);
    assert_eq!(en.language_name("de", "German; Standard"), "German; Standard");
    // A locale without data must not answer in the process's own language, and a television without
    // ICU has no name to give.
    assert_eq!((name("de", "xx"), name_from(None, "de", "ru")), (None, None));
}

#[test]
fn sort_by_name_follows_the_current_language_and_keeps_ties_in_order() {
    let _guard = language_on_this_thread_for_test(Preference::ZhHans);
    let mut rows = vec![("长安", 1), ("阿凡达", 2), ("Abc", 3), ("abc", 4)];
    sort_by_name(&mut rows, |r| r.0);
    assert_eq!(rows, [("阿凡达", 2), ("长安", 1), ("Abc", 3), ("abc", 4)]);
}
