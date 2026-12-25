//! Live executor for Settings preference effects. The bridge's controlled-IO guard must admit
//! the effect before this entrypoint: profile capture, thread admission and persistence all live
//! here, never in a screen constructor or step.
use crate::jf::preferences::{PreferenceError, PreferenceRequest};
use crate::screens::registry::{AccountPreferenceReply, PreferenceCmd};

/// **Give every preference the app holds live its saved value**: at boot, and when a sign-in or a user
/// switch replaces the session. The only place that does.
///
/// The pattern names every field of [`Session`](crate::catalog::session::Session) and has no `..`, so
/// a new field does not compile until it is put in one of the three groups. `dev_quality` lets the
/// development override replace the saved quality.
pub(super) fn restore_saved(session: &crate::catalog::session::Session, dev_quality: bool) {
    use crate::{player, route};
    let crate::catalog::session::Session {
        // Held live as well: each has its line below.
        playback_quality: _, direct_play_mode: _, subtitle_tone: _, subtitle_size: _, subtitle_position: _,
        picture_zoom: _, subtitle_font: _, player_logo: _, next_episode_mode: _, still_watching: _,
        skip_interval: _, root_back: _, instant_dpad_seeking: _, back_hides_controls: _,
        dts_passthrough: _, truehd_passthrough: _, episode_navigation: _, audio_enhancements: _,
        // Read from the session wherever they are used.
        language: _, auto_sign_in: _, trailer_autoplay: _, cinema_mode: _, show_clock: _,
        compress_library_data: _, hold_acceleration: _,
        // Not preferences: who is signed in, and what the app remembers.
        client_id: _, account_token: _, server: _, user: _, home_users: _, sources: _, profiles: _,
        home_pins: _, recent_searches: _, last_library: _, library_sorts: _, subtitle_offsets: _,
        last_hero_blur: _, plaintext_consent: _, server_key_pins: _, native_audio_refused: _,
        extensions: _,
    } = session;
    // A legacy file with no value resolves to Original; a new file can choose Auto only through
    // route's explicit readiness gate (session::load records that decision once).
    let dev = if dev_quality { crate::dev::playback_quality_override() } else { None };
    route::restore_quality(dev.unwrap_or_else(|| session.playback_quality()));
    route::restore_direct_play_mode(session.direct_play_mode());
    route::restore_subtitle_size(session.subtitle_size());
    route::restore_subtitle_position(session.subtitle_position());
    route::restore_picture_zoom(session.picture_zoom());
    player::sub_font::restore(session.subtitle_font());
    player::title_art::restore(session.player_title());
    route::restore_next_episode_mode(session.next_episode_mode());
    route::restore_still_watching(session.still_watching());
    route::restore_skip_interval(session.skip_interval());
    route::restore_root_back(session.root_back());
    route::restore_instant_dpad_seeking(session.instant_dpad_seeking());
    route::restore_back_hides_controls(session.back_hides_controls());
    route::restore_dts_passthrough(session.dts_passthrough());
    route::restore_truehd_passthrough(session.truehd_passthrough());
    route::restore_episode_navigation(session.episode_navigation());
    player::restore_subtitle_tone(session.subtitle_tone());
    player::restore_audio_enhancements(session.audio_enhancements());
}

