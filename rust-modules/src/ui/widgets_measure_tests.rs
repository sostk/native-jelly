//! Pure text-measurement paths that bypass SDL2_ttf: diagnostic field wrapping and `StatusOverlay`/`Button` measured layout.

use super::*;
use nj_machine::machine::Measure;
#[allow(unused_imports)]
use super::test_support::*;

/// Diagnostics are support evidence: the right edge may never turn an unfamiliar opaque token
/// into a plausible-looking prefix. Unit tests have no SDL_ttf, so this specifically grades
/// the conservative fallback used by the schema/height tests.
#[test]
fn diagnostic_wrapping_preserves_even_one_oversized_word() {
    let value = "abcdefghijklmnopqrstuvwxyz";
    let width = FIELD_KEY_W + theme::space::SM + 4.0 * VAL_AVG_ADVANCE;
    let lines = value_lines(value, width);
    assert!(lines.len() > 1, "the token did not wrap: {lines:?}");
    assert!(
        lines.iter().all(|line| line.chars().count() <= 4),
        "a line escaped its frame: {lines:?}"
    );
    assert_eq!(
        lines.concat(),
        value,
        "wrapping dropped or changed evidence"
    );
}

#[test]
fn diagnostic_wrapping_preserves_bounded_sentences() {
    let value = "conservative horizon 116 s · risk 4%";
    let width = FIELD_KEY_W + theme::space::SM + 12.0 * VAL_AVG_ADVANCE;
    let lines = value_lines(value, width);
    assert_eq!(
        lines.join(" "),
        value,
        "wrapping dropped or changed evidence"
    );
    assert!(
        lines.iter().all(|line| line.chars().count() <= 12),
        "a line escaped its frame: {lines:?}"
    );
}

#[test]
fn measured_status_action_uses_shared_button_width_height_and_reason_spacing() {
    let frame = Rect::new(100.0, 200.0, 600.0, 500.0);
    let plain = StatusOverlay::new(frame, c"Unavailable", StatusKind::Failed).action(c"Try again");
    let action = plain.action_frame_measured(&StatusMetrics).unwrap();
    assert_eq!(action.w, 96.0 + BTN_PILL_AIR);
    assert_eq!(action.h, StatusOverlay::CTRL_H);
    assert_eq!(action.cx(), frame.cx());
    // A bounded Failed read-out centres its TITLE-rung verdict band (52) on the frame.
    assert_eq!(action.y, frame.cy() + 26.0 + theme::space::LG);
    let explained = plain.reason(c"Shared source");
    let shifted = explained.action_frame_measured(&StatusMetrics).unwrap();
    // …and its reason is the design system's two-line BODY slot: one pitch plus one line box.
    let slot = theme::size::BODY as f32 * 1.32 + 40.0;
    assert!((shifted.y - action.y - (theme::space::SM + slot)).abs() < 1e-3);
    let bands = explained.bands_measured(&StatusMetrics);
    let drawn = explained.action_rect(
        Button::pill_w_measured(c"Try again", STATUS_CAP_SZ, false, false, &StatusMetrics), &bands);
    assert_eq!((drawn.x, drawn.y, drawn.w, drawn.h), (shifted.x, shifted.y, shifted.w, shifted.h));
    // A Working read-out keeps its one-line CAPTION reason under a BODY verdict.
    let working = StatusOverlay::new(frame, c"Loading", StatusKind::Working).action(c"Try again");
    let w0 = working.action_frame_measured(&StatusMetrics).unwrap();
    let w1 = working.reason(c"Slow").action_frame_measured(&StatusMetrics).unwrap();
    assert_eq!(w1.y - w0.y, theme::space::SM + 28.0);
}

