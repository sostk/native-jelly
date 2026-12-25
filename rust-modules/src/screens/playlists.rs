//! A Jellyfin video playlist belongs to the signed-in account. The same screen opens as the
//! artwork browser or as the destination picker for a movie or episode.
mod browse;
use std::borrow::Cow;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::catalog::ServerId;
use crate::jf::playlists::{Entry, Error, Playlist, Reply, Request};
use crate::screens::registry::{hold_menu, AppFx, AppLike, AppMsg, ContentArg, ContentReq, HomeTab, ItemMenuKind, BAND};
use crate::ui::form::{Form, FormSection, FormTable, RowKey, RowKind};
use crate::ui::frame::Budget;
use crate::ui::route_screen::{RouteGround, RouteLayout};
use crate::ui::screen::{At, By, Dir, DrawFrame, FocusTarget, Focusable, GroupSpec, Link, Part,
    Placed, RenderStrategy, Screen, ScreenEvent, Step};
use crate::ui::table::{Row, Section};
use crate::ui::table_screen::{Header, TableScreen};
use crate::ui::text_buffer::TextBuffer;
use crate::ui::Rect;
use nj_machine::machine::{Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId,
    Handled, InputKind, InstanceId, Key, LogicalState, Machine, MachineId, NavOp, TextEdit};
use nj_machine::present::Provenance;
use nj_platform::i18n::msg;

pub(crate) const NAME: &str = "playlists";
pub(crate) const ADD_NAME: &str = "playlist_add";
pub(crate) const SHAPE: &str = "Playlists{sid:u32,item:str,page:u8,list:str,entry:str,editing:bool,draft:str,caret:u32,notice:u8,busy:u8,lists:[{id:str,name:str,thumb:str,member_thumb:?str,overview:str,count:?u32}],entries:[{id:str,name:str,rk:str,thumb:str,overview:str,year:?u32,runtime:?u64,rating:?u64,certificate:str,genres:[str]}],sel:u32,scroll:f32,velocity:f32,keys:[(page:u8,id:str)],known:[(elem:u32,index:u32)]}";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Page { Lists, Entries, Actions, ConfirmRemove, Create, Rename, Added, Edit, QuickRemove }

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Create, Edit, Rename, Field, Save, Open, Up, Down, Remove, Confirm, Cancel, Retry, Done, PlayAll, Shuffle,
    List(String), Entry(String),
}

type PlaylistForm = Form<Action, (), Infallible>;
type Rows = FormSection<Action, (), Infallible>;

