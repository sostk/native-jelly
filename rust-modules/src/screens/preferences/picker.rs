//! **A preference's choice list, as a page of the Settings stack** (`SettingsPage::Picker`). It
//! renders exactly what the field list's in-page submenu used to: crumb = the parent page's title,
//! title = the field's, the field's own explanation (see [`copy_text`]), one checked `Choice` row per option, opened on
//! the checked one.
//!
//! **Keys and ids.** A row's id is its option's [`Value`]; its focus key is the option's POSITION in
//! [`field_options`]' order (deterministic from the inputs, so a replay addresses the same row). The
//! Retry row of a failed account write takes [`RETRY_KEY`], a number no option list reaches.
//!
//! **The transaction.** The page owns it end to end: it adopts the parent's confirmed snapshot (or
//! loads one when there is none), asks the Direct Play *Forced* question before persisting it, and
//! asks for permission before *Install* fetches and loads the HBR kernel module,
//! submits through the same `AppFx::Preferences` paths, and pops on a DURABLE receipt. Choosing the
//! checked option pops without a write — except Size and Position,
//! which publish their live value before the write lands: there the checked row must also match the
//! STORED value, so OK on it after a failed write retries instead of popping over an unsaved pick. A failed write keeps the
//! page, shows the status and — for the account fields — a Retry row. BACK is held while an account
//! write is in flight, so the receipt always lands on a page that can publish it to its parent.
//!
//! **One multi-select.** eARC multichannel sample rates ticks any number of rows: OK toggles the
//! row's check and stays, BACK saves the set when it changed (and pops on the durable receipt). A
//! failed save keeps the page with its status; a second BACK leaves without it.
use super::*;
use crate::ui::decision_prompt::{DecisionPrompt, PromptStep};
use crate::ui::form::Binding;
use crate::ui::lazy::RowSource;
use crate::ui::screen::{At, Dir, Focusable, GroupSpec, Placed, Step};
use super::super::family::ALERT_GROUP;
use super::super::registry::ALERT;

/// The Retry row's focus key: above any option position (the language list is a few hundred rows).
const RETRY_KEY: u32 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
enum OptionId { Choice(Value), Retry }
#[derive(Clone, Debug)]
enum PickAction { Pick(Value), Retry }

struct PickerState {
    field: PickerKind, selected: u32, io: Io, quality: Quality, direct_play: DirectPlayMode,
    /// Position of the checked option (`u32::MAX` while none is).
    checked: u32, confirming: bool, affirmative: bool, alert_scroll: u32,
}
impl LogicalState for PickerState {
    fn write(&self, c: &mut Canon) {
        c.u8(self.field as u8).u32(self.selected).bool(self.io.busy).str(&self.io.status)
            .u8(self.quality as u8).u8(self.direct_play as u8).u32(self.checked)
            .bool(self.confirming).bool(self.affirmative).u32(self.alert_scroll);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("picker {:?} sel={} busy={} confirm={}", self.field, self.selected, self.io.busy, self.confirming));
    }
}

pub(crate) const SHAPE: &str = "PickerV1{field:u8,selection:u32,busy:bool,status:str,quality:u8,direct_play:u8,checked:u32,confirm:bool,affirm:bool,alert_scroll:u32}";

pub(crate) struct PickerPage {
    entry: EntryId,
    form: FormTable<OptionId, PickAction, SettingsPage>,
    state: PickerState,
    copy: String,
    txn: Txn,
    alert: DecisionPrompt,
    /// The pick the open alert is asking about; committed only on its affirmative answer.
    awaiting: Option<Value>,
    /// The font-list generation the rows were last built from.
    fonts_seen: u32,
    /// Whether the audio check had finished when the options were last built.
    tv_checked: bool,
    /// The multi-select's ticks (`devcaps::rate_bits`), saved on BACK; the stored set until then.
    ticked: u8,
    /// Audio output: what the focused option is, beside the list (`option_panel`).
    panel: Option<crate::ui::route_screen::CursorPanel>,
    /// The sound output reading the panel was built from (`sound_output::seq`; its round's link came
    /// with it): a newer one rebuilds it, so the receiver line follows the set's answers.
    heard: Heard,
}

