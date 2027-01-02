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
        PreferenceCmd::RemoteControl { mode, reply } => {
            let _ = nj_base::storage_worker::submit_retained(move || {
                let _ = reply.send(save_remote_control(mode));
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

/// Blocking, on the storage worker: whether the choice is durable. The loop reads it from the session's
/// cache on every frame (`app::remote_control`), so there is no live copy to publish.
fn save_remote_control(mode: crate::catalog::session::RemoteControlMode) -> bool {
    use crate::catalog::session::{async_persistence::CompletionOutcome, update_with_outcome};
    update_with_outcome(|s| { let mut next = s.clone(); next.remote_control = mode; Some(next) })
        .is_some_and(|write| matches!(write.classify(), CompletionOutcome::Durable(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::session::{peek, RemoteControlMode, TempSession};

    /// The pick is what the loop's next frame reads.
    #[test]
    fn a_saved_remote_control_choice_applies_at_once() {
        let _serial = nj_base::testlock::serial();
        let _session = TempSession::new("remote-control-choice");
        for mode in [RemoteControlMode::Always, RemoteControlMode::WhileOpen, RemoteControlMode::Off] {
            let (reply, saved) = std::sync::mpsc::channel();
            execute(PreferenceCmd::RemoteControl { mode, reply });
            nj_base::storage_worker::drain_for_test();
            assert_eq!(saved.try_recv(), Ok(true));
            assert_eq!(peek().remote_control, mode);
        }
    }
}
