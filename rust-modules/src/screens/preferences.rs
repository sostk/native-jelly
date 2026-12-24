//! Playback defaults and Jellyfin user preferences on the shared Settings table: the two field-list
//! pages (Playback, Audio & subtitle languages) and, in [`picker`], the choice list each field pushes.
//!
//! **One navigation architecture.** A field row is a `Nav` item of the page's [`FormTable`]:
//! activating it pushes `SettingsPage::Picker(field)` through [`form_activate`], the family's one
//! activation path, so the surface's stack executor and its one push spring (`RouteSurface`'s
//! `Push`) carry a picker exactly as they carry Legal or Privacy. This page owns no submenu, no
//! second table and no `RoutePush`.
//!
//! **The picker owns its transaction.** [`PickerPage`] (a child module, so it shares this file's
//! private `Value`/option/readout helpers without a screen naming a sibling) loads or adopts the
//! confirmed snapshot, runs the Direct Play *Forced* acknowledgement, submits the write and pops on
//! a durable receipt. The field-list page keeps no pending write of its own for a pick; it learns
//! the new confirmed value through [`Txn::adopt_shared`] — the snapshot a landed load or save
//! publishes to the UI thread's shared cell — and Local values (quality, direct play) through the
//! session reads every tick already makes. The confirmed snapshot stays with the screens; workers
//! return receipts and never mutate the UI, and a failed save leaves the confirmed value intact.
use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver};
use crate::jf::preferences::{AudioPreferences, PreferenceError, PreferenceRequest, PreferenceSnapshot, PreferenceUpdate, SubtitleMode};
use crate::player::hbr_support::HbrError;
use crate::route::{DirectPlayMode, NextEpisodeMode, StillWatching, Quality, SkipInterval, InstantDpadSeeking, BackHidesControls, AudioRoute, AudioRow, EpisodeNavigation, SubtitlePosition, SubtitleSize};
use crate::catalog::session::PlayerTitle;
use crate::ui::form::{Form, FormId, FormSection, FormTable, RowKey, RowKind};
use crate::ui::frame::Budget;
use nj_machine::machine::{Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId,
    Handled, InputEvent, InputKind, InstanceId, Key, LogicalState, Machine, MachineId};
use crate::ui::screen::{DrawFrame, Enter, FocusSource, FocusTarget, HitSource, RenderStrategy,
    Screen, ScreenEvent};
use crate::ui::table::Row;
use crate::ui::table_screen::{Header, TableScreen};
use crate::ui::route_screen::RouteLayout;
use crate::ui::widgets::Spinner;
use crate::ui::{theme, Env, Rect, View};
use super::family::{form_activate, form_focus, form_right_target, InnerHost, PickerKind, SettingsPage};
use super::registry::{word, AccountPreferenceReply, AppFx, PreferenceCmd, BAND};

mod picker;
pub(crate) use picker::{PickerPage, SHAPE as PICKER_SHAPE};

pub(crate) const SHAPE: &str = "PreferencesV3{kind:u8,selection:u32,busy:bool,status:str,quality:u8,direct_play:u8,values:[str]}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind { Playback, AudioSubtitles, AdvancedAudio }
impl PickerKind {
    /// The field's row in its list: its picker's title, but shorter for eARC multichannel rates,
    /// whose row needs the room for its read-out.
    fn row_title(self) -> &'static str {
        match self {
            Self::EarcRates => nj_platform::i18n::msg::settings_playback_earc_rates_short(),
            _ => self.title(),
        }
    }
    fn title(self) -> &'static str { match self {
        Self::Quality => nj_platform::i18n::msg::settings_playback_quality(), Self::DirectPlay => nj_platform::i18n::msg::settings_playback_direct_play(),
        Self::SubtitleSize => nj_platform::i18n::msg::settings_playback_subtitle_size(), Self::SubtitlePosition => nj_platform::i18n::msg::settings_playback_subtitle_position(),
        Self::SubtitleFont => nj_platform::i18n::msg::settings_playback_subtitle_font(),
        Self::PlayerTitle => nj_platform::i18n::msg::settings_playback_player_title(),
        Self::NextEpisode => nj_platform::i18n::msg::settings_playback_next_episode(),
        Self::StillWatching => nj_platform::i18n::msg::settings_playback_still_watching(),
        Self::InstantDpadSeeking => nj_platform::i18n::msg::settings_playback_instant_dpad_seeking(),
        Self::BackHidesControls => nj_platform::i18n::msg::settings_playback_back_hides_controls(),
        Self::AudioDolby => nj_platform::i18n::msg::settings_playback_audio_dolby(),
        Self::AudioTruehd => nj_platform::i18n::msg::settings_playback_audio_truehd(),
        Self::AudioDts => nj_platform::i18n::msg::settings_playback_audio_dts(),
        Self::AudioDtshd => nj_platform::i18n::msg::settings_playback_audio_dtshd(),
        Self::AudioLpcm => nj_platform::i18n::msg::settings_playback_audio_lpcm(),
        Self::EarcRates => nj_platform::i18n::msg::settings_playback_earc_rates(),
        Self::Eac3Rate => nj_platform::i18n::msg::settings_audio_eac3_rate(),
        Self::HbrSupport => nj_platform::i18n::msg::settings_playback_hbr_support(),
        Self::EpisodeNavigation => nj_platform::i18n::msg::settings_playback_episode_navigation(),
        Self::SkipInterval => nj_platform::i18n::msg::settings_playback_skip_interval(),
        Self::AudioLanguage => nj_platform::i18n::msg::settings_audio_language(), Self::SubtitleMode => nj_platform::i18n::msg::settings_audio_subtitles(),
        Self::SubtitleLanguage => nj_platform::i18n::msg::settings_audio_subtitle_language(), Self::DefaultAudioTrack => nj_platform::i18n::msg::settings_audio_default_track(),
    }}
    /// What this field's picker says about it under its title. The four account fields share the
    /// account note (it is about where those values are saved); each local one has its own.
    fn copy(self) -> &'static str { match self {
        Self::Quality => nj_platform::i18n::msg::settings_playback_quality_copy(),
        Self::DirectPlay => nj_platform::i18n::msg::settings_playback_direct_play_copy(),
        Self::SubtitleSize => nj_platform::i18n::msg::settings_playback_subtitle_size_copy(),
        Self::SubtitlePosition => nj_platform::i18n::msg::settings_playback_subtitle_position_copy(),
        Self::SubtitleFont => nj_platform::i18n::msg::settings_playback_subtitle_font_copy(),
        Self::PlayerTitle => nj_platform::i18n::msg::settings_playback_player_title_copy(),
        Self::NextEpisode => nj_platform::i18n::msg::settings_playback_next_episode_copy(),
        Self::StillWatching => nj_platform::i18n::msg::settings_playback_still_watching_copy(),
        Self::InstantDpadSeeking => nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_copy(),
        Self::BackHidesControls => nj_platform::i18n::msg::settings_playback_back_hides_controls_copy(),
        // Audio output: what the title does not say, under it (its cursor panel says the rest).
        Self::AudioDolby | Self::AudioTruehd => nj_platform::i18n::msg::settings_audio_includes_atmos(),
        Self::AudioDtshd => nj_platform::i18n::msg::settings_audio_includes_dtshd(),
        Self::AudioDts | Self::AudioLpcm => "",
        Self::EarcRates => nj_platform::i18n::msg::settings_audio_earc_use(),
        Self::Eac3Rate => nj_platform::i18n::msg::settings_audio_eac3_rate_copy(),
        Self::HbrSupport => nj_platform::i18n::msg::settings_audio_hbr_use(),
        Self::EpisodeNavigation => nj_platform::i18n::msg::settings_playback_episode_navigation_copy(),
        Self::SkipInterval => nj_platform::i18n::msg::settings_playback_skip_interval_copy(),
        Self::AudioLanguage | Self::SubtitleMode | Self::SubtitleLanguage | Self::DefaultAudioTrack => nj_platform::i18n::msg::settings_audio_account_note(),
    }}
    /// The field-list page this field belongs to.
    fn kind(self) -> Kind {
        match self {
            Self::Quality | Self::DirectPlay | Self::SubtitleSize | Self::SubtitlePosition | Self::SubtitleFont | Self::PlayerTitle | Self::NextEpisode | Self::StillWatching | Self::SkipInterval | Self::InstantDpadSeeking | Self::BackHidesControls | Self::EpisodeNavigation => Kind::Playback,
            Self::AudioDolby | Self::AudioTruehd | Self::AudioDts | Self::AudioDtshd | Self::AudioLpcm | Self::EarcRates | Self::Eac3Rate | Self::HbrSupport => Kind::AdvancedAudio,
            Self::AudioLanguage | Self::SubtitleMode | Self::SubtitleLanguage | Self::DefaultAudioTrack => Kind::AudioSubtitles,
        }
    }
}
impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Playback => nj_platform::i18n::msg::settings_playback_title(), Kind::AudioSubtitles => nj_platform::i18n::msg::settings_audio_title(),
            Kind::AdvancedAudio => nj_platform::i18n::msg::settings_audio_advanced(),
        }
    }
    fn word(self) -> &'static str {
        match self { Kind::Playback => word::PLAYBACK, Kind::AudioSubtitles => word::AUDIO, Kind::AdvancedAudio => word::ADVANCED_AUDIO }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Value { Quality(Quality), DirectPlay(DirectPlayMode), SubtitleSize(SubtitleSize), SubtitlePosition(SubtitlePosition), SubtitleFont(String), PlayerTitle(PlayerTitle), NextEpisode(NextEpisodeMode), StillWatching(StillWatching), SkipInterval(SkipInterval), EpisodeNavigation(EpisodeNavigation), InstantDpadSeeking(InstantDpadSeeking), BackHidesControls(BackHidesControls), AudioRoute(AudioRow, AudioRoute), DolbyNote, HbrSupport(bool), Language(String), Mode(SubtitleMode), DefaultTrack(bool),
    /// One rate of the eARC multichannel set (a row of its multi-select), and the whole set as
    /// `devcaps::rate_bits` (the field's value and what Back saves).
    EarcRate(u32), EarcRates(u8),
    /// Settings → E-AC-3 bitrate's choice.
    Eac3Rate(nj_platform::devcaps::Eac3Rate) }