/// **A failed read-out never scolds** — the design system's `StatusOverlay` contract ("the app
/// does not scold"): its verdict is bold `size::TITLE` in `TEXT_PRIMARY` and its reason regular
/// `size::BODY` in `TEXT_SECONDARY`. No kind's verdict or reason is ever the danger/red token.
#[test]
fn a_failed_status_verdict_is_never_the_danger_token() {
    assert_eq!(
        StatusOverlay::verdict_face(StatusKind::Failed),
        (theme::size::TITLE, true, theme::TEXT_PRIMARY)
    );
    assert_eq!(StatusOverlay::reason_face(StatusKind::Failed), (theme::size::BODY, theme::TEXT_SECONDARY));
    for kind in [StatusKind::Working, StatusKind::Failed, StatusKind::Empty] {
        let (_, _, ink) = StatusOverlay::verdict_face(kind);
        let (_, reason) = StatusOverlay::reason_face(kind);
        for c in [ink, reason] {
            assert_ne!(c, theme::DANGER, "{kind:?}");
        }
    }
    assert_eq!(StatusOverlay::verdict_face(StatusKind::Empty).2, theme::TEXT_TERTIARY);
    assert_eq!(StatusOverlay::verdict_face(StatusKind::Working).2, theme::TEXT_SECONDARY);
}

/// A PAGE-placed Failed read-out hangs its verdict from `FULL_ANCHOR_TOP` in screen space whatever frame the caller held, and stacks the reason and the row
/// under it — the row `space::LG` under the reason's two-line slot, or under the verdict when there
/// is no reason — centred on the panel. A bounded one and a Working one still centre in their
/// frame, and `.page()` leaves a Working or Empty read-out alone.
#[test]
fn a_full_frame_failed_readout_hangs_from_the_top_anchor() {
    let content = Rect::new(96.0, 232.0, 1728.0, 848.0);
    let mut rows = Vec::new();
    for frame in [Rect::FULL, content] {
        for reason in [None, Some(c"Why")] {
            let mut full = StatusOverlay::new(frame, c"Couldn't sign in", StatusKind::Failed).action(c"Try again");
            if let Some(r) = reason {
                full = full.reason(r);
            }
            let full = full.page(crate::ui::icons::Icon::ClockBadgeAlert);
            let bands = full.bands_measured(&StatusMetrics);
            assert_eq!(bands.cap.y, StatusOverlay::FULL_ANCHOR_TOP);
            let copy_bottom = bands.reason.map_or(bands.cap.y + bands.cap.h, |r| r.y + r.h);
            let row = full.action_frame_measured(&StatusMetrics).unwrap();
            assert_eq!(row.y, copy_bottom + theme::space::LG, "the row stacks under the copy");
            assert_eq!(row.cx(), Rect::FULL.cx(), "centred on the panel, not the frame");
            rows.push((reason.is_some(), row.y));
        }
    }
    // The same copy shape stands on the same row line whichever frame the caller held.
    assert_eq!(rows[0], rows[2]);
    assert_eq!(rows[1], rows[3]);
    // A full frame alone no longer decides it: the caller says `.page()`.
    let bounded = Rect::new(100.0, 200.0, 600.0, 500.0);
    let b = StatusOverlay::new(bounded, c"Failed", StatusKind::Failed).bands_measured(&StatusMetrics);
    assert_eq!(b.cap.y, bounded.cy() - 26.0);
    // `.page()`'s glyph only ever activates for `StatusKind::Failed`, so `Working`/`Empty` here
    // measure identically for any `Icon` argument.
    let w = StatusOverlay::new(Rect::FULL, c"Loading", StatusKind::Working)
        .page(crate::ui::icons::Icon::ClockBadgeAlert).bands_measured(&StatusMetrics);
    assert_eq!(w.cap.y, Rect::FULL.cy() + theme::space::XS);
    let e = StatusOverlay::new(bounded, c"Nothing", StatusKind::Empty).page(crate::ui::icons::Icon::ClockBadgeAlert);
    assert_eq!((e.page, e.frame.y), (false, bounded.y), "an Empty answer keeps its frame");
}