/// A playlist's or an entry's row takes the grid's interned key for that item ([`browse::GridKeys`])
/// as its focus key, and the server's id as the binding identity, so a press or a hold from the grid
/// and from the list name one item, including a duplicate video's own occurrence.
fn button(rows: Rows, action: Action, key: u32, row: Row) -> Rows {
    rows.item_keyed(action, RowKey(key), RowKind::Button, (), row)
}
fn command(rows: Rows, action: Action, key: u32, label: &str) -> Rows {
    button(rows, action, key, Row::new(label))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice { None, Failed, Forbidden, AlreadyPresent, PlayFailed }

struct Pending {
    request: Request,
    receipt: Receiver<Result<Reply, Error>>,
}

pub(crate) struct PlaylistsScreen {
    entry: EntryId,
    instance: InstanceId,
    sid: ServerId,
    item: Option<String>,
    page: Page,
    lists: Vec<Playlist>,
    member_covers: HashMap<String, String>,
    list: Option<Playlist>,
    entries: Vec<Entry>,
    selected: Option<String>,
    draft: TextBuffer,
    editing: bool,
    notice: Notice,
    pending: Option<Pending>,
    form: FormTable<Action, (), Infallible>,
    /// The page `form` was last built for, and where the Edit page's list stood when it was left
    /// for one of its entries: BACK, or the entry's own command, comes back to it.
    built: Option<Page>,
    edit_scroll: f32,
    ground: RouteGround,
    ground_ready: bool,
    /// The loop is drawing a play order. It owns the draw, so this only shows the wait.
    drawing: bool,
    scroll: crate::ui::Spring,
    /// The cards' focus pop, as every wall's. Presentation, not logical state.
    pops: crate::ui::poster_grid::CardPops,
    wait: crate::ui::widgets::PageWait,
    preview: Option<browse::Preview>,
    /// The grid's stable element keys: each playlist's and entry's id, interned in the order it
    /// first appeared, so focus follows the item rather than its position.
    keys: browse::GridKeys,
}

/// The user's playlists in the UI language's name order: a whole list shown by name, whose
/// order — the server's SortName — carries no meaning of its own.
fn sort_playlists(lists: &mut [crate::jf::playlists::Playlist]) {
    nj_platform::i18n::sort_by_name(lists, |p| &p.name);
}

/// The id `id`'s entry has in `now`, the same playlist as `shown` read again. An id that names a
/// position (`#`, a playlist holding a video twice) is new on every read: the entry is the one at the
/// same place, if it is the same video.
fn same_entry(shown: &[Entry], now: &[Entry], id: &str) -> Option<String> {
    let placed = || {
        let at = shown.iter().position(|e| e.id == id)?;
        now.get(at).filter(|e| e.rating_key == shown[at].rating_key)
    };
    let kept = || now.iter().find(|e| e.id == id);
    if id.starts_with('#') { placed().or_else(kept) } else { kept() }.map(|e| e.id.clone())
}

impl PlaylistsScreen {
    pub(crate) fn new(entry: EntryId, instance: InstanceId, sid: ServerId, item: Option<String>) -> Self {
        Self { entry, instance, sid, item, page: Page::Lists, lists: Vec::new(),
            member_covers: HashMap::new(), list: None,
            entries: Vec::new(), selected: None, draft: TextBuffer::new(String::new(), 0),
            editing: false, notice: Notice::None, pending: None,
            form: FormTable::new(BAND), built: None, edit_scroll: 0.0, ground: RouteGround::new(), ground_ready: false, drawing: false,
            scroll: crate::ui::Spring::at(0.0), pops: crate::ui::poster_grid::CardPops::new(), wait: Default::default(), preview: None, keys: browse::GridKeys::default() }
    }

    /// An item's element key; [`Self::form_rows`] interned every item before building the rows.
    fn item_key(&self, page: Page, id: &str) -> u32 {
        self.keys.elem(page, id).expect("form_rows syncs the keys before it builds the rows")
    }

    fn member(&self) -> Option<(usize, &Entry)> {
        let id = self.selected.as_ref()?;
        self.entries.iter().enumerate().find(|(_, e)| &e.id == id)
    }

    /// The page's rows, keyed so a playlist's or an entry's row carries the same element key its
    /// grid cell does ([`browse::GridKeys`]): the engine's focus, a press and a hold name one item
    /// whether they came from the grid or the list.
    fn form_rows(&mut self) -> PlaylistForm {
        self.keys.sync(&self.lists, &self.entries);
        self.rows()
    }

    fn rows(&self) -> PlaylistForm {
        let mut rows = FormSection::new("");
        let named = |name: &str| FormSection::from_head(Section::new(name).server_header());
        match self.page {
            Page::Lists => {
                rows = command(rows, Action::Create, 1, msg::jellyfin_playlist_new());
                for p in &self.lists {
                    rows = button(rows, Action::List(p.id.clone()), self.item_key(Page::Lists, &p.id),
                        Row::new(&p.name).server_label().chevron(self.item.is_none()));
                }
            }
            Page::Entries | Page::Edit => {
                if let Some(list) = &self.list { rows = named(&list.name); }
                rows = if self.page == Page::Edit {
                    command(rows, Action::Rename, 2, msg::jellyfin_playlist_rename())
                } else { command(rows, Action::Edit, browse::EDIT, msg::jellyfin_playlist_edit()) };
                if self.page == Page::Entries && self.can_play() {
                    rows = command(rows, Action::PlayAll, browse::PLAY_ALL, msg::browse_list_play_all());
                    rows = command(rows, Action::Shuffle, browse::SHUFFLE, msg::browse_detail_shuffle());
                }
                for e in &self.entries {
                    rows = button(rows, Action::Entry(e.id.clone()), self.item_key(Page::Entries, &e.id),
                        Row::new(&e.name).server_label().chevron(true));
                }
            }
            Page::Actions => {
                if let Some((i, e)) = self.member() {
                    rows = named(&e.name);
                    if !e.rating_key.is_empty() {
                        rows = command(rows, Action::Open, 3, msg::jellyfin_playlist_open());
                    }
                    if i > 0 { rows = command(rows, Action::Up, 4, msg::jellyfin_playlist_up()); }
                    if i + 1 < self.entries.len() {
                        rows = command(rows, Action::Down, 5, msg::jellyfin_playlist_down());
                    }
                    rows = button(rows, Action::Remove, 6, Row::new(msg::jellyfin_playlist_remove()).destructive(true));
                }
            }
            Page::ConfirmRemove | Page::QuickRemove => {
                if let Some((_, e)) = self.member() { rows = named(&e.name); }
                rows = command(rows, Action::Cancel, 7, msg::settings_cancel());
                rows = button(rows, Action::Confirm, 8, Row::new(msg::jellyfin_playlist_remove()).destructive(true));
            }
            Page::Create | Page::Rename => {
                let mut field = Row::new(msg::jellyfin_playlist_name());
                if self.editing {
                    let (before, after) = self.draft.text().split_at(self.draft.caret());
                    field = field.detail(format!("{before}|{after}")).server_detail();
                } else if !self.draft.text().is_empty() {
                    field = field.detail(self.draft.text()).server_detail();
                }
                rows = button(rows, Action::Field, 9, field);
                rows = command(rows, Action::Save, 10, msg::jellyfin_playlist_save()).disabled(self.draft.text().trim().is_empty());
            }
            Page::Added => {
                if let Some(list) = &self.list { rows = named(&list.name); }
                rows = command(rows, Action::Done, 11, msg::settings_done());
            }
        }
        // A browsing page has no such row: its Try again is the read-out's (`browse`).
        if self.notice != Notice::None && !self.browsing() && matches!(self.page, Page::Lists | Page::Edit) {
            rows = command(rows, Action::Retry, 12, msg::settings_retry());
        }
        Form::new().section(rows)
    }

    /// Is there an entry to play? Audio entries have no key.
    fn can_play(&self) -> bool {
        self.entries.iter().any(|e| !e.rating_key.is_empty())
    }

    fn play_list<H: AppLike>(&mut self, shuffle: bool, from: Option<String>, fx: &mut Effects<'_, H>) {
        let Some(list) = &self.list else { return };
        self.drawing = true;
        self.notice = Notice::None;
        fx.push(Fx::App(AppFx::Content(ContentReq::PlayList { sid: self.sid,
            request: crate::catalog::ListRequest {
                list: crate::catalog::ListSource::Playlist(list.id.clone()), shuffle, from } })));
        fx.invalidate(Provenance::Input);
    }

    /// Is this page still showing `playlist`'s entries? Its lists, entries and editor are one
    /// screen, so the loop cannot tell from navigation that the viewer left the one a play
    /// order is being drawn for.
    pub(crate) fn shows_entries_of(&self, playlist: &str) -> bool {
        self.page == Page::Entries && self.list.as_ref().is_some_and(|p| p.id == playlist)
    }

    fn status(&self) -> &'static str {
        match self.pending.as_ref().map(|p| &p.request) {
            Some(Request::List) => msg::jellyfin_playlist_loading(),
            Some(Request::Entries { .. }) => msg::jellyfin_playlist_loading_entries(),
            Some(_) => msg::settings_playback_saving(),
            None => match self.notice {
                Notice::Forbidden => msg::jellyfin_playlist_denied(),
                Notice::Failed | Notice::PlayFailed => msg::jellyfin_playlist_failed(),
                Notice::AlreadyPresent => msg::jellyfin_playlist_already_present(),
                Notice::None => match self.page {
                    Page::Lists if self.lists.is_empty() => msg::jellyfin_playlist_none(),
                    Page::Lists if self.item.is_some() => msg::jellyfin_playlist_pick(),
                    Page::Entries | Page::Edit if self.entries.is_empty() => msg::jellyfin_playlist_empty(),
                    Page::ConfirmRemove | Page::QuickRemove => msg::jellyfin_playlist_confirm(),
                    Page::Added => msg::jellyfin_playlist_saved(),
                    _ => "",
                },
            }
        }
    }

    /// The two-column route frame for the table pages. As a page the screen sits under the tab
    /// bar, so its frame starts where the poster pages' header does; the destination picker is a
    /// surface without the bar and keeps the full-screen route frame.
    fn layout(&self) -> RouteLayout {
        if self.item.is_some() { RouteLayout::screen() } else { RouteLayout::below_tab_bar() }
    }

    fn view(&self) -> TableScreen<'_> {
        let title = match self.page {
            Page::Create => msg::jellyfin_playlist_new(),
            Page::Rename => msg::jellyfin_playlist_rename(),
            Page::Edit | Page::Actions | Page::ConfirmRemove => msg::jellyfin_playlist_edit(),
            Page::QuickRemove => msg::jellyfin_playlist_remove(),
            _ if self.item.is_some() => msg::jellyfin_playlist_add(),
            _ => msg::jellyfin_playlist_title(),
        };
        TableScreen::new(Header::new(self.layout(), None, title, self.status()),
            &self.form.table, GroupId(0), self.entry).keyed(&self.form).uncommitted(self.editing)
    }

    fn rebuild<H: AppLike>(&mut self, prefer: Option<Action>, fx: &mut Effects<'_, H>) {
        self.drawing &= self.page == Page::Entries;
        let rows = self.form_rows();
        let from = self.built.replace(self.page);
        if from == Some(Page::Edit) && self.page != Page::Edit { self.edit_scroll = self.form.table.scroll_pos(); }
        if from == Some(self.page) {
            self.form.set_or_open(rows, prefer.as_ref());
        } else if self.page == Page::Edit && matches!(from, Some(Page::Actions | Page::ConfirmRemove | Page::Rename)) {
            self.form.restore(rows, prefer.as_ref(), self.edit_scroll);
        } else {
            self.form.open(rows, prefer.as_ref());
        }
        self.form.table.list_focused = true;
        // A whole page that could not be read puts the focus on its Try again; a playlist's page
        // keeps it on the toolbar, above the part that failed.
        let seat = if self.page == Page::Lists && self.unread() { Some(browse::RETRY) }
            else { self.form.selected_key().map(|key| key.0) };
        if let Some(elem) = seat {
            fx.seat(FocusTarget::Elem(FocusKey { entry: self.entry, elem }));
        }
        fx.invalidate(Provenance::Input);
    }

    fn request<H: AppLike>(&mut self, request: Request, fx: &mut Effects<'_, H>) {
        if self.pending.is_some() { return; }
        let (reply, receipt) = mpsc::channel();
        // A page asked again from its read-out keeps the failure until the answer, so that its
        // Try again and the focus on it stay.
        if !self.unread() { self.notice = Notice::None; }
        self.pending = Some(Pending { request: request.clone(), receipt });
        fx.push(Fx::App(AppFx::Playlist { sid: self.sid, request, reply }));
        fx.invalidate(Provenance::Input);
    }

    /// Read the page's list again.
    fn reload<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        if matches!(self.page, Page::Edit | Page::Entries) { self.load_entries(fx); }
        else { self.request(Request::List, fx); }
    }

    fn load_entries<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        if let Some(p) = &self.list { self.request(Request::Entries { playlist: p.id.clone() }, fx); }
    }

    /// The playlist's own count and stand-in cover follow its entries.
    fn entries_changed(&mut self) {
        let Some(list) = &mut self.list else { return };
        list.count = Some(self.entries.len() as u32);
        if list.thumb.is_empty() {
            if let Some(e) = self.entries.iter().find(|e| !e.thumb.is_empty()) {
                self.member_covers.insert(list.id.clone(), e.thumb.clone());
            } else { self.member_covers.remove(&list.id); }
        }
        if let Some(root) = self.lists.iter_mut().find(|p| p.id == list.id) {
            root.count = list.count;
        }
    }

    /// Land a reply if one arrived; the grid's keys follow whatever it changed.
    fn poll<H: AppLike>(&mut self, strip_focused: bool, fx: &mut Effects<'_, H>) {
        self.poll_reply(strip_focused, fx);
        self.keys.sync(&self.lists, &self.entries);
    }

    fn poll_reply<H: AppLike>(&mut self, strip_focused: bool, fx: &mut Effects<'_, H>) {
        let Some(pending) = &self.pending else { return };
        let result = match pending.receipt.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(Error::Failed),
            Err(TryRecvError::Empty) => return,
        };
        let was_unread = self.unread();
        let Some(pending) = self.pending.take() else { return };
        self.preview = None;
        self.notice = Notice::None;
        let mut seat = self.form.selected_id().cloned();
        match (pending.request, result) {
            (Request::List, Ok(Reply::Lists(lists))) => {
                self.member_covers.clear();
                self.lists = lists;
                sort_playlists(&mut self.lists);
                if self.browsing() { seat = self.lists.first().map(|p| Action::List(p.id.clone())); }
            }
            (Request::Entries { .. }, Ok(Reply::Entries(entries))) => {
                let shown = std::mem::replace(&mut self.entries, entries);
                if let Some(id) = self.selected.take() {
                    self.selected = Some(same_entry(&shown, &self.entries, &id).unwrap_or(id));
                }
                self.entries_changed();
                if !shown.is_empty() {
                    // read again under the viewer: the cursor stays on what it is on now
                    seat = match seat {
                        Some(Action::Entry(id)) => same_entry(&shown, &self.entries, &id).or_else(|| {
                            let at = shown.iter().position(|e| e.id == id)?.min(self.entries.len().checked_sub(1)?);
                            Some(self.entries[at].id.clone())
                        }).map(Action::Entry),
                        Some(Action::Retry) => self.member().map(|(_, e)| Action::Entry(e.id.clone())),
                        other => other,
                    };
                } else if self.member().is_some() {
                    seat = self.selected.clone().map(Action::Entry);
                } else if self.browsing() {
                    seat = self.entries.first().map(|e| Action::Entry(e.id.clone()));
                }
            }
            (Request::Create { .. }, Ok(Reply::Created(list))) => {
                self.lists.push(list.clone());
                sort_playlists(&mut self.lists);
                self.list = Some(list);
                self.page = if self.item.is_some() { Page::Added } else { Page::Entries };
                self.entries.clear();
                if self.page == Page::Entries { self.load_entries(fx); }
                seat = None;
            }
            (Request::Add { .. }, Ok(reply @ (Reply::Saved | Reply::AlreadyPresent))) => {
                if reply == Reply::AlreadyPresent { self.notice = Notice::AlreadyPresent; }
                self.page = Page::Added;
                seat = None;
            }
            (Request::Rename { playlist, name }, Ok(Reply::Saved)) => {
                if let Some(p) = self.lists.iter_mut().find(|p| p.id == playlist) { p.name.clone_from(&name); }
                sort_playlists(&mut self.lists);
                if let Some(p) = &mut self.list { p.name = name; }
                self.page = Page::Edit;
                seat = Some(Action::Rename);
            }
            (request @ (Request::Move { .. } | Request::Remove { .. }), Ok(Reply::Saved)) => {
                // The saved change shows at once, on the entries already here. The server's order is
                // read again behind it, including changes made from another client. If that read fails,
                // copies of one video that share an id refuse further edits until the playlist is
                // opened again: their ids name the order before the change.
                if matches!(request, Request::Remove { .. }) {
                    self.selected = self.member().and_then(|(i, _)| self.entries.get(i + 1)
                        .or_else(|| self.entries.get(i.checked_sub(1)?))).map(|e| e.id.clone());
                }
                self.page = if self.page == Page::QuickRemove { Page::Entries } else { Page::Edit };
                match request {
                    Request::Move { entry, index, .. } => {
                        if let Some(from) = self.entries.iter().position(|e| e.id == entry) {
                            let entry = self.entries.remove(from);
                            self.entries.insert(index.min(self.entries.len()), entry);
                        }
                    }
                    Request::Remove { entry, .. } => self.entries.retain(|e| e.id != entry),
                    _ => {}
                }
                self.entries_changed();
                self.load_entries(fx);
                seat = self.member().map(|(_, e)| Action::Entry(e.id.clone()));
            }
            (_, Err(Error::Forbidden)) => self.notice = Notice::Forbidden,
            _ => self.notice = Notice::Failed,
        }
        // Focus is not taken from the tab strip, nor moved by a page that failed once more: its
        // Try again is where it was.
        if self.browsing() && (strip_focused || (was_unread && self.unread())) {
            let rows = self.form_rows();
            self.built = Some(self.page);
            self.form.set_or_open(rows, seat.as_ref());
            fx.invalidate(Provenance::Input);
        } else { self.rebuild(seat, fx); }
    }

    fn keyboard<H: AppLike>(&mut self, up: bool, fx: &mut Effects<'_, H>) {
        self.editing = up;
        fx.push(Fx::Deliver(MachineId::Instance(self.instance), Delivery::Keyboard { up }));
    }

    fn back<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) -> Handled {
        if self.editing {
            self.keyboard(false, fx);
            self.rebuild(Some(Action::Field), fx);
            return Handled::Yes;
        }
        match self.pending.as_ref().map(|pending| &pending.request) {
            // Entries already shown are being read again behind the page: going back to them waits
            // for nothing and stops nothing.
            Some(Request::Entries { .. }) if self.page != Page::Entries && !self.entries.is_empty() => {}
            Some(Request::List | Request::Entries { .. }) => self.pending = None,
            // Keep this operation's destination and draft until its receipt arrives.
            Some(_) => return Handled::Yes,
            None => {}
        }
        let (page, seat) = match self.page {
            Page::Lists if self.item.is_none() => {
                fx.push(Fx::App(AppFx::Content(ContentReq::Back)));
                return Handled::Yes;
            }
            Page::Lists | Page::Added => return Handled::No,
            Page::Create => (Page::Lists, Some(Action::Create)),
            Page::Entries => (Page::Lists, self.list.as_ref().map(|p| Action::List(p.id.clone()))),
            Page::Edit => (Page::Entries, self.selected.clone().map(Action::Entry).or(Some(Action::Edit))),
            Page::Rename => (Page::Edit, Some(Action::Rename)),
            Page::Actions => (Page::Edit, self.selected.clone().map(Action::Entry)),
            Page::ConfirmRemove => (Page::Actions, Some(Action::Remove)),
            Page::QuickRemove => (Page::Entries, self.selected.clone().map(Action::Entry)),
        };
        self.page = page;
        self.notice = Notice::None;
        // A page left with nothing on it may have been one that could not be read.
        if self.browsing() && self.len() == 0 { self.reload(fx); }
        self.rebuild(seat, fx);
        Handled::Yes
    }

    fn activate<H: AppLike>(&mut self, elem: u32, fx: &mut Effects<'_, H>) {
        if self.item.is_none() && elem >= crate::ui::dispatch::STRIP_BASE {
            if !self.browsing() { return; }
            let request = match HomeTab::from_strip_elem(elem) {
                Some(HomeTab::Playlists) => {
                    if self.page == Page::Entries {
                        self.back(fx);
                    }
                    return;
                }
                Some(tab) => ContentReq::MainTab(tab),
                None if elem == crate::ui::dispatch::STRIP_BASE + 4 => ContentReq::Account,
                None => return,
            };
            fx.push(Fx::App(AppFx::Content(request)));
            return;
        }
        if self.pending.is_some() { return; }
        if elem == browse::RETRY && self.browsing() { return self.reload(fx); }
        let Some(index) = self.form.index_of_key(RowKey(elem)) else { return };
        if self.form.activate(index).is_none() { return; }
        let Some(action) = self.form.id_at(index).cloned() else { return };
        self.notice = Notice::None;
        match action {
            Action::Edit => {
                self.page = Page::Edit;
                self.rebuild(Some(Action::Rename), fx);
            }
            Action::Create | Action::Rename => {
                let name = if action == Action::Create {
                    self.page = Page::Create;
                    String::new()
                } else {
                    let Some(p) = &self.list else { return };
                    self.page = Page::Rename;
                    p.name.clone()
                };
                self.draft = TextBuffer::new(name, usize::MAX);
                self.keyboard(true, fx);
                self.rebuild(Some(Action::Field), fx);
            }
            Action::Field => {
                self.keyboard(true, fx);
                self.rebuild(Some(Action::Field), fx);
            }
            Action::Save => {
                let name = self.draft.text().trim().to_owned();
                if name.is_empty() { return; }
                let request = match (&self.page, &self.list) {
                    (Page::Create, _) => Request::Create { name, item: self.item.clone() },
                    (Page::Rename, Some(list)) => Request::Rename { playlist: list.id.clone(), name },
                    _ => return,
                };
                if self.editing { self.keyboard(false, fx); }
                self.request(request, fx);
            }
            Action::List(id) => {
                let Some(list) = self.lists.iter().find(|p| p.id == id).cloned() else { return };
                self.list = Some(list);
                self.selected = None;
                self.entries.clear();
                if let Some(item) = self.item.clone() {
                    self.request(Request::Add { playlist: id, item }, fx);
                } else {
                    self.page = Page::Entries;
                    self.scroll = crate::ui::Spring::at(0.0);
                    self.load_entries(fx);
                    self.rebuild(None, fx);
                }
            }
            Action::Entry(id) => {
                self.selected = Some(id);
                if self.page == Page::Edit {
                    self.page = Page::Actions;
                    self.rebuild(None, fx);
                } else { self.open_member(fx); }
            }
            Action::Open => self.open_member(fx),
            Action::Up | Action::Down | Action::Confirm => {
                let Some((position, member)) = self.member() else { return };
                let Some(list) = &self.list else { return };
                let playlist = list.id.clone();
                let entry = member.id.clone();
                let request = match action {
                    Action::Up if position > 0 => Request::Move { playlist, entry, index: position - 1 },
                    Action::Down if position + 1 < self.entries.len() =>
                        Request::Move { playlist, entry, index: position + 1 },
                    Action::Confirm => Request::Remove { playlist, entry },
                    _ => return,
                };
                self.request(request, fx);
            }
            Action::Remove => {
                self.page = Page::ConfirmRemove;
                self.rebuild(Some(Action::Cancel), fx);
            }
            Action::Cancel => { self.back(fx); }
            Action::Retry => self.reload(fx),
            Action::Done => fx.push(Fx::Nav(NavOp::Dismiss(self.entry))),
            Action::PlayAll | Action::Shuffle => self.play_list(action == Action::Shuffle, None, fx),
        }
    }

    /// The entry a hold is on, selected for the menu's rows to act on: its occurrence id and whether it
    /// can be played.
    fn hold_entry(&mut self, elem: u32) -> Option<(String, bool)> {
        if self.page != Page::Entries || !self.browsing() || self.pending.is_some() { return None; }
        let Some(Action::Entry(id)) = self.form.index_of_key(RowKey(elem)).and_then(|i| self.form.id_at(i)) else { return None };
        self.selected = Some(id.clone());
        self.notice = Notice::None;
        self.member().map(|(_, e)| (e.id.clone(), !e.rating_key.is_empty()))
    }

    /// The hold menu's *Remove from playlist*: ask first, on the safe answer.
    fn remove_held<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.page != Page::Entries || !self.browsing() || self.member().is_none() { return; }
        self.page = Page::QuickRemove;
        self.rebuild(Some(Action::Cancel), fx);
    }

    fn open_member<H: AppLike>(&self, fx: &mut Effects<'_, H>) {
        if let Some((_, e)) = self.member().filter(|(_, e)| !e.rating_key.is_empty()) {
            fx.push(Fx::App(AppFx::Content(ContentReq::Present(ContentArg::Detail {
                sid: self.sid, rk: e.rating_key.clone(),
            }))));
        }
    }

    fn edit<H: AppLike>(&mut self, edit: &TextEdit, fx: &mut Effects<'_, H>) {
        self.draft.edit(edit);
        // Repaint the caret, but leave focus owned by the keyboard until it closes.
        let rows = self.form_rows();
        self.form.set_or_open(rows, Some(&Action::Field));
        fx.invalidate(Provenance::Input);
    }
}