/// The hashed half of a transaction: what the page shows while a load or save is in flight.
struct Io { busy: bool, status: String }

/// What the copy under a title explains: a field-list page, or one field's picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Subject { Page(Kind), Picker(PickerKind) }
impl Subject {
    /// Whether Force Direct Play changes what this page is about: the Playback list itself, and the
    /// two pickers whose outcome it overrides (Quality is pinned to Original, Direct Play is the
    /// setting). The other four Playback pickers are untouched by it.
    fn overridden_by_force(self) -> bool {
        matches!(self, Self::Page(Kind::Playback) | Self::Picker(PickerKind::Quality | PickerKind::DirectPlay))
    }
}

/// The copy under the title: the failure / progress status (with the Force note while Forced is
/// on and matters here), else the Force note itself, else the subject's own explanation — a
/// picker explains its own setting, never its page's.
fn copy_text<'a>(subject: Subject, status: &'a str, direct_play: DirectPlayMode) -> Cow<'a, str> {
    let forced = direct_play == DirectPlayMode::Forced && subject.overridden_by_force();
    if !status.is_empty() {
        return if forced {
            Cow::Owned(format!("{}\n\n{}", status, nj_platform::i18n::msg::settings_playback_force_note()))
        } else { Cow::Borrowed(status) };
    }
    if forced { return Cow::Borrowed(nj_platform::i18n::msg::settings_playback_force_note()); }
    Cow::Borrowed(match subject {
        Subject::Page(Kind::AudioSubtitles) => nj_platform::i18n::msg::settings_audio_account_note(),
        Subject::Page(Kind::Playback) => nj_platform::i18n::msg::settings_playback_copy(),
        Subject::Page(Kind::AdvancedAudio) => "",
        Subject::Picker(field) => field.copy(),
    })
}

enum Pending {
    Account(Receiver<AccountPreferenceReply>),
    Local(Receiver<bool>),
    /// HBR support being installed or removed (`player::hbr_support`): seconds, with a reason.
    Hbr(Receiver<Result<(), HbrError>>),
}

thread_local! {
    /// The last confirmed account snapshot a landed load or save published, with a generation that
    /// moves on every publish. The field list and its pickers are pages of ONE stack on the UI
    /// thread; this is how a picker starts from the snapshot its parent confirmed (no second
    /// load under a sliding page) and how the parent learns what the picker's save confirmed.
    static CONFIRMED: RefCell<(u64, Option<(PreferenceRequest, PreferenceSnapshot)>)> = const { RefCell::new((0, None)) };
}

/// A load/save in flight plus the confirmed account snapshot it edits — one implementation for
/// the field list (initial load, Retry) and the pickers (writes).
struct Txn {
    request: Option<PreferenceRequest>,
    snapshot: Option<PreferenceSnapshot>,
    pending: Option<Pending>,
    retry: Option<PreferenceUpdate>,
    /// The pending receipt answers a WRITE rather than a load.
    saving: bool,
    /// The [`CONFIRMED`] generation this transaction has already taken.
    seen: u64,
}
/// What one [`Txn::poll`] found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Landed { Nothing, Changed, Saved }

