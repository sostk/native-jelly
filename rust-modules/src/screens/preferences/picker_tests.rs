//! The choice list owns its transaction: a checked pick is a no-op pop, a write pops on a durable
//! receipt, a failure keeps the page with its status and a Retry, Force is asked before it is
//! persisted, and a stale request leaves rather than writing.
use super::*;
use super::super::tests::{drive, popped, preference_commands, tick, Account, context};
use crate::ui::screen::Enter;
use nj_machine::machine::{InstanceId, Source, Stamped, Tick};

fn save_reply(emitted: Vec<Stamped<InnerHost>>) -> mpsc::Sender<AccountPreferenceReply> {
    for e in emitted {
        if let Fx::App(AppFx::Preferences(PreferenceCmd::Save { reply, .. })) = e.fx { return reply; }
    }
    panic!("expected a Save command");
}
fn key_of(page: &PickerPage, value: &Value) -> u32 {
    let i = page.form.index_of(&OptionId::Choice(value.clone())).expect("option present");
    page.form.key_at(i).unwrap().0
}
fn audio_picker(account: &Account, field: PickerKind) -> PickerPage {
    let _parent = super::super::tests::loaded_audio_page(account);
    PickerPage::new(EntryId(0), field)
}

#[test]
fn a_picker_opens_on_the_checked_option_with_position_keys() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-opens-checked");
    let previous = crate::route::quality();
    crate::route::restore_quality(Quality::P480);
    let page = PickerPage::new(EntryId(0), PickerKind::Quality);
    let ladder = crate::route::available_quality_ladder();
    let at = ladder.iter().position(|q| *q == Quality::P480).unwrap();
    assert_eq!(page.state.selected, at as u32, "the cursor starts on the checked option");
    assert_eq!(page.form.key_at(at), Some(RowKey(at as u32)), "an option's key is its position");
    assert_eq!(page.state.checked, at as u32);
    crate::route::restore_quality(previous);
}

#[test]
fn choosing_the_checked_value_pops_without_a_write() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-checked-noop");
    let previous = crate::route::quality();
    crate::route::restore_quality(Quality::P480);
    let mut page = PickerPage::new(EntryId(0), PickerKind::Quality);
    let key = page.state.selected;
    let emitted = drive(&mut page, ScreenEvent::Activate(key), key);
    assert!(popped(&emitted));
    assert_eq!(preference_commands(&emitted), 0);
    assert!(page.txn.pending.is_none());
    crate::route::restore_quality(previous);
}

/// A language list that has scrolled stays there when its rows are rebuilt under the cursor: OK on a
/// language, the save that fails (the list then glides on to Retry), and Retry itself.
#[test]
fn a_scrolled_language_list_stays_in_place_while_a_pick_is_saved() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-keeps-scroll");
    let cultures = std::sync::Arc::new(
        (0..100).map(|i| crate::jf::preferences::Culture { code: format!("l{i:03}"), name: format!("Language {i:03}") }).collect::<Vec<_>>(),
    );
    let account = Account::new("picker-keeps-scroll", 23, AudioPreferences { audio_language: Some("l007".into()), cultures, ..Default::default() });
    let mut page = audio_picker(&account, PickerKind::AudioLanguage);
    let settle = |page: &mut PickerPage| {
        for _ in 0..600 { page.form.table.update(1.0 / 60.0, 600.0); }
        page.form.table.scroll_pos()
    };
    let pick = key_of(&page, &Value::Language("l050".into()));
    form_focus(&mut page.form, pick);
    let middle = settle(&mut page);
    assert!(middle > 0.0, "the list has scrolled");
    let reply = save_reply(drive(&mut page, ScreenEvent::Activate(pick), pick));
    assert_eq!((page.form.selected_key(), page.form.table.scroll_pos()), (Some(RowKey(pick)), middle), "OK on a language");
    reply.send(AccountPreferenceReply { request: Some(account.request.clone()), outcome: Err(PreferenceError::Unavailable) }).unwrap();
    drive(&mut page, tick(), pick);
    assert_eq!(page.form.selected_key(), Some(RowKey(RETRY_KEY)));
    assert!(page.form.table.scroll_pos() >= middle, "down to Retry from where the list was, not from the top");
    let end = settle(&mut page);
    assert!(end > middle, "the list goes on to Retry");
    save_reply(drive(&mut page, ScreenEvent::Activate(RETRY_KEY), RETRY_KEY));
    assert_eq!(page.form.table.scroll_pos(), end, "OK on Retry");
}

