//! Retained-view prose for the existing Library status surface.
use std::ffi::{CStr, CString};
use super::*;
use crate::appkit::unread;
use crate::ui::widgets::{StatusKind, StatusOverlay, StatusTiles};

impl LibraryScreen {
    pub(super) fn status_overlay<'a, H: LibraryLike>(&self, cx: &Cx<'_, H>, caption: &'a CStr, reason: Option<&'a CStr>) -> StatusOverlay<'a> {
        let kind = match self.readout {
            Readout::Failed => StatusKind::Failed, Readout::Loading => StatusKind::Working,
            Readout::Empty | Readout::Grid => StatusKind::Empty,
        };
        // With shelves above it the listing is one part of the page, and is read out in its own place.
        // Without, a failed source fills the page under the live chrome, on the lines Home's and the
        // sign-in failure's stand on; loading and the empty answer keep the content region.
        let part = self.part_tiles();
        let overlay = StatusOverlay::new(self.status_frame(), caption, kind);
        let mut overlay = match part {
            Some(tiles) => overlay.block(unread::GLYPH, tiles),
            None => overlay.page(unread::GLYPH),
        }.phase(self.wait.ms())
            .focused(self.status_elem().is_some_and(|elem| cx.focus.current == Some(self.key(elem))));
        // The tab strip (`draw_library_controls`) stays live above a failed section's read-out —
        // a section failing is not the app failing — so the glyph is told where that chrome's
        // bottom edge is, and would shrink to clear it if the strip ever reached the natural box
        // (`glyph_ceiling`'s own doc). At the current anchor it never does; the ceiling is a guard. `self.libraries` empty is exactly the condition `draw_library_controls` itself
        // uses to skip drawing the strip at all.
        if !self.libraries.is_empty() {
            overlay = overlay.glyph_ceiling(layout::LIBRARY_ROW_Y + StatusOverlay::CTRL_H);
        }
        if let Some(reason) = reason.filter(|_| part.is_none()) { overlay = overlay.reason(reason); }
        match self.status_elem() {
            Some(RETRY) => overlay = overlay.action(nj_platform::i18n::msg::browse_action_retry_c()),
            Some(_) => overlay = overlay.action(nj_platform::i18n::msg::browse_library_clear_filters_c()),
            None => {}
        }
        overlay
    }

    /// The listing is on its way, or could not be read, on a page that has shelves to show.
    pub(super) fn listing_is_a_part(&self) -> bool {
        !self.shelves.is_empty() && self.section.is_some() && self.wanted_kind.is_none()
            && matches!(self.readout, Readout::Loading | Readout::Failed)
    }

    /// The first row of the wall, for the frames that stand in for it.
    fn part_tiles(&self) -> Option<StatusTiles> {
        let style = self.layout.style();
        let first = Rect::new(style.margin_x, CONTENT_TOP + self.layout.grid_top() - self.scroll.pos, style.w, style.h);
        self.listing_is_a_part().then(|| StatusTiles::row(first, style.gap(), self.layout.cols()))
    }

    /// The read-out's one control: *Try again* on a failed source, *Clear filters* on a listing the
    /// filters emptied.
    pub(super) fn status_elem(&self) -> Option<u32> {
        match self.readout {
            Readout::Failed => Some(RETRY),
            Readout::Empty if self.filtered && self.wanted_kind.is_none() => Some(CLEAR_EMPTY),
            _ => None,
        }
    }

    pub(super) fn status_rect<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> Option<Rect> {
        self.status_elem()?;
        let (caption, reason) = self.status_text(cx);
        self.status_overlay(cx, &caption, reason.as_deref()).action_frame_measured(cx.measure)
    }

    /// The current source did not answer, in one line.
    pub(super) fn failed_caption<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> String {
        let source = H::directory(cx).source().map(|(_, source)| source);
        let name = source.map(|source| source.name.as_str()).filter(|name| !name.is_empty()).unwrap_or(nj_platform::i18n::msg::browse_library_server());
        // Your own server is "your Plex server", the words Home uses for the same fault;
        // a borrowed one is named, since "your" would be untrue of it.
        match source.map(|source| source.handle.as_str()).filter(|owner| !owner.is_empty()) {
            None => nj_platform::i18n::msg::browse_home_failed().to_string(),
            Some(_) => nj_platform::i18n::msg::browse_library_unreachable(name),
        }
    }

    pub(super) fn status_text<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> (CString, Option<CString>) {
        let directory = H::directory(cx);
        let listing = H::listing(cx);
        let (caption, reason) = match self.readout {
            Readout::Failed => {
                let owner = directory.source().map(|(_, source)| source.handle.as_str()).filter(|owner| !owner.is_empty());
                let caption = self.failed_caption(cx);
                let reason = owner.map(|owner| nj_platform::i18n::msg::browse_library_shared_unreachable(owner))
                    .or_else(|| directory.source().and_then(|&(sid, _)| unread::check(sid)).map(|check| check.to_string_lossy().into_owned()));
                (caption, reason)
            }
            Readout::Empty => {
                let caption = if self.wanted_kind.is_some() { nj_platform::i18n::msg::browse_library_no_matches().into() }
                    else if directory.sections().is_empty() { nj_platform::i18n::msg::browse_library_empty().into() }
                    else if listing.unwatched() || crate::browse::FilterDim::ALL.iter().any(|&dim| listing.chosen(dim).is_some()) { nj_platform::i18n::msg::browse_library_no_matches().into() }
                    else if let Some(section) = directory.current().and_then(|i| directory.sections().get(i)) {
                        listing.library_type().empty_readout(section.kind, &section.row.title)
                    } else { nj_platform::i18n::msg::browse_library_no_matches().into() };
                (caption, None)
            }
            Readout::Loading => (nj_platform::i18n::msg::browse_library_loading().into(), None),
            Readout::Grid => (String::new(), None),
        };
        (CString::new(caption).unwrap_or_default(), reason.map(|reason| CString::new(reason).unwrap_or_default()))
    }

    /// What stands under the last row of a listing that goes on: a spinner while it is read, the
    /// page's own failure line while a failed read waits for its retry (which needs no key).
    pub(super) fn more_status<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> Option<(Rect, StatusKind)> {
        let (_, h) = self.layout.more_band()?;
        let top = self.pair.detail.wall(cx.focus.current, 1.0).row_top(self.layout.rows);
        let kind = if H::listing(cx).fetch() == SecFetch::Failed { StatusKind::Failed } else { StatusKind::Working };
        Some((Rect::new(MARGIN_X, top, self.layout.right() - MARGIN_X, h), kind))
    }

    pub(super) fn status_frame(&self) -> Rect {
        // Under shelves, an empty answer stands in its own document band below the heading row
        // (`Layout::empty_band`) and scrolls with it; the fixed region would put it on a shelf.
        if let Some((top, h)) = self.layout.empty_band().filter(|_| self.layout.shelves > 0) {
            return Rect::new(MARGIN_X, CONTENT_TOP + top - self.scroll.pos, SCR_W - 2.0 * MARGIN_X, h);
        }
        // The legacy readout occupies the fixed content region, inside the overscan frame.
        const STATUS_TOP: f32 = 232.0;
        Rect::new(MARGIN_X, STATUS_TOP, SCR_W - 2.0 * MARGIN_X,
            SCR_H - STATUS_TOP - crate::ui::consts::MARGIN_Y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("status_contract_tests.rs");
}
