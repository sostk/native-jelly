//! Live executor for Settings preference effects. The bridge's controlled-IO guard must admit
//! the effect before this entrypoint: profile capture, thread admission and persistence all live
//! here, never in a screen constructor or step.
use crate::jf::preferences::{PreferenceError, PreferenceRequest};
use crate::screens::registry::{AccountPreferenceReply, PreferenceCmd};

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
        PreferenceCmd::AudioRoute { row, route, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_audio_route(row, route));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::Eac3Rate { rate, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_eac3_rate(rate));
                nj_machine::idle::invalidate();
            });
        }
        PreferenceCmd::EarcRates { rates, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(crate::route::set_earc_rates(rates));
                nj_machine::idle::invalidate();
            });
        }
        // A download and a root command (seconds): its own thread, never the storage worker.
        PreferenceCmd::HbrSupport { install, reply } => {
            let started = nj_base::task::spawn_small("hbr support", move || {
                let result = if install { crate::player::hbr_support::install() } else { crate::player::hbr_support::remove() };
                // The HBR Plugin is one of the TV abilities the audio routes need.
                nj_platform::devcaps::note_liblxa(crate::player::es_carrier::liblxa_detected(), crate::player::es_carrier::hbr_available());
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
