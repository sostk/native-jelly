//! **The container requests an owned PAGE raises, performed** — Home's, the Library's, Search's,
//! the player overlays' and the item menu's. Each names a destination or an action the screen may
//! not take itself (§2.1); this module turns it into a container op through `app::bridge` or into
//! a call the loop owns. Entries own their screens and their return state, so a push carries the
//! `ReturnState` the asking screen froze on ITS press frame rather than one re-read at the commit.
//!
//! It was "content navigation during the legacy route transition" while there were two navigation
//! systems; phase 12 (D1) left one, and what is here is the application's half of it.

use super::*;
use super::run::Frame;
use crate::screens::registry::{AppMsg, ContentArg, ContentReq, HomeHubIdentity, HomeItemIdentity, HomeReq, HomeTab, PageMemory};
use nj_machine::machine::{Delivery, EntryId, Fx, InputOwner, MachineId, NavOp};
use crate::ui::screen::{ReturnState, ScreenEvent};

// (`node` stood here — `ContentArg` → `ui::trail::Node`, one of the two conversions the trail
// needed. A `ContentArg` IS the page's identity; there is nothing to convert it to.)

/// Drain the real bridge queue after menu activation. Resource injection is below the shared
/// performer, so production and tests consume precisely the same emitted requests.
pub(super) fn drain_item_menu_requests<R: super::playback::PlaybackResources>(
    ps: &mut crate::route::PlaybackSession,
    pa: &mut crate::player::adapter::PlayerAdapter,
    pages: &mut crate::ui::dispatch::Dispatcher<super::bridge::AppHost>,
    bridge: &mut super::bridge::Bridge,
    resources: &mut R,
) {
    for req in bridge.take_item_menu_reqs() {
        unsafe { super::input::apply_item_action(ps, pa, req, pages, bridge, resources); }
    }
}

struct IntroLookup {
    movie: std::sync::Arc<crate::catalog_fetch::PmsMovie>,
    page: nj_machine::machine::InstanceId,
    profile: u32,
    started: u32,
    result: std::sync::mpsc::Receiver<Vec<crate::catalog_fetch::PmsMovie>>,
}

/// Detail emits Item when the movie has no Home shelf card. Only promote the
/// feature itself, never an extra or episode launched from the same page.
fn cinema_movie(
    play: &crate::screens::registry::PlayIntent,
    detail: Option<&crate::metadata::Detail>,
    resume_ns: i64,
    enabled: bool,
) -> Option<crate::catalog_fetch::PmsMovie> {
    use crate::screens::registry::PlayIntent;
    if !enabled || resume_ns != 0 { return None; }
    match play {
        PlayIntent::Movie(m) if m.kind == 0 && !m.rk.is_empty() => Some(m.clone()),
        PlayIntent::Item { sid, rk, part, vcodec, acodec, title, context }
            if context.is_empty() && !rk.is_empty() => {
            let d = detail?;
            if d.kind != "movie" || !crate::catalog::same_item((*sid, rk), (d.sid, &d.rk)) {
                return None;
            }
            Some(crate::catalog_fetch::PmsMovie {
                sid: *sid, rk: rk.clone(), part: part.clone(), title: title.clone(),
                vcodec: vcodec.clone(), acodec: acodec.clone(), year: d.year as i32,
                rating: d.rating.clone(), dur_ns: d.dur_ms.saturating_mul(1_000_000),
                ..Default::default()
            })
        }
        _ => None,
    }
}

#[test]
fn cinema_requires_an_enabled_fresh_movie_start() {
    use crate::screens::registry::PlayIntent;
    let mut movie = crate::catalog_fetch::PmsMovie { rk: "12".into(), ..Default::default() };
    let play = PlayIntent::Movie(movie.clone());
    assert!(cinema_movie(&play, None, 0, true).is_some());
    assert!(cinema_movie(&play, None, 0, false).is_none());
    assert!(cinema_movie(&play, None, 1, true).is_none());
    movie.kind = 3;
    assert!(cinema_movie(&PlayIntent::Movie(movie), None, 0, true).is_none());
}

#[test]
fn cinema_without_a_home_card_requires_the_matching_movie_detail() {
    use crate::catalog::ServerId;
    let sid = ServerId::from_raw(1);
    let play = crate::screens::registry::PlayIntent::Item {
        sid, rk: "12".into(), title: "Film".into(), part: "version-2".into(),
        vcodec: "hevc".into(), acodec: "aac".into(), context: String::new(),
    };
    let mut d = crate::metadata::Detail { sid, rk: "12".into(), kind: "movie".into(), ..Default::default() };
    let m = cinema_movie(&play, Some(&d), 0, true).unwrap();
    assert_eq!((m.rk.as_str(), m.part.as_str(), m.vcodec.as_str()), ("12", "version-2", "hevc"));
    assert!(cinema_movie(&play, Some(&d), 1, true).is_none());
    assert!(cinema_movie(&play, Some(&d), 0, false).is_none());
    assert!(cinema_movie(&play, None, 0, true).is_none());
    d.kind = "episode".into();
    assert!(cinema_movie(&play, Some(&d), 0, true).is_none());
    d.kind = "movie".into();
    d.sid = ServerId::from_raw(2);
    assert!(cinema_movie(&play, Some(&d), 0, true).is_none());
    d.sid = sid;
    d.rk = "parent".into();
    assert!(cinema_movie(&play, Some(&d), 0, true).is_none());
}

impl IntroLookup {
    fn begin(app: &App, play: &crate::screens::registry::PlayIntent, resume_ns: i64) -> Option<Self> {
        let mut movie = cinema_movie(play, app.bridge.metadata_view().current(), resume_ns,
            crate::catalog::session::peek().cinema_mode)?;
        let page = app.pages.top_page()?;
        let sid = crate::route::item_sid(movie.sid);
        movie.sid = sid;
        let movie = std::sync::Arc::new(movie);
        let rk = movie.rk.clone();
        let (send, result) = std::sync::mpsc::channel();
        let profile = crate::catalog::session::current_gen();
        let started = super::clock::now();
        nj_base::task::spawn_small("cinema intros", move || {
            if let Some(client) = crate::catalog::client_for(sid) {
                let clips = client.cinema_intros(&rk).into_iter().map(|clip| crate::catalog_fetch::PmsMovie {
                    sid, rk: clip.rk, title: clip.title, part: clip.part, ..Default::default()
                }).collect();
                let _ = send.send(clips);
            }
        }).then_some(Self { movie, page, profile, started, result })
    }
}

struct HeldFeature {
    intros: Option<IntroLookup>,
    play: crate::screens::registry::PlayIntent,
    resume_ns: i64,
    /// `Some` for a page navigation's own captured spot (BACK returns there); `None` for an
    /// item-menu-initiated play, which never carried one — see [`hold_feature`].
    ret: Option<ReturnState<u32, PageMemory>>,
    hud_ms: u32,
    /// The Detail page's pre-play track choice, carried through the hold.
    tracks: Option<crate::metadata::TrackChoice>,
}

/// A Shuffle press whose order is still being drawn, and the page it plays for. Dropping it
/// discards a draw that lands later.
struct PendingShuffle {
    instance: nj_machine::machine::InstanceId,
    profile: u32,
    ret: ReturnState<u32, PageMemory>,
    result: std::sync::mpsc::Receiver<Option<crate::route::Shuffle>>,
}

impl PendingShuffle {
    fn begin(instance: nj_machine::machine::InstanceId, ret: ReturnState<u32, PageMemory>,
        sid: crate::catalog::ServerId, rk: String) -> Option<Self> {
        let (send, result) = std::sync::mpsc::channel();
        let profile = crate::catalog::session::current_gen();
        nj_base::task::spawn_small("shuffle", move || {
            let _ = send.send(crate::route::draw_shuffle(sid, &rk));
        }).then_some(Self { instance, profile, ret, result })
    }
}

/// What a pending Shuffle does this frame.
enum ShuffleStep {
    Drop,
    Wait,
    Play(crate::route::Shuffle),
}

/// `on_its_page` is whether the page that pressed Shuffle still holds the input, on the same
/// profile. The engine is cleared before the draw is read, so a landed draw that must wait for a
/// preview to let go stays in the channel.
fn shuffle_step(
    on_its_page: bool,
    engine_clear: impl FnOnce() -> bool,
    result: &std::sync::mpsc::Receiver<Option<crate::route::Shuffle>>,
) -> ShuffleStep {
    if !on_its_page {
        return ShuffleStep::Drop;
    }
    if !engine_clear() {
        return ShuffleStep::Wait;
    }
    match result.try_recv() {
        Ok(Some(shuffle)) => ShuffleStep::Play(shuffle),
        Err(std::sync::mpsc::TryRecvError::Empty) => ShuffleStep::Wait,
        Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => ShuffleStep::Drop,
    }
}

std::thread_local! {
    static HELD_FEATURE: std::cell::RefCell<Option<HeldFeature>> = const { std::cell::RefCell::new(None) };
    static PENDING_SHUFFLE: std::cell::RefCell<Option<PendingShuffle>> = const { std::cell::RefCell::new(None) };
}

/// Play a landed shuffle as a page Play: only while the page that pressed it still holds the
/// input, since a draw takes a server round trip the viewer may have walked away during.
fn drain_shuffle(app: &mut App) {
    let Some(pending) = PENDING_SHUFFLE.with(|slot| slot.borrow_mut().take()) else { return };
    let on_its_page = !app.pages.has_pending_navigation()
        && crate::catalog::session::current_gen() == pending.profile
        && app.pages.nav.entry_of_instance(pending.instance)
            .is_some_and(|entry| app.pages.nav.input_owner() == Some(InputOwner::Entry(entry)));
    let mounted = bridge::player(&app.pages).is_some();
    let step = shuffle_step(on_its_page,
        || clear_engine_for_play(&mut app.player.session, &mut app.adapters.player, mounted), &pending.result);
    let shuffle = match step {
        ShuffleStep::Play(shuffle) => shuffle,
        ShuffleStep::Wait => {
            PENDING_SHUFFLE.with(|slot| *slot.borrow_mut() = Some(pending));
            return;
        }
        ShuffleStep::Drop => return,
    };
    let first = &shuffle.first;
    let ctx = crate::ui::fmt::episode_kicker(first.season, first.index, &first.ep_title);
    let resume_ns = crate::metadata::resume_ns(first.resume_ms, first.dur_ms);
    if !crate::route::request_play_shuffled(&mut app.player.session, app.bridge.metadata_mut(), &shuffle, &ctx, resume_ns) {
        return;
    }
    super::playback::follow_new_playing(app.bridge.metadata_mut(), shuffle.sid, first.rk.clone());
    start_playback(&mut app.player.session, &mut app.adapters.player, resume_ns,
        super::playback::Origin::Here, page_play_hud_ms(), Some(pending.ret), &mut app.pages, &mut app.bridge);
}

/// Does `request` start or open something else, so a Shuffle still being drawn must not play
/// over it when it lands?
fn supersedes_pending_shuffle(request: &ContentReq) -> bool {
    matches!(request, ContentReq::Play { .. } | ContentReq::Push(_) | ContentReq::Present(_))
}

fn halt_preview(app: &mut App) {
    halt_preview_now(&mut app.player.session, &mut app.adapters.player);
}

