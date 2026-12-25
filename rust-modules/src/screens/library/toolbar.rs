//! One value-chip model supplies both focus geometry and paint runs.
use std::ffi::{CStr, CString};
use super::*;
use crate::ui::value_chip::ValueChip;

pub(super) struct Chip {
    pub name: &'static CStr,
    pub value: CString,
    pub note: Option<CString>,
}
impl Chip {
    pub fn width(&self, measure: &dyn nj_machine::machine::Measure) -> f32 {
        ValueChip::width(measure, self.name, &self.value, self.note.as_deref())
    }
}

impl LibraryScreen {
    /// The toolbar stands while there is a listing to order or filter, or an empty one to leave. While
    /// the first one is read, and when it could not be, only the heading holds its place.
    pub(super) fn toolbar_shown(&self) -> bool {
        self.layout.grid_head && match self.readout {
            Readout::Grid | Readout::Empty => true,
            Readout::Loading => self.layout.rows > 0 || self.grid_fade.is_swapping(),
            Readout::Failed => false,
        }
    }

    /// Every library lists more than one type ([`crate::browse::LibraryType::offered`]), so TYPE
    /// always leads; FILTER goes while the listed type takes no filters (collections), and CLEAR
    /// follows it while one is on.
    pub(super) fn toolbar_elems(&self) -> &'static [u32] {
        match (self.listed.filters(), self.filtered) {
            (false, _) => &[TYPE, SORT],
            (true, false) => &[TYPE, SORT, FILTER],
            (true, true) => &[TYPE, SORT, FILTER, CLEAR],
        }
    }

    /// The chosen genres and tags, summed up ([`values_label`]), and the Unwatched switch, each as
    /// queued, else as applied.
    fn queued_filters<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> ([Option<String>; 2], bool) {
        let listing = H::listing(cx);
        let queued = self.pending.grid().filter(|(target, _)| target.matches(listing)).map(|(_, action)| action);
        if matches!(queued, Some(GridAction::ClearFilters)) { return ([None, None], false); }
        let dims = crate::browse::FilterDim::ALL.map(|dim| match queued.and_then(GridAction::pick) {
            Some((queued, ids)) if queued == dim => ids.first()
                .and_then(|id| listing.values(dim).iter().find(|entry| &entry.id == id))
                .map(|first| values_label(&first.title, ids.len())),
            _ => listing.chosen(dim).map(|first| values_label(&first.title, listing.picks(dim).len())),
        });
        let unwatched = match queued {
            Some(GridAction::Unwatched { desired }) => *desired,
            _ => listing.unwatched(),
        };
        (dims, unwatched)
    }

    pub(super) fn filters_on<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> bool {
        let (dims, unwatched) = self.queued_filters(cx);
        unwatched || dims.iter().any(Option::is_some)
    }

    pub(super) fn view_section<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> Option<usize> {
        let directory = H::directory(cx);
        self.pending.section().filter(|target| Some(target.epoch) == directory.epoch())
            .map(|target| target.index).or_else(|| match self.wanted_kind {
                Some(kind) => directory.preferred(kind), None => directory.current(),
            })
            .filter(|index| *index < directory.sections().len())
    }

    pub(super) fn library_label<H: LibraryLike>(&self, section: usize, cx: &Cx<'_, H>) -> CString {
        let directory = H::directory(cx);
        let value = if let Some(section) = directory.sections().get(section) {
            let owner = section.sid.and_then(|sid| directory.sources().iter().find(|(id, _)| *id == sid))
                .map(|(_, source)| source.handle.as_str()).unwrap_or("");
            if owner.is_empty() { section.row.title.clone() } else { format!("{} {owner}", section.row.title) }
        } else {
            let total = self.view_section(cx).map(|section| directory.favorite_sections_for(section).count()).unwrap_or(0);
            format!("+{}", total.saturating_sub(self.libraries.len().saturating_sub(1)))
        };
        CString::new(value).unwrap_or_default()
    }

    pub(super) fn library_lays<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> Vec<crate::ui::widgets::StripLay> {
        crate::ui::widgets::strip_layout_measured(
            self.libraries.iter().map(|(_, section)| self.library_label(*section, cx).to_string_lossy().into_owned()),
            MARGIN_X + crate::ui::widgets::STRIP_PAD, crate::ui::theme::size::BODY,
            crate::ui::widgets::STRIP_GAP_WIDE, cx.measure)
    }

    pub(super) fn toolbar_chip<H: LibraryLike>(&self, elem: u32, cx: &Cx<'_, H>) -> Chip {
        let listing = H::listing(cx);
        let queued = self.pending.grid().filter(|(target, _)| target.matches(listing)).map(|(_, action)| action);
        let (name, value) = if elem == TYPE {
            let kind = match queued {
                Some(GridAction::LibraryType(kind)) => *kind,
                _ => listing.library_type(),
            };
            let assorted = listing.id().and_then(|id| H::directory(cx).sections().iter()
                .find(|section| section.sid == Some(id.sid) && section.key == id.section))
                .is_some_and(|section| section.row.assorted);
            (nj_platform::i18n::msg::browse_library_type_c(), kind.menu_title(self.kind, assorted).to_owned())
        } else if elem == SORT {
            let sort = match queued {
                Some(GridAction::Sort { key, .. }) => listing.sorts().iter().find(|sort| &sort.key == key),
                _ => listing.sorts().get(listing.sort_index()),
            };
            (nj_platform::i18n::msg::browse_library_sort_c(), sort.map_or(nj_platform::i18n::msg::browse_library_title(), |sort| sort.title.as_str()).to_owned())
        } else if elem == CLEAR {
            return Chip { name: nj_platform::i18n::msg::browse_library_clear_filters_c(), value: CString::default(), note: None };
        } else {
            let ([genre, tag], unwatched) = self.queued_filters(cx);
            let mut value = filter_value(genre.as_deref(), tag.as_deref(), unwatched);
            if self.filtered {
                // Long server names give way, so the clear control stays on the screen.
                let others: f32 = [TYPE, SORT, CLEAR].iter()
                    .map(|&elem| self.toolbar_chip(elem, cx).width(cx.measure) + crate::ui::widgets::CTRL_GAP).sum();
                let name = nj_platform::i18n::msg::browse_library_filter_c();
                let room = layout::GRID_RIGHT - MARGIN_X - others
                    - ValueChip::width(cx.measure, name, c" · ", None);
                value = nj_gfx::text::elide_by(&value, room, false, |text| CString::new(text)
                    .map_or(0.0, |text| cx.measure.width(&text, crate::ui::theme::size::LABEL, true)));
            }
            (nj_platform::i18n::msg::browse_library_filter_c(), value)
        };
        Chip { name, value: CString::new(format!(" · {value}")).unwrap_or_default(), note: None }
    }

    pub(super) fn toolbar_chip_rect<H: LibraryLike>(&self, elem: u32, cx: &Cx<'_, H>, at: At) -> Rect {
        let x = MARGIN_X + self.toolbar_elems().iter().take_while(|&&key| key != elem)
            .map(|&key| self.toolbar_chip(key, cx).width(cx.measure) + crate::ui::widgets::CTRL_GAP).sum::<f32>();
        let (layout, scroll) = match at {
            At::Drawn => (&self.layout, self.scroll.pos),
            At::SpringTarget => (&self.target_layout, self.scroll_target),
        };
        Rect::new(x, layout.toolbar_y(scroll), self.toolbar_chip(elem, cx).width(cx.measure), layout::CHIP_H)
    }
}