impl Txn {
    fn new(adopt_existing: bool) -> Self {
        let mut txn = Self { request: None, snapshot: None, pending: None, retry: None, saving: false,
            seen: if adopt_existing { 0 } else { CONFIRMED.with(|c| c.borrow().0) } };
        txn.adopt_shared();
        txn
    }
    fn prefs(&self) -> Option<&AudioPreferences> { self.snapshot.as_ref().map(|s| &s.preferences) }
    fn stale(&self) -> bool { self.request.as_ref().is_some_and(|r| !r.is_current()) }
    /// Publish the confirmed snapshot for the other page of the pair.
    fn publish(&mut self) {
        let (Some(request), Some(snapshot)) = (self.request.clone(), self.snapshot.clone()) else { return; };
        self.seen = CONFIRMED.with(|c| {
            let mut c = c.borrow_mut();
            c.0 = c.0.wrapping_add(1);
            c.1 = Some((request, snapshot));
            c.0
        });
    }
    /// Take a newer published snapshot, unless a load/save of our own is in flight. True when taken.
    fn adopt_shared(&mut self) -> bool {
        if self.pending.is_some() { return false; }
        let taken = CONFIRMED.with(|c| {
            let c = c.borrow();
            (c.0 != self.seen).then(|| (c.0, c.1.clone()))
        });
        let Some((generation, shared)) = taken else { return false; };
        self.seen = generation;
        match shared {
            Some((request, snapshot)) if request.is_current() => {
                self.request = Some(request); self.snapshot = Some(snapshot); self.retry = None; true
            }
            _ => false,
        }
    }
    fn load(&mut self, io: &mut Io, fx: &mut Effects<'_, InnerHost>) {
        self.request = None;
        self.retry = None;
        self.start_account(io, None, fx);
    }
    fn start_account(&mut self, io: &mut Io, update: Option<PreferenceUpdate>, fx: &mut Effects<'_, InnerHost>) {
        if self.pending.is_some() { return; }
        self.retry = update.clone();
        let (reply, rx) = mpsc::channel();
        let command = match (update, self.request.clone(), self.snapshot.clone()) {
            (Some(update), Some(request), Some(base)) => PreferenceCmd::Save { request, base, update, reply },
            _ => PreferenceCmd::Load { reply },
        };
        self.saving = matches!(&command, PreferenceCmd::Save { .. });
        io.status = if self.saving {
            nj_platform::i18n::msg::settings_audio_saving()
        } else { nj_platform::i18n::msg::settings_audio_loading() }.into();
        self.pending = Some(Pending::Account(rx)); io.busy = true;
        fx.push(Fx::App(AppFx::Preferences(command)));
    }
    fn save_local(&mut self, io: &mut Io, value: Value, fx: &mut Effects<'_, InnerHost>) {
        let (reply, rx) = mpsc::channel();
        let command = match value {
            Value::Quality(quality) => PreferenceCmd::Quality { quality, reply },
            Value::DirectPlay(mode) => PreferenceCmd::DirectPlay { mode, reply },
            Value::SubtitleSize(size) => PreferenceCmd::SubtitleSize { size, reply },
            Value::SubtitlePosition(position) => PreferenceCmd::SubtitlePosition { position, reply },
            Value::SubtitleFont(font) => PreferenceCmd::SubtitleFont { font, reply },
            Value::PlayerTitle(title) => PreferenceCmd::PlayerTitle { title, reply },
            Value::NextEpisode(mode) => PreferenceCmd::NextEpisode { mode, reply },
            Value::StillWatching(value) => PreferenceCmd::StillWatching { value, reply },
            Value::InstantDpadSeeking(value) => {
                #[cfg(feature = "devtriggers")]
                nj_base::eventlog::log(if value == InstantDpadSeeking::On { "settings: instant dpad seeking on" } else { "settings: instant dpad seeking off" });
                PreferenceCmd::InstantDpadSeeking { value, reply }
            }
            Value::BackHidesControls(value) => PreferenceCmd::BackHidesControls { value, reply },
            Value::AudioRoute(row, route) => PreferenceCmd::AudioRoute { row, route, reply },
            Value::EarcRates(bits) => PreferenceCmd::EarcRates { rates: nj_platform::devcaps::rates_of(bits), reply },
            Value::Eac3Rate(rate) => PreferenceCmd::Eac3Rate { rate, reply },
            Value::EpisodeNavigation(value) => PreferenceCmd::EpisodeNavigation { value, reply },
            Value::SkipInterval(interval) => PreferenceCmd::SkipInterval { interval, reply },
            Value::HbrSupport(install) => {
                let (reply, rx) = mpsc::channel();
                self.pending = Some(Pending::Hbr(rx)); io.busy = true; self.saving = true;
                io.status = if install { nj_platform::i18n::msg::settings_playback_hbr_support_installing() }
                    else { nj_platform::i18n::msg::settings_playback_hbr_support_removing() }.into();
                fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::HbrSupport { install, reply })));
                return;
            }
            _ => return,
        };
        self.pending = Some(Pending::Local(rx)); io.busy = true; self.saving = true;
        io.status = nj_platform::i18n::msg::settings_playback_saving().into();
        fx.push(Fx::App(AppFx::Preferences(command)));
    }
    /// The request no longer names the active profile: drop the snapshot and any in-flight
    /// receipt and load again.
    fn recover_stale(&mut self, io: &mut Io, fx: &mut Effects<'_, InnerHost>) {
        self.snapshot = None; self.pending = None; io.busy = false;
        self.load(io, fx);
    }
    fn poll(&mut self, io: &mut Io, fx: &mut Effects<'_, InnerHost>) -> Landed {
        enum Receipt { Account(AccountPreferenceReply), Local(bool), Hbr(Result<(), HbrError>), Failed }
        let receipt = match &self.pending {
            Some(Pending::Account(rx)) => match rx.try_recv() {
                Ok(result) => Some(Receipt::Account(result)),
                Err(mpsc::TryRecvError::Disconnected) => Some(Receipt::Failed), _ => None,
            },
            Some(Pending::Local(ticket)) => match ticket.try_recv() {
                Ok(result) => Some(Receipt::Local(result)),
                Err(mpsc::TryRecvError::Disconnected) => Some(Receipt::Failed), _ => None,
            },
            Some(Pending::Hbr(ticket)) => match ticket.try_recv() {
                Ok(result) => Some(Receipt::Hbr(result)),
                Err(mpsc::TryRecvError::Disconnected) => Some(Receipt::Failed), _ => None,
            },
            None => None,
        };
        let Some(receipt) = receipt else { return Landed::Nothing; };
        self.pending = None; io.busy = false;
        let was_write = std::mem::take(&mut self.saving);
        let mut landed = Landed::Changed;
        match receipt {
            Receipt::Account(reply) => {
                if reply.request.as_ref().is_some_and(|request| !request.is_current()) {
                    self.snapshot = None; self.load(io, fx);
                } else if let Some(request) = reply.request {
                    self.request = Some(request);
                    match reply.outcome {
                        Ok(snapshot) => {
                            self.snapshot = Some(snapshot); self.retry = None; io.status.clear();
                            self.publish();
                            if was_write { landed = Landed::Saved; }
                        }
                        Err(error) => {
                            if error == PreferenceError::Stale { self.retry = None; }
                            io.status = nj_platform::i18n::msg::settings_audio_error_retry(error.message());
                        }
                    }
                } else {
                    self.request = None; self.snapshot = None; self.retry = None;
                    io.status = nj_platform::i18n::msg::settings_audio_sign_in_again().into();
                }
            }
            Receipt::Local(true) => { io.status.clear(); if was_write { landed = Landed::Saved; } }
            Receipt::Local(false) | Receipt::Failed => io.status = nj_platform::i18n::msg::settings_playback_save_failed().into(),
            Receipt::Hbr(Ok(())) => { io.status.clear(); if was_write { landed = Landed::Saved; } }
            Receipt::Hbr(Err(error)) => io.status = hbr_failure(&error),
        }
        landed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowId { Field(PickerKind), AdvancedAudio, Retry }
impl FormId for RowId {
    /// Hand-assigned, per page: each field's position in ITS page's list (what its table index was
    /// before the page moved onto a form, so a recorded focus on a field row is unchanged), Retry
    /// after them. Keys only need to be unique within one page.
    fn key(&self) -> RowKey {
        RowKey(match self {
            Self::Field(PickerKind::Quality | PickerKind::AudioLanguage) => 0,
            Self::Field(PickerKind::DirectPlay | PickerKind::SubtitleMode) => 1,
            Self::Field(PickerKind::SubtitleSize | PickerKind::SubtitleLanguage) => 2,
            Self::Field(PickerKind::SubtitlePosition | PickerKind::DefaultAudioTrack) => 3,
            Self::Field(PickerKind::NextEpisode) => 4,
            Self::Field(PickerKind::SubtitleFont) => 12,
            Self::Field(PickerKind::PlayerTitle) => 13,
            Self::Field(PickerKind::SkipInterval) => 5,
            Self::Field(PickerKind::InstantDpadSeeking) => 7,
            Self::Field(PickerKind::EpisodeNavigation) => 8,
            Self::Field(PickerKind::AudioDts) => 9,
            Self::Field(PickerKind::HbrSupport) => 10,
            Self::Field(PickerKind::BackHidesControls) => 14,
            Self::Field(PickerKind::StillWatching) => 15,
            Self::Field(PickerKind::AudioTruehd) => 11,
            Self::Field(PickerKind::AudioDolby) => 12,
            Self::Field(PickerKind::AudioDtshd) => 13,
            Self::Field(PickerKind::AudioLpcm) => 14,
            Self::Field(PickerKind::EarcRates) => 15,
            Self::Field(PickerKind::Eac3Rate) => 16,
            Self::AdvancedAudio => 17,
            Self::Retry => 6,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action { Open, Retry }

struct State {
    kind: Kind, selected: u32, io: Io,
    quality: Quality, direct_play: DirectPlayMode, values: Vec<String>,
}
impl LogicalState for State {
    fn write(&self, c: &mut Canon) {
        c.u8(self.kind as u8).u32(self.selected).bool(self.io.busy).str(&self.io.status)
            .u8(self.quality as u8).u8(self.direct_play as u8).u32(self.values.len() as u32);
        for v in &self.values { c.str(v); }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("preferences {:?} sel={} busy={}", self.kind, self.selected, self.io.busy));
    }
}

/// The sound output reading an Audio output page's panel was built from (`sound_output::seq`;
/// its round's link came with it). Opening such a page asks for a fresh reading.
struct Heard(u64);
impl Heard {
    fn open(kind: Kind) -> Self {
        if kind == Kind::AdvancedAudio {
            // Which GStreamer routes this set can run, unless a saved one had it checked at start.
            nj_platform::devcaps::readiness::start();
            // The panel reads the sound output: ask for a fresh reading as the page opens.
            nj_platform::devcaps::sound_output::refresh();
        }
        Self(nj_platform::devcaps::sound_output::seq())
    }
    /// Whether a newer reading has come since the last call; the caller rebuilds its panel.
    fn newer(&mut self) -> bool {
        let now = nj_platform::devcaps::sound_output::seq();
        std::mem::replace(&mut self.0, now) != now
    }
}

pub(crate) struct PreferencesPage {
    entry: EntryId,
    form: FormTable<RowId, Action, SettingsPage>,
    state: State,
    copy: String,
    txn: Txn,
    /// The caption Size/Position the rows were last built from. Not canonical state: it only
    /// notices a pick made elsewhere (the player's Style pages, or this page's picker, which
    /// publish the live value before their write lands) so the cached read-outs are rebuilt.
    look: (SubtitleSize, SubtitlePosition),
    /// The font list and choice the rows were last built from.
    font: (u32, String),
    /// The playback-title pick the rows were last built from.
    player_title: PlayerTitle,
    /// The next-episode mode and skip interval the rows were last built from (not canonical
    /// state, like `look`).
    next_episode: NextEpisodeMode,
    still_watching: StillWatching,
    skip_interval: SkipInterval,
    episode_navigation: EpisodeNavigation,
    instant_dpad_seeking: InstantDpadSeeking,
    back_hides_controls: BackHidesControls,
    /// Settings → Audio output's routes the rows were last built from, by `AudioRow::index`.
    audio_routes: [AudioRoute; 4],
    /// The eARC multichannel rates and E-AC-3 bitrate the rows were last built from.
    earc_rates: Vec<u32>,
    eac3_rate: nj_platform::devcaps::Eac3Rate,
    /// Whether HBR support was present when the rows were last built (`es_carrier::hbr_available`).
    hbr: bool,
    /// Whether the audio check had finished then (`devcaps::readiness`). Until it has, Audio
    /// output shows a spinner in place of its rows.
    tv_checked: bool,
    spin: nj_machine::motion::Phase,
    spin_ms: f32,
    /// Audio output: what the focused row is, beside the list (`field_panel`).
    panel: Option<crate::ui::route_screen::CursorPanel>,
    heard: Heard,
}
impl PreferencesPage {
    pub(crate) fn new(entry: EntryId, kind: Kind) -> Self {
        let mut s = Self { entry, form: FormTable::new(BAND),
            state: State { kind, selected: 0, io: Io { busy: false, status: String::new() },
                quality: crate::route::quality(), direct_play: crate::route::direct_play_mode(), values: Vec::new() },
            copy: String::new(), txn: Txn::new(false),
            look: (crate::route::subtitle_size(), crate::route::subtitle_position()),
            font: Default::default(),
            player_title: PlayerTitle::Text,
            next_episode: crate::route::next_episode_mode(), still_watching: crate::route::still_watching(), skip_interval: crate::route::skip_interval(), instant_dpad_seeking: crate::route::instant_dpad_seeking(), back_hides_controls: crate::route::back_hides_controls(), audio_routes: AudioRow::ALL.map(crate::route::audio_route), earc_rates: crate::route::earc_rates(), eac3_rate: crate::route::eac3_rate(), hbr: crate::player::es_carrier::hbr_available(), episode_navigation: crate::route::episode_navigation(), panel: None, tv_checked: false, spin: Default::default(), spin_ms: 0.0,
            heard: Heard::open(kind) };
        if kind == Kind::Playback { crate::player::sub_font::refresh_list(); }
        s.rebuild(None);
        s
    }
    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(nj_platform::i18n::msg::settings_title()),
            self.state.kind.title(), &self.copy).with_panel(self.panel.as_ref()), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }
    /// A newer sound output reading (and the link of its round) rebuilds the panel.
    fn follow_readings(&mut self) {
        if self.heard.newer() {
            self.refresh_panel();
        }
    }
    /// Audio output follows the cursor: the focused row's panel, while no status takes the copy.
    fn refresh_panel(&mut self) {
        self.panel = match (self.state.kind, self.form.selected_id()) {
            (Kind::AdvancedAudio, Some(RowId::Field(field))) if self.state.io.status.is_empty() => Some(field_panel(*field)),
            _ => None,
        };
    }
    fn focus(&self, fx: &mut Effects<'_, InnerHost>) {
        let key = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)),
            Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: key }) }))));
    }
    fn start_initial_load(&mut self, fx: &mut Effects<'_, InnerHost>) -> bool {
        if self.state.kind == Kind::AudioSubtitles && self.txn.request.is_none()
            && self.txn.snapshot.is_none() && self.txn.pending.is_none() && self.state.io.status.is_empty() {
            self.txn.load(&mut self.state.io, fx);
            true
        } else { false }
    }
    /// Rebuild the field list from the confirmed values, keeping the row the cursor is on by identity.
    fn rebuild(&mut self, keep: Option<RowId>) {
        self.state.quality = crate::route::quality();
        self.state.direct_play = crate::route::direct_play_mode();
        self.look = (crate::route::subtitle_size(), crate::route::subtitle_position());
        self.font = (crate::player::sub_font::list_generation(), crate::player::sub_font::choice());
        self.player_title = crate::player::title_art::title();
        self.next_episode = crate::route::next_episode_mode();
        self.still_watching = crate::route::still_watching();
        self.instant_dpad_seeking = crate::route::instant_dpad_seeking();
        self.back_hides_controls = crate::route::back_hides_controls();
        self.audio_routes = AudioRow::ALL.map(crate::route::audio_route);
        self.earc_rates = crate::route::earc_rates();
        self.eac3_rate = crate::route::eac3_rate();
        self.hbr = crate::player::es_carrier::hbr_available();
        // Read before the rows are built, so a check that finishes meanwhile rebuilds them again.
        self.tv_checked = nj_platform::devcaps::readiness::finished();
        self.episode_navigation = crate::route::episode_navigation();
        self.skip_interval = crate::route::skip_interval();
        self.copy = copy_text(Subject::Page(self.state.kind), &self.state.io.status, self.state.direct_play).into_owned();
        let inputs = FieldListInputs {
            kind: self.state.kind, quality: self.state.quality, direct_play: self.state.direct_play,
            prefs: self.txn.prefs(), busy: self.state.io.busy, show_retry: !self.state.io.status.is_empty(),
            hbr_row: crate::player::hbr_support::offered(), hbr_installed: self.hbr,
        };
        self.state.values = fields_of(&inputs).iter()
            .map(|&f| field_readout(f, inputs.quality, inputs.direct_play, inputs.prefs, inputs.hbr_installed)).collect();
        self.form.table.compact = false; self.form.table.header_ink = theme::TEXT_READING; self.form.table.list_focused = true;
        let form = if self.checking() { Form::new() } else { field_form(&inputs) };
        self.form.set(form, keep.as_ref());
        self.state.selected = self.form.key_at(self.form.table.sel.max(0) as usize).map_or(0, |k| k.0);
        self.refresh_panel();
    }
    /// Audio output's routes rest on what the TV can do: no rows while that is still being looked at.
    fn checking(&self) -> bool {
        self.state.kind == Kind::AdvancedAudio && !self.tv_checked
    }
    fn rebuild_keeping(&mut self) {
        let keep = self.form.selected_id().copied();
        self.rebuild(keep);
    }
    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        if self.state.io.busy { return; }
        match form_activate(&self.form, key, fx) {
            Some(Action::Retry) => {
                if let Some(update) = self.txn.retry.clone() { self.txn.start_account(&mut self.state.io, Some(update), fx); }
                else { self.txn.load(&mut self.state.io, fx); }
                self.rebuild_keeping();
                fx.invalidate(nj_machine::present::Provenance::Input);
            }
            Some(Action::Open) | None => {}
        }
    }
}