/// OK on the already-checked language is not a change and must not write to the server; a
/// different one still does.
#[test]
fn picking_the_already_current_language_writes_nothing_and_a_different_one_still_does() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-noop-language");
    let cultures = std::sync::Arc::new(vec![
        crate::jf::preferences::Culture { code: "eng".into(), name: "English".into() },
        crate::jf::preferences::Culture { code: "fre".into(), name: "French".into() },
    ]);
    let account = Account::new("picker-noop-language", 21, AudioPreferences { audio_language: Some("eng".into()), cultures, ..Default::default() });
    let mut page = audio_picker(&account, PickerKind::AudioLanguage);
    let same = key_of(&page, &Value::Language("eng".into()));
    let emitted = drive(&mut page, ScreenEvent::Activate(same), same);
    assert_eq!(preference_commands(&emitted), 0, "a no-op pick must not emit a preference command");
    assert!(popped(&emitted));
    let other = key_of(&page, &Value::Language("fre".into()));
    let emitted = drive(&mut page, ScreenEvent::Activate(other), other);
    assert_eq!(preference_commands(&emitted), 1, "a different pick still saves");
    assert!(!popped(&emitted), "the page stays until the receipt is durable");
    assert!(page.state.io.busy);
}

#[test]
fn a_durable_account_receipt_pops_and_a_failed_one_keeps_the_page_with_retry() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-receipt");
    let account = Account::new("picker-receipt", 22, AudioPreferences::default());
    let mut page = audio_picker(&account, PickerKind::SubtitleMode);
    let always = key_of(&page, &Value::Mode(crate::jf::preferences::SubtitleMode::Always));
    // failure first
    let reply = save_reply(drive(&mut page, ScreenEvent::Activate(always), always));
    reply.send(AccountPreferenceReply { request: Some(account.request.clone()), outcome: Err(PreferenceError::Unavailable) }).unwrap();
    let emitted = drive(&mut page, tick(), always);
    assert!(!popped(&emitted), "a failed write keeps the picker");
    assert!(!page.state.io.status.is_empty(), "the failure is shown");
    assert!(!page.state.io.busy);
    let retry = page.form.index_of_key(RowKey(RETRY_KEY)).expect("a failed account write offers Retry");
    assert_eq!(page.form.table.sel, retry as i32, "the cursor lands on Retry");
    // Retry re-sends the SAME update, and its durable receipt pops
    let reply = save_reply(drive(&mut page, ScreenEvent::Activate(RETRY_KEY), RETRY_KEY));
    reply.send(account.reply(AudioPreferences { subtitle_mode: crate::jf::preferences::SubtitleMode::Always, ..Default::default() })).unwrap();
    let emitted = drive(&mut page, tick(), always);
    assert!(popped(&emitted), "the durable receipt pops the picker");
}

#[test]
fn a_local_write_pops_on_its_receipt_and_a_refusal_keeps_the_page() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-local");
    let previous = crate::route::quality();
    crate::route::restore_quality(Quality::Original);
    for ok in [true, false] {
        let mut page = PickerPage::new(EntryId(0), PickerKind::Quality);
        let other = crate::route::available_quality_ladder().iter().position(|q| *q != Quality::Original).unwrap() as u32;
        let emitted = drive(&mut page, ScreenEvent::Activate(other), other);
        let Some(Fx::App(AppFx::Preferences(PreferenceCmd::Quality { reply, .. }))) = emitted.into_iter().map(|e| e.fx)
            .find(|f| matches!(f, Fx::App(AppFx::Preferences(_)))) else { panic!("a quality pick saves locally") };
        reply.send(ok).unwrap();
        let emitted = drive(&mut page, tick(), other);
        assert_eq!(popped(&emitted), ok);
        assert_eq!(page.state.io.status.is_empty(), ok);
    }
    crate::route::restore_quality(previous);
}