/// The glyph a page-placed `Failed` read-out draws above its verdict (spec "1A") sits
/// exactly [`StatusOverlay::GLYPH_GAP`] above [`StatusOverlay::FULL_ANCHOR_TOP`], centred on the
/// PANEL (`Rect::FULL`), never the caller's frame — same rule as the verdict/row centring above.
/// A non-`Failed` kind, and a `Failed` one that never called `.page()`, draw no glyph at all.
#[test]
fn the_page_glyph_hangs_above_the_anchor_and_only_a_page_placed_failure_draws_one() {
    let want = Rect::new(912.0, 368.0, 96.0, 96.0);
    let content = Rect::new(96.0, 232.0, 1728.0, 848.0);
    for frame in [Rect::FULL, content] {
        let o = StatusOverlay::new(frame, c"Couldn't sign in", StatusKind::Failed)
            .page(crate::ui::icons::Icon::ClockBadgeAlert);
        assert_eq!(
            (o.glyph_frame().unwrap().x, o.glyph_frame().unwrap().y, o.glyph_frame().unwrap().w, o.glyph_frame().unwrap().h),
            (want.x, want.y, want.w, want.h),
            "frame={frame:?} — the glyph box ignores the caller's frame, like the verdict does"
        );
    }
    // A bounded (non-page) Failed read-out never called `.page()`, so it draws no glyph.
    let bounded = StatusOverlay::new(content, c"Failed", StatusKind::Failed);
    assert!(bounded.glyph_frame().is_none(), "only .page() places a glyph");
    // Working/Empty read-outs never draw a glyph even when page-placed.
    let working = StatusOverlay::new(Rect::FULL, c"Loading", StatusKind::Working)
        .page(crate::ui::icons::Icon::ClockBadgeAlert);
    assert!(working.glyph_frame().is_none(), "Working carries no glyph");
}

/// **`glyph_ceiling`'s scale-down and omit thresholds** (`StatusOverlay::glyph_rect`, added for
/// the Library's tab-strip collision): a ceiling that leaves room for the natural
/// `GLYPH_GAP+GLYPH_SIZE` span is a no-op; a tighter one shrinks `gap` and `size` by the SAME
/// factor, quantizing `size` DOWN to a whole pixel (so `icons.rs` rasterizes it 1:1 rather than
/// rescaling a fractional-sized texture) so the box's top edge lands `GLYPH_CEILING_MARGIN`
/// below the ceiling OR UP TO ONE PIXEL FARTHER (the quantization's own slack; never nearer —
/// flooring `size` alone only ever gives the ceiling more clearance) and `FULL_ANCHOR_TOP` never
/// moves; below `GLYPH_MIN_SIZE` the glyph is omitted rather than drawn as a shrunk thumbnail.
#[test]
fn glyph_ceiling_scales_the_glyph_down_and_omits_it_below_the_minimum_size() {
    let icon = crate::ui::icons::Icon::ClockBadgeAlert;
    let natural_top = StatusOverlay::FULL_ANCHOR_TOP - StatusOverlay::GLYPH_GAP - StatusOverlay::GLYPH_SIZE;

    // A ceiling far above the natural glyph box has no effect at all.
    let far = StatusOverlay::new(Rect::FULL, c"Failed", StatusKind::Failed).page(icon).glyph_ceiling(natural_top - 66.0);
    let rect = far.glyph_frame().expect("a distant ceiling must not omit the glyph");
    assert_eq!((rect.y, rect.h), (natural_top, StatusOverlay::GLYPH_SIZE), "no shrink when there is room");

    // A tight-but-survivable ceiling (38px into the natural box) shrinks the box just enough to clear it, keeping the
    // gap/size proportion and never moving the verdict.
    let ceiling = natural_top + 38.0;
    let tight = StatusOverlay::new(Rect::FULL, c"Failed", StatusKind::Failed).page(icon).glyph_ceiling(ceiling);
    let rect = tight.glyph_frame().expect("this ceiling leaves enough room for a shrunk glyph");
    assert!(rect.h < StatusOverlay::GLYPH_SIZE, "a tight ceiling must actually shrink the box");
    assert!(rect.h >= StatusOverlay::GLYPH_MIN_SIZE, "must not shrink below the omit floor and still draw");
    // `size` is quantized down to a whole pixel, so the top edge lands the margin below the
    // ceiling OR UP TO ONE PIXEL FARTHER — never nearer, since a smaller `size` alone only
    // widens the gap to the ceiling.
    let want_top = ceiling + StatusOverlay::GLYPH_CEILING_MARGIN;
    assert!(rect.y >= want_top - 0.01 && rect.y < want_top + 1.0,
        "the shrunk box's top edge must land at (or up to 1px past) the margin below the ceiling, \
         y={} ceiling+margin={want_top}", rect.y);
    assert_eq!(rect.w.fract(), 0.0, "the quantized size must be a whole pixel, w={}", rect.w);
    let natural_ratio = StatusOverlay::GLYPH_SIZE / StatusOverlay::GLYPH_GAP;
    let shrunk_gap = StatusOverlay::FULL_ANCHOR_TOP - StatusOverlay::GLYPH_CEILING_MARGIN - ceiling - rect.h;
    // A looser bound than the other checks: quantizing `size` down to a whole pixel
    // perturbs the size/gap ratio by up to size's own
    // rounding error relative to gap, a few percent at this scale — still "kept together", not
    // independently shrunk.
    assert!((rect.h / shrunk_gap - natural_ratio).abs() < 0.1, "size and gap must shrink together, keeping proportion");
    assert!(rect.y + rect.h <= StatusOverlay::FULL_ANCHOR_TOP - StatusOverlay::GLYPH_CEILING_MARGIN.min(StatusOverlay::GLYPH_GAP),
        "the shrunk box must still sit above the verdict's anchor");
    assert_eq!(tight.bands_measured(&StatusMetrics).cap.y, StatusOverlay::FULL_ANCHOR_TOP, "the verdict never moves for a ceiling");

    // A ceiling tight enough that the scaled size would fall below `GLYPH_MIN_SIZE` omits the
    // glyph entirely rather than draw a blurry thumbnail.
    let tiny = StatusOverlay::new(Rect::FULL, c"Failed", StatusKind::Failed).page(icon).glyph_ceiling(natural_top + 94.0);
    assert!(tiny.glyph_frame().is_none(), "a ceiling this tight must omit the glyph rather than shrink it further");
}

