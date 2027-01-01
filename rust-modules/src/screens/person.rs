//! The owned person page for restructure phase 7. Its measured header keeps the Favourite action
//! below the biography in the text column. Shelves, biography panel and animation share the UI
//! system, while navigation and focus are explicit contracts: the engine is the only cursor, card
//! keys preserve item identity across store reshapes, and page changes leave through `ContentReq`
//! effects.
//!
//! **The biography sheet left in phase 10** (`screens::person_bio`, `ContentPanel::Bio`): it is a
//! `Style::Alert` surface on the container tree, so its input, its phase and its teardown are the
//! container's and this page neither intercepts keys for it nor hides it. What stays here is the
//! GATE — the panel is offered exactly when the `MORE` mark is drawn, and both read
//! [`PersonScreen::bio_more`]: the answer `header_flow` measured over this header's own column
//! width, never a fresh wrap per frame.

use std::ffi::CString;

use crate::person::{Person, NSHELF};
use crate::catalog::ServerId;
use crate::catalog_fetch::PmsMovie;
use crate::stores::person::PersonCmd;
use crate::ui::card_row::{self, CardRow, RowStyle};
use crate::ui::consts::*;
use crate::ui::label::{Label, VAlign};
use crate::ui::linked_heading::LinkedHeading;
use nj_machine::machine::{
    Canon, Cx, Edge, Effects, EntryId, GroupId, Handled, InputEvent, InputKind, Key,
    LogicalState, Machine, Measure, Tick,
};
use nj_machine::present::{PresentEvent, Provenance};
use crate::ui::screen::{
    Activate, At, AxisMask, By, Dir, DrawFrame, EdgeRule, ElemKind, FocusSource, Focusable,
    GroupKind, GroupSpec, HitSource, Hover, Link, Placed, RenderStrategy, Screen, ScreenEvent,
    Seat, Step, Stop,
};
#[cfg(test)]
use crate::ui::screen::Enter;
use crate::ui::text_view::TextView;
use crate::ui::theme;
use crate::ui::icons::Icon;
use crate::ui::widgets::{Art, PageGround, StatusKind, StatusOverlay, StatusTiles};
use crate::ui::{Column, Env, Painter, Rect, ScrollColumn, View};

use super::registry::{
    hold_card,
    tile_facts, AppFx, CardIdentity, CardKeys, CardPageMemory, ContentArg, ContentLike, ContentReq, PageMemory,
    PersonLike,
};
use crate::appkit::unread::GLYPH;

// -------------------------------------------------------------------------------------------
// element-key + group-id namespace (module doc: "Element-key namespace")
// -------------------------------------------------------------------------------------------

const HEADER_ELEM: u32 = 0;
/// *Try again*, while the shelves could not be read.
const RETRY_ELEM: u32 = 1;
/// The Favourite action, on a Jellyfin person.
const FAV_ELEM: u32 = 2;
const FIRST_CARD_ELEM: u32 = 0x1000;

const HEADER_GROUP: GroupId = GroupId(1);
const SHELF_GROUP: [GroupId; NSHELF] = [GroupId(2), GroupId(3)];
const FAV_GROUP: GroupId = GroupId(4);
const STATUS_GROUP: GroupId = GroupId(5);

/// Where an element key falls in this screen's own row model — the one place the `u32` namespace
/// is decoded, so `on_header`/`focus_pos`'s legacy jobs (deriving "which row" from a struct field)
/// become "which row" derived from the key the engine handed back instead.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Located {
    Header,
    Favourite,
    Retry,
    Shelf(usize, usize),
}

// -------------------------------------------------------------------------------------------
// geometry constants — the shared person header, biography and compact Favourite action
// -------------------------------------------------------------------------------------------

const PORTRAIT_EXP: f32 = 320.0;
const PORTRAIT_BARE: f32 = 220.0;
const PORTRAIT_RES: (std::os::raw::c_int, std::os::raw::c_int) = (300, 300);
// The owner's reference mock, 2026-09-19: the portrait's top sits on the page's ordinary top
// margin, not 42px below it — the header is the top of the page's content, not a band offset
// from it.
const HEADER_TOP: f32 = crate::ui::consts::MARGIN_Y;
const BAND_GAP: f32 = theme::space::XL;
// The owner's reference mock, 2026-09-19: the name-to-facts gap measures one rung tighter than
// `LG` — the header reads as one tight block rather than a loose stack.
const META_GAP: f32 = theme::space::MD;
// The highlight BOX, not the prose, keeps `space::MD` (24) from the facts line above it (design:
// the bio highlight sits `--space-md` below the dates line) — and the box itself pads the prose by
// `HL_PAD_Y` on every side, so the cap-to-prose gap this measures to has to carry both.
const BIO_GAP: f32 = theme::space::MD + HL_PAD_Y;
const SHELF_COUNT_GAP: f32 = theme::space::SM;
const fn text_w_const(d: f32) -> f32 {
    SCR_W - MARGIN_X - (MARGIN_X + d + BAND_GAP)
}
const BIO_W: f32 = text_w_const(PORTRAIT_EXP);
const BIO_LINES: usize = 3;
const BIO_LEAD: f32 = 40.0;
const HL_PAD_X: f32 = 26.0;
const HL_PAD_Y: f32 = 24.0;
const BIO_MORE_GAP: f32 = theme::space::LG;
// The owner's reference mock, 2026-09-19: the action pill sits one rung under the shelf heading
// below it, not the full `XL` region gap the band and its first shelf shipped with — the pill is
// part of the header's own block, not a separate section.
const BAND_GAP_TO_SHELF: f32 = theme::space::MD;
const SHELF_GAP: f32 = UNDER_LABEL_AIR;
const SHELF_LABEL_H: f32 = TITLE_DY + CARD_DY;
const SHELF_STYLE: RowStyle = RowStyle::HOME;
const TOP_MARGIN: f32 = HEADER_TOP;
const BOTTOM_PAD: f32 = crate::ui::consts::MARGIN_Y;

// The owner's reference mock, 2026-09-19: the bio-to-pill gap drops two rungs from `LG` to `SM` —
// the pill reads as the header block's own closing line, not a new section starting under it.
const ACTION_GAP: f32 = theme::space::SM;


// -------------------------------------------------------------------------------------------
// pure store-shape predicates (ported from `ui/person.rs`, `Scene`-independent already there)
// -------------------------------------------------------------------------------------------

/// The shelf kinds that have content, in flow order, and how many.
fn present(p: &Person) -> ([usize; NSHELF], usize) {
    let mut v = [0usize; NSHELF];
    let mut n = 0;
    for k in 0..NSHELF {
        if !p.shelf(k).is_empty() {
            v[n] = k;
            n += 1;
        }
    }
    (v, n)
}

fn nshelves(p: &Person) -> usize {
    present(p).1
}

// -------------------------------------------------------------------------------------------
// Header measurement uses explicit meta/life presence flags, so the pure layout remains
// testable without a PersonScreen or server data. The measured action line belongs to this
// same flow and is reused for painting, focus and hit geometry.
// -------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct HeaderFlow {
    bio_truncated: bool,
    exp_h: f32,
    exp_d: f32,
    portrait_y: f32,
    name_y: f32,
    life_y: Option<f32>,
    bio_y: Option<f32>,
    action_y: Option<f32>,
}

/// Pure over the facts it needs, so it is testable with no `Person`/`PersonScreen` in scope.
fn header_flow(
    pending: bool,
    bio: &str,
    has_life: bool,
    has_favourite: bool,
    measure: &dyn Measure,
) -> HeaderFlow {
    let mut f = HeaderFlow::default();
    let mut y = measure.cap_h(theme::size::DISPLAY);
    if pending || has_life {
        y += META_GAP;
        f.life_y = Some(y);
        // The life line draws at `CAPTION` (see `draw_header`) — advancing by another rung's cap
        // height leaves a few px of drift between the pending skeleton's reserved band and the
        // loaded line's actual one.
        y += measure.cap_h(theme::size::CAPTION);
    }
    if pending || !bio.is_empty() {
        y += BIO_GAP;
        f.bio_y = Some(y);
        y += if pending && bio.is_empty() {
            BIO_LEAD * BIO_LINES as f32
        } else {
            let view = bio_view(bio, 1.0, measure);
            f.bio_truncated = view.truncates(BIO_W);
            view.measure_h(BIO_W)
        };
    }
    // The action line: the Favourite.
    if has_favourite {
        y += ACTION_GAP;
        f.action_y = Some(y);
        y += LinkedHeading::HEIGHT;
    }
    let bare = !pending && f.life_y.is_none() && f.bio_y.is_none();
    f.exp_d = if bare { PORTRAIT_BARE } else { PORTRAIT_EXP };
    f.exp_h = y.max(f.exp_d);
    if bare {
        f.portrait_y = (f.exp_h - f.exp_d) * 0.5;
        let ty = (f.exp_h - y) * 0.5;
        f.name_y = ty;
        for v in [&mut f.life_y, &mut f.bio_y, &mut f.action_y]
            .into_iter()
            .flatten()
        {
            *v += ty;
        }
    }
    f
}

fn bio_view<'a>(bio: &'a str, a: f32, measure: &'a dyn Measure) -> TextView<'a> {
    TextView::new(
        bio,
        theme::size::BODY,
        theme::with_a(theme::TEXT_READING, a),
    )
    .with_measure(measure)
    .leading(BIO_LEAD)
    .max_lines(BIO_LINES)
    .fade_for_more(BIO_MORE_GAP)
}

fn text_w(d: f32) -> f32 {
    SCR_W - MARGIN_X - col_x(d)
}

fn col_x(d: f32) -> f32 {
    MARGIN_X + d + BAND_GAP
}

fn cstr_elide(s: &str, w: f32, sz: std::os::raw::c_int, bold: std::os::raw::c_int, measure: &dyn Measure) -> CString {
    if s.is_empty() {
        return CString::default();
    }
    let elided = nj_gfx::text::elide_by(s, w, false, |t| measure.width_str(t, sz, bold != 0));
    CString::new(elided).unwrap_or_default()
}

fn shelf_block_h_at(band: f32) -> f32 {
    SHELF_LABEL_H + CARD_H + band
}

fn reveal_block(cur: f32, top: f32, h: f32, content: f32) -> f32 {
    let lo = top + h - (SCR_H - BOTTOM_PAD);
    let hi = top - TOP_MARGIN;
    card_row::reveal(cur, lo, hi, (content - SCR_H).max(0.0))
}

// -------------------------------------------------------------------------------------------
// the scroll flow — a `Column` view parameterised by the frame's own `focus_child`, since focus
// is the engine's rather than a `Scene` field (module doc)
// -------------------------------------------------------------------------------------------

/// Flow child 0 = the band (header + action line); 1.. = the present shelves, or with none the
/// place of the first one ([`PersonScreen::shelf_state`]) — mirrors
/// `ui/person.rs`'s `impl Column for Scene`, with the live-vs-destination band split retained as
/// the `settled` flag (`Settled` there, folded into one type here since the only thing that ever
/// differed between them was which `under_band` a shelf reports).
struct Flow<'a> {
    screen: &'a PersonScreen,
    person: &'a Person,
    /// Which flow child holds focus THIS FRAME (0 = band, i+1 = the i'th present shelf), derived
    /// once by the caller from `cx.focus.current` — see [`PersonScreen::flow_child`].
    focus_child: Option<usize>,
    /// The engine's current element, kept only in this stack-lived draw view so the band can tell
    /// its header and Favourite controls apart without storing a cursor on the screen.
    focus_elem: Option<u32>,
    /// `true` measures every shelf's band at its DESTINATION (open on the focused shelf, closed on
    /// the rest) rather than wherever its spring has it — what a scroll TARGET must be computed
    /// against (`ui/person.rs`'s `Settled`/`scroll_target` doc has the full argument).
    settled: bool,
}

impl Column for Flow<'_> {
    fn len(&self) -> usize {
        1 + nshelves(self.person).max(1)
    }
    fn height(&self, i: usize) -> f32 {
        if i == 0 {
            return self.screen.header.exp_h;
        }
        let band = if self.settled {
            card_row::under_band((self.focus_child == Some(i)) as i32 as f32)
        } else {
            let (kinds, n) = present(self.person);
            match kinds[..n].get(i - 1) {
                Some(&kind) => self.screen.shelves[kind].under_band(),
                None => 0.0,
            }
        };
        shelf_block_h_at(band)
    }
    fn gap_before(&self, i: usize) -> f32 {
        if i == 1 {
            BAND_GAP_TO_SHELF
        } else {
            SHELF_GAP
        }
    }
    fn focus_child(&self) -> Option<usize> {
        self.focus_child
    }
    fn draw_child(&self, i: usize, env: &Env, p: Painter, measure: &dyn nj_machine::machine::Measure) {
        debug_assert!(
            !self.settled,
            "the settled flow is a measurement, never a draw"
        );
        if i == 0 {
            self.screen.draw_header(p, self.person, self.focus_elem, measure);
            return;
        }
        let (kinds, n) = present(self.person);
        if let Some(&kind) = kinds[..n].get(i - 1) {
            self.screen
                .draw_shelf(p, env, self.person, kind, self.focus_child == Some(i), measure);
        }
    }
}

fn content_h(col: &ScrollColumn, c: &impl Column) -> f32 {
    let last = c.len().saturating_sub(1);
    col.child_top(c, last) + c.height(last) + BOTTOM_PAD
}

fn scroll_target(col: &ScrollColumn, live: &Flow<'_>, settled: &Flow<'_>) -> f32 {
    let Some(fi) = live.focus_child else {
        return 0.0;
    };
    reveal_block(
        col.scroll.pos,
        col.child_top(settled, fi),
        settled.height(fi),
        content_h(col, settled),
    )
}

// -------------------------------------------------------------------------------------------
// the stable-key shelf `Focusable`
// -------------------------------------------------------------------------------------------