#[test]
fn force_requires_acknowledgement_and_cancel_never_saves() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("force-confirm-cancel");
    crate::route::restore_direct_play_mode(DirectPlayMode::Auto);
    let mut page = PickerPage::new(EntryId(0), PickerKind::DirectPlay);
    let forced = key_of(&page, &Value::DirectPlay(DirectPlayMode::Forced));
    let emitted = drive(&mut page, ScreenEvent::Activate(forced), forced);
    assert!(page.alert.is_open());
    assert!(!page.alert.choice(), "Cancel is the default answer");
    assert_eq!(preference_commands(&emitted), 0, "opening the warning must not persist Force");
    assert!(page.txn.pending.is_none());
    assert_eq!(crate::route::direct_play_mode(), DirectPlayMode::Auto);
    let cancel = ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::RemoteFifo,
        kind: InputKind::Key { key: Key::Back, edge: Edge::Down, sym: 0, wcode: 0, at_edge: false, held_ms: 0 } });
    let emitted = drive(&mut page, cancel, ALERT);
    assert!(!page.alert.is_open());
    assert_eq!(preference_commands(&emitted), 0);
    assert!(page.txn.pending.is_none());
    assert_eq!(crate::route::direct_play_mode(), DirectPlayMode::Auto);
}

#[test]
fn confirming_force_emits_a_preference_effect_without_executing_it() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("force-confirm-yes");
    let previous = crate::route::direct_play_mode();
    crate::route::restore_direct_play_mode(DirectPlayMode::Auto);
    let mut page = PickerPage::new(EntryId(0), PickerKind::DirectPlay);
    let forced = key_of(&page, &Value::DirectPlay(DirectPlayMode::Forced));
    drive(&mut page, ScreenEvent::Activate(forced), forced);
    let emitted = drive(&mut page, ScreenEvent::PressCommit(nj_machine::machine::PressId(1)), ALERT + 1);
    assert!(page.state.io.busy);
    assert!(emitted.iter().any(|event| matches!(&event.fx,
        Fx::App(AppFx::Preferences(PreferenceCmd::DirectPlay { mode: DirectPlayMode::Forced, .. })))));
    assert_eq!(crate::route::direct_play_mode(), DirectPlayMode::Auto,
        "only an admitted app executor can persist and activate Force");
    crate::route::restore_direct_play_mode(previous);
}

/// A request captured for a profile that is no longer active must not be written through: the
/// picker leaves, and the field list beneath reloads.
#[test]
fn a_stale_request_leaves_the_picker_without_a_write_and_the_list_reloads() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-stale");
    let account = Account::new("picker-stale", 23, AudioPreferences::default());
    let mut parent = super::super::tests::loaded_audio_page(&account);
    let mut page = PickerPage::new(EntryId(0), PickerKind::DefaultAudioTrack);
    assert!(page.txn.snapshot.is_some(), "the picker starts from its parent's confirmed snapshot");
    account.go_stale();
    let emitted = drive(&mut page, tick(), 0);
    assert!(popped(&emitted));
    assert_eq!(preference_commands(&emitted), 0);
    let emitted = drive(&mut parent, tick(), 0);
    assert_eq!(emitted.iter().filter(|e| matches!(&e.fx, Fx::App(AppFx::Preferences(PreferenceCmd::Load { .. })))).count(), 1,
        "the field list drops its stale snapshot and loads again");
}