/// A shrunk glyph is a whole number of pixels, the size the rasterizer makes it at, or its texture
/// would be rescaled and go soft.
#[test]
fn the_librarys_real_ceiling_shrinks_the_glyph_to_a_size_that_rasterizes_1to1() {
    let icon = crate::ui::icons::Icon::ServerBadgeMinus;
    let natural_top = StatusOverlay::FULL_ANCHOR_TOP - StatusOverlay::GLYPH_GAP - StatusOverlay::GLYPH_SIZE;
    let ceiling = natural_top + 38.0;
    let overlay = StatusOverlay::new(Rect::FULL, c"Can\u{2019}t reach your Plex server", StatusKind::Failed)
        .page(icon).glyph_ceiling(ceiling);
    let rect = overlay.glyph_frame().expect("this ceiling leaves room for a shrunk glyph");
    let size = rect.w;
    assert_eq!(size, size.trunc(), "the glyph box's side must be a whole pixel, got {size}");
    let size_px = size as i32;
    assert_eq!(size_px, crate::ui::icons::icon_raster_px(size_px),
        "the box's size must equal what the rasterizer clamps THAT size to — otherwise the \
         texture and the draw rect disagree and the icon is rescaled");
}

/// A read-out that offers two things to press lays them out as ONE centred run, `CTRL_GAP`
/// apart, on the lone action's own row — and the primary is still slot 0.
#[test]
fn measured_status_row_centres_every_pill_on_the_primarys_row() {
    let frame = Rect::new(100.0, 200.0, 600.0, 500.0);
    let lone = StatusOverlay::new(frame, c"Failed", StatusKind::Failed).action(c"Try again");
    let one = lone.action_frame_measured(&StatusMetrics).unwrap();
    let row = StatusOverlay::new(frame, c"Failed", StatusKind::Failed)
        .action(c"Try again")
        .secondary(Some(c"Details"));
    let [a, b] = row.action_frames_measured(&StatusMetrics);
    let (a, b) = (a.unwrap(), b.unwrap());
    let w = 96.0 + BTN_PILL_AIR;
    assert_eq!((a.w, b.w), (w, w));
    assert_eq!((a.y, b.y), (one.y, one.y), "the row is the lone action's row");
    assert_eq!(b.x - (a.x + a.w), CTRL_GAP);
    assert!(((a.x + b.x + b.w) * 0.5 - frame.cx()).abs() < 0.001, "the row is centred");
    // A secondary does not exist without a primary.
    let orphan = StatusOverlay::new(frame, c"Failed", StatusKind::Failed).secondary(Some(c"Details"));
    assert!(orphan.action_frames_measured(&StatusMetrics).iter().all(Option::is_none));
}