/// An audio or subtitle language picker's rows after "No preference", built on demand: the
/// server's cultures run to a few hundred, and only the rows on screen are built
/// ([`crate::ui::lazy`]). A stored code the server no longer lists keeps its own row, last.
struct CultureRows {
    cultures: std::sync::Arc<Vec<crate::jf::preferences::Culture>>,
    extra: Option<String>,
    current: Value,
    busy: bool,
}
impl CultureRows {
    fn value(&self, i: usize) -> Value {
        Value::Language(match self.cultures.get(i) {
            Some(culture) => culture.code.clone(),
            None => self.extra.clone().unwrap_or_default(),
        })
    }
}
impl RowSource for CultureRows {
    fn len(&self) -> usize {
        self.cultures.len() + usize::from(self.extra.is_some())
    }
    fn row(&self, i: usize) -> Row {
        let (label, code) = match self.cultures.get(i) {
            Some(culture) => (culture.name.as_str(), culture.code.as_str()),
            None => (self.extra.as_deref().unwrap_or_default(), self.extra.as_deref().unwrap_or_default()),
        };
        let row = Row::new(label).checked(self.value(i) == self.current).dim(self.busy);
        // a language's name is the server's text, not the app's
        if code.is_empty() { row } else { row.server_label() }
    }
}

/// The language picker's rows as [`option_form`] would declare them from [`field_options`] — "No
/// preference", the server's cultures, a stored code it no longer lists — with the cultures built
/// on demand, and the checked option's position.
fn language_form(prefs: Option<&AudioPreferences>, current: &Value, busy: bool, retry: bool) -> (Form<OptionId, PickAction, SettingsPage>, u32) {
    let none = Value::Language(String::new());
    let mut sorted = prefs.map(|p| (*p.cultures).clone()).unwrap_or_default();
    nj_platform::i18n::sort_by_name(&mut sorted, |c| &c.name);
    let cultures = std::sync::Arc::new(sorted);
    let listed = |code: &str| code.is_empty() || cultures.iter().any(|c| c.code == code);
    let extra = match current {
        Value::Language(code) if !listed(code) => Some(code.clone()),
        _ => None,
    };
    let rows = CultureRows { cultures, extra, current: current.clone(), busy };
    let bindings = (0..rows.len())
        .map(|i| {
            let value = rows.value(i);
            Binding { id: OptionId::Choice(value.clone()), key: RowKey(i as u32 + 1), kind: RowKind::Choice, action: PickAction::Pick(value), disabled: false }
        })
        .collect();
    let checked = if *current == none { 0 } else { (0..rows.len()).find(|&i| rows.value(i) == *current).map_or(u32::MAX, |i| i as u32 + 1) };
    let choices = FormSection::new("")
        .item_keyed(OptionId::Choice(none.clone()), RowKey(0), RowKind::Choice, PickAction::Pick(none.clone()),
            Row::new(nj_platform::i18n::msg::settings_audio_no_preference()).checked(*current == none).dim(busy))
        .rows(rows, bindings);
    (Form::new().section(choices).section(retry_section(retry)), checked)
}