impl<H: AppLike> Machine<H> for PlaylistsScreen {
    type Ev = ScreenEvent<H>;
    /// Every event can land a list; the grid's keys are brought up to date after each, before the
    /// engine reconciles its focus against them.
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        let handled = self.step_event(ev, cx, fx);
        self.keys.sync(&self.lists, &self.entries);
        handled
    }
}

impl PlaylistsScreen {
    fn step_event<H: AppLike>(&mut self, ev: &ScreenEvent<H>, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                self.request(Request::List, fx);
                self.rebuild(Some(Action::Create), fx);
            }
            ScreenEvent::Tick(t) => {
                let focus = cx.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem);
                self.poll(focus.is_some_and(|e| e >= crate::ui::dispatch::STRIP_BASE), fx);
                self.wait.tick(self.browsing() && self.len() == 0 && self.pending.is_some(), *t, &mut fx.present());
                if self.browsing() { self.tick_grid(focus, t.dt(), fx); }
                else { self.form.table.update(t.dt(), self.layout().sectioned_table().h); }
            }
            ScreenEvent::Activate(key) => self.activate(*key, fx),
            ScreenEvent::PressHold(_) if self.page == Page::Entries => {
                let held = cx.focus.current.filter(|k| k.entry == self.entry).and_then(|k| self.hold_entry(k.elem));
                if let Some((id, playable)) = held {
                    return hold_menu(self, self.sid, &id, ItemMenuKind::PlaylistEntry { playable }, cx, fx);
                }
            }
            ScreenEvent::PressCommit(_) if self.browsing() => {
                if let Some(key) = cx.focus.current.filter(|k| k.entry == self.entry) {
                    self.activate(key.elem, fx);
                }
            }
            ScreenEvent::App(AppMsg::ListPlayFrom { rk }) => {
                // The menu names the occurrence; the list is asked for the title it holds.
                if let Some(from) = self.entries.iter().find(|e| &e.id == rk).map(|e| e.rating_key.clone()) {
                    self.play_list(false, Some(from), fx);
                }
            }
            ScreenEvent::App(AppMsg::ListRemove) => self.remove_held(fx),
            ScreenEvent::App(AppMsg::ListDrawn { failed }) => {
                self.drawing = false;
                if *failed { self.notice = Notice::PlayFailed; }
                self.keys.sync(&self.lists, &self.entries);
                if self.browsing() {
                    let seat = self.form.selected_id().cloned();
                    let rows = self.form_rows();
                    self.form.set_or_open(rows, seat.as_ref());
                }
                fx.invalidate(Provenance::Input);
            }
            // A draw the viewer walked away from is dropped without a word.
            ScreenEvent::Uncover => self.drawing = false,
            ScreenEvent::FocusMoved { to, by, .. } => {
                super::family::form_focus(&mut self.form, to.elem);
                if matches!(by, By::Dir | By::Pointer) && self.browsing() { self.lift_card(to.elem); }
                fx.invalidate(Provenance::Input);
            }
            ScreenEvent::WillLeave(_) | ScreenEvent::Cover | ScreenEvent::Suspend | ScreenEvent::Unmount if self.editing => {
                self.keyboard(false, fx);
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Wheel { dy } if self.browsing() => {
                    let focus = cx.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem);
                    if let Some(target) = self.wheel_destination(focus, *dy) {
                        fx.seat(FocusTarget::Elem(target));
                    }
                }
                InputKind::SystemKeyboard(false) if self.editing => {
                    self.editing = false;
                    self.rebuild(Some(Action::Save), fx);
                }
                InputKind::Text(edit) if self.editing => self.edit(edit, fx),
                InputKind::Key { key, sym, edge, .. } if *edge != Edge::Up && self.editing => {
                    let edit = match (*key, *sym) {
                        (Key::Left, _) => TextEdit::Left,
                        (Key::Right, _) => TextEdit::Right,
                        (_, crate::ui::consts::SDLK_BACKSPACE) => TextEdit::Backspace,
                        (_, crate::ui::consts::SDLK_CLEAR) => TextEdit::Clear,
                        (Key::Ok | Key::Back | Key::Up | Key::Down, _) => {
                            self.keyboard(false, fx);
                            self.rebuild(Some(if *key == Key::Back { Action::Field } else { Action::Save }), fx);
                            return Handled::Yes;
                        }
                        _ => return Handled::No,
                    };
                    self.edit(&edit, fx);
                }
                InputKind::Key { key: Key::Back, edge: Edge::Down, .. } => return self.back(fx),
                InputKind::Key { key: Key::Right, edge: Edge::Down, at_edge: true, .. } if !self.browsing() => {
                    if let Some(key) = cx.focus.current.filter(|k| k.entry == self.entry) {
                        if matches!(self.form.selected_id(), Some(Action::Entry(_)))
                            || (self.item.is_none() && matches!(self.form.selected_id(), Some(Action::List(_)))) {
                            self.activate(key.elem, fx);
                        }
                    }
                }
                _ => return Handled::No,
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }
}