/// The one quiet line sits `space::MD` under the row, in the row's place when there is none, and
/// cannot move the row.
#[test]
fn measured_status_note_sits_under_the_row() {
    let frame = Rect::new(100.0, 200.0, 600.0, 500.0);
    let plain = StatusOverlay::new(frame, c"Failed", StatusKind::Failed).action(c"Try again");
    let noted = StatusOverlay::new(frame, c"Failed", StatusKind::Failed)
        .action(c"Try again")
        .note(Some(c"Report sent"));
    let row = noted.action_frame_measured(&StatusMetrics).unwrap();
    let lone = plain.action_frame_measured(&StatusMetrics).unwrap();
    assert_eq!((row.x, row.y, row.w, row.h), (lone.x, lone.y, lone.w, lone.h));
    let bands = noted.bands_measured(&StatusMetrics);
    let band = noted.note_band(&bands, &StatusMetrics).unwrap();
    assert_eq!(band.y, row.y + row.h + theme::space::MD);
    assert!(plain.note_band(&bands, &StatusMetrics).is_none());
    let bare = StatusOverlay::new(frame, c"Failed", StatusKind::Failed).note(Some(c"Report sent"));
    let bb = bare.bands_measured(&StatusMetrics);
    assert_eq!(bare.note_band(&bb, &StatusMetrics).unwrap().y, bb.action_y);
}

/// A note on its way carries an inline spinner in a leading gutter, and the PAIR is centred: the
/// text starts one gutter after the group's left edge, and the group is as far from the band's
/// left as its end is from the band's right.
#[test]
fn a_busy_note_centres_its_spinner_and_text_as_one_group() {
    let band = Rect::new(100.0, 400.0, 600.0, 28.0);
    let (gutter_x, text) = StatusOverlay::busy_note_split(band, 200.0);
    assert_eq!(text.x - gutter_x, Spinner::inline_gutter());
    assert_eq!((text.y, text.w, text.h), (band.y, 200.0, band.h));
    assert!((gutter_x - band.x - (band.x + band.w - (text.x + text.w))).abs() < 1e-3, "centred as one group");
    let ring = Spinner::leading(gutter_x, band.cy());
    assert_eq!(ring.r, Spinner::R_INLINE);
    assert!((ring.cx - ring.r - ring.dot_r - gutter_x).abs() < 1e-3, "the ring's dots start at the gutter's edge");
    assert!(ring.cx + ring.r + ring.dot_r + theme::space::XS <= text.x + 1e-3, "the ring never touches the text");
    let o = StatusOverlay::new(band, c"Failed", StatusKind::Failed).note(Some(c"Sending")).note_busy(true);
    assert!(o.note_busy);
    // A busy note is one line tall, whatever it says.
    let b = o.bands_measured(&StatusMetrics);
    assert_eq!(o.note_band(&b, &StatusMetrics).unwrap().h, o.note_view(c"").line_h());
}