/// Which fields `kind`'s list shows: Audio & subtitle languages has none until a snapshot has
/// loaded; the HBR Plugin row only where LG's liblxa is.
fn fields_of(inputs: &FieldListInputs<'_>) -> &'static [PickerKind] {
    match inputs.kind {
        Kind::Playback => &[PickerKind::Quality, PickerKind::DirectPlay, PickerKind::SubtitleSize, PickerKind::SubtitlePosition, PickerKind::SubtitleFont, PickerKind::PlayerTitle, PickerKind::NextEpisode, PickerKind::StillWatching, PickerKind::SkipInterval, PickerKind::InstantDpadSeeking, PickerKind::BackHidesControls, PickerKind::EpisodeNavigation],
        Kind::AdvancedAudio if inputs.hbr_row => &[PickerKind::AudioDolby, PickerKind::AudioTruehd, PickerKind::AudioDts, PickerKind::AudioDtshd, PickerKind::AudioLpcm, PickerKind::Eac3Rate, PickerKind::EarcRates, PickerKind::HbrSupport],
        Kind::AdvancedAudio => &[PickerKind::AudioDolby, PickerKind::AudioTruehd, PickerKind::AudioDts, PickerKind::AudioDtshd, PickerKind::AudioLpcm, PickerKind::Eac3Rate, PickerKind::EarcRates],
        Kind::AudioSubtitles if inputs.prefs.is_some() => &[PickerKind::AudioLanguage, PickerKind::SubtitleMode, PickerKind::SubtitleLanguage, PickerKind::DefaultAudioTrack],
        _ => &[],
    }
}
/// `PickerKind`'s current [`Value`] from the two locally-saved settings plus the account preferences, if
/// loaded. Free rather than a page method so [`field_section`] needs no page and no globals.
fn resolve_value(field: PickerKind, quality: Quality, direct_play: DirectPlayMode, prefs: Option<&AudioPreferences>) -> Value {
    match field {
        PickerKind::Quality => Value::Quality(quality),
        PickerKind::DirectPlay => Value::DirectPlay(direct_play),
        PickerKind::SubtitleSize => Value::SubtitleSize(crate::route::subtitle_size()),
        PickerKind::SubtitlePosition => Value::SubtitlePosition(crate::route::subtitle_position()),
        PickerKind::SubtitleFont => Value::SubtitleFont(crate::player::sub_font::choice()),
        PickerKind::PlayerTitle => Value::PlayerTitle(crate::player::title_art::title()),
        PickerKind::NextEpisode => Value::NextEpisode(crate::route::next_episode_mode()),
        PickerKind::StillWatching => Value::StillWatching(crate::route::still_watching()),
        PickerKind::InstantDpadSeeking => Value::InstantDpadSeeking(crate::route::instant_dpad_seeking()),
        PickerKind::BackHidesControls => Value::BackHidesControls(crate::route::back_hides_controls()),
        PickerKind::AudioDolby => Value::DolbyNote,
        PickerKind::AudioTruehd | PickerKind::AudioDts | PickerKind::AudioDtshd | PickerKind::AudioLpcm => {
            let row = audio_row(field);
            Value::AudioRoute(row, crate::route::audio_route(row))
        }
        PickerKind::EarcRates => Value::EarcRates(nj_platform::devcaps::rate_bits(&crate::route::earc_rates())),
        PickerKind::Eac3Rate => Value::Eac3Rate(crate::route::eac3_rate()),
        PickerKind::HbrSupport => Value::HbrSupport(crate::player::es_carrier::hbr_available()),
        PickerKind::EpisodeNavigation => Value::EpisodeNavigation(crate::route::episode_navigation()),
        PickerKind::SkipInterval => Value::SkipInterval(crate::route::skip_interval()),
        PickerKind::AudioLanguage => Value::Language(prefs.and_then(|p| p.audio_language.clone()).unwrap_or_default()),
        PickerKind::SubtitleLanguage => Value::Language(prefs.and_then(|p| p.subtitle_language.clone()).unwrap_or_default()),
        PickerKind::SubtitleMode => Value::Mode(prefs.map_or(SubtitleMode::Default, |p| p.subtitle_mode)),
        // The server's own default for a user who never set it.
        PickerKind::DefaultAudioTrack => Value::DefaultTrack(prefs.is_none_or(|p| p.play_default_audio_track)),
    }
}
/// `PickerKind`'s picker options.
/// "Text", or the logo with the size it is drawn at ("Logo · Large"), in the subtitle ladder's words.
fn player_title_label(title: PlayerTitle) -> String {
    use nj_platform::i18n::msg;
    let size = match title {
        PlayerTitle::Text => return msg::settings_playback_player_title_text().into(),
        PlayerTitle::Small => msg::settings_playback_subtitle_size_small(),
        PlayerTitle::Medium => msg::settings_playback_subtitle_size_medium(),
        PlayerTitle::Large => msg::settings_playback_subtitle_size_large(),
        PlayerTitle::ExtraLarge => msg::settings_playback_subtitle_size_extra_large(),
    };
    format!("{} \u{b7} {size}", msg::settings_playback_player_title_logo())
}

/// The TV ability this option lacks, as the condition Settings names (`devcaps::unmet`): the
/// option is greyed out. `None` for an option this TV can take. A GStreamer route reads as lacking
/// until the audio check (`devcaps::readiness`) has finished.
fn option_unavailable(value: &Value) -> Option<&'static str> {
    match value {
        Value::AudioRoute(_, route) => nj_platform::devcaps::unmet(*route, &crate::catalog::capabilities::tv_abilities()).map(need_label),
        // Installing the HBR Plugin needs a rooted TV; removing it does not.
        Value::HbrSupport(true) if root_condition(crate::player::es_carrier::hbr_available(), crate::player::hbr_support::root()) == Some(false) =>
            Some(nj_platform::i18n::msg::settings_audio_need_root()),
        _ => None,
    }
}

