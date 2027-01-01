//! The strings sent to the real HUD draw, measured with the shipped font advances.
use super::*;
use nj_machine::machine::Measure;
use crate::ui::draw_census::{capture_runs, TextRun};
use crate::ui::marquee::Clock;

const FM: crate::ui::fixture::FixtureMeasure = crate::ui::fixture::FixtureMeasure;

fn runs(kicker: Kicker, title: &std::ffi::CStr, right: f32, measure: &dyn Measure, paused: bool, clock: &Clock) -> Vec<TextRun> {
    capture_runs(|| draw_player_title(Painter::recording(), kicker, title.as_ptr(), right, measure, paused, clock, false))
}

#[test]
fn long_hud_titles_fit_before_the_control_row() {
    let measure = &nj_base::fontcov::advances::ShippedMeasure;
    let long = CString::new("An extraordinarily long episode — Über den Wolken — ".repeat(20)).unwrap();
    for language in nj_platform::i18n::SHIPPED {
        let _lang = nj_platform::i18n::language_on_this_thread_for_test(language);
        let marker = |kind, final_seg| crate::metadata::Marker { kind, start_ms: 1000, end_ms: 2000, final_seg };
        let slots = [ControlSlot::Discs(crate::appkit::player_hud::Controls::NONE),
            ControlSlot::Discs(Controls::for_item(true, false, true, false)),
            slot_for(Some(marker(crate::metadata::MarkerKind::Intro, false)), false, crate::route::NextEpisodeMode::Countdown),
            slot_for(Some(marker(crate::metadata::MarkerKind::Credits, true)), true, crate::route::NextEpisodeMode::Countdown)];
        for slot in slots {
            let mut row = TransportRow::new();
            for focused in 0..slot.items() {
                for _ in 0..30 {
                    row.pop.step(Some(focused as usize), 1.0 / 60.0);
                    let right = title_right(slot, &row, measure);
                    for i in 0..slot.items() {
                        let r = slot.item_rect(&row, i, measure).unwrap();
                        assert!(right + theme::space::MD <= r.scaled(row.scale(i)).x + 0.001);
                    }
                    for kicker in [Kicker::Episode(long.as_ptr()), Kicker::Context(long.as_ptr())] {
                        let drawn = runs(kicker, &long, right, measure, false, &row.title_clock);
                        assert_eq!(drawn.len(), 2);
                        for run in drawn {
                            assert!(run.text.ends_with('…'), "{}: {run:?}", language.tag());
                            assert_eq!(run.at.x, SB_X);
                            assert!(measure.width_str(&run.text, run.size, run.bold) <= right - SB_X + 1.0,
                                "{}: HUD text overlaps the control row: {run:?}", language.tag());
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn short_hud_titles_keep_their_position_typography_and_ink() {
    for kicker in [Kicker::Episode(c"S1 · E1 · Pilot".as_ptr()), Kicker::Context(c"Trailer".as_ptr())] {
        let original = capture_runs(|| draw_title(Painter::recording(), kicker, c"Short title".as_ptr()));
        for paused in [false, true] {
            let row = TransportRow::new();
            let bounded = runs(kicker, c"Short title", title_right(ControlSlot::Discs(crate::appkit::player_hud::Controls::NONE), &row, &FM), &FM, paused, &row.title_clock);
            assert_eq!(original, bounded);
        }
    }
}

#[test]
fn paused_title_reveals_once_and_resume_restores_ellipsis() {
    let _serial = nj_base::testlock::serial();
    let row = TransportRow::new();
    let long = c"A very long movie title that should slowly reveal its final words after pausing";
    let right = title_right(ControlSlot::Discs(crate::appkit::player_hud::Controls::NONE), &row, &FM);
    let paint = |paused| runs(Kicker::Context(c"Movie".as_ptr()), long, right, &FM, paused, &row.title_clock);
    assert!(paint(true)[1].text.ends_with('…'));
    nj_machine::idle::frame_begin(2.0);
    let moving = paint(true);
    assert!(moving[1].at.x < SB_X);
    nj_machine::idle::frame_begin(60.0);
    let end = paint(true);
    assert_eq!(end[1].at.x, SB_X - (FM.width(long, HUD_TITLE_SZ, true) - (right - SB_X)));
    assert_eq!(paint(true), end, "the full ending stays visible");
    assert!(paint(false)[1].text.ends_with('…'));
    assert!(paint(true)[1].text.ends_with('…'), "a later pause restarts the reveal");
}

#[test]
fn hidden_titles_restart_and_null_titles_release_the_clock() {
    let _serial = nj_base::testlock::serial();
    let row = TransportRow::new();
    let long = c"A very long movie title that should slowly reveal its final words after pausing";
    let right = title_right(ControlSlot::Discs(crate::appkit::player_hud::Controls::NONE), &row, &FM);
    let paint = || runs(Kicker::Context(c"Movie".as_ptr()), long, right, &FM, true, &row.title_clock);
    paint();
    nj_machine::idle::frame_begin(2.0);
    assert!(paint()[1].at.x < SB_X);
    row.reset_title();
    assert!(paint()[1].text.ends_with('…'));
    nj_machine::idle::frame_begin(2.0);
    capture_runs(|| draw_player_title(Painter::recording(), Kicker::Context(c"Movie".as_ptr()),
        std::ptr::null(), right, &FM, true, &row.title_clock, false));
    assert!(paint()[1].text.ends_with('…'));
}

/// Each logo size is larger than the last for a wordmark, a wide title and a square emblem alike,
/// none is wider than the picture the server sends (so none is stretched), and the largest still
/// leaves the clock's corner and the middle of the picture alone.
#[test]
fn the_logo_sizes_step_up_without_stretching_the_picture() {
    assert!(art_rung(PlayerTitle::Text).is_none());
    // (source, as the 600x240 request box returns it)
    for (w, h) in [(600.0, 120.0), (600.0, 200.0), (240.0, 240.0)] {
        let mut last = 0.0;
        for title in &PlayerTitle::LADDER[1..] {
            let (dw, dh) = crate::ui::hero_logo::fit(art_rung(*title).unwrap(), w, h, ART_MAX_W);
            assert!(dh > last, "{title:?} at {w}x{h}: {dh} after {last}");
            assert!(dw <= w + 0.01 && dh <= h + 0.01, "{title:?} stretches {w}x{h} to {dw}x{dh}");
            assert!(ART_TOP + dh < SCR_H * 0.25, "{title:?} reaches {}", ART_TOP + dh);
            last = dh;
        }
    }
}

/// What stands over the title says what that title is; what is not known is left out rather than made up.
#[test]
fn the_title_block_of_each_kind() {
    use crate::metadata::NowPlaying;
    let block = |now: NowPlaying| {
        let (line, title) = title_block(&now);
        (line.into_string().unwrap(), title.into_string().unwrap())
    };
    let of = |what: What| NowPlaying { what, title: "Title".into(), ..Default::default() };
    let film = |year, rating: &str, minutes: i64| NowPlaying { year, rating: rating.into(), dur_ms: minutes * 60_000, ..of(What::Film) };
    let named = |name: &str| name.to_owned();
    for (now, line, title) in [
        (film(2019, "PG-13", 135), "2019 \u{b7} PG-13 \u{b7} 2h 15m", "Title"),
        (film(2019, "", 45), "2019 \u{b7} NR \u{b7} 45m", "Title"),
        (film(0, "PG", 0), "PG", "Title"),
        (film(0, "", 0), "", "Title"),
        (of(What::Episode { name: named("Pilot"), season: 1, index: 2 }), "S1, E2 \u{b7} Pilot", "Title"),
        (NowPlaying { title: named(""), ..of(What::Episode { name: named("Pilot"), season: 1, index: 2 }) }, "S1, E2 \u{b7} Pilot", "Pilot"),
        (of(What::Extra { name: named("First Look"), trailer: true, of_show: false }), "Trailer", "First Look"),
        (of(What::Extra { name: named("First Look"), trailer: false, of_show: true }), "Extra", "First Look"),
        (of(What::Channel { on_air: None }), "Live TV", "Title"),
        (of(What::Channel { on_air: Some(crate::metadata::Programme { name: named("Test Card Hour"), ..Default::default() }) }), "Live TV \u{b7} Test Card Hour", "Title"),
    ] {
        assert_eq!(block(now.clone()), (line.to_owned(), title.to_owned()), "{now:?}");
    }
}