/// A value filter's choice in one line: the first value, and how many more there are.
pub(super) fn values_label(first: &str, count: usize) -> String {
    if count > 1 { format!("{first} +{}", count - 1) } else { first.to_owned() }
}

/// The Filter pill's value: the applied genre, tag and Unwatched, in that order, or "All".
fn filter_value(genre: Option<&str>, tag: Option<&str>, unwatched: bool) -> String {
    let values = match (genre, tag) {
        (Some(genre), Some(tag)) => Some(nj_platform::i18n::msg::browse_library_genre_tag(genre, tag)),
        (value, None) | (None, value) => value.map(str::to_owned),
    };
    match (values, unwatched) {
        (None, false) => nj_platform::i18n::msg::browse_library_all().into(),
        (None, true) => nj_platform::i18n::msg::browse_library_unwatched().into(),
        (Some(values), false) => values,
        (Some(values), true) => nj_platform::i18n::msg::browse_library_genre_unwatched(&values),
    }
}

#[cfg(test)]
mod filter_value_tests {
    use super::filter_value;

    #[test]
    fn the_filter_pill_reads_genre_then_tag_then_unwatched() {
        assert_eq!((super::values_label("Drama", 1), super::values_label("Drama", 3)), ("Drama".into(), "Drama +2".into()));
        assert_eq!(filter_value(None, None, false), "All");
        assert_eq!(filter_value(None, None, true), "Unwatched");
        assert_eq!(filter_value(Some("Drama"), None, false), "Drama");
        assert_eq!(filter_value(Some("Drama"), None, true), "Drama · Unwatched");
        assert_eq!(filter_value(None, Some("4K"), false), "4K");
        assert_eq!(filter_value(None, Some("4K"), true), "4K · Unwatched");
        assert_eq!(filter_value(Some("Drama"), Some("4K"), false), "Drama · 4K");
        assert_eq!(filter_value(Some("Drama"), Some("4K"), true), "Drama · 4K · Unwatched");
    }
}
