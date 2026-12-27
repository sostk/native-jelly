use super::*;
#[test]
fn the_webos_release_line_reads_unknown_rather_than_inventing_a_release() {
    let known = crate::tv::device::Info { release: "4.10.2".into(), major: 4, ..Default::default() };
    assert_eq!(webos_release_line(&known), "webOS 4.10.2");
    assert_eq!(webos_release_line(&crate::tv::device::Info::default()), msg::browse_diagnostics_unknown_os());
}
#[test]
fn locale_resolution_separates_language_from_formatting() {
    let regional = LocaleContext::resolve(Preference::System, Some("en-GB"), None, None, None);
    assert_eq!(regional.format_locale(), "en-GB");
    assert_eq!(regional.date(2026, 9, 27).as_deref(), Some("27/09/2026"));
    let cx = LocaleContext::resolve(
        Preference::Be,
        Some("es-ES"),
        Some("de-DE"),
        Some("24"),
        None,
    );
    assert_eq!(cx.format_locale(), "de-DE");
    assert_eq!(cx.language(), Language::Be);
    assert_eq!(cx.preference(), Preference::Be);
    assert_eq!(cx.number(12345), "12.345");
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
fn italian_resolves_with_three_plural_forms() {
    for tag in ["it", "it-IT", "it_IT.UTF-8", "it-CH", "it-Latn-IT"] {
        let cx = LocaleContext::resolve(Preference::System, Some(tag), None, None, None);
        assert_eq!(cx.language(), Language::It, "{tag}");
    }
    let cx = LocaleContext::resolve(Preference::It, None, None, None, None);
    assert_eq!(cx.format_locale(), "it-IT");
    for (n, category) in [
        (0, PluralCategory::Other), (1, PluralCategory::One), (2, PluralCategory::Other),
        (21, PluralCategory::Other), (1_000_000, PluralCategory::Many),
    ] {
        assert_eq!(cx.plural(n), category, "{n}");
    }
    let p = Preference::It;
    assert_eq!(Preference::from_tag(p.tag()), p);
    assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!("it"));
    assert_eq!(serde_json::from_value::<Preference>(serde_json::json!("it")).unwrap(), p);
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
fn sort_by_name_follows_the_current_language_and_keeps_ties_in_order() {
    let _guard = language_on_this_thread_for_test(Preference::ZhHans);
    let mut rows = vec![("长安", 1), ("阿凡达", 2), ("Abc", 3), ("abc", 4)];
    sort_by_name(&mut rows, |r| r.0);
    assert_eq!(rows, [("阿凡达", 2), ("长安", 1), ("Abc", 3), ("abc", 4)]);
}