#[test]
fn back_is_held_while_an_account_write_is_in_flight() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-back-held");
    let account = Account::new("picker-back-held", 24, AudioPreferences::default());
    let mut page = audio_picker(&account, PickerKind::DefaultAudioTrack);
    let other = key_of(&page, &Value::DefaultTrack(true));
    drive(&mut page, ScreenEvent::Activate(other), other);
    let back = ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::RemoteFifo,
        kind: InputKind::Key { key: Key::Back, edge: Edge::Down, sym: 0, wcode: 0, at_edge: false, held_ms: 0 } });
    let mut out = Vec::new(); let mut present = nj_machine::present::Present::new();
    let handled = page.step(&back, &context(other), &mut Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present));
    assert_eq!(handled, Handled::Yes, "BACK is swallowed until the receipt lands");
}

/// Subtitle Size and Position are Local-save pickers like Quality: the checked entry pops with no
/// write; another entry emits exactly its command and pops on the receipt.
#[test]
fn the_subtitle_pickers_write_locally_and_pop_on_the_receipt() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-subtitle-local");
    let (size, position) = (crate::route::subtitle_size(), crate::route::subtitle_position());
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Medium);
    crate::route::restore_subtitle_position(crate::route::SubtitlePosition::Low);
    for field in [PickerKind::SubtitleSize, PickerKind::SubtitlePosition] {
        let mut page = PickerPage::new(EntryId(0), field);
        let checked = page.state.checked;
        let emitted = drive(&mut page, ScreenEvent::Activate(checked), checked);
        assert!(popped(&emitted), "{field:?}: the checked value pops");
        assert_eq!(preference_commands(&emitted), 0, "{field:?}: and writes nothing");

        let mut page = PickerPage::new(EntryId(0), field);
        let other = if checked == 0 { 1 } else { 0 };
        let emitted = drive(&mut page, ScreenEvent::Activate(other), other);
        assert!(!popped(&emitted), "{field:?}: a write waits for its receipt");
        let reply = emitted.into_iter().find_map(|e| match e.fx {
            Fx::App(AppFx::Preferences(PreferenceCmd::SubtitleSize { reply, .. }))
            | Fx::App(AppFx::Preferences(PreferenceCmd::SubtitlePosition { reply, .. })) => Some(reply),
            _ => None,
        }).expect("a local subtitle command");
        reply.send(true).unwrap();
        assert!(popped(&drive(&mut page, tick(), other)), "{field:?}: pops on the receipt");
    }
    crate::route::restore_subtitle_size(size);
    crate::route::restore_subtitle_position(position);
}

/// The optimistic path publishes the live value before the receipt: the open picker moves its
/// checkmark on the next tick instead of waiting for the write.
#[test]
fn the_size_picker_moves_its_checkmark_when_the_live_value_is_published() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-optimistic-check");
    let (size, position) = (crate::route::subtitle_size(), crate::route::subtitle_position());
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Medium);
    let mut page = PickerPage::new(EntryId(0), PickerKind::SubtitleSize);
    let before = page.state.checked;
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Large);
    drive(&mut page, tick(), before);
    assert_ne!(page.state.checked, before, "the checked option follows the published value");
    crate::route::restore_subtitle_size(size);
    crate::route::restore_subtitle_position(position);
}

/// A failed Size write leaves the live value (and so the checkmark) on the new rung while the disk
/// keeps the old one. OK on that checked row must write again, not pop and strand the pick.
#[test]
fn ok_on_the_checked_size_after_a_failed_write_retries_the_write() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-size-retry");
    let (size, position) = (crate::route::subtitle_size(), crate::route::subtitle_position());
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Medium);
    let mut page = PickerPage::new(EntryId(0), PickerKind::SubtitleSize);
    let other = if page.state.checked == 0 { 1 } else { 0 };
    let emitted = drive(&mut page, ScreenEvent::Activate(other), other);
    let reply = emitted.into_iter().find_map(|e| match e.fx {
        Fx::App(AppFx::Preferences(PreferenceCmd::SubtitleSize { size, reply })) => {
            // what select_subtitle_size does on the main thread before the write lands
            crate::route::restore_subtitle_size(size);
            Some(reply)
        }
        _ => None,
    }).expect("a size command");
    reply.send(false).unwrap();
    assert!(!popped(&drive(&mut page, tick(), other)), "a failed write keeps the page");
    assert_eq!(page.state.checked, other, "the live pick is the checked row");
    let emitted = drive(&mut page, ScreenEvent::Activate(other), other);
    assert!(!popped(&emitted), "OK on the unsaved checked row does not pop");
    assert_eq!(preference_commands(&emitted), 1, "it writes again");
    crate::route::restore_subtitle_size(size);
    crate::route::restore_subtitle_position(position);
}