/// One shelf's `Focusable` geometry. `keys[col]` is stable for the catalog item's identity, so a
/// landing may move an item between shelves without moving the engine cursor off that item.
struct OffsetShelf<'a> {
    row: &'a CardRow,
    keys: Vec<u32>,
    row_y: f32,
    group: GroupId,
    entry: EntryId,
    extent: Rect,
}

impl<'a> OffsetShelf<'a> {
    fn col_of(&self, elem: u32) -> Option<usize> {
        self.keys.iter().position(|&key| key == elem)
    }
}

impl<H: ContentLike> Focusable<H> for OffsetShelf<'_> {
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        out.push(GroupSpec {
            id: self.group,
            kind: GroupKind::Row { wrap: false },
            seat: Seat::Remembered,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Geometric; 4],
            extent: self.extent,
            len: self.keys.len(),
            elem: ElemKind::Card,
        });
    }
    fn group_of(&self, key: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> {
        self.col_of(*key).map(|_| self.group)
    }
    fn neighbour(
        &self,
        key: nj_machine::machine::FocusKey<u32>,
        dir: Dir,
        _cx: &Cx<'_, H>,
    ) -> Step<u32> {
        let Some(i) = self.col_of(key.elem) else {
            return Step::Edge;
        };
        match dir {
            Dir::Left if i > 0 => Step::Move(shelf_key_from(self, i - 1)),
            Dir::Right if i + 1 < self.keys.len() => Step::Move(shelf_key_from(self, i + 1)),
            _ => Step::Edge,
        }
    }
    fn place(&self, key: &u32, _cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        let i = self.col_of(*key)?;
        let pitch = SHELF_STYLE.w + SHELF_STYLE.gap;
        let rest = card_row::tile_rect(
            i,
            SHELF_STYLE.margin_x,
            pitch,
            self.row.scroll_x(),
            self.row_y,
            (SHELF_STYLE.w, SHELF_STYLE.h),
        );
        let s = match at {
            At::Drawn => self.row.scale(i),
            At::SpringTarget => {
                if self.row.focus() == i as i32 {
                    SHELF_STYLE.focus_scale
                } else {
                    1.0
                }
            }
        };
        Some(Placed {
            rect: rest.scaled(s),
            rest_rect: rest,
            clip: self.extent,
            index: Some(i as u32),
        })
    }
    fn reconcile(
        &self,
        want: nj_machine::machine::FocusKey<u32>,
        _cx: &Cx<'_, H>,
    ) -> nj_machine::machine::FocusKey<u32> {
        let i = self.col_of(want.elem).unwrap_or(0);
        shelf_key_from(self, i.min(self.keys.len().saturating_sub(1)))
    }
    fn seat(
        &self,
        _g: GroupId,
        from: Placed,
        _cx: &Cx<'_, H>,
    ) -> nj_machine::machine::FocusKey<u32> {
        let pitch = SHELF_STYLE.w + SHELF_STYLE.gap;
        let cx_ = from.rect.x + from.rect.w * 0.5;
        let guess = ((cx_ - SHELF_STYLE.margin_x + self.row.scroll_x()) / pitch).max(0.0) as usize;
        let from_i = from.index.map_or(guess, |i| i as usize);
        let i = card_row::column_near_x(
            cx_,
            SHELF_STYLE.margin_x,
            pitch,
            SHELF_STYLE.w,
            self.row.scroll_x(),
            self.keys.len(),
            from_i,
        );
        shelf_key_from(self, i)
    }
}

fn shelf_key_from(s: &OffsetShelf<'_>, col: usize) -> nj_machine::machine::FocusKey<u32> {
    nj_machine::machine::FocusKey {
        entry: s.entry,
        elem: s.keys.get(col).copied().unwrap_or(HEADER_ELEM),
    }
}

// -------------------------------------------------------------------------------------------
// the screen
// -------------------------------------------------------------------------------------------

/// The person / actor page (restructure spec §13, phase 7).
pub(crate) struct PersonScreen {
    entry: EntryId,
    // ---- identity, fixed at construction; re-issued to the store on `Enter` (module doc: "an
    // Enter, fresh or restored, re-opens" — this Bridge's PersonStore holds one person, so
    // returning to a covered instance must re-claim it through an addressed effect) ----
    sid: ServerId,
    key: String,
    guid: String,
    name: String,
    thumb: String,

    // ---- logical state the engine cannot derive ----
    /// Set the moment an explicit D-pad press lands on (or stays on) the header — never by a data
    /// landing that merely leaves the header as the only row. See [`bio_mark_visible`].
    header_marked: bool,
    /// Stable item-key interning. This maps identities to engine elements; it never stores which
    /// element is focused.
    cards: CardKeys,

    // ---- render cache: animation (never hashed; a spring position is not logical state) ----
    shelves: [CardRow; NSHELF],
    scroll: ScrollColumn,
    /// Where the page comes to rest: the focused block's place, or where a wheel put it.
    scroll_target: f32,
    amb: PageGround,
    amb_seeded: bool,
    /// Skeleton spinner clock, in ms — cached each tick from [`spin_phase`](Self::spin_phase)'s
    /// `advance`.
    spin_ms: f32,
    /// The underlying clock for [`spin_ms`](Self::spin_ms) (`motion::Phase`, phase 12 D4): reports
    /// `Motion` from inside its own `advance` rather than the raw `+= dt` this used to be, with
    /// `fx.note(Motion)` a separate line further down `tick`.
    spin_phase: nj_machine::motion::Phase,

    // ---- render cache: baked text runs + measured flow, rebuilt only when the store lands ----
    name_c: CString,
    /// The life line's parts, in flow order (`Born …`, the birthplace, `Died …`, each absent
    /// rather than blank) — drawn through `widgets::dotted_run`, which owns the `·` ink itself, so
    /// this is never joined into one string the way `name_c`/the shelf-count runs are.
    life_parts: Vec<String>,
    shelf_count_c: [CString; NSHELF],
    header: HeaderFlow,
    header_dirty: bool,
    links_c: Vec<Link>,
    covered_ready_c: bool,
    /// The biography's focus lift ([`Self::bio_marked`]). Presentation, not logical state.
    bio_lift: crate::ui::text_lift::TextLift,
    /// The person's Jellyfin favourite mark, behind the Favourite action. Read when the page comes
    /// into view; not logical state (see [`FavouriteMark`](super::registry::FavouriteMark)).
    favourite: super::registry::FavouriteMark,
}

impl LogicalState for PersonScreen {
    fn write(&self, w: &mut Canon) {
        w.u32(self.entry.0)
            .u32(self.sid.raw() as u32)
            .str(&self.key)
            .str(&self.guid)
            .str(&self.name)
            .str(&self.thumb)
            .bool(self.header_marked)
            .u32(self.cards.next)
            .u32(self.cards.len() as u32);
        for card in &self.cards.keys {
            w.u32(card.sid.raw() as u32).str(&card.rk).u32(card.elem);
        }
    }

    fn probe(&self, out: &mut String) {
        out.push_str(&format!(
            "person sid={} key={} marked={} card_keys={} next_elem={}",
            self.sid.raw(),
            self.key,
            self.header_marked,
            self.cards.len(),
            self.cards.next
        ));
    }
}

impl PersonScreen {
    pub(crate) const SHAPE: &'static str = "PersonScreen{entry:EntryId,sid:ServerId,key:String,guid:String,name:String,thumb:String,header_marked:bool,next_card_elem:u32,card_keys:[{sid:ServerId,rk:String,elem:u32}]}";

    /// Mount a person from the header a cast row handed in —
    /// mirrors `PersonCmd::Open`'s fields exactly.
    pub(crate) fn new(
        entry: EntryId,
        sid: ServerId,
        key: String,
        guid: String,
        name: String,
        thumb: String,
    ) -> Self {
        Self {
            entry,
            sid,
            key,
            guid,
            name,
            thumb,
            header_marked: false,
            cards: CardKeys::new(FIRST_CARD_ELEM),
            shelves: [CardRow::new(); NSHELF],
            scroll: ScrollColumn::new(HEADER_TOP, TOP_MARGIN),
            scroll_target: 0.0,
            amb: PageGround::new(),
            amb_seeded: false,
            spin_ms: 0.0,
            spin_phase: nj_machine::motion::Phase::default(),
            name_c: CString::default(),
            life_parts: Vec::new(),
            shelf_count_c: [CString::default(), CString::default()],
            header: HeaderFlow::default(),
            header_dirty: true,
            links_c: Vec::new(),
            covered_ready_c: false,
            bio_lift: crate::ui::text_lift::TextLift::new(),
            favourite: Default::default(),
        }
    }

    /// Claim this Bridge's Person owner for this identity through the addressed store effect.
    fn request_store<H: ContentLike + PersonLike>(&mut self, fx: &mut Effects<'_, H>) {
        fx.push(nj_machine::machine::Fx::App(AppFx::Store(
            crate::stores::StoreId::Person,
            crate::stores::StoreCmd::Person(PersonCmd::Open {
            sid: self.sid,
            key: self.key.clone(),
            guid: self.guid.clone(),
            name: self.name.clone(),
            thumb: self.thumb.clone(),
            }),
        )));
        self.header_dirty = true;
        self.amb_seeded = false;
    }