std::thread_local! {
    /// The page instance whose hero started the preview in flight, set when its
    /// `ContentReq::PreviewStart` is accepted. See [`halt_preview_off_its_page`].
    static PREVIEW_HOST: std::cell::Cell<Option<nj_machine::machine::InstanceId>> =
        const { std::cell::Cell::new(None) };
}

/// Must a preview be halted this frame? `active` is a preview occupying the machine or installed
/// in the session, `abandoning` is a halt already waiting for its Load to return, and `host_owns_input`
/// is whether the page that started it still owns input.
pub(super) fn preview_must_halt(active: bool, abandoning: bool, host_owns_input: bool) -> bool {
    active && !abandoning && !host_owns_input
}

/// **A preview lives exactly as long as the page that started it owns input.** Every way off a
/// detail page — Home, another title, the Account and Settings overlays, the item menu, a panel,
/// BACK — ends with some other entry (or surface) owning input, so this one check, run every
/// frame after the navigation commit, is the hook all of them pass through; the page's own
/// `ContentReq::PreviewStop` and the halts beside `Push`/`Present`/`Panel` only get there sooner.
/// An app suspend is the one exit that leaves input where it was, and the lifecycle arm halts
/// the preview itself.
fn halt_preview_off_its_page(app: &mut App) {
    let active = crate::player::preview::occupies() || crate::route::is_preview(&app.player.session);
    if !active {
        PREVIEW_HOST.with(|h| h.set(None));
        return;
    }
    let host_owns_input = PREVIEW_HOST
        .with(std::cell::Cell::get)
        .and_then(|instance| app.pages.nav.entry_of_instance(instance))
        .is_some_and(|entry| app.pages.nav.input_owner() == Some(InputOwner::Entry(entry)));
    if preview_must_halt(active, crate::player::preview::abandoning(), host_owns_input) {
        log("preview: its page no longer owns input — halting");
        halt_preview(app);
        PREVIEW_HOST.with(|h| h.set(None));
    }
}

/// The `&mut App`-free half of [`halt_preview`], for call sites (the item menu's own action
/// dispatch in `app::input`) that only have the playback session and adapter, not the whole
/// frame. Both must start abandonment before checking [`crate::player::preview::occupies`] —
/// see [`hold_feature`]'s doc for why a still-abandoning preview needs a hold rather than a
/// synchronous play.
pub(super) fn halt_preview_now(
    ps: &mut crate::route::PlaybackSession,
    pa: &mut crate::player::adapter::PlayerAdapter,
) {
    crate::player::preview::halt(ps, pa);
}

/// Queue a play for [`drain_held_feature`] to perform once a still-abandoning preview's Load
/// thread has actually released the engine. `halt_preview`/`halt_preview_now` only STARTS
/// abandonment — the preview may still hold `pa.engine()` installed for a moment after, and
/// starting a second Load against that installed engine hits the double-start conflict guard
/// and refuses instead of queuing. Every caller that can reach a still-occupied preview
/// (an ordinary page Play, and the item menu's Play Trailer) must hold through here rather
/// than call `request_play`/`start_playback` directly.
pub(super) fn hold_feature(
    play: crate::screens::registry::PlayIntent,
    resume_ns: i64,
    ret: Option<ReturnState<u32, PageMemory>>,
) {
    hold_feature_with(None, play, resume_ns, ret, None);
}

/// How long the HUD lingers over a play a page started.
fn page_play_hud_ms() -> u32 {
    if crate::dev::scenarios::detailplay_forces_headless_hud() { HUD_HEADLESS_MS } else { HUD_LINGER_MS }
}

/// [`hold_feature`] carrying the Detail page's pre-play track choice.
fn hold_feature_with(
    intros: Option<IntroLookup>,
    play: crate::screens::registry::PlayIntent,
    resume_ns: i64,
    ret: Option<ReturnState<u32, PageMemory>>,
    tracks: Option<crate::metadata::TrackChoice>,
) {
    HELD_FEATURE.with(|slot| {
        *slot.borrow_mut() = Some(HeldFeature {
            intros,
            play,
            resume_ns,
            ret,
            tracks,
            hud_ms: page_play_hud_ms(),
        });
    });
}

pub(super) fn request_play_intent(
    session: &mut crate::route::PlaybackSession,
    meta: &mut crate::stores::metadata::MetadataStore,
    play: &crate::screens::registry::PlayIntent,
    resume_ns: i64,
) -> bool {
    request_play_intent_with(session, meta, play, resume_ns, None)
}

/// [`request_play_intent`] starting on the Detail page's pre-play track choice.
fn request_play_intent_with(
    session: &mut crate::route::PlaybackSession,
    meta: &mut crate::stores::metadata::MetadataStore,
    play: &crate::screens::registry::PlayIntent,
    resume_ns: i64,
    tracks: Option<crate::metadata::TrackChoice>,
) -> bool {
    match play {
        crate::screens::registry::PlayIntent::Item {
            sid, rk, part, vcodec, acodec, title, context,
        } => {
            crate::route::request_play_with(
                session, meta, *sid, rk, part, vcodec, acodec, title, context, resume_ns, tracks,
            )
        }
        crate::screens::registry::PlayIntent::Movie(m) =>
            crate::route::request_play_movie_with(session, meta, m, &super::playback::movie_ctx(m), resume_ns, tracks),
    }
}

/// What a Play must do about the engine the session already holds before asking for its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlayClearance {
    /// Nothing is in the way.
    Clear,
    /// A preview still occupies the engine; queue the play ([`hold_feature`]).
    Hold,
    /// A live engine nothing owns: stop it, then play.
    RetireOrphan,
}

/// A live engine that is neither a preview nor the player page's: every transport key and the
/// EOS teardown are gated on the player page, so nothing will ever stop it, and the next Load
/// meets it as "a live Engine that belongs to another Load attempt" and fails.
pub(super) fn off_route_orphan(live: bool, preview: bool, player_mounted: bool) -> bool {
    live && !preview && !player_mounted
}

/// Asked after [`halt_preview_now`] has already started any preview's abandonment.
pub(super) fn play_clearance(occupies: bool, live: bool, preview: bool, player_mounted: bool) -> PlayClearance {
    if occupies {
        PlayClearance::Hold
    } else if off_route_orphan(live, preview, player_mounted) {
        PlayClearance::RetireOrphan
    } else {
        PlayClearance::Clear
    }
}

/// Hand the engine back before a Play: halt a preview, then answer [`play_clearance`]. `false`
/// means hold the play; an orphan is stopped here, so `true` always means the slot is free.
/// Every Play reachable from a page goes through this one door.
pub(super) fn clear_engine_for_play(
    ps: &mut crate::route::PlaybackSession,
    pa: &mut crate::player::adapter::PlayerAdapter,
    player_mounted: bool,
) -> bool {
    halt_preview_now(ps, pa);
    match play_clearance(
        crate::player::preview::occupies(),
        pa.is_live(),
        crate::route::is_preview(ps),
        player_mounted,
    ) {
        PlayClearance::Hold => false,
        PlayClearance::Clear => true,
        PlayClearance::RetireOrphan => {
            log("play: stopping an off-route engine nothing owns before the new Load");
            crate::player::stop_bufferfeed(ps, pa);
            true
        }
    }
}

fn drain_held_feature(app: &mut App) {
    if HELD_FEATURE.with(|slot| slot.borrow().is_none()) {
        return;
    }
    let mounted = super::bridge::player(&app.pages).is_some();
    if !clear_engine_for_play(&mut app.player.session, &mut app.adapters.player, mounted) {
        return;
    }
    let held = HELD_FEATURE.with(|slot| slot.borrow_mut().take());
    let Some(held) = held else { return };
    if let Some(lookup) = &held.intros {
        // Dropping this receiver also discards any late reply after Back or profile change.
        if mounted || app.pages.has_pending_navigation() || app.pages.top_page() != Some(lookup.page)
            || crate::catalog::session::current_gen() != lookup.profile { return; }
        let clips = match lookup.result.try_recv() {
            Ok(clips) => clips,
            Err(std::sync::mpsc::TryRecvError::Empty)
                if super::clock::now().wrapping_sub(lookup.started) < 2000 => {
                HELD_FEATURE.with(|slot| *slot.borrow_mut() = Some(held));
                return;
            }
            Err(_) => Vec::new(),
        };
        if !clips.is_empty() {
            let cinema = crate::route::Cinema {
                movie: lookup.movie.clone(), tracks: held.tracks, clips: clips.into(), index: 0,
            };
            if super::playback::request_cinema_item(&mut app.player.session, &mut app.bridge, cinema) {
                start_playback(&mut app.player.session, &mut app.adapters.player, 0,
                    super::playback::Origin::Here, held.hud_ms, held.ret, &mut app.pages, &mut app.bridge);
            }
            return;
        }
    }
    if !request_play_intent_with(&mut app.player.session, app.bridge.metadata_mut(), &held.play, held.resume_ns, held.tracks) {
        return;
    }
    start_playback(
        &mut app.player.session,
        &mut app.adapters.player,
        held.resume_ns,
        super::playback::Origin::Here,
        held.hud_ms,
        held.ret,
        &mut app.pages,
        &mut app.bridge,
    );
}

// TEST ONLY. This file's four test modules call `crate::metadata`'s free reads and
// `crate::stores::metadata`'s command apply at hundreds of call sites, a shape written for the
// old crate-global metadata statics and the deleted `stores::metadata::apply` shim — see
// `screens::detail::tests`'s `TEST_METADATA` for the identical reasoning. The owner lives here,
// confined to the thread each test body runs on, reached only through
// `MetadataStore::run`/`state_mut`/`view` (the sole owner API), never a second mechanism.
#[cfg(test)]
thread_local! {
    static TEST_METADATA: std::cell::UnsafeCell<crate::stores::metadata::MetadataStore> =
        std::cell::UnsafeCell::new(crate::stores::metadata::MetadataStore::default());
}

#[cfg(test)]
fn test_store() -> &'static mut crate::stores::metadata::MetadataStore {
    TEST_METADATA.with(|cell| unsafe { &mut *cell.get() })
}

#[cfg(test)]
mod preview_host_tests {
    use super::preview_must_halt;

    /// Field report, 0.7.0 prep: a trailer kept playing — and posting a timeline every ten
    /// seconds — after the viewer went Home, opened Account or Settings, or opened another title,
    /// and no later detail page autoplayed. Only the page's own requests halted it, and none of
    /// those exits is one. A preview lives exactly as long as its page owns input.
    #[test]
    fn a_preview_is_halted_once_its_page_no_longer_owns_input() {
        assert!(preview_must_halt(true, false, false));
    }

    #[test]
    fn a_preview_on_its_page_or_already_abandoning_is_left_alone() {
        assert!(!preview_must_halt(true, false, true));
        assert!(!preview_must_halt(true, true, false));
        assert!(!preview_must_halt(false, false, false));
    }
}

#[cfg(test)]
mod play_clearance_tests {
    use super::{off_route_orphan, play_clearance, PlayClearance};

    /// Field report, 0.7.0 prep: a trailer's engine outlived its end on the detail page, and
    /// the film's Play then failed with `start_bufferfeed: live Engine belongs to another Load
    /// attempt`. A Play from a page must pre-empt an engine nothing owns, not fail against it.
    #[test]
    fn a_play_pre_empts_a_live_engine_that_no_page_owns() {
        assert_eq!(play_clearance(false, true, false, false), PlayClearance::RetireOrphan);
        assert!(off_route_orphan(true, false, false));
    }