/// Subtitle size and position are LOCAL per-television settings. Opening their picker must not
/// start the Jellyfin preferences load (whose failure puts the Audio page's Retry row under the cursor),
/// must not read as the Audio & subtitle languages page, and must not carry the account note.
#[test]
fn the_local_subtitle_pickers_never_touch_the_jellyfin_preferences() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("pref-local-subtitle-pickers");
    for field in [PickerKind::SubtitleSize, PickerKind::SubtitlePosition] {
        let mut page = PickerPage::new(EntryId(0), field);
        let mut emitted = drive(&mut page, ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::ContainerGroup(GroupId(0)) }), 0);
        emitted.extend(drive(&mut page, tick(), 0));
        assert_eq!(preference_commands(&emitted), 0, "{field:?}: no account load");
        assert!(page.txn.pending.is_none(), "{field:?}: nothing in flight");
        assert!(!page.state.io.busy, "{field:?}: not busy");
        assert!(page.state.io.status.is_empty(), "{field:?}: no loading status");
        assert!(page.form.index_of_key(RowKey(RETRY_KEY)).is_none(), "{field:?}: no Retry row");
        assert!(!page.copy.contains(nj_platform::i18n::msg::settings_audio_account_note()), "{field:?}: no account note");
        assert_eq!(field.kind(), Kind::Playback, "{field:?} belongs to the Video & playback page");
        assert_eq!(field.kind().title(), nj_platform::i18n::msg::settings_playback_title(), "{field:?}: the crumb names the page it opened from");
    }
}

#[test]
fn a_greyed_out_option_keeps_its_line_and_cannot_be_picked() {
    // Building a table asks for a redraw (`nj_machine::idle`): serial, like every picker test.
    let _serial = nj_base::testlock::serial();
    let grey = Value::AudioRoute(AudioRow::Truehd, AudioRoute::GstPassthrough);
    let options = field_options(PickerKind::AudioTruehd, Quality::Original, DirectPlayMode::Auto, None);
    let unavailable = |v: &Value| (*v == grey).then_some("no");
    let mut table: FormTable<OptionId, PickAction, SettingsPage> = FormTable::new(BAND);
    let checked = |v: &Value| *v == Value::AudioRoute(AudioRow::Truehd, AudioRoute::ConvertAc3);
    table.set(option_form(options, &checked, false, false, &unavailable, &|v: &Value| option_detail(v).map(str::to_owned)), None);
    let at = table.index_of(&OptionId::Choice(grey.clone())).expect("a greyed-out option is still listed");
    assert!(table.activate(at).is_none(), "OK on it picks nothing");
    let row = &table.table.sections[0].rows[at];
    assert!(row.dim, "drawn greyed out");
    assert_eq!(row.detail, option_detail(&grey).unwrap(), "what it does stays under it");
    let auto = table.index_of(&OptionId::Choice(Value::AudioRoute(AudioRow::Truehd, AudioRoute::ConvertAc3))).unwrap();
    assert!(table.activate(auto).is_some(), "the others still pick");
}