    fn person<'a, H: PersonLike>(&self, cx: &Cx<'a, H>) -> Option<&'a Person> {
        H::person(cx).of(self.sid, &self.key)
    }

    fn sync_card_keys<H: PersonLike>(&mut self, cx: &Cx<'_, H>) {
        let Some(p) = self.person(cx) else {
            return;
        };
        let shelved = (0..NSHELF).flat_map(|kind| p.shelf(kind).iter());
        self.cards.intern_all(shelved.map(|item| (item.sid, item.rk.as_str())), "person");
    }

    fn refresh_store_cache<H: PersonLike>(&mut self, cx: &Cx<'_, H>) {
        self.sync_card_keys(cx);
        self.links_c.clear();
        self.covered_ready_c = false;
        let Some(person) = self.person(cx) else { return };
        self.covered_ready_c = !H::person(cx).loading(self.sid, &self.key);
        let (kinds, n) = present(person);
        let first = kinds[..n]
            .first()
            .map(|&kind| SHELF_GROUP[kind])
            .or(person.unread.then_some(STATUS_GROUP));
        // The action line: the Favourite, between the header and the shelves.
        let action = self.favourite_offered().then_some(FAV_GROUP);
        let mut pair = |a: GroupId, b: GroupId, down: Dir, up: Dir| {
            self.links_c.push(Link { from: a, dir: down, to: b });
            self.links_c.push(Link { from: b, dir: up, to: a });
        };
        match (action, first) {
            (Some(action), first) => {
                pair(HEADER_GROUP, action, Dir::Down, Dir::Up);
                if let Some(first) = first { pair(action, first, Dir::Down, Dir::Up); }
            }
            (None, Some(first)) => pair(HEADER_GROUP, first, Dir::Down, Dir::Up),
            (None, None) => {}
        }
        for pair in kinds[..n].windows(2) {
            self.links_c.push(Link { from: SHELF_GROUP[pair[0]], dir: Dir::Down, to: SHELF_GROUP[pair[1]] });
            self.links_c.push(Link { from: SHELF_GROUP[pair[1]], dir: Dir::Up, to: SHELF_GROUP[pair[0]] });
        }
    }

    pub(crate) fn restore(&mut self, memory: &CardPageMemory) {
        self.cards.merge(&memory.cards, FIRST_CARD_ELEM, "person");
        self.header_marked |= memory.header_marked;
    }

    fn memory(&self) -> CardPageMemory {
        CardPageMemory { cards: self.cards.clone(), header_marked: self.header_marked }
    }

    fn elem_for(&self, item: &PmsMovie) -> Option<u32> {
        self.cards.elem_for(item.sid, &item.rk)
    }

    fn card_for_elem(&self, elem: u32) -> Option<&CardIdentity> {
        self.cards.get(elem)
    }

    fn locate(&self, p: &Person, elem: u32) -> Option<Located> {
        if elem == HEADER_ELEM {
            return Some(Located::Header);
        }
        if elem == FAV_ELEM {
            return Some(Located::Favourite);
        }
        if elem == RETRY_ELEM {
            return p.unread.then_some(Located::Retry);
        }
        let id = self.cards.get(elem)?;
        for kind in 0..NSHELF {
            if let Some(col) = p.shelf(kind).iter().position(|m| {
                crate::catalog::same_item((m.sid, m.rk.as_str()), (id.sid, id.rk.as_str()))
            }) {
                return Some(Located::Shelf(kind, col));
            }
        }
        None
    }

    fn shelf_key(&self, p: &Person, kind: usize, col: usize) -> nj_machine::machine::FocusKey<u32> {
        let elem = p
            .shelf(kind)
            .get(col)
            .and_then(|m| self.elem_for(m))
            .unwrap_or(HEADER_ELEM);
        nj_machine::machine::FocusKey {
            entry: self.entry,
            elem,
        }
    }

    fn refresh_runs(&mut self, p: &Person, measure: &dyn Measure) {
        let w = text_w(PORTRAIT_EXP);
        self.name_c = cstr_elide(&p.name, w, theme::size::DISPLAY, 1, measure);

        // The life line is drawn through `widgets::dotted_run` (see `draw_header`), which owns the
        // `·` ink itself and elides nothing: the fixed life-fact count is this line's width safety.
        // Birthplace is its own part (design: "Born …" · birthplace · "Died …"), so it does not
        // depend on a birth date being known.
        self.life_parts = Vec::new();
        let born = crate::ui::fmt::pretty_date(&p.born, 0);
        if !born.is_empty() {
            self.life_parts.push(nj_platform::i18n::msg::browse_person_born(&born));
        }
        if !p.birthplace.is_empty() {
            self.life_parts.push(p.birthplace.clone());
        }
        let died = crate::ui::fmt::pretty_date(&p.died, 0);
        if !died.is_empty() {
            self.life_parts.push(nj_platform::i18n::msg::browse_person_died(&died));
        }

        for k in 0..NSHELF {
            self.shelf_count_c[k] = match p.total(k) {
                0 => CString::default(),
                n => CString::new(nj_platform::i18n::current().number(n as i64)).unwrap_or_default(),
            };
        }
    }

    fn remeasure_header(&mut self, p: &Person, measure: &dyn Measure) {
        self.refresh_runs(p, measure);
        self.header = header_flow(
            crate::person::facts_pending(p),
            &p.bio,
            !self.life_parts.is_empty(),
            self.favourite_offered(),
            measure,
        );
        self.header_dirty = false;
    }

    /// Which flow child (0 = band, i+1 = the i'th present shelf) the given element sits in — the
    /// engine-driven replacement for `on_header`/`focus_pos`'s job of deriving "which row" from a
    /// struct field.
    fn flow_child(&self, p: &Person, elem: Option<u32>) -> Option<usize> {
        match elem.and_then(|e| self.locate(p, e))? {
            Located::Header | Located::Favourite => Some(0),
            Located::Retry => Some(1),
            Located::Shelf(kind, _) => {
                let (kinds, n) = present(p);
                kinds[..n]
                    .iter()
                    .position(|&k| k == kind)
                    .map(|pos| pos + 1)
            }
        }
    }

    fn focused_movie_in<'a>(&self, p: &'a Person, elem: Option<u32>) -> Option<&'a PmsMovie> {
        match elem.and_then(|e| self.locate(p, e))? {
            Located::Shelf(kind, col) => p.shelf(kind).get(col),
            _ => None,
        }
    }

    pub(crate) fn focused_item<'a, H: PersonLike>(
        &self,
        focus: Option<nj_machine::machine::FocusKey<u32>>,
        cx: &Cx<'a, H>,
    ) -> Option<&'a PmsMovie> {
        let p = self.person(cx)?;
        self.focused_movie_in(p, focus.filter(|k| k.entry == self.entry).map(|k| k.elem))
    }

    /// The zero-area geometric anchor. Keeping this separate from [`Self::header_rect`] lets DOWN
    /// project to the first shelf tile without making the drawn biography impossible to click.
    fn header_anchor(&self) -> Rect {
        Rect::new(MARGIN_X, HEADER_TOP, 0.0, self.header.exp_h.max(1.0))
    }

    /// The actual drawn/clickable header band, where the page has scrolled it. `place` and the hit-map
    /// stop both return this exact rectangle; the Favourite pill overlaps it but is registered later
    /// and therefore wins z.
    fn header_rect(&self) -> Rect {
        Rect::new(
            MARGIN_X,
            HEADER_TOP - self.scroll.scroll.pos,
            SCR_W - 2.0 * MARGIN_X,
            self.header.exp_h.max(1.0),
        )
    }

    /// The first shelf's place while the page has no shelf: empty frames while it loads and after it
    /// failed, so the page does not move, and the words of a failure or an empty answer.
    fn shelf_state(&self, p: &Person, ms: u32) -> StatusOverlay<'static> {
        let first = Rect::new(SHELF_STYLE.margin_x, self.shelf_row_y(p, 0), SHELF_STYLE.w, SHELF_STYLE.h);
        let tiles = StatusTiles::row(first, SHELF_STYLE.gap, (SCR_W / SHELF_STYLE.w).ceil() as usize);
        let read_out = if p.unread {
            StatusOverlay::new(Rect::FULL, nj_platform::i18n::msg::browse_home_failed_c(), StatusKind::Failed)
                .action(nj_platform::i18n::msg::browse_action_retry_c())
        } else if !p.landed {
            StatusOverlay::new(Rect::FULL, c"", StatusKind::Working).phase(ms)
        } else {
            StatusOverlay::new(Rect::FULL, nj_platform::i18n::msg::browse_person_empty_c(), StatusKind::Empty)
        };
        read_out.block(GLYPH, tiles)
    }

    /// The *Try again* control, while the page offers it.
    fn retry_rect(&self, p: &Person, measure: &dyn Measure) -> Option<Rect> {
        p.unread.then(|| self.shelf_state(p, 0).action_frame_measured(measure)).flatten()
    }

    /// Whether the header is somewhere focus can be. Beside *Try again* it has to show something for
    /// that: the Favourite, or a biography to open. Otherwise *Try again* is the page's one control.
    fn header_focusable(&self, p: &Person) -> bool {
        !p.unread || self.favourite_offered() || self.header.bio_truncated
    }

    /// Where focus rests when what it named is not there.
    fn home_key(&self, p: &Person) -> nj_machine::machine::FocusKey<u32> {
        let elem = if self.header_focusable(p) { HEADER_ELEM } else { RETRY_ELEM };
        nj_machine::machine::FocusKey { entry: self.entry, elem }
    }

    /// Whether the Favourite action is offered: the person's mark has been read, which happens
    /// only on a Jellyfin server.
    fn favourite_offered(&self) -> bool {
        self.favourite.known().is_some()
    }

    fn favourite_label(&self) -> &'static std::ffi::CStr {
        if self.favourite.known() == Some(true) {
            nj_platform::i18n::msg::jellyfin_favourites_remove_c()
        } else {
            nj_platform::i18n::msg::jellyfin_favourites_add_c()
        }
    }

    /// The Favourite action's frame at the action line's top `y`, in the TEXT column the name and
    /// facts start at (`col_x`), never under the portrait. The one expression the draw, the focus
    /// and the hit stop read.
    fn favourite_frame(&self, y: f32, measure: &dyn Measure) -> Rect {
        let w = crate::ui::widgets::Button::pill_w_measured(self.favourite_label(), theme::size::LABEL, true, false,
            measure);
        Rect::new(col_x(self.header.exp_d), y, w, LinkedHeading::HEIGHT)
    }

    fn favourite_rect(&self, measure: &dyn Measure) -> Option<Rect> {
        let ey = self.header.action_y.filter(|_| self.favourite_offered())?;
        Some(self.favourite_frame(HEADER_TOP + ey - self.scroll.scroll.pos, measure))
    }

    fn activate_favourite<H: ContentLike + PersonLike>(&mut self, fx: &mut Effects<'_, H>) {
        if let Some(write) = self.favourite.toggle(self.sid, &self.guid) {
            fx.push(nj_machine::machine::Fx::App(write));
            self.header_dirty = true;
            fx.invalidate(Provenance::Input);
        }
    }

    /// A shelf's absolute SCREEN-space row-y, given its flow position among the present shelves —
    /// `ui/person.rs`'s `shelf_row_y`, ported: the one vertical geometry the layout and the focus
    /// engine's `place`/`groups` must share.
    fn shelf_row_y(&self, p: &Person, pos: usize) -> f32 {
        self.scroll.child_top(&self.live_flow(p, None), pos + 1) - self.scroll.scroll.pos
            + SHELF_LABEL_H
    }

    fn live_flow<'a>(&'a self, p: &'a Person, focus_elem: Option<u32>) -> Flow<'a> {
        Flow {
            screen: self,
            person: p,
            focus_child: self.flow_child(p, focus_elem),
            focus_elem,
            settled: false,
        }
    }

    fn settled_flow<'a>(&'a self, p: &'a Person, focus_elem: Option<u32>) -> Flow<'a> {
        Flow {
            screen: self,
            person: p,
            focus_child: self.flow_child(p, focus_elem),
            focus_elem,
            settled: true,
        }
    }

    fn offset_shelf<'a>(&'a self, p: &'a Person, kind: usize) -> Option<OffsetShelf<'a>> {
        let keys: Vec<u32> = p
            .shelf(kind)
            .iter()
            .filter_map(|m| self.elem_for(m))
            .collect();
        if keys.is_empty() {
            return None;
        }
        let (kinds, tot) = present(p);
        let pos = kinds[..tot].iter().position(|&k| k == kind)?;
        Some(OffsetShelf {
            row: &self.shelves[kind],
            keys,
            row_y: self.shelf_row_y(p, pos),
            group: SHELF_GROUP[kind],
            entry: self.entry,
            extent: Rect::new(0.0, self.shelf_row_y(p, pos), SCR_W, CARD_H),
        })
    }

    fn tick<H: ContentLike + PersonLike>(&mut self, t: Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        let dt = t.dt();
        let cur = cx.focus.current.map(|k| k.elem);
        self.refresh_store_cache(cx);
        let Some(p) = self.person(cx) else {
            // Nothing is drawn while `person()` is `None` (`Screen::draw` returns before touching
            // the skeleton), so there is nothing on screen for the clock to animate — freeze
            // rather than advance-and-report for no visible reason.
            return;
        };
        if self.header_dirty {
            self.remeasure_header(p, cx.measure);
        }

        let focused_movie = self.focused_movie_in(p, cur);
        let k = PageGround::page_target(focused_movie.map(tile_facts::of));
        if self.amb_seeded {
            self.amb.key_target(k, dt);
        } else {
            self.amb.jump_target(k);
            self.amb_seeded = true;
        }

        let focus_child = self.flow_child(p, cur);
        for kind in 0..NSHELF {
            let n = p.shelf(kind).len();
            let (kinds, tot) = present(p);
            let pos = kinds[..tot].iter().position(|&kk| kk == kind);
            let shelf_focus = pos
                .filter(|&pos| focus_child == Some(pos + 1))
                .and_then(|_| self.locate(p, cur.unwrap_or(u32::MAX)))
                .and_then(|l| match l {
                    Located::Shelf(kk, col) if kk == kind => Some(col),
                    _ => None,
                });
            self.shelves[kind].update(n, shelf_focus, &SHELF_STYLE, dt);
        }

        let live = self.live_flow(p, cur);
        let settled = self.settled_flow(p, cur);
        let want = if cx.focus.page_held {
            let max = (content_h(&self.scroll, &settled) - SCR_H).max(0.0);
            card_row::held_target(self.scroll_target, self.scroll.scroll.pos, max)
        } else { scroll_target(&self.scroll, &live, &settled) };
        self.scroll_target = want;
        self.scroll.scroll.step(want, K_SCROLL, dt);

        let settling =
            (self.scroll.scroll.pos - want).abs() > 0.25 || self.scroll.scroll.vel.abs() > 0.5;
        // A failed page is still loading in the store's sense, and has nothing that moves.
        if crate::person::facts_pending(p) || (H::person(cx).loading(self.sid, &self.key) && !p.unread) {
            self.spin_ms = self.spin_phase.advance(t, &mut fx.present());
        }
        if settling {
            fx.note(PresentEvent::Motion);
        }
        self.bio_lift.step(self.bio_marked(cur), dt);
    }

    /// A key's move or a click on `elem` brings its shelf back from a sideways glide.
    fn unfree_shelf<H: ContentLike + PersonLike>(&mut self, elem: u32, cx: &Cx<'_, H>) {
        if let Some(Located::Shelf(kind, _)) = self.person(cx).and_then(|p| self.locate(p, elem)) {
            self.shelves[kind].unfree();
        }
    }

    /// OK on the header: opens the biography panel when the bio is truncated. Mirrors
    /// `header_ok`'s tail (the overlay guard lives in `step`'s `Input` arm now — see the module
    /// doc for why the raw key is intercepted before the engine ever turns it into `Activate`).
    fn activate_header<H: ContentLike + PersonLike>(&mut self, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        self.header_marked = true;
        if self.person(cx).is_some() && self.bio_more() {
            // The GATE is the page's, and stays the page's: the panel exists exactly when the
            // `MORE` mark is drawn, and both read `bio_more` — which depends on this
            // header's own column width. A surface asked to re-derive it would be how the mark and
            // the sheet came to disagree about whether there is more to read.
            fx.push(nj_machine::machine::Fx::App(AppFx::Content(ContentReq::Panel(
                crate::screens::registry::ContentPanel::Bio,
            ))));
            fx.invalidate(Provenance::Input);
        }
    }

    /// **Can the biography sheet be offered at all?** The page's answer about the page's own
    /// person, and the same predicate the `MORE` mark is drawn from — so the mark and the sheet
    /// cannot disagree about whether there is more to read.
    ///
    /// `pub(crate)` for one caller, `dev::scenarios`' `/tmp/nativejelly-bio`: a headless boot presents
    /// the sheet through the same door the OK press uses, and asking the page first is what stops
    /// the trigger opening a panel an interactive press would have refused. `DetailScreen::
    /// tracks_available` is the precedent and the reason.
    /// The scenario has no frame capability; it reads the header's last measured answer and
    /// waits for the next measure after a store invalidation, just as the painted header does.
    pub(crate) fn bio_available(&self, view: crate::person::PersonView<'_>) -> bool {
        view.of(self.sid, &self.key).is_some() && self.bio_more()
    }

    /// **Is there more biography than the header shows?** The one predicate the `MORE` mark, the
    /// OK gate and `bio_available` read. It is the answer `header_flow` measured when the header
    /// was last laid out — not a fresh wrap: the set's person-page stack profile (2026-09-19)
    /// caught the draw path re-wrapping the whole bio (`TTF_SizeUTF8` per word) every frame to
    /// ask this. A header awaiting its remeasure answers `false` until it has one.
    fn bio_more(&self) -> bool {
        !self.header_dirty && self.header.bio_truncated
    }

    /// The bio earns its marked/lifted treatment when the header holds focus, is marked open, and
    /// the bio truncates.
    fn bio_marked(&self, focus: Option<u32>) -> bool {
        focus == Some(HEADER_ELEM) && self.header_marked && self.bio_more()
    }

    fn commit_card<H: ContentLike + PersonLike>(&mut self, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        if let Some(m) = self.focused_item(cx.focus.current, cx) {
            fx.push(nj_machine::machine::Fx::App(AppFx::Content(
                ContentReq::Push(ContentArg::Detail {
                    sid: m.sid,
                    rk: m.rk.clone(),
                }),
            )));
        }
    }

    /// Repaint the focused poster above an item-menu scrim. The current engine key is an explicit
    /// argument so this migration query cannot revive the old screen-local cursor.
    pub(crate) fn redraw_focused<H: ContentLike + PersonLike>(
        &self,
        f: &mut DrawFrame<'_, '_, H>,
        focus: Option<nj_machine::machine::FocusKey<u32>>,
    ) {
        let Some(key) = focus.filter(|k| k.entry == self.entry) else {
            return;
        };
        let Some(person) = self.person(f.cx) else {
            return;
        };
        let Some(Located::Shelf(kind, col)) = self.locate(person, key.elem) else {
            return;
        };
        let Some(item) = person.shelf(kind).get(col) else {
            return;
        };
        let Some(shelf) = self.offset_shelf(person, kind) else {
            return;
        };
        let Some(placed) = Focusable::<H>::place(&shelf, &key.elem, f.cx, At::Drawn) else {
            return;
        };
        let press_scale = if f.press.scale > 0.0 {
            f.press.scale
        } else {
            1.0
        };
        let scale = self.shelves[kind].scale(col) * press_scale;
        let label = card_row::TileLabel::titled(&item.title, person.role(kind, col))
            .settling(self.shelves[kind].settle_lag(person.shelf(kind).len(), col, &SHELF_STYLE));
        card_row::draw_focused(
            f.painter.alpha(f.page_alpha),
            Art::Poster(Some(tile_facts::of(item))),
            placed.rest_rect.scaled(scale),
            scale,
            &SHELF_STYLE,
            item.resume_frac(),
            &label,
            f.measure,
        );
    }

    // ---- draw ----

    fn draw_header(&self, p: Painter, person: &Person, focus_elem: Option<u32>, measure: &dyn nj_machine::machine::Measure) {
        let flow = self.header;
        let d = flow.exp_d;
        let portrait = Rect::new(MARGIN_X, flow.portrait_y, d, d);
        crate::ui::widgets::card(
            p,
            portrait,
            Art::Person {
                sid: person.sid.raw(),
                key: &person.thumb,
                res: PORTRAIT_RES,
            },
            d * 0.5,
            false,
            1.0,
            0.0,
        );

        let col_x_ = col_x(d);
        let truncated = self.bio_more();
        let marked = self.bio_marked(focus_elem);
        let pending = crate::person::facts_pending(person);
        // The bio block (plate, shadow and text) is drawn FIRST so its plate sits under the name,
        // life line above it, as the old fixed highlight did. A resting bio never
        // measures for a plate: the lift block is skipped until the lift has a factor.
        if let Some(by) = flow.bio_y.filter(|_| !pending) {
            let bio = bio_view(&person.bio, 1.0, measure);
            let bh = bio.measure_h(BIO_W);
            let draw_bio = |p: Painter| {
                bio.draw(p, Rect::new(col_x_, by, BIO_W, 0.0));
                if truncated {
                    bio.draw_more(p, col_x_, by, BIO_W, bh, marked);
                }
            };
            if self.bio_lift.factor() > 0.0 {
                let ink = bio.last_line_cap_y(by, bh) - by + measure.cap_h(theme::size::BODY);
                let plate = Rect::new(
                    col_x_ - HL_PAD_X,
                    by - HL_PAD_Y,
                    BIO_W + 2.0 * HL_PAD_X,
                    ink + 2.0 * HL_PAD_Y,
                );
                crate::ui::text_lift::draw_focused(
                    p,
                    plate,
                    crate::ui::widgets::TEXT_BLOCK_HL_RAD,
                    &self.bio_lift,
                    crate::ui::text_lift::CENTRE,
                    draw_bio,
                );
            } else {
                draw_bio(p);
            }
        }

        Label::new(
            self.name_c.as_ptr(),
            theme::size::DISPLAY,
            theme::TEXT_PRIMARY,
        )
        .bold()
        .v(VAlign::CapTop)
        .draw(p, Rect::new(col_x_, flow.name_y, 0.0, 0.0));

        let phase = crate::ui::widgets::skeleton_phase(self.spin_ms as u32);
        // The life facts draw through `widgets::dotted_run` — words in `TEXT_SECONDARY`, the `·` in
        // `TEXT_SEPARATOR` — rather than one pre-joined `Label`, so the dot can carry its own ink
        // (design: "Born … · <birthplace> · Died …"). `theme::space::XS` is the same pad idiom
        // `person_bio.rs`'s identity line and `detail.rs`'s facts row already pass it.
        if let Some(y) = flow.life_y {
            let sz = theme::size::CAPTION;
            if pending {
                let h = measure.cap_h(sz);
                crate::ui::widgets::skeleton_bar(p, Rect::new(col_x_, y, BIO_W * 0.68, h), phase);
            } else {
                let refs: Vec<&str> = self.life_parts.iter().map(String::as_str).collect();
                let (cap_top, _) = nj_gfx::text::text_cap_band(sz, 0);
                crate::ui::widgets::dotted_run(
                    p,
                    &refs,
                    col_x_,
                    y - cap_top,
                    sz,
                    theme::TEXT_SECONDARY,
                    theme::space::XS,
                );
            }
        }
        if pending {
            if let Some(by) = flow.bio_y {
                let h = measure.cap_h(theme::size::BODY);
                for (i, w) in [1.0, 1.0, 0.58].into_iter().enumerate() {
                    let ly = by + i as f32 * BIO_LEAD;
                    crate::ui::widgets::skeleton_bar(p, Rect::new(col_x_, ly, BIO_W * w, h), phase);
                }
            }
        }
        if let Some(y) = flow.action_y {
            if self.favourite_offered() {
                let icon = if self.favourite.known() == Some(true) { Icon::Star } else { Icon::StarOutline };
                crate::ui::widgets::Button::new(self.favourite_label().as_ptr(), theme::size::LABEL,
                    self.favourite_frame(y, measure))
                    .icon(icon)
                    .focused(focus_elem == Some(FAV_ELEM))
                    .draw(&Env::inert(), p);
            }
        }
    }

    fn draw_shelf(&self, p: Painter, _env: &Env, person: &Person, kind: usize, focused: bool, measure: &dyn nj_machine::machine::Measure) {
        let items = person.shelf(kind);
        let row = &self.shelves[kind];
        let cur_col = if focused { row.focus() } else { -1 };
        let hy = -row.lift();
        Label::new(
            shelf_title()[kind].as_ptr(),
            theme::size::HEADLINE,
            theme::TEXT_HEADING,
        )
        .bold()
        .v(VAlign::CapTop)
        .draw(p, Rect::new(MARGIN_X, hy, SCR_W, 0.0));
        if !self.shelf_count_c[kind].as_bytes().is_empty() {
            let tw = measure.width(shelf_title()[kind], theme::size::HEADLINE, true);
            Label::new(
                self.shelf_count_c[kind].as_ptr(),
                theme::size::CAPTION,
                theme::TEXT_TERTIARY,
            )
            .v(VAlign::Baseline)
            .draw(
                p,
                Rect::new(
                    MARGIN_X + tw + SHELF_COUNT_GAP,
                    hy,
                    0.0,
                    measure.cap_h(theme::size::HEADLINE),
                ),
            );
        }
        let pitch = SHELF_STYLE.w + SHELF_STYLE.gap;
        card_row::strip(
            p,
            row,
            items.len(),
            cur_col,
            SHELF_LABEL_H,
            (SHELF_STYLE.w, SHELF_STYLE.h),
            pitch,
            &SHELF_STYLE,
            SCR_W,
            |i| Art::Poster(items.get(i).map(tile_facts::of)),
            |i| items.get(i).and_then(|m| m.resume_frac()),
            |i| match items.get(i) {
                Some(m) => card_row::TileLabel::titled(&m.title, person.role(kind, i)),
                None => card_row::TileLabel::default(),
            },
            |_, _, _, _| {},
            measure,
        );
    }

    fn draw_shelf_state(&self, p: Painter, env: &Env, person: &Person, focus_elem: Option<u32>, measure: &dyn Measure) {
        if present(person).1 > 0 {
            return;
        }
        let ms = self.spin_ms as u32;
        if !person.landed && !person.unread {
            // The heading that has not arrived either.
            let y = self.shelf_row_y(person, 0) - SHELF_LABEL_H;
            crate::ui::widgets::skeleton_bar(
                p,
                Rect::new(MARGIN_X, y + TITLE_DY - 32.0, 214.0, 32.0),
                crate::ui::widgets::skeleton_phase(ms),
            );
        }
        self.shelf_state(person, ms)
            .focused(focus_elem == Some(RETRY_ELEM))
            .draw_measured(env, p, measure);
    }

}