/// Whether *Install*'s one condition, a rooted TV, is met: an installed plugin shows that it is, else
/// Homebrew Channel's answer (`root`). `None` while there is none, which neither greys *Install* out
/// nor crosses the condition.
fn root_condition(installed: bool, root: Option<bool>) -> Option<bool> {
    if installed { Some(true) } else { root }
}

/// The line under an option saying what it does (an audio route, the Dolby row's option); `None`
/// for an option that has none. A greyed-out option keeps it.
fn option_detail(value: &Value) -> Option<&'static str> {
    match value {
        Value::AudioRoute(row, route) => Some(crate::appkit::track_menu::audio_route_note(*row, *route)),
        Value::DolbyNote => Some(nj_platform::i18n::msg::settings_audio_note_system()),
        Value::HbrSupport(true) => Some(nj_platform::i18n::msg::settings_audio_hbr_note_install()),
        Value::HbrSupport(false) if crate::player::es_carrier::hbr_available() => Some(nj_platform::i18n::msg::settings_audio_hbr_note_remove()),
        _ => None,
    }
}

/// An E-AC-3 bitrate's name.
fn eac3_rate_label(rate: nj_platform::devcaps::Eac3Rate) -> &'static str {
    match rate {
        nj_platform::devcaps::Eac3Rate::High => nj_platform::i18n::msg::settings_audio_eac3_rate_high(),
        nj_platform::devcaps::Eac3Rate::Standard => nj_platform::i18n::msg::settings_audio_eac3_rate_standard(),
    }
}

/// The conditions group of a route: each TV ability it needs, met or not (`devcaps::needs`). `None`
/// for a route that needs none.
fn conditions_of(route: AudioRoute) -> Option<(String, Vec<(bool, String)>)> {
    let needs = nj_platform::devcaps::needs(route);
    if needs.is_empty() {
        return None;
    }
    let tv = crate::catalog::capabilities::tv_abilities();
    Some((nj_platform::i18n::msg::settings_audio_conditions().into(),
        needs.iter().map(|n| (tv.has(*n), need_label(*n).to_owned())).collect()))
}

/// What a receiver on eARC takes of PCM, for eARC multichannel sample rates: read from the
/// receiver's descriptors, or why the setting has no effect on this output. `None` while what it
/// rests on is not known yet: no reading is no answer, not "no receiver" or "plain ARC".
fn receiver_pcm_line() -> Option<String> {
    use nj_platform::devcaps::sound_output;
    let output = sound_output::latest();
    if !output.is_known() {
        return None;
    }
    receiver_pcm_text(output.is_receiver(), &sound_output::link())
}

/// [`receiver_pcm_line`] for a known output: `receiver` and its link. `None` for a receiver whose
/// link has not been read (`earc` unknown: not asked yet, or `getARCState` did not answer).
fn receiver_pcm_text(receiver: bool, link: &nj_platform::devcaps::sound_output::Link) -> Option<String> {
    use nj_platform::i18n::msg;
    if !receiver {
        return Some(msg::settings_audio_earc_no_receiver().into());
    }
    match link.earc {
        None => return None,
        Some(false) => return Some(msg::settings_audio_earc_plain_arc().into()),
        Some(true) => {}
    }
    let channels = link.channels("PCM").max(2);
    let rates = nj_platform::devcaps::rates_of(link.rates("PCM", u32::from(channels)));
    let khz = |r: u32| crate::appkit::track_menu::khz_number(r);
    let span = match (rates.first(), rates.last()) {
        (Some(lo), Some(hi)) if lo != hi => format!("{}–{}", khz(*lo), khz(*hi)),
        (Some(one), _) => khz(*one),
        _ => "32–48".into(),
    };
    Some(msg::settings_audio_earc_receiver(i64::from(channels), &span))
}