#[test]
fn the_earc_rates_picker_lists_every_rate_and_ticks_the_set() {
    // Building a table asks for a redraw (`nj_machine::idle`): serial, like every picker test.
    let _serial = nj_base::testlock::serial();
    let options = field_options(PickerKind::EarcRates, Quality::Original, DirectPlayMode::Auto, None);
    let rates: Vec<Value> = options.iter().map(|(_, v)| v.clone()).collect();
    assert_eq!(rates, [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000].map(Value::EarcRate).to_vec());
    let ticked = nj_platform::devcaps::rate_bits(&[48_000, 192_000]);
    let checked = |v: &Value| matches!(v, Value::EarcRate(r) if nj_platform::devcaps::rate_bits(&[*r]) & ticked != 0);
    let mut table: FormTable<OptionId, PickAction, SettingsPage> = FormTable::new(BAND);
    table.set(option_form(options, &checked, false, false, &|_: &Value| None, &|_: &Value| None), None);
    assert_eq!(earc_rate_note(44_100, ticked), nj_platform::i18n::msg::settings_audio_rate_resampled("48"));
    assert_eq!(earc_rate_note(192_000, ticked), nj_platform::i18n::msg::settings_audio_rate_sent());
    assert_eq!(earc_rate_note(48_000, 0), nj_platform::i18n::msg::settings_audio_rate_none());
    let ticks: Vec<bool> = table.table.sections[0].rows.iter().map(|r| r.checked).collect();
    assert_eq!(ticks, vec![false, false, true, false, false, false, true]);
    assert_eq!(crate::appkit::track_menu::khz_label(&[48_000, 96_000, 192_000]), "48, 96, 192 kHz");
    assert_eq!(crate::appkit::track_menu::khz_label(&[44_100]), "44.1 kHz");
}

#[test]
fn every_audio_option_says_what_it_does_under_it() {
    for field in [PickerKind::AudioDolby, PickerKind::AudioTruehd, PickerKind::AudioDts, PickerKind::AudioDtshd, PickerKind::AudioLpcm] {
        for (label, value) in field_options(field, Quality::Original, DirectPlayMode::Auto, None) {
            assert!(option_detail(&value).is_some_and(|d| !d.is_empty()), "{field:?} {label}");
        }
    }
}

/// **The language picker's on-demand rows are the rows the eager form declared**: the same labels,
/// checks, dims, text origins, ids, keys and actions, in the same order — with the server's list,
/// with a stored code it no longer lists, and with "No preference" checked.
#[test]
fn the_language_rows_built_on_demand_are_the_declared_rows() {
    let _serial = nj_base::testlock::serial();
    let cultures = std::sync::Arc::new(vec![
        crate::jf::preferences::Culture { code: "zul".into(), name: "Zulu".into() },
        crate::jf::preferences::Culture { code: "ewe".into(), name: "Éwé".into() },
        crate::jf::preferences::Culture { code: "eng".into(), name: "English".into() },
    ]);
    for (stored, busy) in [(Some("ewe"), false), (Some("xyz"), true), (None, false)] {
        let prefs = AudioPreferences { audio_language: stored.map(String::from), cultures: cultures.clone(), ..Default::default() };
        let current = resolve_value(PickerKind::AudioLanguage, Quality::P480, DirectPlayMode::Auto, Some(&prefs));
        let options = field_options(PickerKind::AudioLanguage, Quality::P480, DirectPlayMode::Auto, Some(&prefs));
        let checked = options.iter().position(|(_, v)| *v == current).map_or(u32::MAX, |i| i as u32);
        let mut eager = FormTable::<OptionId, PickAction, SettingsPage>::new(BAND);
        let is_current = |v: &Value| *v == current;
        eager.set(option_form(options, &is_current, busy, true, &|v: &Value| option_unavailable(v),
                              &|v: &Value| option_detail(v).map(str::to_owned)), None);
        let (form, lazy_checked) = language_form(Some(&prefs), &current, busy, true);
        let mut lazy = FormTable::<OptionId, PickAction, SettingsPage>::new(BAND);
        lazy.set(form, None);
        assert_eq!(lazy_checked, checked, "{stored:?}: the checked position");
        assert_eq!(lazy.table.n_rows(), eager.table.n_rows(), "{stored:?}");
        assert_eq!(lazy.table.rows_at(1).label, "English", "{stored:?}: sorted first");
        for i in 0..eager.table.n_rows() {
            let (a, b) = (lazy.table.rows_at(i), eager.table.rows_at(i));
            assert_eq!((&a.label, a.label_origin, a.checked, a.dim, &a.detail), (&b.label, b.label_origin, b.checked, b.dim, &b.detail), "{stored:?}: row {i}");
            let (a, b) = (lazy.binding_at(i as usize), eager.binding_at(i as usize));
            let action = |b: &crate::ui::form::Binding<OptionId, PickAction, SettingsPage>| match &b.action {
                PickAction::Pick(v) => Some(v.clone()),
                PickAction::Retry => None,
            };
            assert_eq!(a.map(|b| (&b.id, b.key, &b.kind, action(b))), b.map(|b| (&b.id, b.key, &b.kind, action(b))), "{stored:?}: binding {i}");
        }
    }
}