/// The picker's rows as a [`Form`], from plain inputs: one `Choice` per option (checked when
/// `checked` says so; with the line `detail` gives under it; greyed out, still focusable and not
/// selectable, when `unavailable` names a condition this TV does not meet), then — only after a
/// failed account write — the Retry button in its own section.
fn option_form(options: Vec<(String, Value)>, checked: &dyn Fn(&Value) -> bool, busy: bool, retry: bool,
               unavailable: &dyn Fn(&Value) -> Option<&'static str>,
               detail: &dyn Fn(&Value) -> Option<String>) -> Form<OptionId, PickAction, SettingsPage> {
    let mut choices = FormSection::new("");
    for (i, (label, value)) in options.into_iter().enumerate() {
        let why = unavailable(&value);
        let mut row = Row::new(&label).checked(checked(&value)).dim(busy);
        if let Some(line) = detail(&value) { row = row.detail(line); }
        // A language's name is the server's text, not the app's.
        if matches!(&value, Value::Language(v) | Value::SubtitleFont(v) if !v.is_empty()) { row = row.server_label(); }
        choices = choices.item_keyed(OptionId::Choice(value.clone()), RowKey(i as u32), RowKind::Choice, PickAction::Pick(value), row)
            .disabled(why.is_some());
    }
    Form::new().section(choices).section(retry_section(retry))
}

/// The Retry button, in its own section, shown only after a failed account write.
fn retry_section(retry: bool) -> FormSection<OptionId, PickAction, SettingsPage> {
    FormSection::new("").visible(retry).item_keyed(OptionId::Retry, RowKey(RETRY_KEY), RowKind::Button, PickAction::Retry,
        Row::new(nj_platform::i18n::msg::settings_audio_retry()).detail(nj_platform::i18n::msg::settings_audio_retry_detail()))
}