/// A route's panel text: the conditions a user can see to (the TV's age, root, its sound settings),
/// or what the app does that the line under it does not say.
fn route_panel_text(route: AudioRoute) -> &'static str {
    use nj_platform::i18n::msg;
    match route {
        AudioRoute::GstPassthrough => msg::settings_audio_panel_gstreamer(),
        AudioRoute::LiblxaHbr => msg::settings_audio_panel_liblxa_hbr(),
        AudioRoute::Liblxa => msg::settings_audio_panel_older(),
        AudioRoute::DecodeOnTv => msg::settings_audio_panel_dts_decoder(),
        AudioRoute::Passthrough => msg::settings_audio_panel_passthrough(),
        AudioRoute::GstLpcm => msg::settings_audio_panel_newer(),
        AudioRoute::TvPcm => msg::settings_audio_panel_tv_pcm(),
        AudioRoute::ConvertEac3 => msg::settings_audio_panel_convert_eac3(),
        AudioRoute::ConvertAc3 => msg::settings_audio_panel_convert_ac3(),
        AudioRoute::ServerTranscode => msg::settings_audio_panel_server(),
    }
}

/// What a tick of eARC multichannel sample rates sends `rate` at: itself, the next ticked rate up
/// (or the highest), or nothing over eARC when none is ticked.
fn earc_rate_note(rate: u32, ticked: u8) -> String {
    use nj_platform::i18n::msg;
    let set = nj_platform::devcaps::rates_of(ticked);
    match crate::route::audio_output::fit(rate, &set) {
        Some(r) if r == rate => msg::settings_audio_rate_sent().into(),
        Some(r) => msg::settings_audio_rate_resampled(&crate::appkit::track_menu::khz_number(r)),
        None => msg::settings_audio_rate_none().into(),
    }
}

/// Audio output's panel for an option of a picker: its name, what it needs or does, and the TV
/// abilities it needs met or not. `ticked` is eARC multichannel sample rates' working set.
fn option_panel(field: PickerKind, label: &str, value: &Value) -> crate::ui::route_screen::CursorPanel {
    use nj_platform::i18n::msg;
    let installed = crate::player::es_carrier::hbr_available();
    let keys: &[&str] = match value {
        Value::EarcRate(_) => &[msg::settings_audio_earc_key_tick(), msg::settings_audio_earc_key_back()],
        Value::HbrSupport(true) if !installed => &[msg::settings_audio_hbr_key_install()],
        Value::HbrSupport(false) if installed => &[msg::settings_audio_hbr_key_remove()],
        _ => &[],
    };
    let (body, group): (String, Option<(String, Vec<(bool, String)>)>) = match value {
        // The bitstream through GStreamer reaches the receiver only while the TV does not mix it,
        // which its Digital Sound Output decides: the setting the user must make comes after
        // what the route needs (design 4.4, rule 3: the description holds the prerequisites). Last,
        // when the start sends PCM instead (`route::audio_output::gst_passthrough`).
        Value::AudioRoute(_, AudioRoute::GstPassthrough) => (
            format!("{} {} {}", route_panel_text(AudioRoute::GstPassthrough), msg::settings_audio_panel_passthrough(),
                msg::settings_audio_panel_bitstream_pcm()),
            conditions_of(AudioRoute::GstPassthrough),
        ),
        // LG passes the Dolby Digital Plus that carries these through under the same setting.
        Value::AudioRoute(_, route @ (AudioRoute::Liblxa | AudioRoute::LiblxaHbr)) => (
            format!("{} {}", route_panel_text(*route), msg::settings_audio_panel_passthrough()),
            conditions_of(*route),
        ),
        Value::AudioRoute(_, route) => (route_panel_text(*route).into(), conditions_of(*route)),
        Value::DolbyNote => (msg::settings_audio_panel_system_dolby().into(), None),
        Value::Eac3Rate(nj_platform::devcaps::Eac3Rate::High) => (msg::settings_audio_eac3_panel_high().into(), None),
        Value::Eac3Rate(nj_platform::devcaps::Eac3Rate::Standard) => (msg::settings_audio_eac3_panel_standard().into(), None),
        Value::EarcRate(_) => (receiver_pcm_line().unwrap_or_default(), None),
        Value::HbrSupport(true) => (
            msg::settings_audio_hbr_panel_install().into(),
            root_condition(installed, crate::player::hbr_support::root())
                .map(|met| (msg::settings_audio_conditions().into(), vec![(met, msg::settings_audio_need_root().into())])),
        ),
        Value::HbrSupport(false) if installed => (msg::settings_audio_hbr_panel_removed().into(), None),
        Value::HbrSupport(false) => (msg::settings_audio_hbr_panel_skip().into(), None),
        _ => (String::new(), None),
    };
    crate::ui::route_screen::CursorPanel { lead: field.copy().into(), heading: label.into(), body, group, keys: keys.iter().map(|k| (*k).to_owned()).collect() }
}

/// Audio output's panel for a row of its list: the row's title, what it also covers or is used
/// by, and for a route row the conditions of the route it is set to.
fn field_panel(field: PickerKind) -> crate::ui::route_screen::CursorPanel {
    let body = match field {
        PickerKind::EarcRates => receiver_pcm_line().unwrap_or_default(),
        PickerKind::Eac3Rate => nj_platform::i18n::msg::settings_audio_eac3_rate_copy().into(),
        _ => field.copy().into(),
    };
    let group = match resolve_value(field, Quality::Original, DirectPlayMode::Auto, None) {
        Value::AudioRoute(_, route) => conditions_of(route),
        _ => None,
    };
    crate::ui::route_screen::CursorPanel { lead: String::new(), heading: field.title().into(), body, group, keys: Vec::new() }
}

/// A TV ability, as the condition Settings states it.
fn need_label(need: nj_platform::devcaps::Need) -> &'static str {
    use nj_platform::devcaps::Need;
    use nj_platform::i18n::msg;
    match need {
        Need::Gstreamer => msg::settings_audio_need_gstreamer(),
        Need::Liblxa => msg::settings_audio_need_liblxa(),
        Need::HbrPlugin => msg::settings_audio_need_hbr(),
        Need::DtsDecoder => msg::settings_audio_need_dts_decoder(),
    }
}

