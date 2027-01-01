//! Audio and subtitle track selection tests: the Jellyfin user-preference ladder
//! (`PlayDefaultAudioTrack`, `AudioLanguagePreference`, `SubtitleMode`), direct-play-eligible
//! fallbacks, and subtitle ordinal resolution.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;

fn lang(l: &'static str) -> AudioLangPrefs<'static> {
    AudioLangPrefs { language: Some(l), prefer_default: false }
}

fn subs_mode(mode: SubtitleMode, language: Option<&'static str>) -> SubtitleLangPrefs<'static> {
    SubtitleLangPrefs { language, mode, prefer_external: false }
}

fn forced(mut s: crate::metadata::Stream) -> crate::metadata::Stream {
    s.forced = true;
    s
}

fn flagged_default(mut s: crate::metadata::Stream) -> crate::metadata::Stream {
    s.default = true;
    s
}

#[test]
fn an_empty_track_list_falls_back_to_the_codec_default() {
    assert_eq!(
        pick_dp_audio(&[], "ac3").map(|(i, c, _)| (i, c)),
        Some((-1, "ac3".into()))
    );
    assert!(
        pick_dp_audio(&[], "truehd").is_none(),
        "a non-direct-playable default must convert"
    );
}

/// **With no language preference, the file's default track wins — English has no say.**
/// Issue #202: a French MKV whose default-flagged track is French, beside an English one, opened
/// in English because of a built-in English rung. Both orderings, so the pick is the flag and
/// not the list position.
#[test]
fn the_files_default_track_wins_without_a_language_preference() {
    let tracks = [trk(1, "ac3", "fre", true), trk(2, "ac3", "eng", false)];
    assert_eq!(pick_dp_audio(&tracks, "ac3"), Some((0, "ac3".into(), 1)));
    let tracks = [trk(1, "ac3", "eng", false), trk(2, "eac3", "fre", true)];
    assert_eq!(pick_dp_audio(&tracks, "eac3"), Some((1, "eac3".into(), 2)));
}

/// The conversion half of #202: a video transcode of the same French file must not swap the
/// French default for an English track either.
#[test]
fn a_conversion_without_a_preference_keeps_the_files_default_language() {
    let tracks = [trk(1, "ac3", "fre", true), trk(2, "dca", "eng", false)];
    let dp = pick_dp_audio(&tracks, "ac3").map(|(_, _, id)| id).unwrap_or(0);
    assert_eq!(dp, 1, "direct play takes the French default");
    assert_eq!(encode_audio_id(dp, 0, &tracks, AudioLangPrefs::default()), 1,
        "a cold conversion names the French default, not the English DTS");
}

/// `AudioLanguagePreference` without `PlayDefaultAudioTrack`: the preferred language outranks the
/// file's flag on every path.
#[test]
fn the_users_audio_language_selects_its_track_for_every_cold_play_path() {
    let tracks = [trk(1, "ac3", "eng", true), trk(2, "ac3", "fre", false)];
    let (_, _, dp) = pick_dp_audio_pref(&tracks, "ac3", lang("fra")).unwrap();
    assert_eq!(dp, 2, "direct play honours AudioLanguagePreference");
    assert_eq!(encode_audio_id(dp, 0, &tracks, lang("fra")), 2,
        "a conversion names the preferred-language track");
}

/// `PlayDefaultAudioTrack` (Jellyfin's default) puts the file's flagged track first; the
/// language preference only decides when the file flags nothing.
#[test]
fn play_default_audio_track_outranks_the_language_preference() {
    let prefs = AudioLangPrefs { language: Some("fra"), prefer_default: true };
    let tracks = [trk(1, "ac3", "eng", true), trk(2, "ac3", "fre", false)];
    assert_eq!(pick_dp_audio_pref(&tracks, "ac3", prefs), Some((0, "ac3".into(), 1)));
    assert_eq!(encode_audio_id(1, 0, &tracks, prefs), 1);
    let unflagged = [trk(1, "ac3", "eng", false), trk(2, "ac3", "fre", false)];
    assert_eq!(pick_dp_audio_pref(&unflagged, "ac3", prefs), Some((1, "ac3".into(), 2)),
        "no flagged track: the preferred language decides");
}

#[test]
fn an_unmatched_or_blank_language_falls_to_the_file_default() {
    let tracks = [trk(1, "ac3", "eng", true), trk(2, "ac3", "fra", false)];
    for language in ["deu", "", "  "] {
        assert_eq!(pick_dp_audio_pref(&tracks, "ac3", lang(language)), Some((0, "ac3".into(), 1)),
            "{language:?}");
        assert_eq!(encode_audio_id(1, 0, &tracks, lang(language)), 1, "{language:?}");
    }
}

#[test]
fn the_language_preference_matches_every_spelling() {
    for stream in ["fr", "fre", "fra"] {
        let tracks = [trk(1, "ac3", "eng", true), trk(2, "ac3", stream, false)];
        assert_eq!(pick_dp_audio_pref(&tracks, "ac3", lang("fra")), Some((1, "ac3".into(), 2)),
            "{stream}");
        assert_eq!(encode_audio_id(2, 0, &tracks, lang("fra")), 2, "{stream}");
    }
}

/// A preferred track that cannot direct-play does not force a conversion on direct play; the
/// conversion path, which converts anyway, carries the preferred track itself.
#[test]
fn an_undecodable_preferred_track_is_carried_only_by_a_conversion() {
    let tracks = [trk(1, "ac3", "eng", true), trk(2, "dca", "hun", false)];
    let (_, _, dp) = pick_dp_audio_pref(&tracks, "ac3", lang("hun")).unwrap();
    assert_eq!(dp, 1, "direct play keeps the decodable default");
    assert_eq!(encode_audio_id(dp, 0, &tracks, lang("hun")), 2, "a conversion carries the Hungarian DTS");
}

#[test]
fn the_flagged_default_wins_over_an_earlier_track() {
    let tracks = [trk(1, "ac3", "deu", false), trk(2, "ac3", "fra", true)];
    assert_eq!(pick_dp_audio(&tracks, "ac3"), Some((1, "ac3".into(), 2)));
}

#[test]
fn smart_dp_takes_a_playable_sibling_over_a_non_playable_default() {
    // A 4K HEVC item: TrueHD default + an AC3 sibling — direct play beats the server's
    // video-downscaling transcode.
    let tracks = [trk(1, "truehd", "eng", true), trk(2, "ac3", "eng", false)];
    assert_eq!(pick_dp_audio(&tracks, "truehd"), Some((1, "ac3".into(), 2)));
}

#[test]
fn no_direct_playable_track_means_conversion() {
    let tracks = [trk(1, "truehd", "eng", true), trk(2, "dts", "eng", false)];
    assert!(pick_dp_audio(&tracks, "truehd").is_none());
}

/// A conversion keeps a session/retry pick, and with nothing picked names the file's default
/// whatever its codec (the server converts it), not the smart-DP sibling.
#[test]
fn a_conversion_keeps_the_session_pick_then_the_default() {
    let tracks = [trk(1, "truehd", "eng", true), trk(2, "ac3", "fra", false)];
    let dp = pick_dp_audio(&tracks, "truehd").map(|(_, _, id)| id).unwrap_or(0);
    assert_eq!(dp, 2, "smart-DP sibling is the French AC3");
    assert_eq!(encode_audio_id(dp, 0, &tracks, AudioLangPrefs::default()), 1,
        "a cold conversion names the TrueHD default");
    assert_eq!(encode_audio_id(dp, 2, &tracks, AudioLangPrefs::default()), 2,
        "a retry keeps the track already playing");
}

/// The preferred dub already playing as the direct-play pick is kept by a conversion rather than
/// re-encoding a lossless sibling in the same language.
#[test]
fn a_conversion_keeps_a_direct_play_pick_already_in_the_preferred_language() {
    let tracks = [trk(1, "truehd", "eng", true), trk(2, "ac3", "eng", false)];
    assert_eq!(encode_audio_id(2, 0, &tracks, lang("eng")), 2);
}

#[test]
fn the_selected_subtitle_resolves_to_the_renderers_embedded_ordinal() {
    // Document order is NOT container order and a sidecar sits in the middle of the list:
    // the renderer counts only embedded streams, sorted on `Stream.index` — the same
    // identifier space the track menu commits (metadata::sub_render_ordinal).
    let subs = [
        sub(10, 7, "fra", true),  // sidecar — not in the container, not counted
        sub(11, 3, "rus", false), // embedded, container-first
        server_selected(sub(12, 4, "eng", false)),
    ];
    assert_eq!(pick_dp_subtitle(&subs), Some((12, 1)));
}

#[test]
fn an_external_selected_subtitle_is_left_to_the_sidecar_path() {
    let subs = [
        server_selected(sub(10, 3, "eng", true)),
        sub(11, 4, "rus", false),
    ];
    assert_eq!(pick_dp_subtitle(&subs), None);
    assert_eq!(pick_auto_subtitle(&subs, subs_mode(SubtitleMode::Always, Some("rus")), "eng"), None,
        "an explicit sidecar selection keeps automatic picks out");
}

#[test]
fn a_selection_with_no_stream_id_is_left_off_rather_than_half_applied() {
    // id and ordinal travel together: the id is what the menu checkmark and the reports key
    // on, so an id-less stream would render subtitles while the menu said Off.
    let subs = [server_selected(sub(0, 3, "eng", false))];
    assert_eq!(pick_dp_subtitle(&subs), None);
}

/// An embedded subtitle track; its container index is its id.
fn embedded(id: i64, lang: &str) -> crate::metadata::Stream {
    sub(id, id, lang, false)
}

/// The id of the track that starts.
fn started(pick: Option<AutoSubtitle>) -> Option<i64> {
    pick.map(|p| match p {
        AutoSubtitle::Embedded(id, _) | AutoSubtitle::Sidecar(id) => id,
    })
}

/// **The automatic choice is the server's own** (`MediaStreamSelector.GetDefaultSubtitleStreamIndex`):
/// every mode, with and without a preferred language, over the tracks of one file.
#[test]
fn every_subtitle_mode_starts_the_track_the_server_would() {
    use SubtitleMode::{Always, Default, None as Off, OnlyForced, Smart};
    let chi = Some("chi");
    // An external file without a language, a flagged foreign track, an unflagged preferred one.
    let mixed = [sidecar(1, 1, ""), flagged_default(embedded(2, "eng")), embedded(3, "chi")];
    let inside = [flagged_default(embedded(2, "eng")), embedded(3, "chi")];
    let unflagged = [embedded(2, "eng"), embedded(3, "chi")];
    let forced_first = [embedded(2, "eng"), forced(embedded(3, "chi")), embedded(4, "chi")];
    let only_foreign = [flagged_default(embedded(2, "eng"))];
    let forced_fallback = [flagged_default(embedded(2, "eng")), forced(embedded(3, "")), forced(embedded(4, "chi"))];
    let two_files = [sidecar(1, 1, ""), sidecar(2, 2, "chi")];
    let foreign_file = [sidecar(1, 1, "eng"), embedded(3, "chi")];
    let same_language = [embedded(3, "chi"), sidecar(4, 4, "chi")];
    let flagged_file = [sidecar(1, 1, "chi"), flagged_default(sidecar(2, 2, "eng"))];
    let regions = [embedded(2, "por"), embedded(3, "pt-br")];
    // The order alone would start track 2 of each: it is flagged default, or a file.
    let forced_tracks = [flagged_default(forced(embedded(2, "eng"))), forced(embedded(3, ""))];
    let forced_files = [flagged_default(forced(sidecar(2, 2, "eng"))), forced(sidecar(3, 3, "und"))];
    let forced_mixed = [forced(sidecar(2, 2, "eng")), forced(embedded(3, ""))];
    let cases: &[(&str, &[crate::metadata::Stream], SubtitleMode, Option<&'static str>, &str, Option<i64>)] = &[
        ("any file comes first", &mixed, Default, chi, "eng", Some(1)),
        ("any file comes first", &mixed, Default, None, "eng", Some(1)),
        ("a file without a language is not in the preferred one", &mixed, Smart, chi, "eng", Some(3)),
        ("a file without a language is not in the preferred one", &mixed, Always, chi, "eng", Some(3)),
        ("no preference matches every language", &mixed, Smart, None, "eng", Some(1)),
        ("no preference matches every language", &mixed, Always, None, "eng", Some(1)),
        ("nothing is forced", &mixed, OnlyForced, chi, "eng", None),
        ("off", &mixed, Off, chi, "eng", None),
        ("no file: the default flag", &inside, Default, chi, "eng", Some(2)),
        ("no file: the preferred language", &inside, Smart, chi, "eng", Some(3)),
        ("no file: the preferred language", &inside, Always, chi, "eng", Some(3)),
        ("the audio is already in the preferred language", &inside, Smart, chi, "zho", None),
        ("nothing is flagged", &unflagged, Default, chi, "eng", None),
        ("no preference: the first track", &unflagged, Smart, None, "eng", Some(2)),
        ("no preference: the first track", &unflagged, Always, None, "eng", Some(2)),
        ("full before forced", &forced_first, Smart, chi, "eng", Some(4)),
        ("full before forced", &forced_first, Always, chi, "chi", Some(4)),
        ("only the forced track", &forced_first, Smart, chi, "chi", Some(3)),
        ("only the forced track", &forced_first, OnlyForced, chi, "eng", Some(3)),
        ("the forced flag alone", &forced_first, Default, chi, "eng", Some(3)),
        ("no track in the preferred language", &only_foreign, Smart, chi, "eng", None),
        ("no track in the preferred language", &only_foreign, Always, chi, "eng", None),
        ("default before forced", &forced_fallback, Default, chi, "eng", Some(2)),
        ("the preferred language before none", &forced_fallback, OnlyForced, chi, "eng", Some(4)),
        ("the preferred language before none", &forced_fallback, Always, chi, "eng", Some(4)),
        ("a forced track without a language", &forced_fallback[..2], OnlyForced, chi, "eng", Some(3)),
        ("a forced track without a language", &forced_fallback[..2], Always, chi, "eng", Some(3)),
        ("a forced track without a language", &forced_fallback[..2], Smart, chi, "chi", Some(3)),
        ("a forced track in another language", &[forced(embedded(2, "eng"))], OnlyForced, chi, "eng", None),
        ("a forced track in another language", &[forced(embedded(2, "eng"))], OnlyForced, None, "eng", Some(2)),
        ("no preference: a forced track without a language first", &forced_tracks, OnlyForced, None, "eng", Some(3)),
        ("no preference: a forced track without a language first", &forced_tracks, Always, None, "eng", Some(3)),
        ("no preference: a forced file without a language first", &forced_files, OnlyForced, None, "eng", Some(3)),
        ("no preference: a forced file without a language first", &forced_files, Always, None, "eng", Some(3)),
        ("no preference: a forced track without a language before a file", &forced_mixed, OnlyForced, None, "eng", Some(3)),
        ("no preference: a forced track without a language before a file", &forced_mixed, Always, None, "eng", Some(3)),
        ("two files: the preferred language", &two_files, Default, chi, "eng", Some(2)),
        ("two files: the preferred language", &two_files, Always, chi, "eng", Some(2)),
        ("two files, no preference: the first", &two_files, Default, None, "eng", Some(1)),
        ("a file in another language", &foreign_file, Default, chi, "eng", Some(1)),
        ("a file in another language", &foreign_file, Always, chi, "eng", Some(3)),
        ("a file in another language", &foreign_file[..1], Always, chi, "eng", None),
        ("the file before the track in the same language", &same_language, Smart, chi, "eng", Some(4)),
        ("the file before the track in the same language", &same_language, Always, chi, "eng", Some(4)),
        ("the default flag before the language", &flagged_file, Default, chi, "eng", Some(2)),
        ("a forced file", &[forced(sidecar(1, 1, "chi"))], OnlyForced, chi, "eng", Some(1)),
        ("the region asked for", &regions, Always, Some("pt-br"), "eng", Some(3)),
    ];
    for (why, subs, mode, language, audio, want) in cases {
        let tracks: Vec<_> = subs.iter()
            .map(|s| (s.id, s.external, s.lang_code.as_str(), s.default, s.forced)).collect();
        assert_eq!(started(pick_auto_subtitle(subs, subs_mode(*mode, *language), audio)), *want,
            "{why}: {mode:?}, preferred {language:?}, audio {audio}, tracks {tracks:?}");
    }
    for undefined in ["", "und", "unknown", "undetermined", "mul", "zxx"] {
        assert_eq!(started(pick_auto_subtitle(&[forced(embedded(2, undefined))], subs_mode(OnlyForced, chi), "eng")), Some(2),
            "{undefined:?} names no language");
    }
}

#[test]
fn automatic_subtitles_skip_unrenderable_tracks_without_enabling_a_burn() {
    let mut subs = [sub(1, 0, "fra", false), sub(2, 1, "fra", true), sub(3, 2, "fra", false)];
    subs[0].codec = "unsupported".into();
    let always = subs_mode(SubtitleMode::Always, Some("fra"));
    assert_eq!(pick_auto_subtitle(&subs, always, "eng"), Some(AutoSubtitle::Embedded(3, 1)));
    assert_eq!(pick_auto_subtitle(&subs[..2], always, "eng"), None);
}

/// A text sidecar the client can draw: an external stream with a delivery key.
fn sidecar(id: i64, index: i64, lang: &str) -> crate::metadata::Stream {
    crate::metadata::Stream { key: format!("/Videos/x/Subtitles/{index}/Stream.srt"), ..sub(id, index, lang, true) }
}

/// **"Prefer external subtitles" on** (the last column) against off, for the same file and mode: a
/// file in the preferred language or without one comes before every embedded track, a file in
/// another language does not come before an embedded track in the preferred one, and nothing starts
/// where the mode leaves subtitles off.
#[test]
fn preferring_external_subtitles_moves_only_the_files_a_viewer_can_mean() {
    use SubtitleMode::{Always, Default, None as Off, OnlyForced, Smart};
    let chi = Some("chi");
    let untagged = [flagged_default(embedded(2, "eng")), embedded(3, "chi"), sidecar(4, 4, "")];
    let two_files = [embedded(3, "chi"), sidecar(4, 4, ""), sidecar(5, 5, "chi")];
    let foreign = [flagged_default(embedded(3, "chi")), sidecar(4, 4, "eng")];
    let foreign_unflagged = [embedded(3, "chi"), sidecar(4, 4, "eng")];
    let foreign_alone = [flagged_default(embedded(3, "fre")), sidecar(4, 4, "eng")];
    let foreign_forced = [flagged_default(embedded(3, "chi")), forced(sidecar(4, 4, "eng"))];
    let foreign_beside_forced = [forced(embedded(3, "chi")), sidecar(4, 4, "eng")];
    let foreign_beside_flagged_forced = [flagged_default(forced(embedded(3, "chi"))), sidecar(4, 4, "eng")];
    let forced_file = [embedded(3, "chi"), forced(sidecar(4, 4, "chi"))];
    let no_file = [flagged_default(embedded(2, "eng")), forced(embedded(3, "chi"))];
    let cases: &[(&str, &[crate::metadata::Stream], SubtitleMode, Option<&'static str>, &str, Option<i64>, Option<i64>)] = &[
        ("a file without a language", &untagged, Default, chi, "eng", Some(4), Some(4)),
        ("a file without a language", &untagged, Smart, chi, "eng", Some(3), Some(4)),
        ("a file without a language", &untagged, Always, chi, "eng", Some(3), Some(4)),
        ("a file without a language", &untagged[2..], Always, chi, "eng", None, Some(4)),
        ("the mode leaves subtitles off", &untagged, Off, chi, "eng", None, None),
        ("the mode leaves subtitles off", &untagged, OnlyForced, chi, "eng", None, None),
        ("the mode leaves subtitles off", &untagged, Smart, chi, "zho", None, None),
        ("the tagged file of two", &two_files, Smart, chi, "eng", Some(5), Some(5)),
        ("the tagged file of two", &two_files, Default, chi, "eng", Some(5), Some(5)),
        ("a file in another language", &foreign, Default, chi, "eng", Some(4), Some(3)),
        ("a file in another language", &foreign, Smart, chi, "eng", Some(3), Some(3)),
        ("a file in another language", &foreign, Always, chi, "eng", Some(3), Some(3)),
        ("a forced file in another language gives way like any other", &foreign_forced, Default, chi, "eng", Some(4), Some(3)),
        ("a forced track is not full subtitles", &foreign_beside_forced, Default, chi, "eng", Some(4), Some(4)),
        ("a forced track is not full subtitles", &foreign_beside_flagged_forced, Default, chi, "eng", Some(4), Some(4)),
        ("Default never starts an unflagged track", &foreign_unflagged, Default, chi, "eng", Some(4), Some(4)),
        ("no track in the preferred language", &foreign_alone, Default, chi, "eng", Some(4), Some(4)),
        ("no track in the preferred language", &foreign_alone, Always, chi, "eng", None, None),
        ("no preferred language: any file", &foreign, Default, None, "eng", Some(4), Some(4)),
        ("no preferred language: any file", &foreign, Smart, None, "eng", Some(4), Some(4)),
        ("no preferred language: any file", &foreign, Always, None, "eng", Some(4), Some(4)),
        ("a forced file is not full subtitles", &forced_file, Always, chi, "eng", Some(3), Some(3)),
        ("a forced file is the forced track", &forced_file, OnlyForced, chi, "eng", Some(4), Some(4)),
        ("no file", &no_file, Default, chi, "eng", Some(2), Some(2)),
        ("no file", &no_file, Always, chi, "eng", Some(3), Some(3)),
    ];
    for (why, subs, mode, language, audio, off, on) in cases {
        for (prefer_external, want) in [(false, off), (true, on)] {
            let prefs = SubtitleLangPrefs { prefer_external, ..subs_mode(*mode, *language) };
            assert_eq!(started(pick_auto_subtitle(subs, prefs, audio)), *want,
                "{why}: {mode:?}, preferred {language:?}, audio {audio}, setting {prefer_external}");
        }
    }
}

/// An external file is started by the sidecar path, an embedded track by the renderer's ordinal.
#[test]
fn a_file_that_starts_is_left_to_the_sidecar_path() {
    let subs = [embedded(10, "eng"), sidecar(11, 11, "ara")];
    let always = subs_mode(SubtitleMode::Always, Some("ara"));
    assert_eq!(pick_auto_subtitle(&subs, always, "eng"), Some(AutoSubtitle::Sidecar(11)));
    let subs = [sidecar(11, 11, "eng"), embedded(12, "eng"), embedded(13, "ara")];
    assert_eq!(pick_auto_subtitle(&subs, always, "eng"), Some(AutoSubtitle::Embedded(13, 1)));
}

/// A file the client cannot draw is never picked: the next track by the same rules is.
#[test]
fn a_file_the_client_cannot_draw_is_passed_over() {
    let mut image = sidecar(12, 5, "ara");
    image.codec = "pgssub".into();
    let mut keyless = sidecar(13, 6, "ara");
    keyless.key.clear();
    for file in [image, keyless] {
        let subs = [file, embedded(14, "ara")];
        for mode in [SubtitleMode::Always, SubtitleMode::Default] {
            assert_eq!(pick_auto_subtitle(&subs[..1], subs_mode(mode, Some("ara")), "eng"), None, "{mode:?}");
        }
        assert_eq!(started(pick_auto_subtitle(&subs, subs_mode(SubtitleMode::Always, Some("ara")), "eng")), Some(14));
    }
}

#[test]
fn subtitle_modes_parse_jellyfins_names() {
    for (name, mode) in [
        ("Default", SubtitleMode::Default),
        ("Always", SubtitleMode::Always),
        ("OnlyForced", SubtitleMode::OnlyForced),
        ("None", SubtitleMode::None),
        ("Smart", SubtitleMode::Smart),
        ("", SubtitleMode::Default),
    ] {
        assert_eq!(SubtitleMode::parse(name), mode, "{name:?}");
    }
}

#[test]
fn preferred_language_tags_match_both_three_letter_spellings() {
    assert!(lang_matches("hu-HU", "hun"));
    assert!(lang_matches("de-DE", "ger") && lang_matches("de-DE", "deu"));
    assert!(lang_matches("pt-BR", "por"));
    assert!(lang_matches("en-GB", "eng"));
    assert!(!lang_matches("hu-HU", "eng"));
    assert!(!lang_matches("", "hun"));
    assert!(!lang_matches("hu-HU", ""));
    assert!(lang_matches("fre", "fra") && lang_matches("ger", "deu") && lang_matches("no", "nob"));
    assert!(!lang_matches("fre", "eng") && !lang_matches("", "") && !lang_matches("xx", "yy"));
}

#[test]
fn known_audio_channels_cannot_fall_back_to_an_unknown_codec_default() {
    let caps = nj_platform::devcaps::Caps { audio_channels: [("aac".into(), 6)].into(), ..nj_platform::devcaps::Caps::assumed() };
    let mut track = trk(1, "aac", "eng", false);
    track.channels = 8;
    assert!(caps.audio_supports("aac", 0), "legacy unknown remains compatible");
    assert_eq!(pick_dp_audio_eligible(&[track.clone()], "aac", AudioLangPrefs::default(), |c, n| caps.audio_supports(c, n)), None);
    track.channels = 6;
    assert_eq!(pick_dp_audio_eligible(&[track], "aac", AudioLangPrefs::default(), |c, n| caps.audio_supports(c, n)), Some((0, "aac".into(), 1)));
}

/// The catalog spells DTS `dca` (`jf::convert::codec`) and the device table `dts`: both modes
/// read the track through one canonicaliser, so a set with a DTS row direct-plays it and a set
/// without one (the C1 of issue #24) converts it, in Auto and in Force Direct Play alike.
#[test]
fn a_dca_track_follows_the_dts_row_in_both_modes() {
    let mut with_row = nj_platform::devcaps::Caps::assumed();
    with_row.audio = "aac,ac3,eac3,dts".into();
    with_row.audio_channels.insert("dts".into(), 6);
    let without = nj_platform::devcaps::Caps::assumed();
    for mode in [DirectPlayMode::Auto, DirectPlayMode::Forced] {
        assert!(audio_direct_plays_with(&with_row, mode, "dca", 6), "{mode:?}");
        assert!(!audio_direct_plays_with(&without, mode, "dca", 6), "{mode:?}");
    }
    // A DTS-HD MA 7.1 track is fed as its 5.1 core, which a 5.1 DTS decoder takes in both modes;
    // a stereo DTS decoder still sends it to the server in Auto.
    assert!(audio_direct_plays_with(&with_row, DirectPlayMode::Auto, "dca", 8), "Auto: the core fits");
    assert!(audio_direct_plays_with(&with_row, DirectPlayMode::Forced, "dca", 8), "Forced");
    let mut stereo_row = with_row.clone();
    stereo_row.audio_channels.insert("dts".into(), 2);
    assert!(!audio_direct_plays_with(&stereo_row, DirectPlayMode::Auto, "dca", 8), "Auto keeps the ceiling");
}

#[test]
fn only_an_eac3_atmos_track_is_logged_as_declared_immersive() {
    assert_eq!(atmos_plan_line("eac3"), "audio: dolby atmos — declaring contents.immersive=ATMOS");
    for codec in ["truehd", "aac"] {
        let line = atmos_plan_line(codec);
        assert!(!line.contains("declaring"), "{codec}: {line}");
        assert!(line.contains(codec) && line.contains("not declared"), "{codec}: {line}");
    }
}

fn worded(id: i64, lang: &str, codec: &str, title: &str) -> crate::metadata::Stream {
    crate::metadata::Stream {
        id,
        index: id - 1,
        lang_code: lang.into(),
        codec: codec.into(),
        display_title: title.into(),
        ..Default::default()
    }
}

/// **The web client's score** (`rankStreamType`): codec 1, place among the tracks of the kind 1,
/// display title 2, language other than `und` 2; 3 or more is the same track.
#[test]
fn the_track_of_the_next_title_is_scored_as_the_web_client_scores_it() {
    let before = [worded(1, "eng", "srt", "English"), worded(2, "chi", "ass", "Chinese")];
    let untagged = [worded(1, "und", "srt", ""), worded(2, "und", "srt", "")];
    let cases: &[(&str, &[crate::metadata::Stream], usize, &[crate::metadata::Stream], Option<i64>)] = &[
        ("the same list", &before, 1, &before, Some(2)),
        ("the same index but another language and title", &before, 1,
            &[worded(1, "eng", "srt", "English"), worded(2, "fre", "ass", "French")], None),
        ("the same title and language at another place", &before, 1,
            &[worded(1, "chi", "srt", "Chinese"), worded(2, "eng", "srt", "English")], Some(1)),
        ("the track is missing", &before, 1, &[worded(1, "eng", "srt", "English")], None),
        ("a language with the codec is enough", &before, 1,
            &[worded(1, "chi", "ass", "Other"), worded(2, "eng", "srt", "English")], Some(1)),
        ("a language alone is not", &before, 1, &[worded(1, "chi", "srt", "Other")], None),
        ("`und` is no language: codec and place are 2 points", &untagged, 0, &untagged, None),
        ("only codec and place alike", &before, 0, &[worded(1, "ger", "srt", "German")], None),
        ("the codes compare as sent", &before, 1, &[worded(1, "zho", "srt", "Other")], None),
        ("the higher score wins", &before, 1,
            &[worded(1, "chi", "ass", "Other"), worded(2, "chi", "ass", "Chinese")], Some(2)),
        ("a tie goes to the first", &before, 1,
            &[worded(3, "chi", "ass", "Other"), worded(4, "eng", "srt", "x"), worded(5, "chi", "ass", "Other")], Some(3)),
    ];
    for (name, previous, place, next, wanted) in cases {
        let playing = crate::metadata::PlayingItem::with_subs(previous.to_vec());
        let PreviousSubtitle::Track(prev) =
            previous_tracks(&playing, 0, previous[*place].id, false).subtitle.expect("a track was on")
        else {
            panic!("{name}: a track was on");
        };
        assert_eq!(rank_stream_type(&prev, next, |_| true), *wanted, "{name}");
    }
}

/// A track that cannot be drawn or played is no candidate, though it keeps its place in the count.
#[test]
fn a_track_that_takes_no_part_is_not_carried() {
    let before = [worded(1, "eng", "srt", "English"), worded(2, "chi", "srt", "Chinese")];
    let playing = crate::metadata::PlayingItem::with_subs(before.to_vec());
    let Some(PreviousSubtitle::Track(prev)) = previous_tracks(&playing, 0, 2, false).subtitle else {
        panic!("a track was on");
    };
    let next = [worded(1, "eng", "srt", "English"), worded(2, "chi", "dvb_teletext", "Chinese"), worded(3, "chi", "srt", "Other")];
    assert_eq!(rank_stream_type(&prev, &next, |s| s.codec == "srt"), Some(3));
}

/// Off is carried only when it was somebody's choice.
#[test]
fn subtitles_the_rule_left_off_are_not_carried() {
    let playing = crate::metadata::PlayingItem::with_subs(vec![worded(1, "eng", "srt", "English")]);
    assert_eq!(previous_tracks(&playing, 0, 0, false).subtitle, None);
    assert_eq!(previous_tracks(&playing, 0, 0, true).subtitle, Some(PreviousSubtitle::Off));
}

/// **A remembered track is the server's default that its own rule does not give.** The rule's answer
/// is left to this client, whose "Prefer external subtitles" still moves it.
#[test]
fn a_remembered_track_is_told_from_the_rules_own_answer() {
    let file = crate::metadata::Stream { external: true, key: "/s".into(), ..worded(1, "eng", "srt", "") };
    let marked = |s: crate::metadata::Stream| crate::metadata::Stream { server_default: true, ..s };
    let own = |id: i64, default: bool| crate::metadata::Stream { default, ..worded(id, "eng", "srt", "") };
    let kept = |subs: Vec<crate::metadata::Stream>, remember: bool| {
        let playing = crate::metadata::PlayingItem::with_subs(subs);
        let prefs = SubtitleLangPrefs { language: None, mode: SubtitleMode::Default, prefer_external: true };
        keep_tracks(None, Default::default(), &playing, (remember, remember), AudioLangPrefs::default(), prefs, |_| true)
            .subtitle
    };
    // A file comes first in the server's rule, so its default on a flagged track is remembered.
    assert_eq!(kept(vec![file.clone(), marked(own(2, true))], true), Some(2), "a file comes first for the server");
    assert_eq!(kept(vec![marked(file.clone()), own(2, true)], true), None, "the rule's answer");
    assert_eq!(kept(vec![own(2, true), marked(own(3, false))], true), Some(3));
    assert_eq!(kept(vec![own(2, true), marked(own(3, false))], false), None, "the setting is off");
    let off = crate::metadata::Stream { server_off: true, ..own(2, true) };
    assert_eq!(kept(vec![off.clone()], true), Some(0));
    assert_eq!(kept(vec![off], false), None);
    let undrawable = crate::metadata::Stream { codec: "dvb_teletext".into(), ..marked(own(3, false)) };
    assert_eq!(kept(vec![own(2, true), undrawable], true), None, "the usual rule decides");
}

/// The same for audio, with the server's order: preferred language, default.
#[test]
fn a_remembered_audio_track_is_told_from_the_rules_own_answer() {
    let mut playing = crate::metadata::PlayingItem::with_subs(Vec::new());
    let kept = |playing: &crate::metadata::PlayingItem, usable: bool| {
        keep_tracks(None, Default::default(), playing, (true, true),
            AudioLangPrefs { language: Some("jpn"), prefer_default: false }, SubtitleLangPrefs::default(), move |_| usable)
            .audio
    };
    playing.audio = vec![worded(1, "eng", "ac3", ""), worded(2, "jpn", "ac3", "")];
    playing.audio[1].server_default = true;
    assert_eq!(kept(&playing, true), None, "the preference's own answer");
    playing.audio[1].server_default = false;
    playing.audio[0].server_default = true;
    assert_eq!(kept(&playing, true), Some(1));
    assert_eq!(kept(&playing, false), None, "a forced direct play cannot take it");
}