#[test]
fn measured_status_without_action_does_not_consult_metrics() {
    struct Unused;
    impl nj_machine::machine::Measure for Unused {
        fn width(&self, _: &core::ffi::CStr, _: i32, _: bool) -> f32 { panic!("no action") }
        fn cap_h(&self, _: i32) -> f32 { panic!("no action") }
        fn line_h(&self, _: i32) -> f32 { panic!("no action") }
    }
    assert!(StatusOverlay::new(Rect::FULL, c"Empty", StatusKind::Empty)
        .action_frame_measured(&Unused).is_none());
}

#[test]
fn measured_button_preserves_both_accessory_slots() {
    let plain = Button::pill_w_measured(c"Try again", STATUS_CAP_SZ, false, false, &StatusMetrics);
    let slot = STATUS_CAP_SZ as f32 * BTN_ICON_RATIO + BTN_ICON_GAP;
    for (leading, trailing) in [(true, false), (false, true), (true, true)] {
        let width = Button::pill_w_measured(c"Try again", STATUS_CAP_SZ, leading, trailing, &StatusMetrics);
        assert!((width - plain - slot * (u8::from(leading) + u8::from(trailing)) as f32).abs() < 0.001);
    }
}

#[test]
fn localized_key_hints_allow_reordered_keys_and_preserve_belarusian() {
    let (before, after) = key_hint_parts("Каб вярнуцца, націсніце \u{fffc}");
    assert_eq!(before.to_str().unwrap(), "Каб вярнуцца, націсніце ");
    assert!(after.is_empty());
    let (before, after) = key_hint_parts("\u{fffc} — вярнуцца ў бібліятэку");
    assert!(before.is_empty());
    assert_eq!(after.to_str().unwrap(), " — вярнуцца ў бібліятэку");
}

#[test]
fn localized_key_hint_omits_spacing_for_an_empty_sentence_run() {
    let measure = crate::ui::fixture::FixtureMeasure;
    let key_only = KeyHint::translated("\u{fffc}".into(), c"BACK");
    assert_eq!(key_only.width(&measure), key_cap_w(CapFace::Label(c"BACK"), &measure));
    let before = KeyHint::translated("Return \u{fffc}".into(), c"BACK");
    let after = KeyHint::translated("\u{fffc} Return".into(), c"BACK");
    assert_eq!(before.width(&measure), after.width(&measure));
    assert_eq!(before.width(&measure), key_only.width(&measure)
        + measure.width_str("Return ", theme::size::CAPTION, false));
}

#[test]
fn translated_tab_width_uses_glyph_advance_instead_of_character_count() {
    struct GlyphMetrics;
    impl nj_machine::machine::Measure for GlyphMetrics {
        fn width(&self, text: &core::ffi::CStr, _: i32, _: bool) -> f32 {
            text.to_str().unwrap().chars().map(|c| if c.is_ascii() { 7.0 } else { 23.0 }).sum()
        }
        fn cap_h(&self, _: i32) -> f32 { unreachable!() }
        fn line_h(&self, _: i32) -> f32 { unreachable!() }
    }
    let latin = TabPill::width_measured("Info", theme::size::BODY, &GlyphMetrics);
    let cyrillic = TabPill::width_measured("Інфа", theme::size::BODY, &GlyphMetrics);
    assert!(cyrillic > latin, "equal character counts need different glyph widths");
    assert_eq!(cyrillic, 4.0 * 23.0 + 44.0);
}

#[test]
fn translated_key_hint_preserves_catalog_whitespace_and_punctuation() {
    for message in [
        "Press \u{fffc} to return",
        "Pulsa \u{fffc} para volver",
        "Націсніце \u{fffc}, каб вярнуцца",
        "\u{fffc}, каб вярнуцца",
        "Націсніце \u{fffc}",
        "Да\u{a0}\u{fffc}\u{a0}пасля",
    ] {
        let (pre, post) = key_hint_parts(message);
        let joined = format!("{}{}", pre.to_str().unwrap(), post.to_str().unwrap());
        assert_eq!(joined, message.replace('\u{fffc}', ""));
    }
}