fn field_options(field: PickerKind, quality: Quality, direct_play: DirectPlayMode, prefs: Option<&AudioPreferences>) -> Vec<(String, Value)> {
    match field {
        PickerKind::Quality => crate::route::available_quality_ladder().iter()
            .map(|q| (q.label().into(), Value::Quality(*q))).collect(),
        PickerKind::DirectPlay => [DirectPlayMode::Auto, DirectPlayMode::Forced, DirectPlayMode::Disabled]
            .into_iter().map(|m| (mode_label(m).into(), Value::DirectPlay(m))).collect(),
        PickerKind::SubtitleSize => SubtitleSize::LADDER.into_iter()
            .map(|s| (subtitle_size_label(s).into(), Value::SubtitleSize(s))).collect(),
        PickerKind::SubtitlePosition => SubtitlePosition::LADDER.into_iter()
            .map(|p| (subtitle_position_label(p).into(), Value::SubtitlePosition(p))).collect(),
        PickerKind::SubtitleFont => crate::player::sub_font::options(&crate::player::sub_font::choice()).into_iter()
            .map(|(label, file)| (label, Value::SubtitleFont(file))).collect(),
        PickerKind::PlayerTitle => PlayerTitle::LADDER.into_iter()
            .map(|t| (player_title_label(t), Value::PlayerTitle(t))).collect(),
        PickerKind::NextEpisode => NextEpisodeMode::LADDER.into_iter()
            .map(|m| (next_episode_label(m).into(), Value::NextEpisode(m))).collect(),
        PickerKind::StillWatching => StillWatching::LADDER.into_iter()
            .map(|v| (still_watching_label(v), Value::StillWatching(v))).collect(),
        PickerKind::InstantDpadSeeking => InstantDpadSeeking::LADDER.into_iter()
            .map(|v| ((if v == InstantDpadSeeking::On { nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_on() }
                else { nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_off() }).into(), Value::InstantDpadSeeking(v))).collect(),
        PickerKind::BackHidesControls => BackHidesControls::LADDER.into_iter()
            .map(|v| ((if v == BackHidesControls::On { nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_on() }
                else { nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_off() }).into(), Value::BackHidesControls(v))).collect(),
        PickerKind::EpisodeNavigation => EpisodeNavigation::LADDER.into_iter()
            .map(|v| ((if v == EpisodeNavigation::On { nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_on() }
                else { nj_platform::i18n::msg::settings_playback_instant_dpad_seeking_off() }).into(), Value::EpisodeNavigation(v))).collect(),
        PickerKind::AudioDolby => vec![(nj_platform::i18n::msg::settings_audio_route_system().into(), Value::DolbyNote)],
        PickerKind::AudioTruehd | PickerKind::AudioDts | PickerKind::AudioDtshd | PickerKind::AudioLpcm => {
            let row = audio_row(field);
            row.choices().iter()
                .map(|&route| (route_label(row, route).into(), Value::AudioRoute(row, route))).collect()
        }
        PickerKind::SkipInterval => SkipInterval::LADDER.into_iter()
            .map(|i| (skip_interval_label(i), Value::SkipInterval(i))).collect(),
        PickerKind::Eac3Rate => [nj_platform::devcaps::Eac3Rate::High, nj_platform::devcaps::Eac3Rate::Standard].into_iter()
            .map(|r| (eac3_rate_label(r).into(), Value::Eac3Rate(r))).collect(),
        PickerKind::EarcRates => nj_platform::devcaps::sound_output::SAD_RATES.into_iter()
            .map(|rate| (rates_label(&[rate]), Value::EarcRate(rate))).collect(),
        PickerKind::HbrSupport => hbr_options(),
        PickerKind::SubtitleMode => SubtitleMode::ALL.into_iter()
            .map(|mode| (subtitle_mode_label(mode).into(), Value::Mode(mode))).collect(),
        PickerKind::DefaultAudioTrack => [true, false].into_iter()
            .map(|on| (default_track_label(on).into(), Value::DefaultTrack(on))).collect(),
        // The server's languages (`jf::preferences`), keyed by the code it stores, in the UI
        // language's name order after "No preference".
        PickerKind::AudioLanguage | PickerKind::SubtitleLanguage => {
            let mut languages: Vec<(String, Value)> = prefs.into_iter().flat_map(|p| p.cultures.iter())
                .map(|c| (c.name.clone(), Value::Language(c.code.clone()))).collect();
            nj_platform::i18n::sort_by_name(&mut languages, |(name, _)| name);
            let mut result = vec![(nj_platform::i18n::msg::settings_audio_no_preference().into(), Value::Language(String::new()))];
            result.extend(languages);
            let current = resolve_value(field, quality, direct_play, prefs);
            if !result.iter().any(|(_, v)| *v == current) {
                if let Value::Language(code) = current { result.push((code.clone(), Value::Language(code))); }
            }
            result
        }
    }
}
/// The trailing read-out `PickerKind`'s row shows for its current value. Direct Play, Default audio
/// track and three of the Subtitles modes show a short form of the picker's label
/// ([`direct_play_readout`], [`default_track_readout`], [`subtitle_mode_readout`]); every other
/// field shows the picker's own label.
fn field_readout(field: PickerKind, quality: Quality, direct_play: DirectPlayMode, prefs: Option<&AudioPreferences>, hbr_installed: bool) -> String {
    match field {
        PickerKind::DirectPlay => direct_play_readout(direct_play).into(),
        PickerKind::DefaultAudioTrack => default_track_readout(prefs.is_none_or(|p| p.play_default_audio_track)).into(),
        PickerKind::SubtitleMode => subtitle_mode_readout(prefs.map_or(SubtitleMode::Default, |p| p.subtitle_mode)).into(),
        PickerKind::SubtitleSize => subtitle_size_label(crate::route::subtitle_size()).into(),
        PickerKind::SubtitlePosition => subtitle_position_label(crate::route::subtitle_position()).into(),
        PickerKind::EarcRates => crate::appkit::track_menu::earc_rates_readout(&crate::route::earc_rates()),
        PickerKind::HbrSupport => if hbr_installed {
            nj_platform::i18n::msg::settings_playback_hbr_support_installed().into()
        } else {
            nj_platform::i18n::msg::settings_playback_hbr_support_not_installed().into()
        },
        _ => {
            let current = resolve_value(field, quality, direct_play, prefs);
            field_options(field, quality, direct_play, prefs).into_iter().find(|(_, v)| *v == current)
                .map_or_else(|| nj_platform::i18n::msg::settings_audio_not_set().into(), |(s, _)| s)
        }
    }
}

/// The HBR Plugin row's two options: *Install*, which the picker confirms before anything is
/// downloaded (`PickerPage::pick`), and *Do not install*, which removes an installed plugin. The
/// row's value reads *Installed* or *Not installed*.
fn hbr_options() -> Vec<(String, Value)> {
    use nj_platform::i18n::msg;
    vec![(msg::settings_audio_hbr_option_install().into(), Value::HbrSupport(true)),
         (msg::settings_audio_hbr_option_skip().into(), Value::HbrSupport(false))]
}

/// What a failed HBR install or removal says under the picker's title.
fn hbr_failure(error: &HbrError) -> String {
    use nj_platform::i18n::msg;
    match error {
        HbrError::NoRoot => msg::settings_playback_hbr_support_no_root().into(),
        HbrError::Download => msg::settings_playback_hbr_support_download_failed().into(),
        HbrError::Refused(why) => msg::settings_playback_hbr_support_refused(why),
    }
}

/// The inputs [`field_form`] builds a `Kind`'s field list from, so the builder reads no global.
struct FieldListInputs<'a> {
    kind: Kind,
    quality: Quality,
    direct_play: DirectPlayMode,
    /// The signed-in account's audio/subtitle preferences, once a snapshot has loaded.
    prefs: Option<&'a AudioPreferences>,
    busy: bool,
    /// Show the Retry row: the account kind has a non-empty status message and nothing is in flight.
    show_retry: bool,
    /// Show the HBR row: DTS or TrueHD to a receiver is on, on the firmware the module is built for.
    hbr_row: bool,
    /// The HBR row reads *Installed* (`es_carrier::hbr_available`).
    hbr_installed: bool,
}
/// The page's field list as a [`Form`]: each field a `Nav` item onto its picker page, plus the
/// Audio & subtitle languages Retry button, built from [`FieldListInputs`] alone.
fn field_form(inputs: &FieldListInputs<'_>) -> Form<RowId, Action, SettingsPage> {
    let mut section = FormSection::new("");
    for &field in fields_of(inputs) {
        let value = field_readout(field, inputs.quality, inputs.direct_play, inputs.prefs, inputs.hbr_installed);
        let mut row = Row::new(field.row_title()).value(&value).chevron(true).dim(inputs.busy);
        // A language's name is the server's text, not the app's.
        if matches!(resolve_value(field, inputs.quality, inputs.direct_play, inputs.prefs), Value::Language(code) if !code.is_empty()) {
            row = row.server_value();
        }
        if field == PickerKind::Quality && inputs.direct_play == DirectPlayMode::Forced {
            row = row.detail(nj_platform::i18n::msg::settings_playback_overridden());
        }
        // A stored route this TV cannot take: its read-out greyed, and playback sends the track to
        // the server (`devcaps::playable_route`).
        if let Value::AudioRoute(_, route) = resolve_value(field, inputs.quality, inputs.direct_play, inputs.prefs) {
            if nj_platform::devcaps::unmet(route, &crate::catalog::capabilities::tv_abilities()).is_some() {
                row = row.value_dim(true);
            }
        }
        section = section.item(RowId::Field(field), RowKind::Nav(SettingsPage::Picker(field)), Action::Open, row);
    }
    // Playback's audio rows live one level down, behind one row with no read-out.
    section = section.item_if(inputs.kind == Kind::Playback, RowId::AdvancedAudio, RowKind::Nav(SettingsPage::AdvancedAudio), Action::Open,
        Row::new(nj_platform::i18n::msg::settings_audio_advanced()).chevron(true).dim(inputs.busy));
    section = section.item_if(inputs.kind == Kind::AudioSubtitles && !inputs.busy && inputs.show_retry,
        RowId::Retry, RowKind::Button, Action::Retry,
        Row::new(nj_platform::i18n::msg::settings_audio_retry()).detail(nj_platform::i18n::msg::settings_audio_retry_detail()));
    Form::new().section(section)
}
fn mode_label(mode: DirectPlayMode) -> &'static str {
    match mode { DirectPlayMode::Auto => nj_platform::i18n::msg::settings_playback_auto(), DirectPlayMode::Forced => nj_platform::i18n::msg::settings_playback_forced(), DirectPlayMode::Disabled => nj_platform::i18n::msg::settings_playback_disabled() }
}
use crate::appkit::track_menu::{audio_route_label as route_label, khz_label as rates_label, subtitle_position_label, subtitle_size_label};
fn next_episode_label(mode: NextEpisodeMode) -> &'static str {
    match mode {
        NextEpisodeMode::Countdown => nj_platform::i18n::msg::settings_playback_next_episode_countdown(),
        NextEpisodeMode::AfterCredits => nj_platform::i18n::msg::settings_playback_next_episode_after_credits(),
        NextEpisodeMode::Off => nj_platform::i18n::msg::settings_playback_next_episode_off(),
    }
}
fn still_watching_label(value: StillWatching) -> String {
    match value.limit() {
        None => nj_platform::i18n::msg::settings_playback_next_episode_off().into(),
        Some((episodes, minutes)) =>
            nj_platform::i18n::msg::settings_playback_still_watching_after(episodes.into(), minutes.into()),
    }
}

