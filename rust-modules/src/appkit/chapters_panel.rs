//! In-player Chapters strip: the chapters of what plays as a [card strip](crate::appkit::card_strip)
//! (thumbnail + name + timestamp) over the transport, opened from the HUD's Chapters tab. OK seeks
//! to a chapter's start.
//!
//! Data comes from the PLAYING leaf (`metadata::playing_chapters`, loaded with `?includeChapters=1`
//! on the same fetch the track store already makes), never from `metadata::current()` — the same
//! identity rule `appkit/track_menu.rs` and `appkit/skip_pill.rs` state. Reading `current()` is what made
//! the Chapters tab vanish for every episode started from a show detail page: `current()` is then
//! the SHOW, and a show container carries no `Chapter[]`.
use crate::appkit::card_strip::{CardStripState, StripCard};
use crate::metadata;
use crate::ui::widgets::{Art, PosterMark};

/// The strip as it opens: on the chapter that contains the current playhead.
pub(crate) fn open(meta: metadata::MetadataView<'_>) -> CardStripState {
    let pos_ms = crate::player::playpos_ns() / 1_000_000;
    CardStripState::at(chapters(meta).iter().rposition(|c| c.start_ms <= pos_ms).unwrap_or(0))
}

/// seek target (nanoseconds) for chapter `sel`, or -1 if there is none.
pub(crate) fn seek_ns(meta: metadata::MetadataView<'_>, sel: i32) -> i64 {
    chapters(meta).get(sel.max(0) as usize).map(|c| c.start_ms * 1_000_000).unwrap_or(-1)
}

pub(crate) fn draw(
    strip: &CardStripState,
    ps: &crate::route::PlaybackSession,
    appear: f32,
    measure: &dyn nj_machine::machine::Measure,
    meta: metadata::MetadataView<'_>,
) {
    let chs = chapters(meta);
    let sid = crate::route::item_sid(crate::route::cur_sid(ps)).raw();
    strip.draw(appear, measure, chs.len(), |i| {
        let ch = &chs[i];
        StripCard {
            art: Art::Thumb { sid, key: &ch.thumb, res: (480, 270) },
            title: if ch.title.trim().is_empty() {
                nj_platform::i18n::msg::widgets_chapters_number(ch.index as i64)
            } else {
                ch.title.clone()
            },
            detail: crate::ui::fmt::clock(ch.start_ms),
            marked: false,
            seen: PosterMark::None,
            progress: None,
        }
    });
}

/// the playing leaf's chapters — the ONE read, so within a frame the count, the open, the seek and
/// the draw cannot end up describing different items. ACROSS frames the store can still be replaced
/// (a new play retires it, `route::request_play`), which is why the strip re-clamps its selection.
fn chapters<'a>(meta: metadata::MetadataView<'a>) -> &'a [metadata::Chapter] {
    meta.playing_chapters()
}
/// whether the PLAYING item has chapters — drives showing/hiding the Chapters tab
pub(crate) fn has_chapters(meta: metadata::MetadataView<'_>) -> bool {
    chapter_count(meta) > 0
}
/// how many chapters the PLAYING item has
pub(crate) fn chapter_count(meta: metadata::MetadataView<'_>) -> usize {
    chapters(meta).len()
}