impl<H: AppLike> Focusable<H> for PlaylistsScreen {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        if self.browsing() { self.grid_groups(cx.measure, out); } else { self.view().groups(cx, out); }
    }
    fn group_of(&self, key: &u32, cx: &Cx<'_, H>) -> Option<GroupId> {
        if self.browsing() { self.grid_group(*key) } else { self.view().group_of(key, cx) }
    }
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, cx: &Cx<'_, H>) -> Step<u32> {
        if self.browsing() { self.grid_neighbour(key.elem, dir) } else { self.view().neighbour(key, dir, cx) }
    }
    fn place(&self, key: &u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        if self.browsing() { self.grid_place(*key, cx, at) } else { self.view().place(key, cx, at) }
    }
    fn reconcile(&self, want: FocusKey<u32>, cx: &Cx<'_, H>) -> FocusKey<u32> {
        if !self.browsing() { return self.view().reconcile(want, cx); }
        if self.grid_group(want.elem).is_some() { return want; }
        // a focused item that left the page: the item now at its last position
        match self.fallback(want.elem) {
            Some(elem) => FocusKey { entry: want.entry, elem },
            None => self.grid_seat(browse::GRID, cx),
        }
    }
    fn seat(&self, group: GroupId, from: Placed, cx: &Cx<'_, H>) -> FocusKey<u32> {
        if self.browsing() { self.grid_seat(group, cx) } else { self.view().seat(group, from, cx) }
    }
}