/// Shelves, in flow order. Kind 0 = Movies, 1 = Shows.
fn shelf_title() -> [&'static std::ffi::CStr; NSHELF] { [nj_platform::i18n::msg::browse_kind_movies_c(), nj_platform::i18n::msg::browse_kind_shows_c()] }

// -------------------------------------------------------------------------------------------
// Focusable / Machine / Screen
// -------------------------------------------------------------------------------------------

impl<H: ContentLike + PersonLike> Focusable<H> for PersonScreen {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let Some(p) = self.person(cx) else {
            return;
        };
        if self.header_focusable(p) {
            out.push(GroupSpec {
                id: HEADER_GROUP,
                kind: GroupKind::Free,
                seat: Seat::First,
                reachable: AxisMask::VERTICAL,
                edge: [
                    EdgeRule::Stop,
                    EdgeRule::Geometric,
                    EdgeRule::Stop,
                    EdgeRule::Stop,
                ],
                extent: self.header_anchor(),
                len: 1,
                elem: ElemKind::Bare,
            });
        }
        if let Some(rect) = self.favourite_rect(cx.measure) {
            let down = if nshelves(p) > 0 || p.unread { EdgeRule::Geometric } else { EdgeRule::Stop };
            out.push(GroupSpec {
                id: FAV_GROUP,
                kind: GroupKind::Free,
                seat: Seat::First,
                reachable: AxisMask::BOTH,
                edge: [EdgeRule::Geometric, down, EdgeRule::Stop, EdgeRule::Stop],
                extent: rect,
                len: 1,
                elem: ElemKind::Bare,
            });
        }
        if let Some(extent) = self.retry_rect(p, cx.measure) {
            out.push(GroupSpec {
                id: STATUS_GROUP,
                kind: GroupKind::Free,
                seat: Seat::First,
                reachable: AxisMask::BOTH,
                edge: [EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop, EdgeRule::Stop],
                extent,
                len: 1,
                elem: ElemKind::Bare,
            });
        }
        for kind in 0..NSHELF {
            if let Some(shelf) = self.offset_shelf(p, kind) {
                Focusable::<H>::groups(&shelf, cx, out);
            }
        }
    }

    fn group_of(&self, key: &u32, cx: &Cx<'_, H>) -> Option<GroupId> {
        let p = self.person(cx)?;
        match self.locate(p, *key)? {
            Located::Header => self.header_focusable(p).then_some(HEADER_GROUP),
            Located::Retry => Some(STATUS_GROUP),
            Located::Favourite => self.favourite_offered().then_some(FAV_GROUP),
            Located::Shelf(kind, _) => self
                .offset_shelf(p, kind)
                .and_then(|s| Focusable::<H>::group_of(&s, key, cx)),
        }
    }

    fn neighbour(
        &self,
        key: nj_machine::machine::FocusKey<u32>,
        dir: Dir,
        cx: &Cx<'_, H>,
    ) -> Step<u32> {
        let Some(p) = self.person(cx) else {
            return Step::Edge;
        };
        match self.locate(p, key.elem) {
            Some(Located::Shelf(kind, _)) => self
                .offset_shelf(p, kind)
                .map(|s| Focusable::<H>::neighbour(&s, key, dir, cx))
                .unwrap_or(Step::Edge),
            _ => Step::Edge,
        }
    }

    fn place(&self, key: &u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        let p = self.person(cx)?;
        match self.locate(p, *key)? {
            Located::Header => {
                let r = self.header_rect();
                Some(Placed {
                    rect: r,
                    rest_rect: r,
                    clip: Rect::FULL,
                    index: Some(0),
                })
            }
            Located::Favourite => {
                let r = self.favourite_rect(cx.measure)?;
                Some(Placed { rect: r, rest_rect: r, clip: Rect::FULL, index: Some(0) })
            }
            Located::Retry => {
                let r = self.retry_rect(p, cx.measure)?;
                Some(Placed { rect: r, rest_rect: r, clip: Rect::FULL, index: Some(0) })
            }
            Located::Shelf(kind, _) => self
                .offset_shelf(p, kind)
                .and_then(|s| Focusable::<H>::place(&s, key, cx, at)),
        }
    }

    /// Keep the focus inside whatever the store currently holds — `ui/person.rs`'s `clamp_focus`,
    /// run every frame by the engine (§7.3 step 6) rather than only after a landing, and made pure
    /// by making the engine element itself a stable item identity rather than storing a cursor.
    fn reconcile(
        &self,
        want: nj_machine::machine::FocusKey<u32>,
        cx: &Cx<'_, H>,
    ) -> nj_machine::machine::FocusKey<u32> {
        let header_key = nj_machine::machine::FocusKey {
            entry: self.entry,
            elem: HEADER_ELEM,
        };
        let Some(p) = self.person(cx) else {
            return header_key;
        };
        match self.locate(p, want.elem) {
            Some(Located::Header) => self.home_key(p),
            Some(Located::Retry) => nj_machine::machine::FocusKey {
                entry: self.entry,
                elem: RETRY_ELEM,
            },
            Some(Located::Favourite) if self.favourite_offered() => nj_machine::machine::FocusKey {
                entry: self.entry,
                elem: FAV_ELEM,
            },
            Some(Located::Favourite) => self.fallback(p),
            Some(Located::Shelf(_, _)) => nj_machine::machine::FocusKey {
                entry: self.entry,
                elem: want.elem,
            },
            // A *Try again* that something landed on gives way to what landed, like a gone card.
            None if want.elem == RETRY_ELEM || self.card_for_elem(want.elem).is_some() => self.fallback(p),
            None => self.home_key(p),
        }
    }

    fn seat(&self, g: GroupId, from: Placed, cx: &Cx<'_, H>) -> nj_machine::machine::FocusKey<u32> {
        let Some(p) = self.person(cx) else {
            return nj_machine::machine::FocusKey {
                entry: self.entry,
                elem: HEADER_ELEM,
            };
        };
        if g == HEADER_GROUP {
            return nj_machine::machine::FocusKey {
                entry: self.entry,
                elem: HEADER_ELEM,
            };
        }
        if g == FAV_GROUP {
            return nj_machine::machine::FocusKey { entry: self.entry, elem: FAV_ELEM };
        }
        if g == STATUS_GROUP {
            return nj_machine::machine::FocusKey { entry: self.entry, elem: RETRY_ELEM };
        }
        for kind in 0..NSHELF {
            if SHELF_GROUP[kind] == g {
                return self
                    .offset_shelf(p, kind)
                    .map(|s| Focusable::<H>::seat(&s, g, from, cx))
                    .unwrap_or(nj_machine::machine::FocusKey {
                        entry: self.entry,
                        elem: HEADER_ELEM,
                    });
            }
        }
        nj_machine::machine::FocusKey {
            entry: self.entry,
            elem: HEADER_ELEM,
        }
    }
}