impl PickerPage {
    pub(crate) fn new(entry: EntryId, field: PickerKind) -> Self {
        let mut s = Self { entry, form: FormTable::new(BAND),
            state: PickerState { field, selected: 0, io: Io { busy: false, status: String::new() },
                quality: crate::route::quality(), direct_play: crate::route::direct_play_mode(),
                checked: u32::MAX, confirming: false, affirmative: false, alert_scroll: 0 },
            copy: String::new(), txn: Txn::new(true),
            alert: DecisionPrompt::new(ALERT_GROUP, ALERT, ALERT + 1, nj_platform::i18n::msg::settings_cancel_c(), nj_platform::i18n::msg::settings_playback_enable_force_c()), awaiting: None,
            fonts_seen: 0, tv_checked: false, ticked: nj_platform::devcaps::rate_bits(&crate::route::earc_rates()), panel: None,
            heard: Heard::open(field.kind()) };
        s.rebuild(true);
        s
    }
    fn current(&self) -> Value {
        resolve_value(self.state.field, self.state.quality, self.state.direct_play, self.txn.prefs())
    }
    /// Whether the STORED setting already is `value`. Only Size and Position can differ from
    /// [`Self::current`]: they publish the live value before the write lands, so after a failed
    /// write the checked row is live but not on disk, and OK on it must retry rather than pop.
    fn durable(&self, value: &Value) -> bool {
        match value {
            Value::SubtitleSize(v) => crate::catalog::session::peek().subtitle_size() == *v,
            Value::SubtitlePosition(v) => crate::catalog::session::peek().subtitle_position() == *v,
            Value::SubtitleFont(v) => crate::catalog::session::peek().subtitle_font() == v,
            Value::PlayerTitle(v) => crate::catalog::session::peek().player_title() == *v,
            _ => true,
        }
    }
    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(self.state.field.kind().title()),
            self.state.field.title(), &self.copy).with_panel(self.panel.as_ref()), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
    /// A newer sound output reading (and the link of its round) rebuilds the panel.
    fn follow_readings(&mut self) {
        if self.heard.newer() {
            self.refresh_panel();
        }
    }
    /// Audio output follows the cursor: the focused option's panel, while no status takes the copy.
    fn refresh_panel(&mut self) {
        self.panel = None;
        if self.state.field.kind() != Kind::AdvancedAudio || !self.state.io.status.is_empty() {
            return;
        }
        let Some(OptionId::Choice(value)) = self.form.selected_id().cloned() else { return };
        let options = field_options(self.state.field, self.state.quality, self.state.direct_play, self.txn.prefs());
        let label = options.iter().find(|(_, v)| *v == value).map_or_else(String::new, |(l, _)| l.clone());
        self.panel = Some(option_panel(self.state.field, &label, &value));
    }
    fn focus(&self, fx: &mut Effects<'_, InnerHost>, group: GroupId) {
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)),
            Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: if group == GroupId(0) {
                FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.selected })
            } else { FocusTarget::ContainerGroup(group) } }))));
    }
    fn account(&self) -> bool { self.state.field.kind() == Kind::AudioSubtitles }
    /// The multi-select (eARC multichannel sample rates).
    fn multi(&self) -> bool { self.state.field == PickerKind::EarcRates }
    /// Whether the multi-select's ticks differ from the stored set.
    fn unsaved(&self) -> bool {
        self.multi() && self.ticked != nj_platform::devcaps::rate_bits(&crate::route::earc_rates())
    }
    fn is_ticked(&self, value: &Value) -> bool {
        matches!(value, Value::EarcRate(rate) if nj_platform::devcaps::rate_bits(&[*rate]) & self.ticked != 0)
    }
    fn start_initial_load(&mut self, fx: &mut Effects<'_, InnerHost>) -> bool {
        if self.account() && self.txn.request.is_none() && self.txn.snapshot.is_none()
            && self.txn.pending.is_none() && self.state.io.status.is_empty() {
            self.txn.load(&mut self.state.io, fx);
            true
        } else { false }
    }
    /// Rebuild the list. `seat_current` opens it on the checked option (construction, a snapshot
    /// landing); otherwise the cursor stays on its row by identity, and the list where it has scrolled.
    fn rebuild(&mut self, seat_current: bool) {
        self.state.quality = crate::route::quality();
        self.state.direct_play = crate::route::direct_play_mode();
        self.form.forget();
        self.sync(seat_current);
    }
    /// Rebuild the list if the checked value moved since it was built (always after
    /// [`Self::rebuild`]'s `forget`); `true` when it did. The version is the checked value alone:
    /// Size and Position publish their live value the moment a pick is made, before the write
    /// lands, and everything else the rows are built from changes on an event that rebuilds.
    fn sync(&mut self, seat_current: bool) -> bool {
        let current = self.current();
        if self.form.sync(current.clone(), || ()).is_none() {
            return false;
        }
        self.copy = copy_text(Subject::Picker(self.state.field), &self.state.io.status, self.state.direct_play).into_owned();
        self.state.confirming = self.alert.is_open(); self.state.affirmative = self.alert.choice();
        self.state.alert_scroll = self.alert.scroll_target_bits();
        self.fonts_seen = crate::player::sub_font::list_generation();
        // Read before the options are built, so a check that finishes meanwhile rebuilds them again.
        self.tv_checked = nj_platform::devcaps::readiness::finished();
        let busy = self.state.io.busy;
        let show_retry = self.account() && !busy && !self.state.io.status.is_empty();
        let (form, checked, current) = match self.state.field {
            PickerKind::AudioLanguage | PickerKind::SubtitleLanguage => {
                let (form, checked) = language_form(self.txn.prefs(), &current, busy, show_retry);
                (form, checked, current)
            }
            field => {
                let options = field_options(field, self.state.quality, self.state.direct_play, self.txn.prefs());
                // The multi-select's canonical "checked" is its tick set, and it opens on its first row.
                let current = if self.multi() {
                    options.first().map_or(Value::EarcRates(0), |(_, v)| v.clone())
                } else {
                    current
                };
                let checked_pos = if self.multi() { u32::from(self.ticked) } else {
                    options.iter().position(|(_, v)| *v == current).map_or(u32::MAX, |i| i as u32)
                };
                let checked = |v: &Value| if self.multi() { self.is_ticked(v) } else { *v == current };
                let unavailable = |v: &Value| option_unavailable(v);
                // A rate of the multi-select says what it is sent at with the ticks as they stand.
                let notes: Vec<(Value, String)> = options.iter()
                    .filter_map(|(_, v)| match v { Value::EarcRate(rate) => Some((v.clone(), earc_rate_note(*rate, self.ticked))), _ => None })
                    .collect();
                let detail = |v: &Value| -> Option<String> {
                    match v {
                        Value::EarcRate(_) => notes.iter().find(|(n, _)| n == v).map(|(_, note)| note.clone()),
                        v => option_detail(v).map(str::to_owned),
                    }
                };
                (option_form(options, &checked, busy, show_retry, &unavailable, &detail), checked_pos, current)
            }
        };
        self.state.checked = checked;
        let keep = if seat_current { OptionId::Choice(current.clone()) } else {
            self.form.selected_id().cloned().unwrap_or_else(|| OptionId::Choice(current.clone())) };
        self.form.table.compact = false; self.form.table.header_ink = theme::TEXT_READING; self.form.table.list_focused = true;
        if seat_current { self.form.set(form, Some(&keep)); } else { self.form.set_sliding(form, Some(&keep)); }
        self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
        self.refresh_panel();
        true
    }
    fn pop(&self, fx: &mut Effects<'_, InnerHost>) {
        fx.push(Fx::Nav(nj_machine::machine::NavOp::Pop));
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        if self.state.io.busy { return; }
        match form_activate(&self.form, key, fx) {
            Some(PickAction::Pick(value)) => self.pick(value, fx),
            Some(PickAction::Retry) => {
                if let Some(update) = self.txn.retry.clone() { self.txn.start_account(&mut self.state.io, Some(update), fx); }
                else { self.txn.load(&mut self.state.io, fx); }
                self.rebuild(false);
                fx.invalidate(nj_machine::present::Provenance::Input);
            }
            None => {}
        }
    }
    fn pick(&mut self, value: Value, fx: &mut Effects<'_, InnerHost>) {
        // The multi-select: OK toggles the row and stays; BACK saves.
        if let Value::EarcRate(rate) = value {
            self.ticked ^= nj_platform::devcaps::rate_bits(&[rate]);
            self.state.io.status.clear();
            self.rebuild(false);
            fx.invalidate(nj_machine::present::Provenance::Input);
            return;
        }
        // OK on the checked row is not a change, and writes nothing to the server.
        if self.current() == value && self.durable(&value) { self.pop(fx); return; }
        if value == Value::DirectPlay(DirectPlayMode::Forced) && self.state.direct_play != DirectPlayMode::Forced {
            self.alert.open_affirming(nj_platform::i18n::msg::settings_playback_force_question_c(), nj_platform::i18n::msg::settings_playback_force_body(),
                nj_platform::i18n::msg::settings_playback_enable_force_c());
            self.awaiting = Some(value);
            self.state.confirming = true; self.state.affirmative = false;
            self.state.alert_scroll = self.alert.scroll_target_bits(); self.focus(fx, ALERT_GROUP);
            fx.invalidate(nj_machine::present::Provenance::Input);
            return;
        }
        // Installing HBR downloads a kernel module and loads it as root: never without a yes.
        if value == Value::HbrSupport(true) {
            self.alert.open_affirming(nj_platform::i18n::msg::settings_playback_hbr_support_question_c(),
                nj_platform::i18n::msg::settings_playback_hbr_support_body(), nj_platform::i18n::msg::settings_playback_hbr_support_confirm_c());
            self.awaiting = Some(value);
            self.state.confirming = true; self.state.affirmative = false;
            self.state.alert_scroll = self.alert.scroll_target_bits(); self.focus(fx, ALERT_GROUP);
            fx.invalidate(nj_machine::present::Provenance::Input);
            return;
        }
        self.commit(value, fx);
        self.rebuild(false);
        fx.invalidate(nj_machine::present::Provenance::Input);
    }
    fn commit(&mut self, value: Value, fx: &mut Effects<'_, InnerHost>) {
        match value {
            Value::Quality(_) | Value::DirectPlay(_) | Value::NextEpisode(_) | Value::StillWatching(_) | Value::SkipInterval(_) | Value::InstantDpadSeeking(_) | Value::BackHidesControls(_) | Value::EpisodeNavigation(_) | Value::AudioRoute(..) | Value::DolbyNote | Value::HbrSupport(_) | Value::SubtitleSize(_) | Value::SubtitlePosition(_) | Value::SubtitleFont(_) | Value::PlayerTitle(_) | Value::EarcRate(_) | Value::EarcRates(_) | Value::Eac3Rate(_) => self.txn.save_local(&mut self.state.io, value, fx),
            value => {
                let mut update = PreferenceUpdate::default();
                match (self.state.field, value) {
                    (PickerKind::AudioLanguage, Value::Language(v)) => update.audio_language = Some(v),
                    (PickerKind::SubtitleLanguage, Value::Language(v)) => update.subtitle_language = Some(v),
                    (_, Value::Mode(v)) => update.subtitle_mode = Some(v),
                    (_, Value::DefaultTrack(v)) => update.play_default_audio_track = Some(v),
                    _ => return,
                }
                self.txn.start_account(&mut self.state.io, Some(update), fx);
            }
        }
    }
    /// An account write, or an HBR install/removal, is in flight: leaving now would orphan its
    /// receipt (and, for HBR, the reason a failure gives).
    fn writing_account(&self) -> bool {
        self.txn.saving && matches!(self.txn.pending, Some(Pending::Account(_) | Pending::Hbr(_)))
    }
}