impl<H: AppLike> Screen<H> for PlaylistsScreen {
    fn redraw_focused(&self, f: &mut DrawFrame<'_, '_, H>, focus: Option<FocusKey<u32>>) {
        let Some(index) = focus.filter(|k| k.entry == self.entry).and_then(|k| self.index(k.elem)) else { return };
        let p = f.painter.alpha(f.page_alpha);
        self.draw_card(f, p, index, true);
    }
    fn name(&self) -> &'static str { if self.item.is_some() { ADD_NAME } else { NAME } }
    fn strip_reachable(&self) -> bool { self.browsing() }
    fn links(&self, out: &mut Vec<Link>) { if self.browsing() { self.grid_links(out); } }
    fn state(&self) -> &dyn LogicalState { self }
    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> { None }
    fn prepare(&mut self, _: &mut Budget, _: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        if self.item.is_some() { self.ground.draw_host(f.painter); }
        else { self.ground.draw_default(f.painter); }
        self.ground_ready = f.page_alpha >= 0.995;
        if self.browsing() { self.draw_grid(f); } else { self.view().draw(f, Rect::FULL); }
    }
    fn ground_ready(&self) -> bool { self.ground_ready }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    // The loop asks this page whether it still shows the list a play order is for.
    fn as_any(&self) -> Option<&dyn std::any::Any> { Some(self) }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> { Some(self) }
}

impl LogicalState for PlaylistsScreen {
    fn write(&self, c: &mut Canon) {
        let busy = match self.pending.as_ref().map(|p| &p.request) {
            None => 0, Some(Request::List) => 1, Some(Request::Entries { .. }) => 2,
            Some(Request::Create { .. }) => 3, Some(Request::Rename { .. }) => 4,
            Some(Request::Add { .. }) => 5, Some(Request::Remove { .. }) => 6, Some(Request::Move { .. }) => 7,
        };
        c.u32(u32::from(self.sid.raw())).str(self.item.as_deref().unwrap_or("")).u8(self.page as u8)
            .str(self.list.as_ref().map_or("", |p| p.id.as_str())).str(self.selected.as_deref().unwrap_or(""))
            .bool(self.editing).str(self.draft.text()).u32(self.draft.caret() as u32).u8(self.notice as u8).u8(busy)
            .u32(self.lists.len() as u32);
        for p in &self.lists {
            c.str(&p.id).str(&p.name).str(&p.thumb)
                .option(self.member_covers.get(&p.id), |c, path| { c.str(path); })
                .str(&p.overview).option(p.count, |c, n| { c.u32(n); });
        }
        c.u32(self.entries.len() as u32);
        for e in &self.entries {
            c.str(&e.id).str(&e.name).str(&e.rating_key).str(&e.thumb).str(&e.overview)
                .option(e.year, |c, n| { c.u32(n as u32); })
                .option(e.runtime_ms, |c, n| { c.u64(n as u64); })
                .option(e.rating, |c, n| { c.u64(n.to_bits()); }).str(&e.certificate).seq(e.genres.len());
            for genre in &e.genres { c.str(genre); }
        }
        c.u32(self.form.selected_key().map_or(0, |k| k.0)).f32(self.scroll.pos).f32(self.scroll.vel);
        self.keys.write(c);
    }
    fn probe(&self, out: &mut String) { out.push_str(&format!("playlists {:?} entries={}", self.page, self.entries.len())); }
}

#[cfg(test)]
mod sort_tests {
    use crate::jf::playlists::Playlist;