/// The eARC rates page follows the set's answers without the cursor moving: one round brings the
/// receiver's link and the output together, and the receiver's PCM line appears; a round whose link
/// was not read (eARC unknown) shows no line rather than "plain ARC".
#[test]
fn the_earc_rates_panel_follows_each_round_of_readings() {
    use nj_platform::devcaps::sound_output::{self, Link, Sad, SoundOutput};
    let _serial = nj_base::testlock::serial();
    let mut page = PickerPage::new(EntryId(0), PickerKind::EarcRates);
    let body = |page: &PickerPage| page.panel.as_ref().map(|p| p.body.clone()).unwrap_or_default();
    let round = |link: Link, output: &str| {
        sound_output::publish_link(link);
        sound_output::publish(SoundOutput::named(output));
    };
    round(Link { earc: Some(true), sads: vec![Sad { format: "PCM".into(), channels: 8, rates: 0x7f }], ..Default::default() }, "external_arc");
    page.follow_readings();
    assert_eq!(body(&page), nj_platform::i18n::msg::settings_audio_earc_receiver(8, "32–192"));
    round(Link::default(), "external_arc");
    page.follow_readings();
    assert_eq!(body(&page), "", "getARCState did not answer: eARC unknown, no line");
    sound_output::publish_link(Link::default());
    sound_output::publish(SoundOutput::default());
}

/// **An idle language picker builds nothing on a Tick**: the checked value is all a Tick compares;
/// the option list is built once, until that value moves, and the cursor stays on its key.
#[test]
fn an_idle_language_picker_builds_its_options_only_when_the_checked_value_moves() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("picker-idle-ticks");
    let cultures = std::sync::Arc::new(
        (0..400).map(|i| crate::jf::preferences::Culture { code: format!("l{i:03}"), name: format!("Language {i:03}") }).collect::<Vec<_>>(),
    );
    let account = Account::new("picker-idle-ticks", 22, AudioPreferences { audio_language: Some("l007".into()), cultures, ..Default::default() });
    let mut page = audio_picker(&account, PickerKind::AudioLanguage);
    let built = page.form.builds();
    let cursor = key_of(&page, &Value::Language("l250".into()));
    form_focus(&mut page.form, cursor);
    for _ in 0..100 {
        drive(&mut page, tick(), cursor);
    }
    assert_eq!(page.form.builds(), built, "a hundred idle Ticks build no option list");
    assert_eq!(page.form.selected_key(), Some(RowKey(cursor)));
    assert!(page.form.table.sections[0].tail.is_some(), "the cultures are built on demand");

    // the size picker's live value moves under it: one rebuild, the cursor kept on its key
    let (size, position) = (crate::route::subtitle_size(), crate::route::subtitle_position());
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Medium);
    let mut page = PickerPage::new(EntryId(0), PickerKind::SubtitleSize);
    let built = page.form.builds();
    let cursor = page.state.selected;
    drive(&mut page, tick(), cursor);
    assert_eq!(page.form.builds(), built);
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Large);
    drive(&mut page, tick(), cursor);
    assert_eq!(page.form.builds(), built + 1, "the published value rebuilds once");
    drive(&mut page, tick(), cursor);
    assert_eq!(page.form.builds(), built + 1, "and then settles");
    assert_eq!(page.form.selected_key(), Some(RowKey(cursor)), "the cursor stays on its row's key");
    crate::route::restore_subtitle_size(size);
    crate::route::restore_subtitle_position(position);
}