    #[test]
    fn a_play_holds_for_a_preview_and_leaves_the_player_engine_alone() {
        // A preview still abandoning its Load: hold, never stop it from here.
        assert_eq!(play_clearance(true, true, true, false), PlayClearance::Hold);
        // The player page owns its engine; a page over it is not a reason to stop it.
        assert_eq!(play_clearance(false, true, false, true), PlayClearance::Clear);
        assert!(!off_route_orphan(true, false, true));
        // A live preview is the preview's, whatever the machine says.
        assert!(!off_route_orphan(true, true, false));
        assert_eq!(play_clearance(false, false, false, false), PlayClearance::Clear);
    }
}

#[cfg(test)]
mod held_feature_tests {
    use super::*;
    use crate::screens::registry::PlayIntent;

    fn parent_with_extra() -> crate::metadata::Detail {
        crate::metadata::Detail {
            sid: crate::catalog::ServerId::UNSET,
            rk: "movie".into(),
            kind: "movie".into(),
            title: "Movie".into(),
            extras: vec![crate::metadata::Extra {
                rk: "9".into(),
                title: "Official Trailer".into(),
                dur_ms: 120_000,
                part: "/p".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn leftover_episode_now_playing() -> crate::metadata::NowPlaying {
        crate::metadata::NowPlaying {
            is_episode: true,
            is_real_episode: true,
            title: "Show".into(),
            ep_title: "Pilot".into(),
            season: 1,
            index: 1,
            summary: String::new(),
            year: 2020,
            dur_ms: 1_800_000,
            rating: String::new(),
            thumb: String::new(),
            detail_rk: "show".into(),
        }
    }

    fn trailer_play(context: &str) -> PlayIntent {
        PlayIntent::Item {
            sid: crate::catalog::ServerId::UNSET,
            rk: "9".into(),
            part: "/p".into(),
            vcodec: String::new(),
            acodec: String::new(),
            title: "Official Trailer".into(),
            context: context.into(),
        }
    }

    fn install_held(play: PlayIntent) {
        hold_feature(play, 0, Some(ReturnState::default()));
    }

    /// [`drain_held_feature`]'s request without its start. The player is given back at once, because its
    /// phase is the process's own.
    fn drain_held_play_now_playing() {
        if crate::player::preview::occupies() {
            return;
        }
        let Some(held) = HELD_FEATURE.with(|slot| slot.borrow_mut().take()) else { return };
        let mut session = crate::route::PlaybackSession::default();
        assert!(request_play_intent(&mut session, test_store(), &held.play, held.resume_ns));
        crate::route::cancel_play(&mut session);
    }

    #[test]
    fn a_held_trailer_play_installs_now_playing_for_the_info_card() {
        let _g = nj_base::testlock::serial();
        crate::metadata::set_current_for_test(test_store().state_mut(), Some(parent_with_extra()));
        test_store().run(
            crate::stores::metadata::MetadataCmd::SetNowPlaying(Some(leftover_episode_now_playing())),
        );
        install_held(trailer_play(crate::metadata::TRAILER_CONTEXT));
        drain_held_play_now_playing();
        let np = test_store().view().now_playing().expect("held trailer Play must install NowPlaying");
        assert!(!np.is_episode);
        assert_eq!(np.title, "Movie");
        assert_eq!(np.ep_title, "Official Trailer");
        assert_eq!(np.dur_ms, 120_000);
        assert_eq!(np.detail_rk, "movie");
        test_store().run(crate::stores::metadata::MetadataCmd::SetNowPlaying(None));
        crate::metadata::set_current_for_test(test_store().state_mut(), None);
    }

    #[test]
    fn a_held_show_trailer_play_labels_the_info_card_with_the_extra() {
        let _g = nj_base::testlock::serial();
        crate::metadata::set_current_for_test(test_store().state_mut(), Some(crate::metadata::Detail {
            sid: crate::catalog::ServerId::UNSET,
            rk: "show".into(),
            kind: "show".into(),
            is_show: true,
            title: "Show".into(),
            extras: vec![crate::metadata::Extra {
                rk: "9".into(),
                title: "Official Trailer".into(),
                dur_ms: 90_000,
                part: "/p".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        test_store().run(crate::stores::metadata::MetadataCmd::SetNowPlaying(None));
        install_held(trailer_play(crate::metadata::TRAILER_CONTEXT));
        drain_held_play_now_playing();
        let np = test_store().view().now_playing().expect("held show trailer Play must install NowPlaying");
        assert!(np.is_episode, "a show parent labels Go to Show");
        assert_eq!(np.title, "Show");
        assert_eq!(np.ep_title, "Official Trailer");
        assert_eq!(np.dur_ms, 90_000);
        test_store().run(crate::stores::metadata::MetadataCmd::SetNowPlaying(None));
        crate::metadata::set_current_for_test(test_store().state_mut(), None);
    }

    #[test]
    fn a_held_extra_play_installs_now_playing_the_same_way() {
        let _g = nj_base::testlock::serial();
        crate::metadata::set_current_for_test(test_store().state_mut(), Some(parent_with_extra()));
        test_store().run(crate::stores::metadata::MetadataCmd::SetNowPlaying(None));
        install_held(trailer_play(crate::metadata::EXTRA_CONTEXT));
        drain_held_play_now_playing();
        assert_eq!(
            test_store().view().now_playing().map(|n| n.ep_title.as_str()),
            Some("Official Trailer"),
        );
        test_store().run(crate::stores::metadata::MetadataCmd::SetNowPlaying(None));
        crate::metadata::set_current_for_test(test_store().state_mut(), None);
    }

    /// Ask for `play` through the door every page uses, as after an episode, and give the player back:
    /// (the description, the Info card's second action, the request's own title).
    fn asked_after_an_episode(open: Option<crate::metadata::Detail>, play: PlayIntent)
        -> (Option<crate::metadata::NowPlaying>, crate::appkit::info_panel::InfoAction, String) {
        let mut session = crate::route::PlaybackSession::default();
        crate::metadata::set_current_for_test(test_store().state_mut(), Some(crate::metadata::Detail {
            rk: "show".into(), kind: "show".into(), is_show: true, title: "Show".into(),
            episodes: vec![crate::metadata::Episode { rk: "pilot".into(), title: "Pilot".into(), season: 1, index: 1, ..Default::default() }],
            ..Default::default()
        }));
        let mut ask = |play: &PlayIntent| {
            assert!(request_play_intent(&mut session, test_store(), play, 0));
            crate::route::cancel_play(&mut session);
        };
        ask(&PlayIntent::Item { sid: crate::catalog::ServerId::UNSET, rk: "pilot".into(), part: "/p".into(),
            vcodec: String::new(), acodec: String::new(), title: "Pilot".into(), context: String::new() });
        test_store().run(crate::stores::metadata::MetadataCmd::SetNowPlaying(Some(leftover_episode_now_playing())));
        if let Some(open) = open {
            crate::metadata::set_current_for_test(test_store().state_mut(), Some(open));
        }
        ask(&play);
        let mut card = crate::appkit::info_panel::InfoPanelState::new();
        card.set_focus(1);
        let title = unsafe { std::ffi::CStr::from_ptr(crate::route::title_cptr(&session)) }.to_string_lossy().into_owned();
        let seen = (test_store().view().now_playing().cloned(), card.on_ok(test_store().view()), title);
        test_store().run(crate::stores::metadata::MetadataCmd::Reset);
        seen
    }

    /// The transport names an episode only from the description, and without one the request's title.
    #[test]
    fn a_channel_opened_after_an_episode_is_not_described_by_it() {
        let _g = nj_base::testlock::serial();
        let channel = crate::catalog_fetch::PmsMovie { rk: "channel".into(), title: "Channel 1".into(), part: "/live".into(),
            kind: crate::catalog_fetch::KIND_CHANNEL, ..Default::default() };
        let (described, go_to, title) = asked_after_an_episode(None, PlayIntent::Movie(channel));
        assert!(described.is_none(), "{described:?}");
        assert_eq!(go_to, crate::appkit::info_panel::InfoAction::None, "the show's page is not the channel's");
        assert_eq!(title, "Channel 1");
    }

    /// A film from a page that shows another title: its trailer was played before it, or a menu
    /// on a card started it.
    #[test]
    fn a_film_and_a_trailer_are_described_by_their_own_title_only() {
        let _g = nj_base::testlock::serial();
        let film = || crate::metadata::Detail { rk: "movie".into(), dur_ms: 5_400_000, ..parent_with_extra() };
        let play = || PlayIntent::Movie(crate::catalog_fetch::PmsMovie { rk: "movie".into(), title: "Movie".into(), part: "/p".into(), ..Default::default() });
        let go = |rk: &str| crate::appkit::info_panel::InfoAction::GoToDetail(rk.into());

        let (described, go_to, _) = asked_after_an_episode(Some(film()), trailer_play(crate::metadata::TRAILER_CONTEXT));
        assert_eq!((described.map(|n| (n.ep_title, n.dur_ms)), go_to), (Some(("Official Trailer".into(), 120_000)), go("movie")));
        let (described, go_to, _) = asked_after_an_episode(Some(film()), play());
        assert_eq!((described.map(|n| (n.ep_title, n.dur_ms)), go_to), (Some((String::new(), 5_400_000)), go("movie")));

        let another = || crate::metadata::Detail { rk: "another".into(), kind: "movie".into(), title: "Another".into(), ..Default::default() };
        for play in [play(), trailer_play(crate::metadata::TRAILER_CONTEXT)] {
            let (described, go_to, _) = asked_after_an_episode(Some(another()), play);
            assert!(described.is_none());
            assert_eq!(go_to, crate::appkit::info_panel::InfoAction::None);
        }
    }

    /// Play on a show starts its Next Up, on its page as on its card, and that one can be in a season
    /// that is not open.
    #[test]
    fn a_next_up_of_a_season_that_is_not_open_is_described_by_its_show() {
        let _g = nj_base::testlock::serial();
        let episode = |rk: &str, season| crate::metadata::Episode { rk: rk.into(), part: "/p".into(), title: rk.into(),
            season, index: 1, resume_ms: 60_000, dur_ms: 1_800_000, ..Default::default() };
        let show = || crate::metadata::Detail { rk: "started".into(), kind: "show".into(), is_show: true, title: "Started".into(),
            episodes: vec![episode("opening", 1)], on_deck: Some(episode("next up", 3)), ..Default::default() };
        let of_its_show = |described: Option<crate::metadata::NowPlaying>| {
            let seen = described.map(|n| (n.is_real_episode, n.title, n.season, n.ep_title, n.dur_ms, n.detail_rk));
            assert_eq!(seen, Some((true, "Started".into(), 3, "next up".into(), 1_800_000, "started".into())));
        };
        let from_the_page = PlayIntent::Item { sid: crate::catalog::ServerId::UNSET, rk: "next up".into(), part: "/p".into(),
            vcodec: String::new(), acodec: String::new(), title: "next up".into(), context: String::new() };
        of_its_show(asked_after_an_episode(Some(show()), from_the_page).0);

        crate::metadata::set_current_for_test(test_store().state_mut(), Some(show()));
        let mut session = crate::route::PlaybackSession::default();
        assert!(crate::app::playback::request_loaded_hero(&mut session, test_store()).is_some());
        crate::route::cancel_play(&mut session);
        of_its_show(test_store().view().now_playing().cloned());
        test_store().run(crate::stores::metadata::MetadataCmd::Reset);
    }

    /// [`HeldFeature::ret`] widened to `Option<ReturnState<..>>` so `app::input::apply_item_action`
    /// (which has no captured return spot — an item-menu play, unlike a page's own `ContentReq::Play`,
    /// never had one) can hold a play too, alongside a page navigation's real captured `Some(ret)`.
    /// A `None` must round-trip as `None`, not get coerced into a synthesized `Some(default())` —
    /// the two reach different `enter_player` branches (`nav_push` vs `nav_push_with_return`), and
    /// swapping one for the other would seed a BACK-return spot no item-menu play ever had.
    #[test]
    fn a_none_ret_round_trips_through_the_held_queue_unchanged() {
        let _g = nj_base::testlock::serial();
        hold_feature(trailer_play(crate::metadata::TRAILER_CONTEXT), 0, None);
        let held_ret_is_none = HELD_FEATURE.with(|slot| slot.borrow().as_ref().map(|h| h.ret.is_none()));
        assert_eq!(
            held_ret_is_none,
            Some(true),
            "an item-menu hold must carry no return state at all"
        );
        HELD_FEATURE.with(|slot| { slot.borrow_mut().take(); });
    }
}

pub(crate) fn content_requests(app: &mut App, fr: &Frame) {
    halt_preview_off_its_page(app);
    drain_shuffle(app);
    drain_held_feature(app);
    home_requests(app, fr.now);
    library_requests(app, fr.now);
    search_requests(app);
    // The player's overlays are surfaces on its own stack, so what they decide reaches the
    // loop the same way every other owned screen's decision does — as requests, drained here,
    // after the dispatcher and before the frame's own arms (`playback::player_requests`).
    let mut player_reqs = app.bridge.take_player_reqs();
    if remove_replayed_repairs(&mut player_reqs,
        matches!(app.rec, super::recorder::Recplay::Replaying(_)), app.bridge.is_controlled_replay()) {
        app.rec.refuse("replay cannot authorize sandbox repair");
    }
    if !player_reqs.is_empty() {
        super::playback::player_requests(&mut app.player.repair, &mut app.player.session,
            &mut app.adapters.player,
            player_reqs,
            fr.now,
            fr.ctrl,
            is_ok(app.down_sym) || app.ptr.button_down,
            &mut app.refresh_hubs_at,
            &mut app.pages,
            &mut app.bridge,
            &mut app.ok_armed,
            &mut app.input.press,
            &mut app.repause_at,
        );
    }
    // …and the item context menu's committed row, for the same reason and at the same moment: it
    // is a surface on the shared stack, so what it decides reaches the loop as a request. The
    // dispatch asks the container for a navigation and takes the playback session's `&mut`,
    // neither of which a screen may name (§2.1).
    drain_item_menu_requests(&mut app.player.session, &mut app.adapters.player,
        &mut app.pages, &mut app.bridge, &mut super::playback::LivePlaybackResources);
    for (source, request, ret) in app.bridge.take_content_reqs() {
        if supersedes_pending_shuffle(&request) {
            PENDING_SHUFFLE.with(|slot| *slot.borrow_mut() = None);
        }
        let MachineId::Instance(instance) = source else { continue };
        let Some(entry) = app.pages.nav.entry_of_instance(instance) else { continue };
        // A delayed effect cannot navigate for an instance that has already been covered.
        if app.pages.nav.input_owner() != Some(InputOwner::Entry(entry)) { continue; }
        match request {
            ContentReq::MainTab(tab) => {
                if matches!(app.route(), AppArg::Playlists { item: None, .. } | AppArg::LiveTv { .. }
                    | AppArg::Favourites { .. })
                    && app.bridge.search_tab_available(tab) {
                    bridge::nav_tab(&mut app.pages, &mut app.bridge, tab, Some(HomeTab::Home), Some(ret));
                }
            }
            ContentReq::Account => chip_activate(&mut app.pages),
            ContentReq::Push(arg) => {
                halt_preview(app);
                // The page's own press frame captured `ret`, so it rides the request rather than
                // being re-read at the commit: the user can still move focus during the dip, and
                // BACK must return them to where they pressed.
                bridge::nav_push_with_return(&mut app.pages, AppArg::Content(arg), ret);
            }
            ContentReq::Present(arg) => {
                halt_preview(app);
                app.pages.nav.next_style = crate::ui::containers::modal::Style::Opaque { snapshot: true };
                app.pages.request_with_return(source, NavOp::Present(AppArg::Content(arg)), ret);
            }
            ContentReq::Back if {
                halt_preview(app);
                bridge::nav_cancel(&mut app.pages)
            } => {}
            ContentReq::Back if app.pages.nav.is_surface(entry) =>
                app.pages.request_with_return(source, NavOp::Dismiss(entry), ret),
            ContentReq::Back if matches!(app.route(), AppArg::Playlists { item: None, .. }) =>
                bridge::nav_tab(&mut app.pages, &mut app.bridge, HomeTab::Home, Some(HomeTab::Playlists), Some(ret)),
            ContentReq::Back if matches!(app.route(), AppArg::LiveTv { .. }) =>
                bridge::nav_tab(&mut app.pages, &mut app.bridge, HomeTab::Home, Some(HomeTab::LiveTv), Some(ret)),
            ContentReq::Back if matches!(app.route(), AppArg::Favourites { .. }) =>
                bridge::nav_tab(&mut app.pages, &mut app.bridge, HomeTab::Home, Some(HomeTab::Favourites), Some(ret)),
            ContentReq::Back if app.pages.nav.pending_surface().is_some() =>
                app.pages.request_with_return(source, NavOp::Dismiss(app.pages.nav.pending_surface().unwrap()), ret),
            // The chrome question (`Nav::Back { bar }`) is not asked here any more: the container
            // answers it itself, over the entry a `Pop` would reveal (`NavStack::continuous_for`).
            ContentReq::Back => bridge::nav_pop_with_return(&mut app.pages, ret),
            ContentReq::Shuffle { sid, rk } => {
                let pending = PendingShuffle::begin(instance, ret, sid, rk);
                PENDING_SHUFFLE.with(|slot| *slot.borrow_mut() = pending);
            }
            ContentReq::Play { play, resume_ns, tracks } => {
                let mounted = bridge::player(&app.pages).is_some();
                HELD_FEATURE.with(|slot| *slot.borrow_mut() = None);
                let intros = IntroLookup::begin(app, &play, resume_ns);
                if !clear_engine_for_play(&mut app.player.session, &mut app.adapters.player, mounted) || intros.is_some() {
                    hold_feature_with(intros, play, resume_ns, Some(ret), tracks);
                    continue;
                }
                // The PAGE decided which item; the LOOP performs the request, because
                // `route::request_play` takes the playback session's `&mut` and a screen is only
                // ever shown the frame's publication (§2.2). A refusal (a PMS/native route
                // transition still owns the reducer) leaves the page exactly where it was, which
                // is what the page's own discarded `started` bool used to decide.
                // Held-feature drain uses this same helper: a trailer Play pressed while a
                // preview still occupies must install the Info-card descriptor too.
                if !request_play_intent_with(&mut app.player.session, app.bridge.metadata_mut(), &play, resume_ns, tracks) { continue; }
                // The page's own `ReturnState` rides the push, so BACK out of the playback finds
                // the spot the Play was pressed from. It was `Trail::set_top_spot` plus a
                // second, hand-written `NavOp::Push` after the fact.
                start_playback(&mut app.player.session, &mut app.adapters.player, resume_ns,
                    super::playback::Origin::Here,
                    page_play_hud_ms(),
                    Some(ret), &mut app.pages, &mut app.bridge);
            }
            ContentReq::PreviewStart { sid, rk, part, vcodec, acodec, title } => {
                if part.is_empty() {
                    crate::player::preview::note_no_extra(sid, &rk);
                    continue;
                }
                if !matches!(
                    crate::player::preview::request_start(sid, &rk, fr.now),
                    crate::player::preview::Start::Accepted
                ) {
                    continue;
                }
                let ok = crate::route::request_preview(
                    &mut app.player.session,
                    app.bridge.metadata_mut(),
                    sid,
                    &rk,
                    &part,
                    &vcodec,
                    &acodec,
                    &title,
                    crate::metadata::TRAILER_CONTEXT,
                );
                if ok {
                    PREVIEW_HOST.with(|h| h.set(Some(instance)));
                } else {
                    crate::player::preview::note_admission_refused();
                }
            }
            ContentReq::LivePreview { channel, window } => {
                let sid = crate::route::item_sid(channel.sid);
                if channel.part.is_empty()
                    || !matches!(
                        crate::player::preview::request_live_start(sid, &channel.rk, fr.now, window),
                        crate::player::preview::Start::Accepted
                    )
                {
                    continue;
                }
                let ok = crate::route::request_preview(
                    &mut app.player.session,
                    app.bridge.metadata_mut(),
                    sid,
                    &channel.rk,
                    &channel.part,
                    &channel.vcodec,
                    &channel.acodec,
                    &channel.title,
                    &super::playback::movie_ctx(&channel),
                );
                if ok {
                    PREVIEW_HOST.with(|h| h.set(Some(instance)));
                } else {
                    crate::player::preview::note_admission_refused();
                }
            }
            ContentReq::PreviewStop => halt_preview(app),
            // Full-trailer mode's transport. Unlike every neighbour here it does NOT halt the
            // preview — it is the one request whose whole point is that the session survives it.
            ContentReq::PreviewTransport(play) => {
                crate::player::preview::transport(
                    &mut app.player.session,
                    &mut app.adapters.player,
                    play,
                );
            }
            // Full-trailer mode's LEFT/RIGHT scrub commit. Also does not halt the preview on its
            // own — `player::preview::seek` decides that (a refused/failed seek's own outcome),
            // exactly as `PreviewTransport` above never halts on a bare pause.
            ContentReq::PreviewSeek(target_ns) => {
                crate::player::preview::seek(
                    &mut app.player.session,
                    &mut app.adapters.player,
                    target_ns,
                );
            }
            ContentReq::Panel(panel) => {
                halt_preview(app);
                // **The SUBJECT is the page's item, and a page need not have one.** A panel that
                // needs `(sid, rk)` — *Also available*, whose store is addressed by it — is
                // refused rather than presented against whatever item happened to land last; a
                // panel that describes the person, or the item the store already holds, is
                // presented from a page with no item at all. `ContentPanel::surface` decides
                // which is which, and answers `None` for the pairing this page cannot offer.
                let subject = match app.pages.nav.entry(entry).map(|e| &e.arg) {
                    Some(AppArg::Content(ContentArg::Detail { sid, rk })) => Some((*sid, rk.clone())),
                    _ => None,
                };
                let subject = subject.as_ref().map(|(sid, rk)| (*sid, rk.as_str()));
                bridge::open_content_panel(&mut app.pages, instance, subject, panel);
            }
            ContentReq::ItemMenu(arg) => {
                halt_preview(app);
                // The ROUTE does not move: a surface is presented over the top page and never
                // replaces it, which is the whole of what `Route::ItemMenu { over: MenuHost }`
                // was arranging by hand.
                bridge::open_item_menu(&mut app.pages, *arg);
                app.input.press.cancel();
                app.ok_armed = false;
            }
        }
    }
}

/// Home chooses an action and a stable item; only the application performs navigation,
/// playback or legacy-modal work. Recheck the emitting entry before every queued action.
fn home_requests(app: &mut App, now: u32) {
    for (source, request, ret) in app.bridge.take_home_reqs() {
        let MachineId::Instance(instance) = source else { continue };
        let Some(entry) = app.pages.nav.entry_of_instance(instance) else { continue };
        if app.pages.nav.input_owner() != Some(InputOwner::Entry(entry))
            || !matches!(app.route(), AppArg::Home) { continue; }
        match request {
            HomeReq::FoldToHero => {
                // The screen owns the fold; the input engine owns the hero group's last
                // control. Restore that cursor without introducing a Home-local focus copy.
                let remembered = app.pages.input.engine.remembered_for(entry).into_iter()
                    .find(|(group, _)| *group == nj_machine::machine::GroupId(0)).map(|(_, elem)| elem);
                let focus = remembered.map(|elem| crate::ui::screen::FocusTarget::Elem(
                    nj_machine::machine::FocusKey { entry, elem }))
                    .unwrap_or(crate::ui::screen::FocusTarget::ContainerGroup(nj_machine::machine::GroupId(0)));
                app.pages.emit(source, Fx::Seat(focus));
            }
            HomeReq::Account => chip_activate(&mut app.pages),
            HomeReq::Tab(tab) => {
                // A pointer may name the last presented map after favourites changed. The
                // stable key must not resurrect a destination the current strip withdrew.
                if !home_tab_available(app.bridge.browse_directory(), tab) { continue; }
                match tab {
                    // The Home pill ON Home: nothing to navigate to, but a transition queued a
                    // moment ago is still withdrawable, and that is what this press means.
                    HomeTab::Home => { bridge::nav_cancel(&mut app.pages); }
                    other => bridge::nav_tab(&mut app.pages, &mut app.bridge, other, None, Some(ret)),
                }
            }
            HomeReq::Play { sid, rk, resume_ns } =>
                activate_home_item(app, source, entry, sid, &rk, Some(resume_ns), ret, now),
            HomeReq::Detail { sid, rk } =>
                activate_home_item(app, source, entry, sid, &rk, None, ret, now),
            HomeReq::ItemMenu { sid, rk } => {
                let snapshot = app.bridge.hubs_snapshot();
                let Some(item) = home_item(snapshot.view(), sid, &rk)
                    .filter(|item| crate::screens::item_menu::has_actions(item)) else { continue };
                let from_deck = home_menu_from_deck(&ret);
                let opener = app.bridge.home_opener(&app.pages, entry, ret.focus);
                // `from_home: true` is the ONE thing `MenuHost::Home` still decided by phase 10;
                // since D1 it carries no navigation of its own — the container is the only history
                // there is, and a menu opened on the root leaves onto the root's own stack.
                let arg = bridge::card_menu_arg(item, from_deck, true, entry, ret.focus, opener.rect);
                bridge::open_item_menu(&mut app.pages, arg);
                app.input.press.cancel();
                app.ok_armed = false;
            }
        }
    }
}

fn home_item<'a>(view: crate::catalog_fetch::HubsView<'a>, sid: crate::catalog::ServerId, rk: &str) -> Option<&'a crate::catalog_fetch::PmsMovie> {
    (0..view.hub_count()).find_map(|i| view.hub(i)?.items.iter()
        .find(|item| crate::catalog::same_item((item.sid, &item.rk), (sid, rk))))
}

/// Resolve identity against the retained selected item, never against the current server.
fn search_target(item: &crate::search::Item, request: &crate::screens::registry::SearchReq) -> Option<AppArg> {
    use crate::screens::registry::SearchReq;
    match (item, request) {
        (crate::search::Item::Media(item), SearchReq::Detail { sid, rk })
            if item.sid == *sid && item.rk == *rk && !rk.is_empty() =>
            Some(AppArg::Content(ContentArg::Detail { sid: *sid, rk: rk.clone() })),
        (crate::search::Item::Tag(item), SearchReq::Person { sid, key, guid, .. }) => {
            let current = if item.id.is_empty() || item.id == "0" { &item.tag_key } else { &item.id };
            (item.sid == *sid && current == key && !key.is_empty() && item.tag_key == *guid)
                .then(|| AppArg::Content(ContentArg::Person { sid: *sid, key: current.clone(),
                    guid: item.tag_key.clone(), name: item.name.clone(), thumb: item.thumb.clone() }))
        }
        (crate::search::Item::Collection(hit), SearchReq::Collection { sid, rk, tag })
            if hit.item.sid == *sid && hit.item.rk == *rk && hit.tag == *tag =>
            hit.route().map(AppArg::Content),
        _ => None,
    }
}

fn search_requests(app: &mut App) {
    use crate::screens::registry::SearchReq;
    for (source, request, ret) in app.bridge.take_search_reqs() {
        let MachineId::Instance(instance) = source else { continue };
        let Some(entry) = app.pages.nav.entry_of_instance(instance) else { continue };
        if app.route() != AppArg::Search || app.pages.nav.input_owner() != Some(InputOwner::Entry(entry)) { continue; }
        match &request {
            SearchReq::Back => bridge::nav_tab(&mut app.pages, &mut app.bridge, HomeTab::Home, None, Some(ret)),
            SearchReq::Tab(tab) => {
                if !app.bridge.search_tab_available(*tab) { continue; }
                if matches!(tab, HomeTab::Search) { continue }
                bridge::nav_tab(&mut app.pages, &mut app.bridge, *tab,
                    Some(HomeTab::Home), Some(ret));
            }
            SearchReq::Account => {
                // The owned screen releases its keyboard before emitting this request. Do not
                // call chip_activate's legacy Search editing-state teardown a second time.
                bridge::open_account_menu(&mut app.pages);
            }
            SearchReq::Detail { .. } | SearchReq::Person { .. } | SearchReq::Collection { .. } => {
                let Some((item, _)) = app.bridge.search_selection(&app.pages, entry, ret.focus) else { continue };
                let Some(target) = search_target(&item, &request) else { continue };
                bridge::nav_push_with_return(&mut app.pages, target, ret);
            }
            SearchReq::ItemMenu { sid, rk } => {
                let Some((crate::search::Item::Media(item), opener)) = app.bridge.search_selection(&app.pages, entry, ret.focus) else { continue };
                if item.sid != *sid || item.rk != *rk || !crate::screens::item_menu::has_actions(&item) { continue; }
                let arg = bridge::card_menu_arg(&item, false, false, entry, ret.focus, opener.rect);
                bridge::open_item_menu(&mut app.pages, arg);
                app.input.press.cancel();
                app.ok_armed = false;
            }
        }
    }
}

#[cfg(test)]
mod search_action_tests {
    use super::*;
    use crate::screens::registry::SearchReq;
    use crate::search::{Item, TagHit};

    #[test]
    fn owned_search_targets_validate_retained_identity_and_use_retained_labels() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        let a = crate::catalog::register_for_test("action-a", "127.0.0.1", 1, "synthetic", "fixture");
        let b = crate::catalog::register_for_test("action-b", "127.0.0.1", 2, "synthetic", "fixture");
        let media = Item::Media(crate::catalog_fetch::PmsMovie { sid: a, rk: "same".into(), ..Default::default() });
        assert!(matches!(search_target(&media, &SearchReq::Detail { sid: a, rk: "same".into() }),
            Some(AppArg::Content(ContentArg::Detail { sid, rk })) if sid == a && rk == "same"));
        assert!(search_target(&media, &SearchReq::Detail { sid: b, rk: "same".into() }).is_none());
        assert!(search_target(&media, &SearchReq::Detail { sid: a, rk: "old".into() }).is_none());
        let person = |sid, key: &str, guid: &str| SearchReq::Person {
            sid, key: key.into(), guid: guid.into(), name: "stale name".into(), thumb: "stale thumb".into(),
        };
        for id in ["42", "0", ""] {
            let tag = Item::Tag(TagHit { sid: a, id: id.into(), tag_key: "person-guid".into(),
                name: "Current name".into(), thumb: "current-thumb".into(), ..Default::default() });
            let key = if id == "42" { "42" } else { "person-guid" };
            assert!(matches!(search_target(&tag, &person(a, key, "person-guid")),
                Some(AppArg::Content(ContentArg::Person { sid, name, thumb, .. }))
                    if sid == a && name == "Current name" && thumb == "current-thumb"));
            assert!(search_target(&tag, &person(b, key, "person-guid")).is_none());
            assert!(search_target(&tag, &person(a, "old", "person-guid")).is_none());
            assert!(search_target(&tag, &person(a, key, "old-guid")).is_none());
            assert!(search_target(&tag, &SearchReq::Detail { sid: a, rk: key.into() }).is_none());
        }
        assert!(search_target(&Item::Tag(TagHit::default()), &person(Default::default(), "", "")).is_none());
        crate::catalog::reset_servers_for_test();
    }

    /// OK on a collection hit opens the COLLECTION page — never the item detail its ratingKey would
    /// otherwise address — with the retained hit's full identity: ratingKey, section, tag id, name.
    #[test]
    fn a_collection_hit_opens_the_collection_page_with_its_retained_identity() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        let a = crate::catalog::register_for_test("coll-a", "127.0.0.1", 1, "synthetic", "fixture");
        let b = crate::catalog::register_for_test("coll-b", "127.0.0.1", 2, "synthetic", "fixture");
        let hit = Item::Collection(crate::search::CollectionHit {
            item: crate::catalog_fetch::PmsMovie { sid: a, rk: "50007".into(), sec: 1, title: "Shorts".into(),
                kind: crate::catalog_fetch::KIND_COLLECTION, ..Default::default() },
            tag: 7 });
        let req = |sid, rk: &str, tag| SearchReq::Collection { sid, rk: rk.into(), tag };
        assert!(search_target(&hit, &req(a, "50007", 7)) == Some(AppArg::Content(ContentArg::Collection(
            crate::catalog::collections::CollectionRef { sid: a, rk: "50007".into(), sec: 1, tag: 7, name: "Shorts".into() }))));
        assert!(search_target(&hit, &req(b, "50007", 7)).is_none(), "another server's key");
        assert!(search_target(&hit, &req(a, "50008", 7)).is_none(), "a stale selection");
        assert!(search_target(&hit, &SearchReq::Detail { sid: a, rk: "50007".into() }).is_none(),
            "a collection never opens as an item detail");
        // the tag-shaped fallback: no ratingKey, resolved on the page by section + tag id
        let tag = Item::Collection(crate::search::CollectionHit::from_tag(
            &TagHit { sid: a, id: "7".into(), sec: 1, name: "Shorts".into(), ..Default::default() }));
        assert!(search_target(&tag, &req(a, "", 7)) == Some(AppArg::Content(ContentArg::Collection(
            crate::catalog::collections::CollectionRef::by_tag(a, 1, 7, "Shorts")))));
        assert!(search_target(&tag, &req(a, "", 8)).is_none());
        crate::catalog::reset_servers_for_test();
    }
}

fn library_requests(app: &mut App, now: u32) {
    use crate::screens::registry::{LibraryReq, LibraryMenuArg};
    for (source, request, ret) in app.bridge.take_library_reqs() {
        let MachineId::Instance(instance) = source else { continue };
        let Some(entry) = app.pages.nav.entry_of_instance(instance) else { continue };
        if let LibraryReq::PublishShelves { target, hidden_page, at_head } = request {
            if app.pages.nav.top_page().is_some_and(|page| page.id == entry) && app.route() == AppArg::Library {
                // Apply through the store vocabulary at this boundary. The press check and commit
                // are adjacent; no queued boolean can outlive an input arm created later.
                app.bridge.browse_run(library_publication_command(
                    &app.pages, target, hidden_page, at_head));
            }
            continue;
        }
        if app.pages.nav.input_owner() != Some(InputOwner::Entry(entry)) || app.route() != AppArg::Library { continue; }
        match request {
            LibraryReq::PublishShelves { .. } => unreachable!(),
            LibraryReq::Menu { kind, anchor, target } => {
                app.pages.nav.next_style = crate::ui::containers::modal::Style::Compact;
                app.pages.request(source, NavOp::Present(AppArg::LibraryMenu(LibraryMenuArg { host: instance, target, kind, anchor })));
            }
            LibraryReq::Account => chip_activate(&mut app.pages),
            LibraryReq::BackToHome { kind } => {
                bridge::nav_tab(&mut app.pages, &mut app.bridge, HomeTab::Home,
                    Some(HomeTab::library(kind)), Some(ret));
            }
            LibraryReq::Tab(tab) => {
                bridge::nav_tab(&mut app.pages, &mut app.bridge, tab,
                    Some(HomeTab::Home), Some(ret));
            }
            LibraryReq::ItemMenu { sid, rk, from_deck } => {
                let Some((item, opener)) = app.bridge.library_selection(&app.pages, entry, ret.focus) else { continue };
                if item.sid != sid || item.rk != rk || !crate::screens::item_menu::has_actions(&item) { continue; }
                let arg = bridge::card_menu_arg(&item, from_deck, false, entry, ret.focus, opener.rect);
                bridge::open_item_menu(&mut app.pages, arg);
                app.input.press.cancel();
                app.ok_armed = false;
            }
            LibraryReq::Detail { sid, ref rk } | LibraryReq::Play { sid, ref rk, .. } => {
                let Some((mut item, _)) = app.bridge.library_selection(&app.pages, entry, ret.focus) else { continue };
                if item.sid != sid || &item.rk != rk { continue; }
                let play = matches!(request, LibraryReq::Play { .. });
                if let LibraryReq::Play { resume_ns, .. } = request { item.resume_ms = resume_ns / 1_000_000; }
                unsafe { activate_card(&mut app.player.session, &mut app.adapters.player, &item, play, HUD_LINGER_MS,
                    Some(ret), &mut app.pages, &mut app.bridge, &mut app.menu_play_await, now); }
            }
        }
    }
}

fn home_tab_available(
    directory: crate::stores::browse::DirectoryView<'_>,
    tab: HomeTab,
) -> bool {
    let kind = match tab {
        HomeTab::Movies => Some(crate::stores::browse::SecKind::Movie),
        HomeTab::Shows => Some(crate::stores::browse::SecKind::Show),
        _ => None,
    };
    kind.is_none_or(|kind| directory.tab_of_kind(kind).is_some())
}

fn library_publication_command(
    dispatcher: &crate::ui::dispatch::Dispatcher<bridge::AppHost>,
    target: crate::stores::browse::SectionAddress,
    hidden_page: bool,
    at_head: bool,
) -> crate::stores::browse::BrowseCmd {
    crate::stores::browse::BrowseCmd::Addressed { target,
        work: crate::stores::browse::LibraryWork::Hubs {
            may_publish: hidden_page || (at_head && !dispatcher.input.press.is_live()),
        },
    }
}

#[cfg(test)]
mod library_publication_tests {
    use super::*;

    fn frame(
        pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>,
        rig: &mut bridge::Bridge,
        frame_no: &mut u32,
    ) {
        let (_, report) = bridge::frame(pages, rig, nj_machine::machine::Tick {
            ms: *frame_no * 16,
            dt_us: 16_000,
        }, Vec::new());
        *frame_no += 1;
        pages.prune(&report.unmounted);
    }

    // This module drives a REAL `bridge::Bridge` (`rig`) through the production frame driver, so
    // every metadata read/write here must land in `rig`'s own `MetadataStore` — never the
    // thread-confined `test_store()` the sibling `held_feature_tests` module uses for its
    // Bridge-less screen fixtures. `land_detail_for_test`/`drain_detail_workers` below shadow the
    // file-level helpers of the same name for exactly that reason.
    fn land_detail_for_test(
        rig: &mut bridge::Bridge, sid: crate::catalog::ServerId, rk: &str, gen: u32,
        detail: Option<crate::metadata::Detail>,
    ) -> bool {
        let (state, adapter) = rig.metadata_mut().split_for_test();
        crate::metadata::land_detail_for_test(state, adapter, sid, rk, gen, detail)
    }

    /// Complete every detail fetch the rig admitted and install the landings. Deterministic: under
    /// `cfg(test)` those fetches are held rather than threaded (see
    /// `MetadataAdapter::run_held_detail_fetches_for_test`); this helper used to spin a hundred
    /// `yield_now`s hoping a real worker had finished, which a loaded CI runner did not honour.
    fn drain_detail_workers(rig: &mut bridge::Bridge) {
        rig.metadata_mut().adapter_ref().run_held_detail_fetches_for_test();
        rig.metadata_mut().pump_detail();
    }

    fn detail_with_episode(
        sid: crate::catalog::ServerId,
        rk: &str,
        title: &str,
        watched: bool,
    ) -> crate::metadata::Detail {
        crate::metadata::Detail {
            sid,
            rk: rk.into(),
            title: title.into(),
            watched,
            is_show: true,
            kind: "show".into(),
            seasons: vec![crate::metadata::Season {
                rk: "season-2".into(),
                index: 2,
                title: "Season 2".into(),
                leaf_count: 1,
                viewed_leaf_count: 0,
            }],
            episodes: vec![crate::metadata::Episode {
                rk: "episode-a".into(),
                index: 1,
                season: 2,
                title: "Episode A".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn home_tab_validation_reads_the_supplied_directory() {
        let sid = crate::catalog::ServerId::from_raw(3);
        let directory = crate::stores::browse::DirectorySnapshot::fixture(7, 0, vec![
            crate::stores::browse::SectionView {
                sid: Some(sid),
                key: 11,
                kind: crate::stores::browse::SecKind::Movie,
                row: crate::stores::browse::SrcRow {
                    section: 0,
                    title: "Movies".into(),
                    pinned: true,
                    current: true,
                    ..Default::default()
                },
            },
        ]);

        assert!(home_tab_available(directory.view(), HomeTab::Movies));
        assert!(!home_tab_available(directory.view(), HomeTab::Shows));
        assert!(home_tab_available(directory.view(), HomeTab::Home));
    }

    #[test]
    fn a_fresh_arm_at_rest_scale_still_blocks_visible_shelf_publication() {
        let mut dispatcher = crate::ui::dispatch::Dispatcher::<bridge::AppHost>::new();
        let target = crate::stores::browse::SectionAddress { epoch: 1, sid: crate::catalog::ServerId::from_raw(0), section: 1 };
        let allowed = |d: &crate::ui::dispatch::Dispatcher<bridge::AppHost>, hidden, head| {
            matches!(library_publication_command(d, target, hidden, head),
                crate::stores::browse::BrowseCmd::Addressed { work: crate::stores::browse::LibraryWork::Hubs { may_publish: true }, .. })
        };
        assert!(allowed(&dispatcher, false, true));
        dispatcher.input.press.begin(0);
        assert_eq!(dispatcher.input.press.scale(), 1.0);
        assert!(!allowed(&dispatcher, false, true));
        assert!(!allowed(&dispatcher, false, false));
        assert!(allowed(&dispatcher, true, false));
        dispatcher.input.press.cancel();
        assert!(allowed(&dispatcher, false, true));
    }

    #[test]
    fn deferred_viewstate_refresh_cannot_retarget_the_page_navigated_to_later() {
        let sid = crate::catalog::ServerId::from_raw(2);
        let target = crate::stores::viewstate::DetailRefresh {
            sid,
            rk: "origin".into(),
        };
        let origin = AppArg::Content(ContentArg::Detail { sid, rk: "origin".into() });
        let later = AppArg::Content(ContentArg::Detail { sid, rk: "later".into() });

        assert!(detail_refresh_matches(&origin, &target));
        assert!(!detail_refresh_matches(&later, &target),
            "landing after navigation must still address the Detail that emitted the write");
    }

    /// Regression for the double-fetch bug: `registry::mount` unconditionally queues
    /// `RequestDetail` for a fresh Detail page, and `DetailScreen`'s own `Enter(Fresh)` handler
    /// used to queue a SECOND one because it read `detail_request_status`/`self.detail(meta)`
    /// before the mount's own request had been admitted — so every ordinary Detail open spent
    /// two of the four in-flight admission slots on one page, and a slow server could refuse a
    /// covered page's own refresh at the limit.
    #[test]
    fn opening_a_detail_page_issues_exactly_one_detail_fetch() {
        let _guard = nj_base::testlock::serial();
        let sid = crate::catalog::ServerId::UNSET;
        let a = AppArg::Content(ContentArg::Detail { sid, rk: "detail-a".into() });
        let mut pages = crate::ui::dispatch::Dispatcher::<bridge::AppHost>::new();
        let mut rig = bridge::Bridge::for_test(|| 0);
        let mut frame_no = 0;

        let before = crate::metadata::detail_generation_for_test(rig.metadata_mut().adapter_ref());
        bridge::show_page(&mut pages, a.clone());
        frame(&mut pages, &mut rig, &mut frame_no);
        let after = crate::metadata::detail_generation_for_test(rig.metadata_mut().adapter_ref());

        // Each `RequestDetail` admission bumps the generation exactly once (`begin_detail_request`),
        // whether or not it is later superseded — so the generation delta is a direct count of how
        // many detail fetches this one open issued, even though a superseded one is consumed
        // synchronously under `cfg(test)` and never shows up as still "parked" in `held_detail`.
        assert_eq!(after - before, 1,
            "opening a fresh Detail page must issue exactly one detail fetch, not one per mount \
             plus one per Enter");

        drain_detail_workers(&mut rig);
        rig.metadata_mut().run(crate::stores::metadata::MetadataCmd::Clear);
        crate::metadata::set_current_for_test(rig.metadata_mut().state_mut(), None);
    }

    /// Reading `(sid, rk)` of each open page: what its title says, or nothing.
    fn titles(rig: &mut bridge::Bridge, rks: &[&str]) -> Vec<Option<String>> {
        let sid = crate::catalog::ServerId::UNSET;
        rks.iter().map(|rk| rig.metadata_mut().view().of(sid, rk).map(|d| d.title.clone())).collect()
    }

    fn generation(rig: &mut bridge::Bridge) -> u32 {
        crate::metadata::detail_generation_for_test(rig.metadata_mut().adapter_ref())
    }

    fn detail_arg(rk: &str) -> AppArg {
        AppArg::Content(ContentArg::Detail { sid: crate::catalog::ServerId::UNSET, rk: rk.into() })
    }

    /// Home with a detail page on it for every key, each one's item landed, and the frame counter.
    fn opened(rks: &[&str]) -> (crate::ui::dispatch::Dispatcher<bridge::AppHost>, bridge::Bridge, u32) {
        let mut pages = crate::ui::dispatch::Dispatcher::<bridge::AppHost>::new();
        pages.nav.tabs.stack.transition = Box::new(crate::ui::containers::transition::Immediate);
        let (mut rig, mut frame_no) = (bridge::Bridge::for_test(|| 0), 0);
        bridge::show_page(&mut pages, AppArg::Home);
        frame(&mut pages, &mut rig, &mut frame_no);
        for rk in rks {
            push(&mut pages, &mut rig, &mut frame_no, rk);
            land(&mut pages, &mut rig, &mut frame_no, rk);
        }
        (pages, rig, frame_no)
    }

    /// The item of the title that was opened last arrives.
    fn land(pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>, rig: &mut bridge::Bridge, frame_no: &mut u32, rk: &str) {
        let gen = generation(rig);
        assert!(land_detail_for_test(rig, crate::catalog::ServerId::UNSET, rk, gen,
            Some(detail_with_episode(crate::catalog::ServerId::UNSET, rk, rk, false))), "{rk} is open and waits for its item");
        pages.store_changed(crate::stores::StoreId::Metadata.ord(), gen);
        frame(pages, rig, frame_no);
    }

    fn push(pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>, rig: &mut bridge::Bridge, frame_no: &mut u32, rk: &str) {
        bridge::nav_push(pages, detail_arg(rk));
        frame(pages, rig, frame_no);
        assert!(pages.nav.top_page().is_some_and(|top| top.arg == detail_arg(rk)), "{rk} is open");
    }

    fn back(pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>, rig: &mut bridge::Bridge, frame_no: &mut u32) {
        let ret = pages.return_state();
        bridge::nav_pop_with_return(pages, ret);
        frame(pages, rig, frame_no);
    }

    /// Open a title over the page on top the way a playlist and *Also available* do
    /// ([`ContentReq::Present`]): a surface, and no page of the stack. Its item has landed.
    fn present(pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>, rig: &mut bridge::Bridge, frame_no: &mut u32, rk: &str) -> EntryId {
        pages.nav.next_style = crate::ui::containers::modal::Style::Opaque { snapshot: true };
        pages.request(MachineId::Nav, NavOp::Present(detail_arg(rk)));
        frame(pages, rig, frame_no);
        let surface = pages.nav.modals.top().map(|surface| (surface.entry.arg.clone(), surface.entry.id));
        let Some((_, title)) = surface.filter(|(arg, _)| *arg == detail_arg(rk)) else { panic!("{rk} is open") };
        land(pages, rig, frame_no, rk);
        title
    }

    /// The engine's key of an episode's still on the top page.
    fn episode_key(pages: &crate::ui::dispatch::Dispatcher<bridge::AppHost>, episode: &str) -> nj_machine::machine::FocusKey<u32> {
        let PageMemory::Detail(memory) = pages.return_state().memory else { panic!("a detail page") };
        nj_machine::machine::FocusKey {
            entry: pages.nav.top_page().unwrap().id,
            elem: memory.keys.iter().find_map(|key| matches!(&key.identity,
                crate::screens::registry::DetailIdentity::Episode { text: false, rk, .. } if rk == episode).then_some(key.elem)).expect("an episode"),
        }
    }

    /// Five titles deep and out again. In the frame of each Back the page below is there with its
    /// item and its focus, the one left is gone from the store, and one read goes out behind it.
    #[test]
    fn every_page_on_the_way_back_is_as_it_was_left() {
        let _guard = nj_base::testlock::serial();
        let rks = ["a", "b", "c", "d", "e"];
        let (mut pages, mut rig, mut frame_no) = opened(&[]);
        let mut keys = Vec::new();
        for rk in rks {
            push(&mut pages, &mut rig, &mut frame_no, rk);
            land(&mut pages, &mut rig, &mut frame_no, rk);
            let key = episode_key(&pages, "episode-a");
            pages.set_focus(Some(key));
            keys.push(key);
        }
        assert_eq!(titles(&mut rig, &rks), rks.map(|rk| Some(rk.to_string())), "covered pages keep theirs");
        for below in (0..rks.len() - 1).rev() {
            let before = generation(&mut rig);
            back(&mut pages, &mut rig, &mut frame_no);
            let there: Vec<_> = rks.iter().enumerate().map(|(i, rk)| (i <= below).then(|| rk.to_string())).collect();
            assert_eq!(titles(&mut rig, &rks), there, "back to {}", rks[below]);
            assert_eq!(rig.metadata_mut().view().current().map(|d| d.rk.as_str()), Some(rks[below]));
            assert_eq!(pages.focus(), Some(keys[below]), "back to {}", rks[below]);
            assert_eq!(generation(&mut rig), before + 1, "it is read again behind what it shows");
        }
        // That read fails: nothing changes. A write that covered pages heard of is on them.
        let gen = generation(&mut rig);
        assert!(!land_detail_for_test(&mut rig, crate::catalog::ServerId::UNSET, "a", gen, None));
        assert_eq!(titles(&mut rig, &["a"]), [Some("a".to_string())]);
        drain_detail_workers(&mut rig);
    }

    /// Back before the second title has answered: its answer belongs to a page that is gone.
    #[test]
    fn the_answer_of_a_page_that_was_left_reaches_no_other_page() {
        let _guard = nj_base::testlock::serial();
        let (mut pages, mut rig, mut frame_no) = opened(&["a"]);
        push(&mut pages, &mut rig, &mut frame_no, "b");
        let b = generation(&mut rig);
        back(&mut pages, &mut rig, &mut frame_no);
        assert!(!land_detail_for_test(&mut rig, crate::catalog::ServerId::UNSET, "b", b,
            Some(detail_with_episode(crate::catalog::ServerId::UNSET, "b", "b", false))));
        assert_eq!(titles(&mut rig, &["a", "b"]), [Some("a".to_string()), None]);
        assert_eq!(rig.metadata_mut().view().current().map(|d| d.rk.as_str()), Some("a"));
        // Opened once more it is read once more.
        push(&mut pages, &mut rig, &mut frame_no, "b");
        assert_eq!(generation(&mut rig), b + 2, "one read for the return to a, one for b");
        drain_detail_workers(&mut rig);
    }

    /// A page covered before it had anything to show gets its own answer where it is.
    #[test]
    fn a_covered_page_gets_its_own_answer() {
        let _guard = nj_base::testlock::serial();
        let (mut pages, mut rig, mut frame_no) = opened(&[]);
        push(&mut pages, &mut rig, &mut frame_no, "a");
        let a = generation(&mut rig);
        push(&mut pages, &mut rig, &mut frame_no, "b");
        assert!(land_detail_for_test(&mut rig, crate::catalog::ServerId::UNSET, "a", a,
            Some(detail_with_episode(crate::catalog::ServerId::UNSET, "a", "a", false))));
        assert_eq!(titles(&mut rig, &["a", "b"]), [Some("a".to_string()), None]);
        assert!(rig.metadata_mut().view().detail_loading(), "the page on top still waits for its own");
        drain_detail_workers(&mut rig);
    }

    /// The same title open twice: leaving the upper page leaves the lower one its data. Leaving both
    /// for Home, by whatever way, leaves the store empty.
    #[test]
    fn the_navigation_decides_what_the_stores_keep() {
        let _guard = nj_base::testlock::serial();
        let (mut pages, mut rig, mut frame_no) = opened(&["a", "b", "a"]);
        back(&mut pages, &mut rig, &mut frame_no);
        assert_eq!(titles(&mut rig, &["a", "b"]), ["a", "b"].map(|rk| Some(rk.to_string())));
        back(&mut pages, &mut rig, &mut frame_no);
        assert_eq!(titles(&mut rig, &["a", "b"]), [Some("a".to_string()), None]);
        push(&mut pages, &mut rig, &mut frame_no, "c");
        bridge::show_page(&mut pages, AppArg::Home);
        frame(&mut pages, &mut rig, &mut frame_no);
        frame(&mut pages, &mut rig, &mut frame_no);
        assert!(pages.nav.top_page().is_some_and(|top| top.arg == AppArg::Home));
        assert_eq!(titles(&mut rig, &["a", "b", "c"]), [None, None, None]);
        assert!(rig.metadata_mut().view().current().is_none());
        drain_detail_workers(&mut rig);
    }

    /// A title opened from a playlist lies over it and is on no stack. It has its data as long as it is
    /// there, on its way out too.
    #[test]
    fn a_title_over_a_playlist_keeps_its_data_until_it_is_gone() {
        let _guard = nj_base::testlock::serial();
        let (mut pages, mut rig, mut frame_no) = opened(&[]);
        bridge::nav_select_tab(&mut pages, AppArg::Playlists { sid: crate::catalog::ServerId::UNSET, item: None });
        frame(&mut pages, &mut rig, &mut frame_no);
        let title = present(&mut pages, &mut rig, &mut frame_no, "a");
        for _ in 0..30 { frame(&mut pages, &mut rig, &mut frame_no); }
        assert_eq!(titles(&mut rig, &["a"]), [Some("a".to_string())]);
        pages.request(MachineId::Nav, NavOp::Dismiss(title));
        frame(&mut pages, &mut rig, &mut frame_no);
        let mut closing = 0;
        while pages.nav.entry(title).is_some() {
            assert_eq!(titles(&mut rig, &["a"]), [Some("a".to_string())], "it still fades");
            closing += 1;
            assert!(closing < 200, "it never goes");
            frame(&mut pages, &mut rig, &mut frame_no);
        }
        assert!(closing > 0, "it fades");
        assert_eq!(titles(&mut rig, &["a"]), [None]);
        drain_detail_workers(&mut rig);
    }

    /// Pages over a presented title set it aside with the page below it, and enough of them take the
    /// body of both. It keeps its data all the while, and Back finds it.
    #[test]
    fn a_title_over_a_page_keeps_its_data_under_the_pages_on_top() {
        let _guard = nj_base::testlock::serial();
        let (mut pages, mut rig, mut frame_no) = opened(&["a"]);
        let title = present(&mut pages, &mut rig, &mut frame_no, "b");
        let both = ["a", "b"].map(|rk| Some(rk.to_string()));
        bridge::nav_push(&mut pages, AppArg::Content(ContentArg::Person { sid: crate::catalog::ServerId::UNSET,
            key: "p".into(), guid: "tag://p".into(), name: String::new(), thumb: String::new() }));
        frame(&mut pages, &mut rig, &mut frame_no);
        assert_eq!(titles(&mut rig, &["a", "b"]), both, "a person's page is on top");
        for i in 0..crate::ui::containers::stack::CAP { push(&mut pages, &mut rig, &mut frame_no, &format!("over-{i}")); }
        assert!(pages.nav.entry(title).is_some_and(|entry| entry.inst.is_none()), "it has no body any more");
        assert_eq!(titles(&mut rig, &["a", "b"]), both, "it has no body any more");
        while pages.nav.top_page().is_some_and(|top| top.arg != detail_arg("a")) { back(&mut pages, &mut rig, &mut frame_no); }
        frame(&mut pages, &mut rig, &mut frame_no); // the page below gets its body first, then what lies over it
        assert!(pages.nav.modals.surface(title).is_some_and(|surface| surface.entry.inst.is_some()), "it is on top again");
        assert_eq!(titles(&mut rig, &["a", "b"]), both, "it is on top again");
        assert_eq!(rig.metadata_mut().view().current().map(|d| d.rk.as_str()), Some("b"));
        drain_detail_workers(&mut rig);
    }

    /// Playback ended on an episode of another season: the page opens it there, with the focus on it.
    #[test]
    fn the_page_shows_the_episode_playback_ended_on() {
        let _guard = nj_base::testlock::serial();
        let sid = crate::catalog::ServerId::UNSET;
        let (mut pages, mut rig, mut frame_no) = opened(&["a"]);
        let show = |cur: usize| {
            let mut d = detail_with_episode(sid, "a", "a", false);
            d.seasons.push(crate::metadata::Season { rk: "season-3".into(), index: 3, title: "Season 3".into(),
                leaf_count: 1, viewed_leaf_count: 0 });
            d.cur_season = cur;
            if cur == 1 { d.episodes = vec![crate::metadata::Episode { rk: "episode-b".into(), index: 1, season: 3, ..Default::default() }]; }
            d
        };
        let gen = rig.metadata_mut().begin_detail_for_test(sid, "a");
        assert!(land_detail_for_test(&mut rig, sid, "a", gen, Some(show(0))));
        frame(&mut pages, &mut rig, &mut frame_no);
        refresh_content(&mut pages, &mut rig, crate::stores::viewstate::DetailRefresh { sid, rk: "a".into() },
            Some((3, "episode-b".into())));
        frame(&mut pages, &mut rig, &mut frame_no);
        let gen = generation(&mut rig);
        assert!(land_detail_for_test(&mut rig, sid, "a", gen, Some(show(1))));
        pages.store_changed(crate::stores::StoreId::Metadata.ord(), gen);
        frame(&mut pages, &mut rig, &mut frame_no);
        assert_eq!(rig.metadata_mut().view().of(sid, "a").map(|d| d.cur_season), Some(1));
        assert_eq!(pages.focus(), Some(episode_key(&pages, "episode-b")));
        drain_detail_workers(&mut rig);
    }
}

fn home_menu_from_deck(ret: &ReturnState<u32, PageMemory>) -> bool {
    let (Some(focus), PageMemory::Home(memory)) = (ret.focus, &ret.memory) else { return false };
    memory.items.iter().any(|key| key.elem == focus.elem && matches!(&key.identity,
        HomeItemIdentity::Item { hub: HomeHubIdentity::ContinueWatching, .. }))
}

#[allow(clippy::too_many_arguments)]
fn activate_home_item(app: &mut App, source: MachineId, entry: EntryId,
    sid: crate::catalog::ServerId, rk: &str, resume_ns: Option<i64>, ret: ReturnState<u32, PageMemory>, now: u32) {
    let snapshot = app.bridge.hubs_snapshot();
    let Some(mut item) = home_item(snapshot.view(), sid, rk).cloned() else { return };
    if let Some(resume_ns) = resume_ns { item.resume_ms = resume_ns.max(0) / 1_000_000; }
    // Home is the container's ROOT and a card press is the user acting on it, so there is nothing
    // above it to spend — `Trail::reset()` stood here and was a no-op in the only case that could
    // reach it (see `apply_item_action`'s note on `from_home`).
    let _ = (source, entry);
    unsafe { activate_card(&mut app.player.session, &mut app.adapters.player, &item, resume_ns.is_some(), HUD_LINGER_MS,
        Some(ret), &mut app.pages, &mut app.bridge, &mut app.menu_play_await, now); }
}

// (`cancel_content_navigation` and `freeze_request` stood here. The first re-checked the queued
// request's identity before withdrawing it — a route compare plus an `EntryId` plus an
// `InputOwner`; `NavStack::cancel(from)` is that test, over the entry alone, which strictly
// dominates the route term (two detail pages are one route and two entries). The second stamped
// the outgoing page's `ReturnState` onto the queued request after the fact, because `nav_req` had
// already been called and had nothing to put there; the `ret` rides the request from the start
// now, which is what `NavStack::request` captures.)

// (`capture_content_request` stood here, called from the loop just before the nav commit: it
// stamped the outgoing page's `ReturnState` onto a queued `NavReq` that had been made without
// one. `NavStack::request` captures it at the request itself, so there is no window in which a
// request exists without the state it returns to.)

/// Playback restores the retained origin, then asks that instance to reveal the played episode.
///
/// `next_held` says the player was left from "Are you still watching?" (`appkit::still_watching`):
/// the episode on screen was over and the next one held back, so the page reveals that next one,
/// and one press goes on from there.
pub(crate) fn restore_played_entry(app: &mut App, next_held: bool) {
    // **The origin entry has just been uncovered by `exit_player`'s `PopTo`**, so the page to
    // address is the top one and the `Spot` to restore is its OWN `ReturnState` — the state the
    // container captured when the Play was requested. It was `App.play_from`'s `Node::Detail`
    // spot, a copy of the same thing kept beside the tree.
    let Some(entry) = app.pages.nav.top_page() else { return };
    let AppArg::Content(ContentArg::Detail { sid, rk }) = &entry.arg else { return };
    let meta = app.bridge.metadata_view();
    let played_episode = meta.playing().filter(|p| p.sid == *sid)
        .and_then(|_| meta.now_playing())
        .filter(|n| n.is_episode && n.detail_rk == *rk);
    let next = crate::route::up_next(&app.player.session).filter(|_| next_held);
    let reveal = played_episode.map(|played| next.map_or_else(
        || (played.season, crate::route::cur_rk(&app.player.session)),
        |next| (next.season, next.rk.clone())));
    // The page's item was fetched before the playback that just ended: its resume point (the
    // Play button's offset) and watch state are the ones it was opened with. Fetch it again —
    // `run::playback_tick` does, once the stop's report has reached the server, so the answer
    // carries the position it reported. Field report: a film stopped at 38 min started again
    // from 0 on the same page's Play.
    app.refresh_detail_after_playback = Some((
        crate::stores::viewstate::DetailRefresh { sid: *sid, rk: rk.clone() }, reveal.clone()));
    let Some(instance) = entry.inst.as_ref().map(|i| i.id) else { return };
    if let Some((season, episode)) = reveal {
        emit_reveal(&mut app.pages, instance, season, episode);
    }
}

fn emit_reveal(pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>, page: nj_machine::machine::InstanceId,
    season: i64, episode: String) {
    pages.emit(MachineId::Nav, Fx::Deliver(MachineId::Instance(page),
        Delivery::Screen(ScreenEvent::App(AppMsg::DetailReveal { season, episode }))));
}

/// Read the item of the page a write or a playback changed again, and show the episode playback
/// ended on (its season and key) once it is listed. Only the page on top is read: every other one
/// reads itself when it is gone back to.
pub(crate) fn refresh_content(
    pages: &mut crate::ui::dispatch::Dispatcher<bridge::AppHost>,
    bridge: &mut bridge::Bridge,
    target: crate::stores::viewstate::DetailRefresh,
    reveal: Option<(i64, String)>,
) {
    let Some(top) = pages.nav.top_page().filter(|top| detail_refresh_matches(&top.arg, &target)) else { return };
    let instance = top.inst.as_ref().map(|i| i.id);
    bridge.metadata_run(crate::stores::metadata::MetadataCmd::RequestDetail {
        sid: target.sid,
        rk: target.rk,
        season: reveal.as_ref().map(|(season, _)| *season),
    });
    if let (Some(instance), Some((season, episode))) = (instance, reveal) {
        emit_reveal(pages, instance, season, episode);
    }
}

fn detail_refresh_matches(arg: &AppArg, target: &crate::stores::viewstate::DetailRefresh) -> bool {
    matches!(arg, AppArg::Content(ContentArg::Detail { sid, rk })
        if *sid == target.sid && *rk == target.rk)
}

/// Refuse privileged replay before any request reaches the live PlayerAdapter.
fn remove_replayed_repairs(reqs: &mut Vec<crate::screens::registry::PlayerReq>, legacy: bool, controlled: bool) -> bool {
    if !legacy && !controlled { return false; }
    let before = reqs.len();
    reqs.retain(|req| !matches!(req, crate::screens::registry::PlayerReq::RepairSandbox));
    before != reqs.len()
}

#[cfg(test)]
mod repair_replay_tests {
    use super::*;
    use crate::screens::registry::PlayerReq;
    #[test]
    fn both_replay_modes_remove_repair_before_resource_dispatch_but_keep_exit() {
        for (legacy, controlled) in [(true, false), (false, true), (true, true)] {
            let mut reqs = vec![PlayerReq::RepairSandbox, PlayerReq::Exit];
            assert!(remove_replayed_repairs(&mut reqs, legacy, controlled));
            assert_eq!(reqs, vec![PlayerReq::Exit]);
        }
        let mut live = vec![PlayerReq::RepairSandbox, PlayerReq::Exit];
        assert!(!remove_replayed_repairs(&mut live, false, false));
        assert_eq!(live, vec![PlayerReq::RepairSandbox, PlayerReq::Exit]);
    }
}

#[cfg(test)]
mod shuffle_tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn drawn() -> crate::route::Shuffle {
        crate::route::Shuffle {
            sid: crate::catalog::ServerId::UNSET,
            first: Default::default(),
            order: std::sync::Arc::from(vec!["1".to_owned()]),
        }
    }

    #[test]
    fn starting_or_opening_anything_else_drops_a_shuffle_still_drawing() {
        let play = ContentReq::Play {
            play: crate::screens::registry::PlayIntent::Movie(Default::default()),
            resume_ns: 0,
            tracks: None,
        };
        assert!(supersedes_pending_shuffle(&play));
        assert!(!supersedes_pending_shuffle(&ContentReq::PreviewStop), "an idle trailer preview is not the viewer's choice");
        assert!(!supersedes_pending_shuffle(&ContentReq::ItemMenu(Box::new(crate::screens::registry::ItemMenuArg::card(
            &Default::default(), false, nj_machine::machine::EntryId(1), None, None)))));
    }

    #[test]
    fn a_landed_shuffle_plays_only_on_the_page_that_pressed_it() {
        let (send, result) = channel();
        send.send(Some(drawn())).unwrap();
        let mut asked = false;
        let step = shuffle_step(false, || { asked = true; true }, &result);
        assert!(matches!(step, ShuffleStep::Drop), "the viewer walked away while it was drawn");
        assert!(!asked, "a dropped shuffle leaves the engine alone");
        assert!(matches!(shuffle_step(true, || true, &result), ShuffleStep::Play(s) if s.order.len() == 1));
    }

    #[test]
    fn a_shuffle_waits_for_its_draw_and_for_a_preview_to_let_go() {
        let (send, result) = channel();
        assert!(matches!(shuffle_step(true, || true, &result), ShuffleStep::Wait), "still drawing");
        send.send(Some(drawn())).unwrap();
        assert!(matches!(shuffle_step(true, || false, &result), ShuffleStep::Wait), "a preview still holds the engine");
        assert!(matches!(shuffle_step(true, || true, &result), ShuffleStep::Play(_)), "the draw outlived the wait");
    }

    #[test]
    fn a_failed_or_lost_draw_plays_nothing() {
        let (send, result) = channel();
        send.send(None).unwrap();
        assert!(matches!(shuffle_step(true, || true, &result), ShuffleStep::Drop));
        drop(send);
        let (send, result) = channel();
        drop(send);
        assert!(matches!(shuffle_step(true, || true, &result), ShuffleStep::Drop), "a worker that died sends nothing");
    }
}