    /// The playlists read in the UI language's order, not the server's SortName order (a Latin
    /// transliteration compared by code point, which puts Фантастика before Комедия).
    #[test]
    fn playlists_sort_in_the_ui_languages_order() {
        let _ru = nj_platform::i18n::language_on_this_thread_for_test(nj_platform::i18n::Preference::Ru);
        let list = |name: &str| Playlist { id: name.into(), name: name.into(), ..Default::default() };
        let mut lists = vec![list("Боевики"), list("Фантастика"), list("Комедии"), list("Ужасы")];
        super::sort_playlists(&mut lists);
        let names: Vec<&str> = lists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Боевики", "Комедии", "Ужасы", "Фантастика"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::family::InnerHost;

    fn screen() -> PlaylistsScreen {
        let mut s = PlaylistsScreen::new(EntryId(3), InstanceId(4), ServerId::UNSET, None);
        let list = Playlist { id: "p".into(), name: "Family night".into(), ..Default::default() };
        s.lists.push(list.clone());
        s.list = Some(list);
        s.entries = ["a", "b", "c"].map(|id| Entry {
            id: id.into(), name: "Same film".into(), rating_key: "42".into(), ..Default::default()
        }).into();
        s.selected = Some("b".into());
        s
    }

    #[test]
    fn duplicate_add_closes_with_an_already_present_notice() {
        let mut s = screen();
        s.item = Some("movie".into());
        install(&mut s, Page::Lists);
        let commands = press(&mut s, Action::List("p".into()));
        let sender = commands.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Add { .. }, reply, .. }) => Some(reply),
            _ => None,
        }).unwrap();
        sender.send(Ok(Reply::AlreadyPresent)).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.page, Page::Added);
        assert_eq!(s.status(), msg::jellyfin_playlist_already_present());
    }

    #[test]
    fn browsing_playlists_seats_on_the_first_sorted_item() {
        let _ru = nj_platform::i18n::language_on_this_thread_for_test(nj_platform::i18n::Preference::Ru);
        let mut s = PlaylistsScreen::new(EntryId(3), InstanceId(4), ServerId::UNSET, None);
        let (reply, receipt) = mpsc::channel();
        s.pending = Some(Pending { request: Request::List, receipt });
        let list = |id: &str, name: &str| Playlist { id: id.into(), name: name.into(), ..Default::default() };
        reply.send(Ok(Reply::Lists(vec![list("2", "Фантастика"), list("1", "Комедии")]))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.form.selected_id(), Some(&Action::List("1".into())));
    }

    fn effects(s: &mut PlaylistsScreen, step: impl FnOnce(&mut PlaylistsScreen, &mut Effects<'_, InnerHost>))
        -> Vec<Fx<InnerHost>> {
        let mut out = Vec::new();
        let mut present = nj_machine::present::Present::new();
        step(s, &mut Effects::new(&mut out, MachineId::Instance(InstanceId(4)), &mut present));
        out.into_iter().map(|e| e.fx).collect()
    }

    fn install(s: &mut PlaylistsScreen, page: Page) {
        s.page = page;
        let form = s.form_rows();
        s.form.open(form, None);
    }

    fn press(s: &mut PlaylistsScreen, action: Action) -> Vec<Fx<InnerHost>> {
        let row = s.form.index_of(&action).unwrap();
        let key = s.form.key_at(row).unwrap().0;
        effects(s, |s, fx| s.activate(key, fx))
    }

    /// Moving, removing, or only looking at an entry far down the Edit page: the list never empties,
    /// and comes back where it stood.
    #[test]
    fn an_entry_command_returns_to_the_edit_list_where_it_stood() {
        let _lock = nj_base::testlock::serial();
        for command in [None, Some(Action::Up), Some(Action::Down), Some(Action::Remove)] {
            let mut s = screen();
            s.entries = (0..40).map(|i| Entry { id: format!("e{i}"), name: format!("Film {i:02}"), rating_key: format!("{i}"),
                ..Default::default() }).collect();
            s.selected = None;
            s.page = Page::Edit;
            effects(&mut s, |s, fx| s.rebuild(None, fx));
            s.form.table.sel = s.form.index_of(&Action::Entry("e30".into())).unwrap() as i32;
            let settle = |s: &mut PlaylistsScreen| for _ in 0..600 { s.form.table.update(1.0 / 60.0, 600.0); };
            settle(&mut s);
            let scroll = s.form.table.scroll_pos();
            assert!(scroll > 0.0, "rig: the list has scrolled");
            press(&mut s, Action::Entry("e30".into()));
            assert_eq!(s.page, Page::Actions);
            settle(&mut s);
            let expect = match &command {
                None => { effects(&mut s, |s, fx| { s.back(fx); }); "e30" }
                Some(action) => {
                    let mut sent = press(&mut s, action.clone());
                    if *action == Action::Remove { sent = press(&mut s, Action::Confirm); }
                    let reply = sent.into_iter().find_map(|fx| match fx {
                        Fx::App(AppFx::Playlist { request: Request::Move { .. } | Request::Remove { .. }, reply, .. }) => Some(reply),
                        _ => None,
                    }).unwrap();
                    reply.send(Ok(Reply::Saved)).unwrap();
                    let fetch = effects(&mut s, |s, fx| s.poll(false, fx));
                    let rows = s.form.table.n_rows();
                    assert!(rows > 38, "{action:?}: the list emptied to {rows} rows");
                    assert_eq!(s.form.table.scroll_pos(), scroll, "{action:?}: on the reply");
                    assert_eq!(s.list.as_ref().unwrap().count, Some(s.entries.len() as u32));
                    let entries = s.entries.clone();
                    let reply = fetch.into_iter().find_map(|fx| match fx {
                        Fx::App(AppFx::Playlist { request: Request::Entries { .. }, reply, .. }) => Some(reply), _ => None,
                    }).unwrap();
                    reply.send(Ok(Reply::Entries(entries))).unwrap();
                    effects(&mut s, |s, fx| s.poll(false, fx));
                    if *action == Action::Remove { "e31" } else { "e30" }
                }
            };
            assert_eq!((s.page, s.form.table.scroll_pos()), (Page::Edit, scroll), "{command:?}");
            assert_eq!(s.form.selected_id(), Some(&Action::Entry(expect.into())), "{command:?}");
        }
    }

    /// Focus lands a step after the page or its ids change. Until then it names an element this wall
    /// does not have, which is no reason to set off for the top.
    #[test]
    fn a_wall_does_not_move_for_an_element_it_does_not_have() {
        let _lock = nj_base::testlock::serial();
        for (elem, stays) in [(8, true), (crate::ui::dispatch::STRIP_BASE, false)] {
            let mut s = screen();
            s.entries = (0..40).map(|i| Entry { id: format!("e{i}"), name: format!("Film {i:02}"), rating_key: format!("{i}"),
                ..Default::default() }).collect();
            s.page = Page::Entries;
            s.keys.sync(&s.lists, &s.entries);
            s.scroll = crate::ui::Spring::at(900.0);
            for _ in 0..30 { effects(&mut s, |s, fx| s.tick_grid(Some(elem), 1.0 / 60.0, fx)); }
            assert_eq!(s.scroll.pos == 900.0, stays, "{elem}: {}", s.scroll.pos);
        }
    }

    /// The viewer walks on while the saved order is read again, over entries whose ids name their
    /// position and so all change: the cursor stays on the entry they walked to. BACK in the
    /// meantime does not stop the read.
    #[test]
    fn the_cursor_is_not_pulled_back_when_the_order_lands() {
        let _lock = nj_base::testlock::serial();
        for back in [false, true] {
            let mut s = screen();
            let entry = |i: usize, stamp: &str| Entry { id: format!("#{i}:{stamp}"), name: format!("Film {i:02}"),
                rating_key: format!("{}", i % 5), ..Default::default() };
            s.entries = (0..10).map(|i| entry(i, "old")).collect();
            s.selected = Some("#4:old".into());
            install(&mut s, Page::Actions);
            let sent = press(&mut s, Action::Up);
            let reply = sent.into_iter().find_map(|fx| match fx {
                Fx::App(AppFx::Playlist { request: Request::Move { .. }, reply, .. }) => Some(reply), _ => None }).unwrap();
            reply.send(Ok(Reply::Saved)).unwrap();
            let fetch = effects(&mut s, |s, fx| s.poll(false, fx));
            let on = Action::Entry(s.entries[7].id.clone());
            s.form.table.sel = s.form.index_of(&on).unwrap() as i32;
            if back {
                effects(&mut s, |s, fx| { s.back(fx); });
                assert_eq!(s.page, Page::Entries);
                s.form.table.sel = s.form.index_of(&on).unwrap() as i32;
            }
            let now: Vec<Entry> = s.entries.iter().enumerate()
                .map(|(i, e)| Entry { id: format!("#{i}:new"), ..e.clone() }).collect();
            let reply = fetch.into_iter().find_map(|fx| match fx {
                Fx::App(AppFx::Playlist { request: Request::Entries { .. }, reply, .. }) => Some(reply), _ => None }).unwrap();
            reply.send(Ok(Reply::Entries(now))).unwrap();
            effects(&mut s, |s, fx| s.poll(false, fx));
            assert_eq!(s.form.selected_id(), Some(&Action::Entry("#7:new".into())), "back: {back}");
            assert_eq!(s.selected.as_deref(), Some("#3:new"), "the moved entry, at its new place");
        }
    }

    #[test]
    fn move_reloads_and_reseats_the_selected_occurrence() {
        let _lock = nj_base::testlock::serial();
        check_move_focus("b", "b", "a");
        // Position-keyed duplicates can acquire a new order fingerprint, or keep the old
        // fingerprint when one identical copy passes another. Both follow the selected copy.
        check_move_focus("#1:old", "#0:new", "a");
        check_move_focus("#1:old", "#0:old", "#1:old");
    }

    fn check_move_focus(before: &str, after: &str, previous_first: &str) {
        let mut s = screen();
        s.entries[1].id = before.into();
        s.selected = Some(before.into());
        install(&mut s, Page::Actions);
        let step = press(&mut s, Action::Up);
        let reply = step.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Move { playlist, entry, index }, reply, .. }) => {
                assert_eq!((playlist.as_str(), entry.as_str(), index), ("p", before, 0));
                Some(reply)
            }
            _ => None,
        }).unwrap();
        assert!(press(&mut s, Action::Up).is_empty(), "a second OK cannot issue a second pending write");
        let mut moved = s.entries.clone();
        moved.swap(0, 1);
        moved[0].id = after.into();
        moved[1].id = previous_first.into();
        reply.send(Ok(Reply::Saved)).unwrap();
        let fetch = effects(&mut s, |s, fx| s.poll(false, fx));
        let reply = fetch.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Entries { playlist }, reply, .. }) if playlist == "p" => Some(reply),
            _ => None,
        }).unwrap();
        reply.send(Ok(Reply::Entries(moved))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.form.selected_id(), Some(&Action::Entry(after.into())));
        assert_eq!(s.member().map(|(i, _)| i), Some(0));
    }

    #[test]
    fn holding_a_poster_confirms_the_occurrence_and_returns_to_the_adjacent_entry() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        let key = s.form.key_at(s.form.index_of(&Action::Entry("b".into())).unwrap()).unwrap().0;
        hold_then_remove(&mut s, key);
        assert_eq!(s.page, Page::QuickRemove);
        assert_eq!(s.form.selected_id(), Some(&Action::Cancel));
        assert!(s.pending.is_none());
        press(&mut s, Action::Cancel);
        assert_eq!(s.page, Page::Entries);
        assert_eq!(s.form.selected_id(), Some(&Action::Entry("b".into())));
        hold_then_remove(&mut s, key);
        let reply = press(&mut s, Action::Confirm).into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Remove { playlist, entry }, reply, .. })
                if playlist == "p" && entry == "b" => Some(reply),
            _ => None,
        }).unwrap();
        let remaining = vec![s.entries[0].clone(), s.entries[2].clone()];
        reply.send(Ok(Reply::Saved)).unwrap();
        let reload = effects(&mut s, |s, fx| s.poll(false, fx)).into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Entries { .. }, reply, .. }) => Some(reply),
            _ => None,
        }).unwrap();
        reload.send(Ok(Reply::Entries(remaining))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.page, Page::Entries);
        assert_eq!(s.form.selected_id(), Some(&Action::Entry("c".into())));
    }

    /// **Grid focus follows the item, not its position.** With focus on the fifth entry, a reload
    /// that drops the second keeps focus on the same entry (now fourth). When the focused entry
    /// itself leaves, focus falls to the entry now at the position it was last seen at, as the
    /// Library grid recovers. The Lists page keys its playlists the same way.
    #[test]
    fn grid_focus_follows_the_entry_when_the_list_around_it_changes() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let entries = |ids: &[&str]| -> Vec<Entry> {
            ids.iter().map(|id| Entry { id: (*id).into(), name: format!("Film {id}"), ..Default::default() }).collect()
        };
        s.page = Page::Entries;
        s.entries = entries(&["a", "b", "c", "d", "e", "f"]);
        effects(&mut s, |s, fx| s.poll(false, fx));
        let at = |s: &PlaylistsScreen, elem: u32| s.index(elem).map(|i| s.entries[i].id.clone());
        let focused = s.grid_neighbour(s.elem(3).unwrap(), Dir::Right);
        let Step::Move(focused) = focused else { panic!("right from the fourth entry") };
        assert_eq!(at(&s, focused.elem).as_deref(), Some("e"), "focus is on the fifth entry");

        // a reload without "b": the same key still names "e"
        let (reply, receipt) = std::sync::mpsc::channel();
        s.pending = Some(Pending { request: Request::Entries { playlist: "p".into() }, receipt });
        reply.send(Ok(Reply::Entries(entries(&["a", "c", "d", "e", "f"])))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(at(&s, focused.elem).as_deref(), Some("e"), "focus stays on the entry, now fourth");
        assert_eq!(s.index(focused.elem), Some(3));

        // "e" itself leaves: its key names nothing, and the fallback is what now sits at index 3
        let (reply, receipt) = std::sync::mpsc::channel();
        s.pending = Some(Pending { request: Request::Entries { playlist: "p".into() }, receipt });
        reply.send(Ok(Reply::Entries(entries(&["a", "c", "d", "f"])))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.index(focused.elem), None, "the removed entry's key names nothing here");
        let fallback = s.fallback(focused.elem).expect("a fallback");
        assert_eq!(at(&s, fallback).as_deref(), Some("f"), "the entry now at its last position");

        // the Lists page: a playlist keeps its key across a reorder
        s.page = Page::Lists;
        s.lists = ["x", "y", "z"].iter().map(|id| Playlist { id: (*id).into(), ..Default::default() }).collect();
        effects(&mut s, |s, fx| s.poll(false, fx));
        let z = s.elem(2).unwrap();
        s.lists.reverse();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.index(z), Some(0), "playlist z moved to the front and kept its key");
    }

    /// **A grid cell and its list row carry one key**: the key the engine focuses through the grid
    /// is the key a press, a hold and `FocusMoved` look up in the form, on both pages, whatever order
    /// the items were first seen in (the playlists before the entries here, so an entry's key is not
    /// its position plus 32). A hold on the grid's third cell offers to remove that entry.
    #[test]
    fn a_grid_key_names_the_same_item_in_the_list() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.lists = ["x", "y", "p"].iter().map(|id| Playlist { id: (*id).into(), name: format!("List {id}"), ..Default::default() }).collect();
        effects(&mut s, |s, fx| s.poll(false, fx));
        for page in [Page::Lists, Page::Entries] {
            install(&mut s, page);
            for i in 0..s.len_for_test() {
                let elem = s.elem(i).expect("every cell has a key");
                let row = s.form.index_of_key(RowKey(elem)).map(|r| s.form.id_at(r).cloned());
                let want = if page == Page::Lists { Action::List(s.lists[i].id.clone()) } else { Action::Entry(s.entries[i].id.clone()) };
                assert_eq!(row, Some(Some(want)), "{page:?}: cell {i}'s key names the same item in the list");
            }
        }
        let third = s.elem(2).unwrap();
        hold_then_remove(&mut s, third);
        assert_eq!(s.page, Page::QuickRemove);
        assert_eq!(s.selected.as_deref(), Some(s.entries[2].id.as_str()), "the hold offers the cell the grid focused");
    }

    /// A hold opens the entry's menu; its remove row comes back to the page.
    fn hold_then_remove(s: &mut PlaylistsScreen, key: u32) {
        assert!(s.hold_entry(key).is_some());
        assert_eq!(s.page, Page::Entries, "nothing is removed by the hold itself");
        effects(s, |s, fx| s.remove_held(fx));
    }

    /// The page answers a hold on an entry itself: the menu of that occurrence, beside its poster.
    #[test]
    fn holding_an_entry_sends_its_menu() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.selected = None;
        s.keys.sync(&s.lists, &s.entries);
        install(&mut s, Page::Entries);
        let row = s.form.index_of(&Action::Entry("b".into())).unwrap();
        let key = FocusKey { entry: s.entry, elem: s.form.key_at(row).unwrap().0 };
        let measure = crate::ui::fixture::FixtureMeasure;
        let cx = Cx::<InnerHost> { views: crate::stores::browse::DirectoryView::empty_for_test(), tick: Default::default(), measure: &measure,
            press: Default::default(), focus: nj_machine::machine::FocusRead { current: Some(key), ..Default::default() },
            owner: nj_machine::machine::InputOwner::Entry(s.entry) };
        let at = Focusable::<InnerHost>::place(&s, &key.elem, &cx, At::Drawn).map(|placed| placed.rect);
        let hold = ScreenEvent::PressHold(nj_machine::machine::PressId(1));
        let sent = effects(&mut s, |s, fx| assert_eq!(s.step(&hold, &cx, fx), Handled::Yes));
        let Some(Fx::App(AppFx::Content(ContentReq::ItemMenu(arg)))) = sent.first() else { panic!("one menu") };
        assert_eq!((arg.rk.as_str(), arg.sid, arg.host, arg.focus), ("b", ServerId::UNSET, s.entry, Some(key)));
        assert!(matches!(arg.kind, ItemMenuKind::PlaylistEntry { playable: true }));
        assert_eq!(arg.anchor, at.map(|r| [r.x, r.y, r.w, r.h].map(f32::to_bits)).expect("the poster has a place"));
        assert_eq!(s.selected.as_deref(), Some("b"), "the menu's rows act on it");
    }

    #[test]
    fn leaving_a_playlists_entries_ends_the_wait_for_its_play_order() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        press(&mut s, Action::PlayAll);
        assert!(s.drawing && s.shows_entries_of("p") && !s.shows_entries_of("q"));
        effects(&mut s, |s, fx| { s.back(fx); });
        assert!(!s.drawing && !s.shows_entries_of("p"));
    }

    #[test]
    fn the_toolbar_is_entered_at_play_all_when_there_is_one() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        s.keys.sync(&s.lists, &s.entries);
        let first = s.elem(0).unwrap();
        assert_eq!(s.wheel_destination(Some(first), 1.0).map(|k| k.elem), Some(browse::PLAY_ALL));
        for e in &mut s.entries { e.rating_key.clear(); }
        assert_eq!(s.wheel_destination(Some(first), 1.0).map(|k| k.elem), Some(browse::EDIT));
    }

    #[test]
    fn a_play_order_that_cannot_be_read_is_said_without_a_retry() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        s.notice = Notice::PlayFailed;
        install(&mut s, Page::Entries);
        assert_eq!(s.status(), msg::jellyfin_playlist_failed());
        assert!(s.form.index_of_key(RowKey(12)).is_none() && s.grid_group(12).is_none());
        press(&mut s, Action::PlayAll);
        assert_eq!(s.notice, Notice::None);
    }

    #[test]
    fn a_playlist_offers_play_all_and_shuffle_only_when_something_can_play() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        for (action, shuffled) in [(Action::PlayAll, false), (Action::Shuffle, true)] {
            let out = press(&mut s, action);
            assert!(out.iter().any(|fx| matches!(fx, Fx::App(AppFx::Content(ContentReq::PlayList { request, .. }))
                if request.shuffle == shuffled && request.from.is_none()
                    && request.list == crate::catalog::ListSource::Playlist("p".into()))));
            assert!(s.drawing);
        }
        for e in &mut s.entries { e.rating_key.clear(); }
        install(&mut s, Page::Entries);
        assert!(s.form.index_of_key(RowKey(browse::PLAY_ALL)).is_none());
        assert!(s.grid_group(browse::PLAY_ALL).is_none() && s.grid_group(browse::SHUFFLE).is_none());
    }

    #[test]
    fn removal_requires_confirmation_and_a_refusal_leaves_the_entry_in_place() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Actions);
        press(&mut s, Action::Remove);
        assert_eq!(s.form.selected_id(), Some(&Action::Cancel));
        assert!(s.pending.is_none());
        let step = press(&mut s, Action::Confirm);
        let reply = step.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Remove { entry, .. }, reply, .. }) if entry == "b" => Some(reply),
            _ => None,
        }).unwrap();
        reply.send(Err(Error::Forbidden)).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.notice, Notice::Forbidden);
        assert_eq!(s.status(), msg::jellyfin_playlist_denied(), "a refused edit is said");
        assert_eq!(s.entries.len(), 3);
        assert_eq!(s.page, Page::ConfirmRemove);
    }

    #[test]
    fn create_from_a_video_keeps_the_source_and_requires_a_name() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.item = Some("42".into());
        install(&mut s, Page::Lists);
        press(&mut s, Action::Create);
        assert!(s.editing);
        assert!(press(&mut s, Action::Save).is_empty());
        effects(&mut s, |s, fx| s.edit(&TextEdit::Commit("  Family night  ".into()), fx));
        let step = press(&mut s, Action::Save);
        assert!(step.iter().any(|fx| matches!(fx, Fx::App(AppFx::Playlist {
            request: Request::Create { name, item: Some(key) }, ..
        }) if name == "Family night" && key == "42")));
    }

    #[test]
    fn renaming_retains_the_draft_until_the_server_accepts_it() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Edit);
        press(&mut s, Action::Rename);
        assert_eq!(s.draft.text(), "Family night");
        effects(&mut s, |s, fx| s.edit(&TextEdit::Clear, fx));
        effects(&mut s, |s, fx| s.edit(&TextEdit::Commit("For Saturday".into()), fx));
        let step = press(&mut s, Action::Save);
        let reply = step.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Rename { name, playlist }, reply, .. })
                if name == "For Saturday" && playlist == "p" => Some(reply),
            _ => None,
        }).unwrap();
        assert_eq!(s.lists[0].name, "Family night");
        reply.send(Ok(Reply::Saved)).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.page, Page::Edit);
        assert_eq!(s.lists[0].name, "For Saturday");
        assert_eq!(s.entries.len(), 3);
    }

    #[test]
    fn details_use_the_media_key_while_edits_target_the_playlist_occurrence() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        let detail = press(&mut s, Action::Entry("b".into()));
        assert_eq!(s.page, Page::Entries);
        assert!(detail.iter().any(|fx| matches!(fx,
            Fx::App(AppFx::Content(ContentReq::Present(ContentArg::Detail { rk, .. }))) if rk == "42")));
        assert_eq!(s.selected.as_deref(), Some("b"));
        press(&mut s, Action::Edit);
        assert_eq!(s.page, Page::Edit);
        assert_eq!(s.form.selected_id(), Some(&Action::Rename));
        press(&mut s, Action::Entry("c".into()));
        assert_eq!(s.page, Page::Actions);
        assert_eq!(s.selected.as_deref(), Some("c"));
        effects(&mut s, |s, fx| { s.back(fx); });
        assert_eq!(s.page, Page::Edit);
        assert_eq!(s.form.selected_id(), Some(&Action::Entry("c".into())));
        effects(&mut s, |s, fx| { s.back(fx); });
        assert_eq!(s.page, Page::Entries);
        assert_eq!(s.form.selected_id(), Some(&Action::Entry("c".into())));
    }

    #[test]
    fn loading_contents_updates_the_count_and_fills_an_absent_playlist_cover() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Lists);
        let request = press(&mut s, Action::List("p".into()));
        let reply = request.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { request: Request::Entries { .. }, reply, .. }) => Some(reply), _ => None,
        }).unwrap();
        let rows = vec![
            Entry { id: "x".into(), name: "No poster".into(), ..Default::default() },
            Entry { id: "y".into(), name: "Portrait".into(), thumb: "/art".into(), ..Default::default() },
        ];
        reply.send(Ok(Reply::Entries(rows))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.lists[0].count, Some(2));
        assert_eq!(s.member_covers["p"], "/art");
        assert_eq!(s.form.selected_id(), Some(&Action::Entry("x".into())));
        let request = effects(&mut s, |s, fx| s.load_entries(fx));
        let reply = request.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { reply, .. }) => Some(reply), _ => None,
        }).unwrap();
        reply.send(Ok(Reply::Entries(Vec::new()))).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert_eq!(s.lists[0].count, Some(0));
        assert!(!s.member_covers.contains_key("p"));
        effects(&mut s, |s, fx| { s.back(fx); });
        assert_eq!(s.form.selected_id(), Some(&Action::List("p".into())));
    }

    #[test]
    fn arriving_playlists_leave_the_active_top_strip_in_control() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let step = effects(&mut s, |s, fx| s.request(Request::List, fx));
        let reply = step.into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { reply, .. }) => Some(reply), _ => None,
        }).unwrap();
        reply.send(Ok(Reply::Lists(s.lists.clone()))).unwrap();
        let out = effects(&mut s, |s, fx| s.poll(true, fx));
        assert!(!out.iter().any(|fx| matches!(fx, Fx::Seat(_))));
        assert_eq!(s.form.selected_id(), Some(&Action::List("p".into())));
    }

    #[test]
    fn a_page_that_could_not_be_read_focuses_try_again_and_asks_once() {
        let _lock = nj_base::testlock::serial();
        let mut s = PlaylistsScreen::new(EntryId(3), InstanceId(4), ServerId::UNSET, None);
        let fail = |s: &mut PlaylistsScreen, sent: Vec<Fx<InnerHost>>| {
            let reply = sent.into_iter().find_map(|fx| match fx {
                Fx::App(AppFx::Playlist { request: Request::List, reply, .. }) => Some(reply), _ => None,
            }).unwrap();
            reply.send(Err(Error::Failed)).unwrap();
            effects(s, |s, fx| s.poll(false, fx))
        };
        let seated = |out: &[Fx<InnerHost>]| out.iter().find_map(|fx| match fx {
            Fx::Seat(FocusTarget::Elem(key)) => Some(key.elem),
            _ => None,
        });
        let sent = effects(&mut s, |s, fx| s.request(Request::List, fx));
        let out = fail(&mut s, sent);
        assert_eq!(seated(&out), Some(browse::RETRY));
        let sent = effects(&mut s, |s, fx| s.activate(browse::RETRY, fx));
        assert!(s.unread(), "the control stays while the page is read again");
        assert!(effects(&mut s, |s, fx| s.activate(browse::RETRY, fx)).is_empty(), "one read at a time");
        let out = fail(&mut s, sent);
        assert_eq!(seated(&out), None, "a second failure moves no focus");
    }

    /// *Try again* that brought a playlist's entries hands the focus to the first one, whose poster
    /// stands where the read-out's first frame did.
    #[test]
    fn try_again_hands_the_focus_to_the_entries_it_brought() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let entries = std::mem::take(&mut s.entries);
        s.selected = None;
        install(&mut s, Page::Entries);
        let mut sent = effects(&mut s, |s, fx| s.load_entries(fx));
        for answer in [Err(Error::Failed), Ok(Reply::Entries(entries))] {
            let reply = sent.into_iter().find_map(|fx| match fx {
                Fx::App(AppFx::Playlist { reply, .. }) => Some(reply), _ => None,
            }).unwrap();
            reply.send(answer).unwrap();
            let out = effects(&mut s, |s, fx| s.poll(false, fx));
            if !s.unread() {
                assert_eq!(s.form.selected_id(), Some(&Action::Entry("a".into())));
                assert!(out.iter().any(|fx| matches!(fx, Fx::Seat(_))));
                return;
            }
            sent = effects(&mut s, |s, fx| s.activate(browse::RETRY, fx));
        }
        panic!("the entries never arrived");
    }

    #[test]
    fn a_failed_refresh_leaves_a_page_with_items_as_it_is() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        let reply = effects(&mut s, |s, fx| s.load_entries(fx)).into_iter().find_map(|fx| match fx {
            Fx::App(AppFx::Playlist { reply, .. }) => Some(reply), _ => None,
        }).unwrap();
        reply.send(Err(Error::Failed)).unwrap();
        effects(&mut s, |s, fx| s.poll(false, fx));
        assert!(s.read_out(0).is_none());
        assert!(s.grid_group(browse::RETRY).is_none());
        assert!(s.form.index_of(&Action::Retry).is_none());
    }

    #[test]
    fn table_pages_start_below_the_tab_bar_where_the_poster_pages_do() {
        let mut s = screen();
        let page = s.layout();
        assert_eq!(page.narrative_top(false), browse::HEADER, "title on the poster header's anchor");
        assert_eq!(page.sectioned_table().y + crate::ui::table::FIRST_HEADER_CAP_OFFSET, browse::HEADER,
            "first section label on the same anchor");
        assert!(page.narrative_top(false) >= crate::ui::widgets::TOP_BAR_BOTTOM + crate::ui::theme::space::LG);
        s.item = Some("movie".into());
        assert_eq!(s.layout().narrative_top(false), RouteLayout::screen().narrative_top(false),
            "the picker has no tab bar and keeps the route frame");
    }

    #[test]
    fn playlist_rows_fit_in_every_shipped_language() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.notice = Notice::Failed;
        for language in nj_platform::i18n::SHIPPED {
            let _lang = nj_platform::i18n::language_on_this_thread_for_test(language);
            for page in [Page::Lists, Page::Entries, Page::Edit, Page::Actions, Page::ConfirmRemove, Page::QuickRemove, Page::Create, Page::Rename, Page::Added] {
                install(&mut s, page);
                let issues = s.form.table.app_fit_failures(s.layout().sectioned_table().w, language.tag());
                crate::ui::table::assert_no_fit_failures(&issues);
            }
        }
    }

    /// A card the user moves to grows over the following frames while the one before it shrinks, as
    /// on every wall, and the motion stays with the entry when the list is read again in another order.
    #[test]
    fn a_focused_card_grows_and_its_motion_follows_the_entry() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        install(&mut s, Page::Entries);
        let full = crate::ui::poster_grid::STYLE.focus_scale;
        let (a, b) = (s.elem(0).unwrap(), s.elem(1).unwrap());
        let run = |s: &mut PlaylistsScreen, ev: ScreenEvent<InnerHost>, on: u32| {
            let cx = Cx {
                views: crate::stores::browse::DirectoryView::empty_for_test(),
                tick: Default::default(),
                measure: &crate::ui::fixture::FixtureMeasure,
                press: Default::default(),
                focus: nj_machine::machine::FocusRead { current: Some(s.key(on)), ..Default::default() },
                owner: nj_machine::machine::InputOwner::Entry(EntryId(3)),
            };
            effects(s, |s, fx| { s.step(&ev, &cx, fx); });
        };
        let frame = nj_machine::machine::Tick { ms: 0, dt_us: 16_667 };
        run(&mut s, ScreenEvent::Tick(frame), a);
        assert_eq!(s.card_scale(0, true, 1.0), full, "a focus nobody moved is whole at once");

        let to = s.key(b);
        run(&mut s, ScreenEvent::FocusMoved { from: None, to, by: By::Dir }, b);
        run(&mut s, ScreenEvent::Tick(frame), b);
        let (old, new) = (s.card_scale(0, false, 1.0), s.card_scale(1, true, 1.0));
        assert!(old > 1.0 && old < full, "the old card lets go: {old}");
        assert!(new > 1.0 && new < full, "the new one grows: {new}");

        s.entries.reverse();
        run(&mut s, ScreenEvent::Tick(frame), b);
        assert!(s.card_scale(2, false, 1.0) > 1.0, "the entry that lets go is last now");
        assert_eq!(s.card_scale(0, false, 1.0), 1.0, "and the one in its old place is at rest");
    }
}