pub(super) fn execute(command: PreferenceCmd) {
    match command {
        PreferenceCmd::Load { reply } => {
            let Some(request) = PreferenceRequest::capture() else {
                let _ = reply.send(AccountPreferenceReply {
                    request: None, outcome: Err(PreferenceError::Unavailable),
                });
                nj_machine::idle::invalidate();
                return;
            };
            // A refused spawn drops the reply sender. The screen reports its disconnected
            // receipt as retryable without claiming that an account call ran.
            nj_base::task::spawn_small("account preferences", move || {
                let outcome = request.load();
                let _ = reply.send(AccountPreferenceReply { request: Some(request), outcome });
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::Save { request, base, update, reply } => {
            nj_base::task::spawn_small("account preferences", move || {
                let outcome = request.save(&base, update);
                let _ = reply.send(AccountPreferenceReply { request: Some(request), outcome });
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::Quality { quality, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_default_quality(quality));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::Language { language, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::catalog::session::set_language(language));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::DirectPlay { mode, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_direct_play_mode(mode));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::NextEpisode { mode, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_next_episode_mode(mode));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::StillWatching { value, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_still_watching(value));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::InstantDpadSeeking { value, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_instant_dpad_seeking(value));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::BackHidesControls { value, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_back_hides_controls(value));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::DtsPassthrough { value, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_dts_passthrough(value));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::TruehdPassthrough { value, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_truehd_passthrough(value));
                nj_machine::idle::invalidate();
            });
        }
        // A download and a root command (seconds): its own thread, never the storage worker.
        PreferenceCmd::HbrSupport { install, reply } => {
            let started = nj_base::task::spawn_small("hbr support", move || {
                let result = if install { crate::player::hbr_support::install() } else { crate::player::hbr_support::remove() };
                let _ = reply.send(result);
                nj_machine::idle::invalidate();
            });
            if !started { nj_base::eventlog::log("hbr: worker not started"); }
        }
        PreferenceCmd::EpisodeNavigation { value, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_episode_navigation(value));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::SkipInterval { interval, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_skip_interval(interval));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::RootBack { choice, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_root_back(choice));
                nj_machine::idle::invalidate();
            });
        }
        // The optimistic picks run HERE, on the main thread: the live value is published before
        // anything is persisted and the persistence rides the storage worker on its own
        // (`route::select_subtitle_size`), so there is no outer worker submission to republish.
        PreferenceCmd::SubtitleSize { size, reply } => crate::route::select_subtitle_size(size, Some(reply)),
        PreferenceCmd::SubtitleFont { font, reply } => {
            crate::player::sub_font::select(font, Some(reply))
        }
        PreferenceCmd::PlayerTitle { title, reply } => {
            crate::player::title_art::select(title, Some(reply))
        }
        PreferenceCmd::SubtitlePosition { position, reply } => {
            crate::route::select_subtitle_position(position, Some(reply))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::restore_saved;
    use crate::catalog::session::*;
    use crate::{player, route};

    /// Every preference held live takes the saved value, and a session without them puts each back to
    /// its default: nothing of one account is left for the next.
    #[test]
    fn a_restore_replaces_every_live_preference() {
        let _serial = nj_base::testlock::serial();
        struct Defaults;
        impl Drop for Defaults {
            fn drop(&mut self) {
                restore_saved(&Session::default(), false);
            }
        }
        let _defaults = Defaults;
        let live = || (
            (route::quality(), route::direct_play_mode(), route::subtitle_size(), route::subtitle_position(),
             route::picture_zoom(), player::sub_font::choice(), player::title_art::title()),
            (route::next_episode_mode(), route::still_watching(), route::skip_interval(), route::root_back(),
             route::instant_dpad_seeking(), route::back_hides_controls()),
            (route::dts_passthrough(), route::truehd_passthrough(), route::episode_navigation(),
             player::subtitle_tone(), player::audio_enhancements()),
        );
        let saved = Session {
            playback_quality: Some(PlaybackQuality::P720),
            direct_play_mode: DirectPlayMode::Disabled,
            subtitle_size: SubtitleSize::Large,
            subtitle_position: SubtitlePosition::High,
            picture_zoom: PictureZoom::Crop,
            subtitle_font: "Example.ttf".into(),
            player_logo: PlayerTitle::Large,
            next_episode_mode: NextEpisodeMode::Off,
            still_watching: StillWatching::Episodes3,
            skip_interval: SkipInterval::Seconds30,
            root_back: RootBack::Exit,
            instant_dpad_seeking: InstantDpadSeeking::On,
            back_hides_controls: BackHidesControls::On,
            dts_passthrough: DtsPassthrough::On,
            truehd_passthrough: Some(DtsPassthrough::On),
            episode_navigation: EpisodeNavigation::Off,
            subtitle_tone: SubtitleTone::DarkGrey,
            audio_enhancements: crate::catalog::AudioEnhancements { boost_dialog: true, normalize_loudness: false },
            ..Default::default()
        };
        for session in [saved, Session::default()] {
            restore_saved(&session, false);
            assert_eq!(live(), (
                (session.playback_quality(), session.direct_play_mode(), session.subtitle_size(),
                 session.subtitle_position(), session.picture_zoom(), session.subtitle_font().to_string(),
                 session.player_title()),
                (session.next_episode_mode(), session.still_watching(), session.skip_interval(),
                 session.root_back(), session.instant_dpad_seeking(), session.back_hides_controls()),
                (session.dts_passthrough(), session.truehd_passthrough(), session.episode_navigation(),
                 session.subtitle_tone(), session.audio_enhancements()),
            ));
        }
    }
}