#[test]
fn translated_key_hint_layout_attaches_punctuation_and_measures_word_spaces() {
    let measure = crate::ui::fixture::FixtureMeasure;
    let hint = KeyHint::translated("Націсніце \u{fffc}, каб вярнуцца".into(), c"BACK");
    let layout = hint.layout(&measure);
    let cap = key_cap_w(CapFace::Label(c"BACK"), &measure);
    assert!(matches!(hint.key, CapFace::Label(label) if label == c"BACK"));
    assert_eq!(hint.pre.to_str().unwrap(), "Націсніце ");
    assert_eq!(hint.post.to_str().unwrap(), ", каб вярнуцца");
    assert_eq!(layout.key_x, measure.width_str("Націсніце ", theme::size::CAPTION, false));
    assert_eq!(layout.post_x, layout.key_x + cap, "comma must attach to the cap");
    assert_eq!(hint.width(&measure), layout.width, "draw and alignment use one layout");
    assert_eq!(layout.width, layout.post_x + measure.width_str(", каб вярнуцца", theme::size::CAPTION, false));
}

#[test]
fn legacy_key_hint_retains_explicit_fragment_gaps() {
    let measure = crate::ui::fixture::FixtureMeasure;
    let hint = KeyHint::new(c"Press", c"BACK", c"to return");
    let layout = hint.layout(&measure);
    assert_eq!(layout.key_x, measure.width(c"Press", theme::size::CAPTION, false) + KEYCAP_GAP);
    assert_eq!(layout.post_x - layout.key_x, key_cap_w(CapFace::Label(c"BACK"), &measure) + KEYCAP_GAP);
}

#[test]
fn translated_glyph_hint_keeps_the_physical_arrow_and_catalog_punctuation() {
    let measure = crate::ui::fixture::FixtureMeasure;
    let hint = KeyHint::translated_glyph("\u{fffc}, адкрыць".into(), crate::ui::icons::Icon::ChevronUp);
    let layout = hint.layout(&measure);
    assert!(matches!(hint.key, CapFace::Glyph(crate::ui::icons::Icon::ChevronUp)));
    assert_eq!(layout.key_x, 0.0);
    assert_eq!(layout.post_x, key_cap_w(CapFace::Glyph(crate::ui::icons::Icon::ChevronUp), &measure));
    assert_eq!(hint.post.to_str().unwrap(), ", адкрыць");
    assert_eq!(layout.width, layout.post_x + measure.width_str(", адкрыць", theme::size::CAPTION, false));
}

/// **A reason with a `\n` is two forced lines, whatever the name in it weighs.** Line 1 is the
/// text before the break and line 2 the text after, each its own row at the reason's pitch; the
/// slot and therefore the row do not depend on the words. `TextView` alone would join them.
#[test]
fn a_forced_break_reason_is_split_into_at_most_two_lines() {
    let two = "Signed in as alexandra.\nThis Plex account has no server yet.";
    assert_eq!(
        StatusOverlay::reason_segments(two),
        Some(vec!["Signed in as alexandra.", "This Plex account has no server yet."])
    );
    assert_eq!(StatusOverlay::reason_segments("a\n\n b \nc"), Some(vec!["a", "b"]), "at most two, blanks dropped");
    assert_eq!(StatusOverlay::reason_segments("one line"), None);
}