impl Machine<InnerHost> for PickerPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match self.alert.step(ev, cx) {
            PromptStep::Pass => (),
            PromptStep::Done(handled) => {
                self.state.affirmative = self.alert.choice();
                self.state.alert_scroll = self.alert.scroll_target_bits();
                return handled;
            }
            PromptStep::Answer(yes) => {
                self.state.confirming = false;
                let awaiting = self.awaiting.take();
                if let (true, Some(value)) = (yes, awaiting) {
                    self.txn.save_local(&mut self.state.io, value, fx);
                    self.rebuild(false);
                }
                self.focus(fx, GroupId(0));
                fx.invalidate(nj_machine::present::Provenance::Input); return Handled::Yes;
            }
        }
        match ev {
            ScreenEvent::Enter(_) => {
                if self.start_initial_load(fx) { self.rebuild(true); fx.invalidate(nj_machine::present::Provenance::Input); }
                Handled::No
            }
            ScreenEvent::Tick(t) => {
                self.alert.update(t.dt());
                let started = self.start_initial_load(fx);
                if self.txn.stale() {
                    // The profile changed under the list: nothing here can be saved any more. Leave;
                    // the field list beneath sees the same staleness and reloads.
                    self.txn.snapshot = None; self.txn.pending = None; self.state.io.busy = false;
                    self.pop(fx);
                    return Handled::Yes;
                }
                // The server's font names arrive after the page is up, and so may the audio check's
                // result (which routes are greyed out).
                if (self.state.field == PickerKind::SubtitleFont && self.fonts_seen != crate::player::sub_font::list_generation())
                    || self.tv_checked != nj_platform::devcaps::readiness::finished() {
                    self.rebuild(false);
                    fx.invalidate(nj_machine::present::Provenance::Landing(MachineId::Session));
                }
                let had_rows = self.form.table.n_rows() > 0;
                let landed = self.txn.poll(&mut self.state.io, fx);
                match landed {
                    Landed::Saved => { self.pop(fx); }
                    Landed::Changed => {
                        let failed = !self.state.io.status.is_empty();
                        self.rebuild(self.txn.snapshot.is_some() && !failed);
                        // A failed account write offers Retry: put the cursor on it.
                        if failed && self.form.index_of_key(RowKey(RETRY_KEY)).is_some() {
                            self.form.table.sel = self.form.index_of_key(RowKey(RETRY_KEY)).unwrap_or(0) as i32;
                            self.state.selected = RETRY_KEY;
                            self.focus(fx, GroupId(0));
                        } else if !had_rows && cx.focus.current.is_none() { self.focus(fx, GroupId(0)); }
                        fx.invalidate(nj_machine::present::Provenance::Landing(MachineId::Session));
                    }
                    // an optimistic Size/Position pick published its value: move the checkmark now
                    Landed::Nothing if !started => {
                        if self.sync(false) {
                            fx.invalidate(nj_machine::present::Provenance::Landing(MachineId::Session));
                        }
                    }
                    Landed::Nothing => { self.rebuild(true); fx.invalidate(nj_machine::present::Provenance::Landing(MachineId::Session)); }
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
                self.refresh_panel();
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Back, edge: Edge::Down, .. }, .. }) if self.writing_account() => Handled::Yes,
            // The multi-select saves its ticks on BACK and pops on the durable receipt; BACK is held
            // while that write is in flight. After a failed save, BACK leaves without it.
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Back, edge: Edge::Down, .. }, .. })
                if self.multi() && (self.state.io.busy || (self.unsaved() && self.state.io.status.is_empty())) => {
                if !self.state.io.busy {
                    self.txn.save_local(&mut self.state.io, Value::EarcRates(self.ticked), fx);
                    self.rebuild(false);
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

impl Focusable<InnerHost> for PickerPage {
    fn groups(&self, cx: &Cx<'_, InnerHost>, out: &mut Vec<GroupSpec>) {
        if !self.alert.groups(out, cx.measure) {
            Focusable::<InnerHost>::groups(&self.view(), cx, out)
        }
    }
    fn group_of(&self, key: &u32, cx: &Cx<'_, InnerHost>) -> Option<GroupId> {
        match self.alert.group_of(*key) {
            Some(answer) => answer,
            None => Focusable::<InnerHost>::group_of(&self.view(), key, cx),
        }
    }
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, cx: &Cx<'_, InnerHost>) -> Step<u32> {
        match self.alert.neighbour(key, dir) {
            Some(step) => step,
            None => Focusable::<InnerHost>::neighbour(&self.view(), key, dir, cx),
        }
    }
    fn place(&self, key: &u32, cx: &Cx<'_, InnerHost>, at: At) -> Option<Placed> {
        match self.alert.place(*key, cx.measure) {
            Some(placed) => placed,
            None => Focusable::<InnerHost>::place(&self.view(), key, cx, at),
        }
    }
    fn reconcile(&self, want: FocusKey<u32>, cx: &Cx<'_, InnerHost>) -> FocusKey<u32> {
        if let Some(key) = self.alert.reconcile(want) {
            return key;
        }
        if self.alert.owns(want.elem) {
            return FocusKey { entry: self.entry, elem: self.state.selected };
        }
        Focusable::<InnerHost>::reconcile(&self.view(), want, cx)
    }
    fn seat(&self, g: GroupId, from: Placed, cx: &Cx<'_, InnerHost>) -> FocusKey<u32> {
        match self.alert.seat(g, self.entry) {
            Some(key) => key,
            // A list is entered on its CHECKED option (the cursor the page opened on), wherever the
            // entry comes from — the push's `FirstInGroup` included, which a page-emitted Enter
            // cannot outrun (the surface queues its own after the page's mount effects).
            None if g == GroupId(0) && self.form.table.n_rows() > 0 =>
                FocusKey { entry: self.entry, elem: self.state.selected },
            None => Focusable::<InnerHost>::seat(&self.view(), g, from, cx),
        }
    }
}

impl Screen<InnerHost> for PickerPage {
    fn name(&self) -> &'static str { word::PICKER }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(nj_platform::i18n::msg::settings_title()))
    }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {
        self.follow_readings();
    }
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
        self.alert.draw(f, self.entry);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
#[path = "picker_tests.rs"]
mod tests;