impl PersonScreen {
    /// The control-gone-under-focus fallback: the first PRESENT shelf's own head, else
    /// [`Self::home_key`]. Mirrors `clamp_focus`'s observed behaviour exactly — legacy's own comment claimed
    /// "the last shelf", which the code it sat above never actually did; this states what the code
    /// does, not what the comment said it did.
    fn fallback(&self, p: &Person) -> nj_machine::machine::FocusKey<u32> {
        for kind in 0..NSHELF {
            if !p.shelf(kind).is_empty() {
                return self.shelf_key(p, kind, 0);
            }
        }
        self.home_key(p)
    }
}

impl<H: ContentLike + PersonLike> Machine<H> for PersonScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::RestoreMemory(PageMemory::Person(memory)) => {
                self.restore(memory);
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                if self.favourite.poll() {
                    self.header_dirty = true;
                    fx.invalidate(Provenance::Landing(fx.from()));
                }
                self.tick(*t, cx, fx);
                Handled::Yes
            }
            ScreenEvent::Enter(_) | ScreenEvent::Uncover => {
                // Opening a person the store has is no request: it puts this page's one on top again.
                self.request_store(fx);
                // A Jellyfin person can be a favourite: read the mark the action shows.
                if !self.guid.is_empty() && crate::catalog::client_for(self.sid).is_some_and(|c| c.jf().is_some()) {
                    if let Some(read) = self.favourite.read(self.sid, &self.guid) {
                        fx.push(nj_machine::machine::Fx::App(read));
                    }
                }
                fx.invalidate(Provenance::Nav);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, by, .. } => {
                if matches!(
                    self.person(cx).and_then(|p| self.locate(p, to.elem)),
                    Some(Located::Header)
                ) && matches!(by, By::Dir | By::Pointer)
                {
                    self.header_marked = true;
                }
                if !cx.focus.page_held { self.unfree_shelf(to.elem, cx); }
                fx.invalidate(Provenance::Input);
                Handled::Yes
            }
            ScreenEvent::Activate(e) => {
                match self.person(cx).and_then(|p| self.locate(p, *e)) {
                    Some(Located::Header) => self.activate_header(cx, fx),
                    Some(Located::Favourite) => self.activate_favourite(fx),
                    Some(Located::Retry) => {
                        fx.push(nj_machine::machine::Fx::App(AppFx::Store(
                            crate::stores::StoreId::Person,
                            crate::stores::StoreCmd::Person(PersonCmd::Retry),
                        )));
                        fx.invalidate(Provenance::Input);
                    }
                    _ => {}
                }
                Handled::Yes
            }
            ScreenEvent::PressCommit(_) => {
                self.commit_card(cx, fx);
                Handled::Yes
            }
            ScreenEvent::PressHold(_) => {
                hold_card(self, self.focused_item(cx.focus.current, cx), cx, fx)
            }
            ScreenEvent::Input(InputEvent {
                kind:
                    InputKind::Key {
                        key,
                        edge: Edge::Down,
                        ..
                    },
                ..
            }) => {
                if *key == Key::Back {
                    fx.push(nj_machine::machine::Fx::App(AppFx::Content(
                        ContentReq::Back,
                    )));
                    return Handled::Yes;
                }
                Handled::No
            }
            ScreenEvent::Input(InputEvent {
                kind: InputKind::Click { hit, .. },
                ..
            }) => {
                if let Some(elem) = hit { self.unfree_shelf(*elem, cx); }
                Handled::No
            }
            ScreenEvent::Input(InputEvent {
                kind: InputKind::Pointer { .. },
                ..
            }) => {
                Handled::No
            }
            // The next tick holds the target to the page (`card_row::held_target`).
            ScreenEvent::Input(InputEvent { kind: InputKind::Wheel { dy }, .. }) => {
                self.scroll_target = card_row::wheel(self.scroll_target, *dy, f32::INFINITY);
                fx.invalidate(Provenance::Input);
                Handled::Yes
            }
            // The pointer's sideways glide moves the shelf under it, left where it put it until a key
            // moves along it or a click lands on one of its cards.
            ScreenEvent::Input(InputEvent { kind: InputKind::Pan { dx, y, .. }, .. }) => {
                if let Some(p) = self.person(cx).filter(|_| dx.is_finite()) {
                    let (kinds, n) = present(p);
                    let flow = self.live_flow(p, cx.focus.current.map(|key| key.elem));
                    let under = (0..n).find(|&i| {
                        let top = self.scroll.child_top(&flow, i + 1) - self.scroll.scroll.pos;
                        *y >= top && *y < top + flow.height(i + 1)
                    });
                    if let Some(kind) = under.map(|i| kinds[i]) {
                        fx.invalidate(Provenance::Input);
                        return self.shelves[kind].glide(*dx, p.shelf(kind).len(), &SHELF_STYLE);
                    }
                }
                Handled::No
            }
            ScreenEvent::StoreChanged(ord, _) if *ord == crate::stores::StoreId::Person.ord() => {
                self.header_dirty = true;
                self.refresh_store_cache(cx);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

impl<H: ContentLike + PersonLike> Screen<H> for PersonScreen {
    fn redraw_focused(&self, f: &mut DrawFrame<'_, '_, H>, focus: Option<nj_machine::machine::FocusKey<u32>>) {
        PersonScreen::redraw_focused::<H>(self, f, focus)
    }
    fn name(&self) -> &'static str {
        super::registry::word::PERSON
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<std::borrow::Cow<'_, str>> {
        None
    }
    fn prepare(&mut self, _b: &mut crate::ui::frame::Budget, _cx: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let p = f.painter.alpha(f.page_alpha);
        let cur = f.focus.current.map(|k| k.elem);
        let env = Env::inert();
        let Some(person) = self.person(f.cx) else {
            return;
        };
        self.amb.draw(p, Rect::FULL);
        let col = self.scroll;
        let live = self.live_flow(person, cur);
        col.draw(&live, &env, p, f.measure);
        self.draw_shelf_state(p, &env, person, cur, f.measure);

        self.record_stops(f, person, cur);
    }
    fn glides(&self) -> bool { true }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
    fn focus_source(&self) -> FocusSource {
        FocusSource::Engine
    }
    fn hit_source(&self) -> HitSource {
        HitSource::Engine
    }
    fn covered_surfaces_ready(&self) -> bool {
        self.covered_ready_c
    }
    fn links(&self, out: &mut Vec<Link>) {
        out.extend(self.links_c.iter().copied());
    }
    fn memory_at(&self, _focus: Option<nj_machine::machine::FocusKey<u32>>) -> PageMemory {
        PageMemory::Person(self.memory())
    }
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

impl PersonScreen {
    /// Register this frame's hit-map stops for the header/Favourite Bare rows — the shelves' own
    /// stops are the engine's ordinary `Card` hit-testing over [`OffsetShelf::place`], which needs
    /// no separate registration; only the two Bare rows (no drawn tile the strip already stops)
    /// need one, mirroring `screens::login::LoginScreen::draw_readout`'s single `f.stop(...)`.
    fn record_stops<H: ContentLike + PersonLike>(
        &self,
        f: &mut DrawFrame<'_, '_, H>,
        person: &Person,
        cur: Option<u32>,
    ) {
        if !f.records_stops() { return; }
        let hp = f.painter;
        if self.header_focusable(person) {
            f.stop(
                hp,
                Stop {
                    key: nj_machine::machine::FocusKey {
                        entry: self.entry,
                        elem: HEADER_ELEM,
                    },
                    rect: self.header_rect(),
                    rest_rect: self.header_rect(),
                    clip: Rect::FULL,
                    hover: Hover::Focus,
                    activate: Activate::Direct,
                },
            );
        }
        for kind in 0..NSHELF {
            let Some(shelf) = self.offset_shelf(person, kind) else {
                continue;
            };
            for elem in shelf.keys.iter().copied() {
                let Some(placed) = Focusable::<H>::place(&shelf, &elem, f.cx, At::Drawn) else {
                    continue;
                };
                f.stop(
                    hp,
                    Stop {
                        key: nj_machine::machine::FocusKey {
                            entry: self.entry,
                            elem,
                        },
                        rect: placed.rect,
                        rest_rect: placed.rest_rect,
                        clip: placed.clip,
                        hover: Hover::Focus,
                        activate: Activate::Press,
                    },
                );
            }
        }
        if let Some(r) = self.favourite_rect(f.measure).filter(|r| crate::ui::on_axis(r.y, r.h, SCR_H, 0.0)) {
            let hp = f.painter;
            f.stop(hp, Stop {
                key: nj_machine::machine::FocusKey { entry: self.entry, elem: FAV_ELEM },
                rect: r,
                rest_rect: r,
                clip: Rect::FULL,
                hover: Hover::Focus,
                activate: Activate::Direct,
            });
        }
        if let Some(r) = self.retry_rect(person, f.measure).filter(|r| crate::ui::on_axis(r.y, r.h, SCR_H, 0.0)) {
            f.stop(hp, Stop {
                key: nj_machine::machine::FocusKey { entry: self.entry, elem: RETRY_ELEM },
                rect: r,
                rest_rect: r,
                clip: Rect::FULL,
                hover: Hover::Focus,
                activate: Activate::Direct,
            });
        }
        let _ = cur;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::fixture::FixtureMeasure;
    use nj_machine::machine::{FocusRead, Host, InputOwner, PressRead, Tick};

    struct PersonHost;

    impl Host for PersonHost {
        type Arg = super::super::family::SettingsPage;
        type Fx = AppFx;
        type Msg = super::super::registry::AppMsg;
        type Elem = u32;
        type Views<'a> = crate::person::PersonView<'a>;
        type Init = super::super::family::NoInit;
        type Memory = PageMemory;
    }

    impl PersonLike for PersonHost {
        fn person<'a>(cx: &Cx<'a, Self>) -> crate::person::PersonView<'a> { cx.views }
    }

    fn item(rk: &str) -> PmsMovie {
        item_on(ServerId::UNSET, rk)
    }

    fn item_on(sid: ServerId, rk: &str) -> PmsMovie {
        PmsMovie {
            sid,
            rk: rk.to_string(),
            ..Default::default()
        }
    }

    fn cx<'a>(m: &'a dyn Measure, person: crate::person::PersonView<'a>) -> Cx<'a, PersonHost> {
        Cx {
            views: person,
            tick: Tick::default(),
            measure: m,
            press: PressRead::default(),
            focus: FocusRead::default(),
            owner: InputOwner::Entry(EntryId(0)),
        }
    }

    /// Mounts through [`PersonScreen::new`] (which issues the real `PersonCmd::Open`) and then
    /// seeds the shelves the way a landing does.
    fn seed(movies: usize, shows: usize) -> (crate::stores::person::PersonStore, PersonScreen) {
        let mut store = crate::stores::person::PersonStore::default();
        store.run(PersonCmd::Open {
            sid: ServerId::UNSET,
            key: "161".into(),
            guid: "5d77682aeb5d26001f1de4b0".into(),
            name: "Idina Menzel".into(),
            thumb: String::new(),
        });
        let mut s = PersonScreen::new(
            EntryId(0),
            ServerId::UNSET,
            "161".to_string(),
            "5d77682aeb5d26001f1de4b0".to_string(),
            "Idina Menzel".to_string(),
            String::new(),
        );
        store.install_for_test(
            (0..movies).map(|i| item(&format!("m{i}"))).collect(),
            (0..shows).map(|i| item(&format!("s{i}"))).collect(),
        );
        s.refresh_store_cache(&cx(&FixtureMeasure, store.view()));
        (store, s)
    }

    fn focus_of(s: &PersonScreen, store: &crate::stores::person::PersonStore, kind: usize, col: usize) -> nj_machine::machine::FocusKey<u32> {
        s.shelf_key(store.view().current().unwrap(), kind, col)
    }

    #[test]
    fn populated_person_geometry_uses_recorded_metrics() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(3, 2);
        store.install_profile_for_test(crate::jf::PersonProfile {
            bio: "A populated biography whose words must pass through the recorded measurement capability. ".repeat(60),
            born: "1987-01-08".into(),
            birthplace: "Somewhere".into(),
            ..Default::default()
        });
        s.favourite = super::super::registry::FavouriteMark::known_for_test(false);
        assert!(!store.view().current().unwrap().bio.is_empty());
        crate::ui::rec::assert_measured_geometry(|measure| {
            s.remeasure_header(store.view().current().unwrap(), measure);
            let context = cx(measure, store.view());
            let mut groups = Vec::new();
            Focusable::<PersonHost>::groups(&s, &context, &mut groups);
            assert_eq!(groups.len(), 4);
            let mut bits = Vec::new();
            for g in groups {
                bits.extend([g.extent.x, g.extent.y, g.extent.w, g.extent.h].map(f32::to_bits));
            }
            for key in [HEADER_ELEM, FAV_ELEM, focus_of(&s, &store, 0, 0).elem, focus_of(&s, &store, 1, 0).elem] {
                for at in [At::Drawn, At::SpringTarget] {
                    let p = Focusable::<PersonHost>::place(&s, &key, &context, at).unwrap();
                    bits.extend([p.rect.x, p.rect.y, p.rect.w, p.rect.h].map(f32::to_bits));
                }
            }
            bits
        });
        store.run(PersonCmd::Reset);
    }

    /// **The frozen-animator regression class, closed for the header skeleton's spinner (phase 12
    /// D4).** `spin_ms` used to be a raw `+= dt` accumulator with a separate, easy-to-forget
    /// `fx.note(Motion)` a few lines below it. Now it is `motion::Phase`, which reports from
    /// inside its own `advance`. A screen fresh off `PersonScreen::new` (no `install_for_test`,
    /// unlike `seed`) has `person()` answering `Some` with `profiled`/`profile_tried` both false —
    /// `facts_pending` — which is exactly the header-skeleton state the spinner animates, so this
    /// drives it through the real `Machine::step` `Tick` path.
    #[test]
    fn the_header_skeleton_spinner_reports_motion_while_facts_are_pending() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        crate::jf::seat::reset_for_test();
        let sid = crate::catalog::register_for_test("person-spinner-jf", "127.0.0.1", 1, "jf", "cid");
        crate::jf::seat::register(crate::catalog::client_for(sid).unwrap().origin());
        let mut store = crate::stores::person::PersonStore::default();
        store.run(PersonCmd::Open {
            sid, key: "161".into(),
            guid: "5d77682aeb5d26001f1de4b0".into(), name: "Idina Menzel".into(),
            thumb: String::new(),
        });
        let mut s = PersonScreen::new(
            EntryId(0),
            sid,
            "161".to_string(),
            "5d77682aeb5d26001f1de4b0".to_string(),
            "Idina Menzel".to_string(),
            String::new(),
        );
        let p = store.view().current().expect("Open seeds a pending Person synchronously");
        assert!(
            crate::person::facts_pending(p),
            "a fresh mount must start pending, or this test is not exercising the skeleton clock"
        );
        let m = FixtureMeasure;
        let cxv = cx(&m, store.view());
        let mut present = nj_machine::present::Present::new();
        let _ = present.take(0);
        let mut buf: Vec<nj_machine::machine::Stamped<PersonHost>> = Vec::new();
        for ms in [16, 32, 48] {
            let mut fx = Effects::new(
                &mut buf,
                nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present,
            );
            let ev = ScreenEvent::Tick(Tick { ms, dt_us: 16_667 });
            Machine::<PersonHost>::step(&mut s, &ev, &cxv, &mut fx);
            assert!(
                present.take(ms),
                "a pending header skeleton must present every frame it is on screen (ms={ms})"
            );
        }
        store.run(PersonCmd::Reset);
        crate::jf::seat::reset_for_test();
        crate::catalog::reset_servers_for_test();
    }

    #[test]
    fn enter_and_leave_emit_addressed_person_store_commands() {
        let mut screen = PersonScreen::new(
            EntryId(0), ServerId::from_raw(2), "161".into(), "person-guid".into(),
            "Person Name".into(), "thumb".into());
        let measure = FixtureMeasure;
        let mut present = nj_machine::present::Present::new();
        let mut out = Vec::new();
        {
            let context = cx(&measure, crate::person::PersonView::default());
            let mut fx = Effects::new(&mut out, nj_machine::machine::MachineId::Instance(
                nj_machine::machine::InstanceId(0)), &mut present);
            Machine::<PersonHost>::step(
                &mut screen, &ScreenEvent::Enter(Enter::Restored), &context, &mut fx);
        }
        assert!(matches!(&out[0].fx,
            nj_machine::machine::Fx::App(AppFx::Store(crate::stores::StoreId::Person,
                crate::stores::StoreCmd::Person(PersonCmd::Open { sid, key, guid, name, thumb })))
                if *sid == ServerId::from_raw(2) && key == "161" && guid == "person-guid"
                    && name == "Person Name" && thumb == "thumb"));
    }

    /// Focus left on a Favourite action that is not offered goes to the first present shelf.
    #[test]
    fn focus_on_an_unoffered_favourite_action_falls_to_the_first_shelf() {
        let _serial = nj_base::testlock::serial();
        let (mut store, s) = seed(1, 0);
        let m = FixtureMeasure;
        let want = nj_machine::machine::FocusKey {
            entry: EntryId(0),
            elem: FAV_ELEM,
        };
        let got = Focusable::<PersonHost>::reconcile(&s, want, &cx(&m, store.view()));
        assert_eq!(
            got,
            focus_of(&s, &store, 0, 0),
            "falls to the first present shelf's own head"
        );
        store.run(PersonCmd::Reset);
    }

    /// **`focused_item`/`focused_target` split** — mining `ui/person.rs`'s own regression: the
    /// header/Favourite rows hold no card at all, so a shelf tile's identity is the only thing OK
    /// should ever navigate to.
    #[test]
    fn focused_movie_answers_only_for_a_shelf_row() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(2, 0);
        assert!(s
            .focused_item(Some(nj_machine::machine::FocusKey {
                entry: s.entry,
                elem: HEADER_ELEM
            }), &cx(&FixtureMeasure, store.view()))
            .is_none());
        assert!(s
            .focused_item(Some(nj_machine::machine::FocusKey {
                entry: s.entry,
                elem: FAV_ELEM
            }), &cx(&FixtureMeasure, store.view()))
            .is_none());
        assert_eq!(
            s.focused_item(Some(focus_of(&s, &store, 0, 0)), &cx(&FixtureMeasure, store.view()))
                .map(|m| m.rk.as_str()),
            Some("m0")
        );
        assert_eq!(
            s.focused_item(Some(focus_of(&s, &store, 0, 1)), &cx(&FixtureMeasure, store.view()))
                .map(|m| m.rk.as_str()),
            Some("m1")
        );
        let _ = &mut s;
        store.run(PersonCmd::Reset);
    }

    /// A shelf that has vanished under the focus re-seats by IDENTITY first (the merge-redivide
    /// case), and only falls back to a plain index clamp when no identity is held — the two-step
    /// order `reconcile` must keep (module doc's worked trace).
    #[test]
    fn reconcile_reseats_by_identity_before_falling_back_to_index_clamp() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(4, 0);
        let want = focus_of(&s, &store, 0, 2);
        // the row is rebuilt with two items inserted ahead — "m2" is now at index 4
        let rebuilt: Vec<PmsMovie> = ["x0", "x1", "m0", "m1", "m2", "m3"]
            .iter()
            .map(|rk| item(rk))
            .collect();
        store.install_for_test(rebuilt, Vec::new());
        let m = FixtureMeasure;
        let got = Focusable::<PersonHost>::reconcile(&s, want, &cx(&m, store.view()));
        assert_eq!(
            got, want,
            "the engine key follows the card without a screen-owned cursor"
        );
        assert_eq!(
            s.locate(store.view().current().unwrap(), got.elem),
            Some(Located::Shelf(0, 4))
        );

        // the identity is gone entirely: falls back to clamping the SAME kind's own bounds
        store.install_for_test(vec![item("only")], Vec::new());
        let got = Focusable::<PersonHost>::reconcile(&s, want, &cx(&m, store.view()));
        assert_eq!(got, focus_of(&s, &store, 0, 0));
        let _ = &mut s;
        store.run(PersonCmd::Reset);
    }

    /// A shelf that disappears ENTIRELY (not merely shrinks) hands focus to the other present
    /// shelf, never leaving it pointed at a kind with nothing in it.
    #[test]
    fn a_vanished_shelf_kind_falls_back_to_the_other_present_shelf() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(2, 3);
        let want = focus_of(&s, &store, 1, 2);
        store.install_for_test(vec![item("m0")], Vec::new()); // shows vanished
        let m = FixtureMeasure;
        let got = Focusable::<PersonHost>::reconcile(&s, want, &cx(&m, store.view()));
        assert_eq!(
            got,
            focus_of(&s, &store, 0, 0),
            "movies is the only present shelf left"
        );
        let _ = &mut s;
        store.run(PersonCmd::Reset);
    }

    /// The action line follows the biography's text column, and in the compact header with no
    /// biography it stays in the centred identity stack.
    #[test]
    fn the_action_line_follows_the_biography_text_column() {
        let measure = FixtureMeasure;
        let long = "A long biography whose visible lines must all remain above the action. ".repeat(60);
        for (pending, bio) in [(false, "Short biography."), (false, long.as_str()), (true, "")] {
            let flow = header_flow(pending, bio, true, true, &measure);
            let action_y = flow.action_y.expect("the Favourite offers the action line");
            let biography_top = flow.bio_y.expect("biography or its placeholder is present");
            let biography_h = if pending { BIO_LEAD * BIO_LINES as f32 }
                else { bio_view(bio, 1.0, &measure).measure_h(BIO_W) };
            assert!(col_x(flow.exp_d) >= MARGIN_X + flow.exp_d + BAND_GAP,
                "the action must sit under the text, not the portrait");
            assert!((action_y - biography_top - biography_h - ACTION_GAP).abs() < 0.01);
            assert!(flow.exp_h >= action_y + LinkedHeading::HEIGHT, "the next shelf clears the action");
        }
        let bare = header_flow(false, "", false, true, &measure);
        let action_y = bare.action_y.unwrap();
        assert!((action_y - bare.name_y - measure.cap_h(theme::size::DISPLAY) - ACTION_GAP).abs() < 0.01,
            "without biography the centered identity and action remain one text stack");
        assert!(bare.exp_h >= action_y + LinkedHeading::HEIGHT);
    }

    /// The Favourite action sits in the text column, at rest and focused inside the safe frame in
    /// every shipped language.
    #[test]
    fn the_favourite_action_stays_inside_the_safe_frame() {
        let m = FixtureMeasure;
        let flow = header_flow(false, "A short biography.", false, true, &m);
        let x = col_x(flow.exp_d);
        let y = HEADER_TOP + flow.action_y.unwrap();
        for preference in nj_platform::i18n::SHIPPED {
            let locale = nj_platform::i18n::LocaleContext::resolve(preference, None, None, None, None);
            for label in [nj_platform::i18n::msg::jellyfin_favourites_add_in(&locale),
                nj_platform::i18n::msg::jellyfin_favourites_remove_in(&locale)] {
                let label = std::ffi::CString::new(label).unwrap();
                let w = crate::ui::widgets::Button::pill_w_measured(&label, theme::size::LABEL, true, false, &m);
                let rect = Rect::new(x, y, w, LinkedHeading::HEIGHT);
                for scale in [1.0, crate::ui::widgets::CTRL_FOCUS_SCALE] {
                    assert!(inside_safe(rect.scaled(scale)), "{preference:?} {label:?} at {scale}");
                }
            }
        }
    }

    /// Shelves that cannot be read: the read-out stands where the tiles would, its *Try again* is
    /// the page's focus when the header offers nothing, one press asks again, and what lands takes
    /// the control's place.
    #[test]
    fn a_person_whose_shelves_fail_offers_try_again_in_the_tiles_place() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        // A slot with no server behind it: its fetch fails as soon as it is pumped.
        let sid = ServerId::from_raw(0);
        let mut store = crate::stores::person::PersonStore::default();
        store.run(PersonCmd::Open { sid, key: "161".into(), guid: String::new(), name: "Ada".into(),
            thumb: String::new() });
        let mut s = PersonScreen::new(EntryId(0), sid, "161".into(), String::new(), "Ada".into(), String::new());
        store.pump(&nj_machine::landgate::Gate::default(), 0);
        let measure = FixtureMeasure;
        s.refresh_store_cache(&cx(&measure, store.view()));
        let person = store.view().current().unwrap();
        assert!(person.unread);
        s.remeasure_header(person, &measure);

        let at = |elem| nj_machine::machine::FocusKey { entry: EntryId(0), elem };
        let tiles_y = s.shelf_row_y(person, 0);
        let action = s.retry_rect(person, &measure).expect("Try again");
        assert!(action.y > tiles_y && action.y + action.h < tiles_y + CARD_H);
        let mut groups = Vec::new();
        Focusable::<PersonHost>::groups(&s, &cx(&measure, store.view()), &mut groups);
        assert_eq!(groups.iter().map(|g| g.id).collect::<Vec<_>>(), [STATUS_GROUP]);
        assert_eq!(Focusable::<PersonHost>::reconcile(&s, at(HEADER_ELEM), &cx(&measure, store.view())), at(RETRY_ELEM));

        let mut present = nj_machine::present::Present::new();
        let mut out = Vec::new();
        {
            let context = cx(&measure, store.view());
            let mut fx = Effects::new(&mut out, nj_machine::machine::MachineId::Instance(
                nj_machine::machine::InstanceId(0)), &mut present);
            Machine::<PersonHost>::step(&mut s, &ScreenEvent::Activate(RETRY_ELEM), &context, &mut fx);
        }
        assert!(out.iter().any(|st| matches!(&st.fx, nj_machine::machine::Fx::App(AppFx::Store(
            crate::stores::StoreId::Person, crate::stores::StoreCmd::Person(PersonCmd::Retry))))));

        // With a Favourite the header keeps the focus, and Down walks to Try again.
        s.favourite = super::super::registry::FavouriteMark::known_for_test(false);
        s.refresh_store_cache(&cx(&measure, store.view()));
        assert_eq!(Focusable::<PersonHost>::reconcile(&s, at(HEADER_ELEM), &cx(&measure, store.view())), at(HEADER_ELEM));
        assert!(s.links_c.iter().any(|l| l.from == FAV_GROUP && l.dir == Dir::Down && l.to == STATUS_GROUP));

        let place = s.shelf_row_y(store.view().current().unwrap(), 0);
        store.install_for_test(vec![item("m0")], Vec::new());
        s.refresh_store_cache(&cx(&measure, store.view()));
        assert_eq!(s.shelf_row_y(store.view().current().unwrap(), 0), place, "the shelf comes where the read-out was");
        assert!(s.retry_rect(store.view().current().unwrap(), &measure).is_none());
        assert_eq!(Focusable::<PersonHost>::reconcile(&s, at(RETRY_ELEM), &cx(&measure, store.view())),
            focus_of(&s, &store, 0, 0));
        store.run(PersonCmd::Reset);
    }

    /// A Jellyfin person's action line is the Favourite, and Down from the header lands on it.
    #[test]
    fn a_jellyfin_person_s_action_line_is_the_favourite_alone() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        crate::jf::seat::reset_for_test();
        let sid = crate::catalog::register_for_test("person-page-jf", "127.0.0.1", 1, "jf", "cid");
        crate::jf::seat::register(crate::catalog::client_for(sid).unwrap().origin());
        let mut store = crate::stores::person::PersonStore::default();
        let guid = "0123456789abcdef0123456789abcdef";
        store.run(PersonCmd::Open { sid, key: "77".into(), guid: guid.into(), name: "Ada".into(), thumb: String::new() });
        let mut s = PersonScreen::new(EntryId(0), sid, "77".into(), guid.into(), "Ada".into(), String::new());
        s.favourite = super::super::registry::FavouriteMark::known_for_test(false);
        let measure = FixtureMeasure;
        s.refresh_store_cache(&cx(&measure, store.view()));
        let p = store.view().current().unwrap();
        s.remeasure_header(p, &measure);
        let mut groups = Vec::new();
        Focusable::<PersonHost>::groups(&s, &cx(&measure, store.view()), &mut groups);
        assert!(groups.iter().any(|g| g.id == FAV_GROUP));
        assert!(s.links_c.iter().any(|l| l.from == HEADER_GROUP && l.dir == Dir::Down && l.to == FAV_GROUP),
            "Down from the header lands on the Favourite");
        assert!(s.links_c.iter().all(|l| l.from != FAV_GROUP || l.dir != Dir::Left), "nothing to its left");
        assert_eq!(s.favourite_rect(&measure).unwrap().x, col_x(s.header.exp_d));
        store.run(PersonCmd::Reset);
        crate::jf::seat::reset_for_test();
        crate::catalog::reset_servers_for_test();
    }

    /// The Favourite action sits between the header and the first shelf; OK flips it at once and
    /// sends the write for the person's own item.
    #[test]
    fn the_favourite_action_flips_on_ok() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(1, 0);
        s.favourite = super::super::registry::FavouriteMark::known_for_test(false);
        let measure = FixtureMeasure;
        s.refresh_store_cache(&cx(&measure, store.view()));
        assert!(s.links_c.iter().any(|l| l.from == HEADER_GROUP && l.dir == Dir::Down && l.to == FAV_GROUP));
        assert!(s.links_c.iter().any(|l| l.from == FAV_GROUP && l.dir == Dir::Up && l.to == HEADER_GROUP));
        assert!(s.links_c.iter().any(|l| l.from == FAV_GROUP && l.dir == Dir::Down && l.to == SHELF_GROUP[0]));
        let mut present = nj_machine::present::Present::new();
        let mut out = Vec::new();
        {
            let context = cx(&measure, store.view());
            let mut fx = Effects::new(&mut out, nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present);
            assert_eq!(Machine::<PersonHost>::step(&mut s, &ScreenEvent::Activate(FAV_ELEM), &context, &mut fx), Handled::Yes);
        }
        assert!(out.iter().any(|st| matches!(&st.fx, nj_machine::machine::Fx::App(AppFx::Favourite { id, on: true, .. })
            if id == "5d77682aeb5d26001f1de4b0")));
        assert_eq!(s.favourite.known(), Some(true));
        assert_eq!(s.favourite_label(), nj_platform::i18n::msg::jellyfin_favourites_remove_c());
        store.run(PersonCmd::Reset);
    }

    /// A page the pointer holds stays where the wheel put it, inside its content; one it does not hold
    /// follows its focus.
    #[test]
    fn the_wheel_moves_the_page_until_a_key_takes_it_back() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(12, 12);
        let measure = FixtureMeasure;
        let header = nj_machine::machine::FocusKey { entry: EntryId(0), elem: HEADER_ELEM };
        let run = |s: &mut PersonScreen, ev: ScreenEvent<PersonHost>, held: bool| {
            let mut context = cx(&measure, store.view());
            context.focus.current = Some(header);
            context.focus.page_held = held;
            let mut present = nj_machine::present::Present::new();
            let mut out = Vec::new();
            let mut fx = Effects::new(&mut out, nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present);
            Machine::<PersonHost>::step(s, &ev, &context, &mut fx);
        };
        let wheel = |dy| ScreenEvent::Input(InputEvent { at: Tick::default(),
            source: nj_machine::machine::Source::Script, kind: InputKind::Wheel { dy } });
        let frame = || ScreenEvent::Tick(Tick { ms: 0, dt_us: 16_667 });
        run(&mut s, wheel(-0.4), true);
        for _ in 0..180 { run(&mut s, frame(), true); }
        let rolled = s.scroll.scroll.pos;
        assert!((rolled - 0.4 * card_row::ROW_PITCH_FIXED).abs() < 1.0, "the page stays where the wheel put it: {rolled}");
        run(&mut s, wheel(-500.0), true);
        run(&mut s, frame(), true);
        assert!(s.scroll_target > rolled && s.scroll_target < 5.0 * SCR_H, "and ends with its content: {}", s.scroll_target);
        run(&mut s, frame(), false);
        assert_eq!(s.scroll_target, 0.0, "a page that is let go follows its focus");
        store.run(PersonCmd::Reset);
    }

    /// A refresh that takes the focused card away leaves the shelf the pointer glided where it is.
    #[test]
    fn a_removed_focus_moves_no_person_shelf_the_pointer_holds() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(12, 0);
        let measure = FixtureMeasure;
        let (gone, near) = (focus_of(&s, &store, 0, 0), focus_of(&s, &store, 0, 1));
        s.shelves[0].glide(500.0, 12, &SHELF_STYLE);
        let run = |s: &mut PersonScreen, ev: ScreenEvent<PersonHost>| {
            let mut context = cx(&measure, store.view());
            context.focus.current = Some(near);
            context.focus.page_held = true;
            let mut present = nj_machine::present::Present::new();
            let mut out = Vec::new();
            let mut fx = Effects::new(&mut out, nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present);
            Machine::<PersonHost>::step(s, &ev, &context, &mut fx);
        };
        run(&mut s, ScreenEvent::FocusMoved { from: Some(gone), to: near, by: By::Reconcile });
        for _ in 0..60 { run(&mut s, ScreenEvent::Tick(Tick { ms: 0, dt_us: 16_667 })); }
        assert_eq!(s.shelves[0].scroll_x(), 500.0);
        store.run(PersonCmd::Reset);
    }

    /// **The header is where the page has scrolled it.** A person with both shelves has a page longer than
    /// the screen: at its end the first shelf's heading stands where the header was, and a click there
    /// opened the biography.
    #[test]
    fn a_header_the_wheel_has_scrolled_takes_no_click_where_it_was() {
        use crate::ui::hit::{HitMap, PointerKind};
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(12, 12);
        let measure = FixtureMeasure;
        s.remeasure_header(store.view().current().unwrap(), &measure);
        let clicked = |s: &PersonScreen, y: f32| {
            let context = cx(&measure, store.view());
            let mut frame = DrawFrame::new(&context, crate::ui::Painter::root());
            s.record_stops(&mut frame, store.view().current().unwrap(), None);
            let mut hit = HitMap::new();
            hit.fill(frame.into_stops());
            hit.swap();
            hit.resolve(Some(s.entry), PointerKind::Click, MARGIN_X + 1.0, y, None).hit.map(|key| key.elem)
        };
        let was = Rect::new(MARGIN_X, HEADER_TOP, 1.0, s.header.exp_h);
        assert_eq!(clicked(&s, was.cy()), Some(HEADER_ELEM));
        let wheel = InputEvent { at: Tick::default(), source: nj_machine::machine::Source::Script, kind: InputKind::Wheel { dy: -500.0 } };
        for ev in [ScreenEvent::Input(wheel), ScreenEvent::Tick(Tick { ms: 0, dt_us: 16_667 })] {
            let mut context = cx(&measure, store.view());
            context.focus.page_held = true;
            let (mut present, mut out) = (nj_machine::present::Present::new(), Vec::new());
            Machine::<PersonHost>::step(&mut s, &ev, &context, &mut Effects::new(&mut out,
                nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)), &mut present));
        }
        let end = s.scroll_target;
        s.scroll.scroll.jump(end);
        let heading = s.shelf_row_y(store.view().current().unwrap(), 0) - 10.0;
        assert!(was.contains(MARGIN_X, heading) && heading > was.y + was.h - end, "premise: below the header, where it was");
        assert_eq!(clicked(&s, heading), None);
        s.scroll.scroll.jump(was.h * 0.5);
        assert_eq!(clicked(&s, was.y + was.h * 0.5 - 2.0), Some(HEADER_ELEM), "what still shows of it is still the header");
        store.run(PersonCmd::Reset);
    }

    /// The Favourite stop is appended after the shelf stops, so a stale unscrolled pill rectangle
    /// wins their overlap in `HitMap`'s last-stop z-order. Put a first-shelf tile exactly under
    /// that stale rectangle: the live, scrolled geometry must leave the click with the tile.
    #[test]
    fn a_scrolled_favourite_stop_does_not_steal_the_first_shelf_tile() {
        use crate::ui::hit::{HitMap, PointerKind};
        use crate::ui::screen::DrawFrame;

        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(2, 0);
        s.favourite = super::super::registry::FavouriteMark::known_for_test(false);
        let measure = FixtureMeasure;
        s.refresh_store_cache(&cx(&measure, store.view()));
        s.remeasure_header(store.view().current().unwrap(), &measure);
        s.header.exp_d = PORTRAIT_BARE;
        for _ in 0..120 {
            s.shelves[0].update(2, Some(1), &SHELF_STYLE, 0.016);
        }

        let key = focus_of(&s, &store, 0, 1);
        let stale_action = s.favourite_rect(&measure).expect("offered");
        let initial_tile = Focusable::<PersonHost>::place(
            &s, &key.elem, &cx(&measure, store.view()), At::Drawn)
            .expect("the seeded first-shelf tile is drawn");
        let scroll = initial_tile.rect.cy() - stale_action.cy();
        assert!(scroll > 0.0, "the shelf starts below the action line");
        s.scroll.scroll.jump(scroll);

        let context = cx(&measure, store.view());
        let tile = Focusable::<PersonHost>::place(&s, &key.elem, &context, At::Drawn)
            .expect("the scrolled first-shelf tile remains drawn");
        let stale_overlap = stale_action.intersect(tile.rect);
        assert!(stale_overlap.w > 0.0 && stale_overlap.h > 0.0,
            "the fixture must reproduce the stale pill/tile overlap");
        let (x, y) = (stale_overlap.cx(), stale_overlap.cy());
        let mut frame = DrawFrame::new(&context, crate::ui::Painter::root());
        s.record_stops(&mut frame, store.view().current().unwrap(), None);
        let mut hit = HitMap::new();
        hit.fill(frame.into_stops());
        hit.swap();
        let resolved = hit.resolve(Some(s.entry), PointerKind::Click, x, y, None);
        assert_eq!(resolved.hit, Some(key), "the tile must remain above no stale pill stop");

        let action = s.favourite_rect(&measure).unwrap();
        s.scroll.scroll.jump(s.scroll.scroll.pos + action.y + action.h + 1.0);
        let context = cx(&measure, store.view());
        let mut frame = DrawFrame::new(&context, crate::ui::Painter::root());
        s.record_stops(&mut frame, store.view().current().unwrap(), None);
        assert!(frame.stops().iter().all(|stop| stop.key.elem != FAV_ELEM),
            "an action wholly above the viewport registers no pointer stop");
        store.run(PersonCmd::Reset);
    }

    /// **Header pending vs answered-with-nothing vs answered-fully** — `header_flow`'s three
    /// states, mined from `ui/person.rs`'s own module doc ("Every header line below the name is
    /// optional… a header line is drawn only when it has content").
    #[test]
    fn header_flow_distinguishes_pending_from_answered_empty_from_answered_full() {
        let m = FixtureMeasure;
        // answered, with nothing: no reserved space for the life/bio lines at all.
        let flow = header_flow(false, "", false, false, &m);
        assert!(flow.life_y.is_none() && flow.bio_y.is_none());

        // pending: not yet asked at all — reserves the full placeholder stack even though every
        // cached run is still empty.
        let pending_flow = header_flow(true, "", false, false, &m);
        assert!(pending_flow.life_y.is_some() && pending_flow.bio_y.is_some());
        assert!(
            pending_flow.exp_h > flow.exp_h,
            "the placeholder reserves real room, not the bare header's"
        );

        // answered, WITH content: the runs actually drive the reserved space.
        let full_flow = header_flow(false, "", true, false, &m);
        assert!(full_flow.life_y.is_some());
        assert!(full_flow.bio_y.is_none(), "no biography was given");
    }

    /// **The `MORE` gate is the header's measured answer, not a per-frame wrap.** The set's
    /// person-page stack profile (2026-09-19) caught `draw_header` asking `bio_is_truncated` —
    /// a fresh `TextView` wrap of the whole bio, `TTF_SizeUTF8` per word — on every frame. The
    /// mark, OK's gate and `bio_available` now all read `bio_more`, which is `header_flow`'s
    /// `bio.truncates(BIO_W)` from the last remeasure, and it takes no measure capability at all.
    #[test]
    fn the_more_gate_reads_the_header_measure_not_a_fresh_wrap() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(1, 0);
        let m = FixtureMeasure;
        let long = "A biography far longer than the header's three lines can hold. ".repeat(40);
        for (bio, want) in [(long.as_str(), true), ("One short line.", false)] {
            let flow = header_flow(false, bio, false, false, &m);
            assert_eq!(flow.bio_truncated, bio_view(bio, 1.0, &m).truncates(BIO_W));
            assert_eq!(flow.bio_truncated, want, "fixture sanity for {:.20}", bio);
            s.header = flow;
            s.header_dirty = false;
            assert_eq!(s.bio_more(), want);
        }
        s.header = header_flow(false, &long, false, false, &m);
        s.header_dirty = true;
        assert!(!s.bio_more(), "a header awaiting its remeasure offers no panel yet");
        store.run(PersonCmd::Reset);
    }

    /// A page with NO shelves at all still walks header ↔ Favourite, and OK on either does nothing to
    /// the (nonexistent) catalog focus — `focused_movie` must answer `None` throughout.
    #[test]
    fn a_page_with_no_shelves_answers_no_focused_movie_anywhere() {
        let _serial = nj_base::testlock::serial();
        let (mut store, s) = seed(0, 0);
        assert!(s
            .focused_item(Some(nj_machine::machine::FocusKey {
                entry: s.entry,
                elem: HEADER_ELEM
            }), &cx(&FixtureMeasure, store.view()))
            .is_none());
        assert!(s
            .focused_item(Some(nj_machine::machine::FocusKey {
                entry: s.entry,
                elem: FAV_ELEM
            }), &cx(&FixtureMeasure, store.view()))
            .is_none());
        assert!(s
            .focused_item(Some(nj_machine::machine::FocusKey {
                entry: s.entry,
                elem: FIRST_CARD_ELEM
            }), &cx(&FixtureMeasure, store.view()))
            .is_none());
        let _ = &s;
        store.run(PersonCmd::Reset);
    }

    /// `PressCommit` leaves immediately through the content contract; there is no pending latch.
    #[test]
    fn press_commit_on_a_card_pushes_detail_as_an_effect() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(2, 0);
        let m = FixtureMeasure;
        let cxv = cx(&m, store.view());
        let mut present = nj_machine::present::Present::new();
        let mut buf: Vec<nj_machine::machine::Stamped<PersonHost>> = Vec::new();
        {
            let mut fx = Effects::new(
                &mut buf,
                nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present,
            );
            s.commit_card(&cxv, &mut fx);
        }
        assert!(buf.is_empty(), "no focus means no navigation effect");
        // Feed the identical `Cx` shape but with focus parked on the first movie tile.
        let cxv2 = Cx {
            views: store.view(),
            tick: Tick::default(),
            measure: &m,
            press: PressRead::default(),
            focus: FocusRead {
                current: Some(focus_of(&s, &store, 0, 0)),
            ..Default::default() },
            owner: InputOwner::Entry(EntryId(0)),
        };
        {
            let mut fx = Effects::new(
                &mut buf,
                nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present,
            );
            s.commit_card(&cxv2, &mut fx);
        }
        assert!(buf.iter().any(|st| matches!(
            &st.fx,
            nj_machine::machine::Fx::App(AppFx::Content(ContentReq::Push(ContentArg::Detail { sid, rk })))
                if *sid == ServerId::UNSET && rk == "m0"
        )));
        store.run(PersonCmd::Reset);
    }

    /// An explicit D-pad/pointer arrival on the header marks it (the bio truncation mark may show
    /// from then on); a landing that merely leaves the header as the resolved position (`Restore`)
    /// must not.
    #[test]
    fn focus_moved_marks_the_header_only_on_an_explicit_arrival() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(1, 0);
        let header_key = nj_machine::machine::FocusKey {
            entry: EntryId(0),
            elem: HEADER_ELEM,
        };
        let m = FixtureMeasure;
        let cxv = cx(&m, store.view());
        let mut present = nj_machine::present::Present::new();
        let mut buf: Vec<nj_machine::machine::Stamped<PersonHost>> = Vec::new();
        let mut fx = Effects::new(
            &mut buf,
            nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
            &mut present,
        );
        assert!(!s.header_marked);
        Machine::<PersonHost>::step(
            &mut s,
            &ScreenEvent::FocusMoved {
                from: None,
                to: header_key,
                by: By::Restore,
            },
            &cxv,
            &mut fx,
        );
        assert!(
            !s.header_marked,
            "a restore/landing is not an explicit arrival"
        );
        Machine::<PersonHost>::step(
            &mut s,
            &ScreenEvent::FocusMoved {
                from: None,
                to: header_key,
                by: By::Dir,
            },
            &cxv,
            &mut fx,
        );
        assert!(
            s.header_marked,
            "an explicit D-pad press onto the header marks it"
        );
        store.run(PersonCmd::Reset);
    }

    fn hash(s: &PersonScreen) -> u64 {
        let mut canon = Canon::new();
        LogicalState::write(s, &mut canon);
        canon.finish()
    }

    /// The interner and its future allocation point are machine decisions, even when two pages
    /// currently draw the same person. A summary-only hash would miss both differences.
    #[test]
    fn logical_state_hash_includes_the_full_card_registry_and_counter() {
        let _serial = nj_base::testlock::serial();
        let (mut store, a) = seed(1, 0);
        let mut b = PersonScreen::new(
            EntryId(0),
            ServerId::UNSET,
            "161".to_string(),
            "5d77682aeb5d26001f1de4b0".to_string(),
            "Idina Menzel".to_string(),
            String::new(),
        );
        b.cards = a.cards.clone();
        assert_eq!(
            hash(&a),
            hash(&b),
            "identical machine state hashes identically"
        );

        b.cards.next += 1;
        assert_ne!(hash(&a), hash(&b), "the future allocator is part of state");
        b.cards.next = a.cards.next;
        b.cards.keys[0].elem += 1;
        assert_ne!(hash(&a), hash(&b), "the identity registry is part of state");
        store.run(PersonCmd::Reset);
    }

    /// Entry eviction preserves the identity interner in PageMemory. A reordered landing after
    /// remount therefore resolves the old engine element to the same movie, not merely the same
    /// numeric slot.
    #[test]
    fn evict_remount_with_reordered_shelf_preserves_movie_identity() {
        let _serial = nj_base::testlock::serial();
        let (mut store, original) = seed(2, 0);
        let old_focus = focus_of(&original, &store, 0, 1);
        assert_eq!(
            original
                .focused_item(Some(old_focus), &cx(&FixtureMeasure, store.view()))
                .map(|m| m.rk.as_str()),
            Some("m1")
        );
        let PageMemory::Person(memory) =
            Screen::<PersonHost>::memory_at(&original, Some(old_focus))
        else {
            panic!("Person must persist its interner through PageMemory::Person");
        };

        let mut remounted = PersonScreen::new(
            EntryId(0),
            ServerId::UNSET,
            "161".to_string(),
            "5d77682aeb5d26001f1de4b0".to_string(),
            "Idina Menzel".to_string(),
            String::new(),
        );
        remounted.restore(&memory);
        store.install_for_test(vec![item("m1"), item("m0")], Vec::new());
        remounted.sync_card_keys(&cx(&FixtureMeasure, store.view()));
        let measure = FixtureMeasure;
        let restored = Focusable::<PersonHost>::reconcile(
            &remounted, old_focus, &cx(&measure, store.view()));
        assert_eq!(restored.elem, old_focus.elem);
        assert_eq!(
            remounted
                .focused_item(Some(restored), &cx(&FixtureMeasure, store.view()))
                .map(|m| m.rk.as_str()),
            Some("m1")
        );
        store.run(PersonCmd::Reset);
    }

    #[test]
    fn restoring_a_frozen_registry_never_rewinds_keys_minted_after_the_snapshot() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut screen) = seed(1, 0);
        let frozen = screen.memory();
        store.install_for_test(vec![item("m0"), item("newer")], Vec::new());
        screen.sync_card_keys(&cx(&FixtureMeasure, store.view()));
        let newer_elem = screen
            .elem_for(&store.view().current().unwrap().shelf(0)[1])
            .expect("the live body interned the later landing");
        let live_next = screen.cards.next;

        screen.restore(&frozen);

        assert_eq!(
            screen.elem_for(&store.view().current().unwrap().shelf(0)[1]),
            Some(newer_elem),
            "request-time memory merges into a live interner instead of replacing it"
        );
        assert_eq!(screen.cards.next, live_next);
        store.run(PersonCmd::Reset);
    }

    /// Another person's page on top, and Back: the first page has its titles, its card and its scroll
    /// at once, without a request having run.
    #[test]
    fn a_covered_page_keeps_its_person() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut first) = seed(3, 0);
        first.scroll.scroll.jump(173.0);
        first.sync_card_keys(&cx(&FixtureMeasure, store.view()));
        let focus = focus_of(&first, &store, 0, 2);
        store.run(PersonCmd::Open { sid: ServerId::UNSET, key: "other".into(),
            guid: "other-guid".into(), name: "Other Person".into(), thumb: String::new() });
        assert_eq!(store.view().current().map(|p| p.key.as_str()), Some("other"));
        assert_eq!(Focusable::<PersonHost>::reconcile(&first, focus, &cx(&FixtureMeasure, store.view())), focus);
        assert_eq!(first.focused_item(Some(focus), &cx(&FixtureMeasure, store.view())).map(|m| m.rk.as_str()), Some("m2"));
        // the upper page leaves the stack
        store.keep(|_, key| key != "other");
        assert_eq!(store.view().current().map(|p| p.key.as_str()), Some("161"));
        assert_eq!(first.scroll.scroll.pos, 173.0);
        store.run(PersonCmd::Reset);
    }

    #[test]
    fn back_and_hold_emit_their_content_effects_without_latches() {
        let _serial = nj_base::testlock::serial();
        let (mut store, mut s) = seed(1, 0);
        let measure = FixtureMeasure;
        let mut present = nj_machine::present::Present::new();
        let mut out = Vec::new();

        let mut run = |screen: &mut PersonScreen,
                       event: ScreenEvent<PersonHost>,
                       focus: Option<nj_machine::machine::FocusKey<u32>>| {
            let context = Cx {
                views: store.view(),
                tick: Tick::default(),
                measure: &measure,
                press: PressRead::default(),
                focus: FocusRead { current: focus , ..Default::default() },
                owner: InputOwner::Entry(screen.entry),
            };
            let mut fx = Effects::new(
                &mut out,
                nj_machine::machine::MachineId::Instance(nj_machine::machine::InstanceId(0)),
                &mut present,
            );
            Machine::<PersonHost>::step(screen, &event, &context, &mut fx)
        };

        let card = focus_of(&s, &store, 0, 0);
        assert_eq!(
            run(
                &mut s,
                ScreenEvent::PressHold(nj_machine::machine::PressId(2)),
                Some(card)
            ),
            Handled::Yes
        );
        let back = ScreenEvent::Input(InputEvent {
            at: Tick::default(),
            source: nj_machine::machine::Source::Replay,
            kind: InputKind::Key {
                key: Key::Back,
                sym: 0,
                wcode: 0,
                edge: Edge::Down,
                at_edge: false,
                held_ms: 0,
            },
        });
        assert_eq!(run(&mut s, back, Some(card)), Handled::Yes);
        drop(run);

        assert!(out.iter().any(|st| matches!(
            &st.fx,
            nj_machine::machine::Fx::App(AppFx::Content(ContentReq::ItemMenu(_)))
        )));
        assert!(out.iter().any(|st| matches!(
            &st.fx,
            nj_machine::machine::Fx::App(AppFx::Content(ContentReq::Back))
        )));
        store.run(PersonCmd::Reset);
    }

    #[test]
    fn header_geometric_anchor_is_not_its_pointer_hit_rectangle() {
        let _serial = nj_base::testlock::serial();
        let (mut store, s) = seed(1, 0);
        let anchor = s.header_anchor();
        let hit = s.header_rect();
        assert_eq!(anchor.x, MARGIN_X);
        assert_eq!(anchor.w, 0.0, "the navigation projection stays left-pinned");
        assert!(
            hit.w > 0.0 && hit.h > 0.0,
            "the drawn biography band is clickable"
        );

        let measure = FixtureMeasure;
        let placed = Focusable::<PersonHost>::place(
            &s, &HEADER_ELEM, &cx(&measure, store.view()), At::Drawn)
            .expect("the header is a real engine element");
        assert_eq!(
            (placed.rect.x, placed.rect.y, placed.rect.w, placed.rect.h),
            (hit.x, hit.y, hit.w, hit.h),
            "place and the recorded stop share the hit geometry"
        );
        store.run(PersonCmd::Reset);
    }

    #[test]
    fn focus_walks_only_the_shelves_that_exist() {
        let _serial = nj_base::testlock::serial();
        let (mut store, s) = seed(3, 0);
        let measure = FixtureMeasure;
        let context = cx(&measure, store.view());
        let mut groups = Vec::new();
        Focusable::<PersonHost>::groups(&s, &context, &mut groups);
        assert!(groups.iter().any(|g| g.id == SHELF_GROUP[0] && g.len == 3));
        assert!(!groups.iter().any(|g| g.id == SHELF_GROUP[1]));
        let last = focus_of(&s, &store, 0, 2);
        assert!(matches!(
            Focusable::<PersonHost>::neighbour(&s, last, Dir::Right, &context),
            Step::Edge
        ));
        store.run(PersonCmd::Reset);
    }

    #[test]
    fn the_first_shelf_fits_at_rest() {
        let h = shelf_block_h_at(card_row::under_band(1.0));
        for band in [PORTRAIT_BARE, PORTRAIT_EXP] {
            let top = HEADER_TOP + band + BAND_GAP_TO_SHELF;
            assert_eq!(reveal_block(0.0, top, h, top + h + BOTTOM_PAD), 0.0);
        }
    }

    #[test]
    fn reaching_the_second_shelf_scrolls_it_fully_into_view_and_no_further() {
        let h = shelf_block_h_at(card_row::under_band(1.0));
        let top = HEADER_TOP + PORTRAIT_EXP + BAND_GAP_TO_SHELF + h + SHELF_GAP;
        let content = top + h + BOTTOM_PAD;
        let want = reveal_block(0.0, top, h, content);
        assert!(want > 0.0);
        assert!(top + h - want <= SCR_H);
        assert!(top - want >= TOP_MARGIN);
    }

    #[test]
    fn a_shelf_here_pitches_like_a_shelf_on_home() {
        assert_eq!(
            SHELF_GAP + shelf_block_h_at(card_row::under_band(1.0)),
            crate::ui::consts::ROW_PITCH
        );
        assert_eq!(SHELF_LABEL_H, TITLE_DY + CARD_DY);
    }

}