/// **One part of a page keeps its place** from loading to failure: the same tiles, with the words
/// hanging from their top edge. No tile stands under the words, and the far ones are fully there.
#[test]
fn a_part_of_a_page_fails_where_it_was_loading() {
    let icon = crate::ui::icons::Icon::ServerBadgeMinus;
    let tiles = StatusTiles::row(Rect::new(96.0, 769.0, 250.0, 375.0), 30.0, 7);
    let block = |kind| StatusOverlay::new(Rect::FULL, c"Cannot reach it", kind).action(c"Try again").block(icon, tiles);
    let (working, failed, empty) = (block(StatusKind::Working), block(StatusKind::Failed), block(StatusKind::Empty));
    assert_eq!((working.tiles, failed.tiles), (Some(tiles), Some(tiles)));
    assert!(working.glyph_frame().is_none() && empty.glyph_frame().is_none(), "only a failure has a glyph");
    let glyph = failed.glyph_frame().unwrap();
    let verdict = failed.verdict_band_measured(&StatusMetrics);
    let action = failed.action_frame_measured(&StatusMetrics).unwrap();
    assert!(tiles.first.y < glyph.y && glyph.y + glyph.h < verdict.y && verdict.y + verdict.h < action.y);
    assert!(action.y + action.h <= tiles.first.y + 260.0, "the button is in view as soon as the part's head is");
    assert_eq!((glyph.cx(), action.cx()), (Rect::FULL.cx(), Rect::FULL.cx()));
    let half = 300.0;
    let alpha: Vec<f32> = tiles.rects().map(|r| StatusOverlay::tile_alpha(r, Rect::FULL.cx(), half)).collect();
    assert_eq!(alpha.len(), 7, "the row runs to the edge of the screen");
    for (tile, alpha) in tiles.rects().zip(&alpha) {
        let under = tile.x < Rect::FULL.cx() + half && tile.x + tile.w > Rect::FULL.cx() - half;
        assert!(!under || *alpha == 0.0, "a tile at {} stands under the words", tile.x);
    }
    assert_eq!((alpha[0], alpha[6]), (1.0, 1.0));
}

/// Every verdict a page can fail with fits its line on both placements, and the line under a page's
/// verdict fits its slot, in every language.
#[test]
fn every_failure_fits_the_screen_in_every_language() {
    use crate::ui::fit::HEADROOM;
    use nj_base::fontcov::advances::ShippedMeasure;
    use nj_platform::i18n::{language_on_this_thread_for_test, msg, SHIPPED};
    let limit = (crate::ui::consts::SCR_W - 2.0 * crate::ui::consts::MARGIN_X) * HEADROOM;
    let mut out = Vec::new();
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        for line in [msg::browse_home_failed_c(), msg::browse_search_failed_c(), msg::jellyfin_favourites_failed_c(),
            msg::jellyfin_playlist_failed_c(), msg::jellyfin_playlist_denied_c(), msg::jellyfin_livetv_failed_c(),
            msg::browse_collection_unavailable_c()] {
            let wide = ShippedMeasure.width(line, STATUS_FAILED_VERDICT_SZ, true);
            if wide > limit { out.push(format!("{}: {line:?} is {wide:.0} of {limit:.0}", language.tag())); }
        }
        let check = msg::browse_home_failed_check_c();
        if StatusOverlay::failed_reason_truncates(check, &ShippedMeasure, HEADROOM) {
            out.push(format!("{}: {check:?} is cut", language.tag()));
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}

/// The buttons of a read-out's row grow and give way as every row of controls does; a lone one stands still.
#[test]
fn a_row_of_a_read_out_gives_way_to_its_grown_button_and_a_lone_one_does_not_grow() {
    let measure = crate::ui::fixture::FixtureMeasure;
    let mut pop = CtlPop::<STATUS_ROW_MAX>::new();
    for _ in 0..60 { pop.step(Some(1), 1.0 / 60.0); }
    let row = |labels: &[&'static core::ffi::CStr], pops| StatusOverlay::new(Rect::FULL, c"Failed", StatusKind::Failed)
        .row(labels).pops(pops).row_frames_measured(&measure);
    let labels = [c"Try again", c"Change quality", c"Back"];
    let (rest, grown) = (row(&labels, Pops::REST), row(&labels, pop.pops(0.0)));
    assert!((grown[1].unwrap().w - rest[1].unwrap().w * CTRL_FOCUS_SCALE).abs() < 0.1);
    for i in 0..2 {
        let (a, b) = (grown[i].unwrap(), grown[i + 1].unwrap());
        assert!((b.x - a.x - a.w - CTRL_GAP).abs() < 0.01, "{i}");
    }
    assert_eq!(grown[3], None);
    let mut lone = CtlPop::<STATUS_ROW_MAX>::new();
    lone.step(Some(0), 0.1);
    assert_eq!(row(&labels[..1], lone.pops(0.0)), row(&labels[..1], Pops::REST));
}