/// The Settings → Audio output row a field sets.
fn audio_row(field: PickerKind) -> AudioRow {
    match field {
        PickerKind::AudioTruehd => AudioRow::Truehd,
        PickerKind::AudioDts => AudioRow::Dts,
        PickerKind::AudioDtshd => AudioRow::Dtshd,
        _ => AudioRow::Lpcm,
    }
}
fn skip_interval_label(interval: SkipInterval) -> String {
    nj_platform::i18n::msg::settings_playback_skip_interval_seconds(interval.seconds())
}
/// The Direct Play row's trailing read-out. `mode_label`'s Forced string is long enough to squeeze
/// the row's label, so Forced alone takes the short form; the picker lists the full strings.
fn direct_play_readout(mode: DirectPlayMode) -> &'static str {
    match mode {
        DirectPlayMode::Forced => nj_platform::i18n::msg::settings_playback_forced_short(),
        _ => mode_label(mode),
    }
}
/// A Subtitles option, as the picker lists it (Jellyfin's `SubtitleMode`).
fn subtitle_mode_label(mode: SubtitleMode) -> &'static str {
    match mode {
        SubtitleMode::Default => nj_platform::i18n::msg::settings_audio_mode_default(),
        SubtitleMode::Smart => nj_platform::i18n::msg::settings_audio_foreign(),
        SubtitleMode::Always => nj_platform::i18n::msg::settings_audio_always(),
        SubtitleMode::OnlyForced => nj_platform::i18n::msg::settings_audio_only_forced(),
        SubtitleMode::None => nj_platform::i18n::msg::settings_audio_manual(),
    }
}
/// The Subtitles row's trailing read-out: a short form where the picker's sentence is long.
fn subtitle_mode_readout(mode: SubtitleMode) -> &'static str {
    match mode {
        SubtitleMode::Default => nj_platform::i18n::msg::settings_audio_mode_default_short(),
        SubtitleMode::Smart => nj_platform::i18n::msg::settings_audio_foreign_short(),
        SubtitleMode::OnlyForced => nj_platform::i18n::msg::settings_audio_only_forced_short(),
        mode => subtitle_mode_label(mode),
    }
}
/// A Default audio track option (Jellyfin's `PlayDefaultAudioTrack`).
fn default_track_label(on: bool) -> &'static str {
    if on { nj_platform::i18n::msg::settings_audio_default_track_on() } else { nj_platform::i18n::msg::settings_audio_default_track_off() }
}
/// The Default audio track row's trailing read-out.
fn default_track_readout(on: bool) -> &'static str {
    if on { nj_platform::i18n::msg::settings_audio_default_track_on_short() } else { nj_platform::i18n::msg::settings_audio_default_track_off_short() }
}
impl Machine<InnerHost> for PreferencesPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Enter(_) => {
                // A return from a picker: its save may have confirmed a new snapshot.
                let adopted = self.txn.adopt_shared();
                if self.start_initial_load(fx) || adopted {
                    self.rebuild_keeping(); fx.invalidate(nj_machine::present::Provenance::Input);
                }
                Handled::No
            }
            ScreenEvent::Tick(t) => {
                let started = self.start_initial_load(fx);
                let stale = self.txn.stale();
                if stale { self.txn.recover_stale(&mut self.state.io, fx); }
                let adopted = self.txn.adopt_shared();
                let had_rows = self.form.table.n_rows() > 0;
                let landed = self.txn.poll(&mut self.state.io, fx) != Landed::Nothing;
                if landed || stale || started || adopted || self.state.quality != crate::route::quality()
                    || self.state.direct_play != crate::route::direct_play_mode()
                    || self.look != (crate::route::subtitle_size(), crate::route::subtitle_position())
                    || self.font != (crate::player::sub_font::list_generation(), crate::player::sub_font::choice())
                    || self.player_title != crate::player::title_art::title()
                    || self.next_episode != crate::route::next_episode_mode()
                    || self.still_watching != crate::route::still_watching()
                    || self.instant_dpad_seeking != crate::route::instant_dpad_seeking()
                    || self.back_hides_controls != crate::route::back_hides_controls()
                    || self.audio_routes != AudioRow::ALL.map(crate::route::audio_route)
                    || self.earc_rates != crate::route::earc_rates()
                    || self.eac3_rate != crate::route::eac3_rate()
                    || self.hbr != crate::player::es_carrier::hbr_available()
                    || self.tv_checked != nj_platform::devcaps::readiness::finished()
                    || self.episode_navigation != crate::route::episode_navigation()
                    || self.skip_interval != crate::route::skip_interval() {
                    self.rebuild_keeping();
                    // An empty loading table had no engine seat. Give its first landing (or
                    // Retry row) one so OK works immediately, without moving an existing
                    // cursor when an ordinary save completes or another page owns focus.
                    if !had_rows && self.form.table.n_rows() > 0 && cx.focus.current.is_none() {
                        self.focus(fx);
                    }
                    fx.invalidate(nj_machine::present::Provenance::Landing(MachineId::Session));
                }
                if self.checking() { self.spin_ms = self.spin.advance(*t, &mut fx.present()); }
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
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, .. }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    self.activate(key, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(PreferencesPage, InnerHost, view);

impl Screen<InnerHost> for PreferencesPage {
    fn name(&self) -> &'static str { self.state.kind.word() }
    fn state(&self) -> &dyn LogicalState {
        &self.state
    }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(nj_platform::i18n::msg::settings_title()))
    }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {
        self.follow_readings();
    }
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
        if self.checking() {
            let list = RouteLayout::screen().sectioned_table();
            Spinner::new(list.x + list.w * 0.5, list.y + list.h * 0.5, Spinner::R_PAGE)
                .phase(self.spin_ms as u32)
                .tint(theme::TEXT_TERTIARY)
                .draw(&Env::inert(), f.painter);
        }
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
    fn focus_source(&self) -> FocusSource {
        FocusSource::Engine
    }
    fn hit_source(&self) -> HitSource {
        HitSource::Engine
    }
}

/// The `(focus key, destination)` of every `Nav` row a page lists for `prefs` — the structural
/// navigation test's expectation, built by the page's own form builder.
#[cfg(test)]
pub(super) fn nav_items_for_test(kind: Kind, prefs: Option<&AudioPreferences>) -> Vec<(u32, SettingsPage)> {
    let mut form: FormTable<RowId, Action, SettingsPage> = FormTable::new(BAND);
    form.set(field_form(&FieldListInputs { kind, quality: Quality::Original, direct_play: DirectPlayMode::Auto,
        prefs, busy: false, show_retry: false, hbr_row: false, hbr_installed: false }), None);
    (0..form.table.n_rows() as usize).filter_map(|i| match form.binding_at(i)?.kind.clone() {
        RowKind::Nav(dest) => Some((form.key_at(i)?.0, dest)),
        _ => None,
    }).collect()
}

#[cfg(test)]
#[path = "preferences_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "preferences_text_fit_tests.rs"]
mod text_fit_tests;
