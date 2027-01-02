//! A command from another Jellyfin client (`app::remote_control`), on the page that answers the
//! same presses on the television's own remote.
use super::*;
use crate::appkit::track_menu;
use crate::jf::remote_control::Command;

impl PlayerScreen {
    /// What `command` asks of the loop, `None` when it asks nothing of it. Whatever it is, the
    /// transport comes up for a moment, so that somebody in front of the television sees what
    /// happened.
    ///
    /// Two things on screen come before the playback, as they do for a key. A failure read-out owns
    /// the frame, and nothing but leaving is done under it. "Are you still watching?" holds the next
    /// episode back: any command is a sign of life, and the one for the next episode is its answer.
    pub(crate) fn remote_command(&mut self, ps: &crate::route::PlaybackSession, meta: crate::metadata::MetadataView<'_>,
        command: Command, now: u32) -> Option<PlayerReq> {
        let stays = command != Command::Stop;
        if stays && player_hud::transport_hidden(ps) {
            return None;
        }
        self.still_watching.touched(now);
        // A seek or a scrub that has not landed is one in the item playing now, not in the next.
        if command == Command::Next {
            self.supersede_scrub();
        }
        if stays && self.still_watching.asking() {
            return (command == Command::Next).then_some(PlayerReq::PlayUpNext);
        }
        if !matches!(command, Command::Rewind | Command::FastForward) {
            self.seek_burst.reset();
        }
        self.hud.dismissed = false;
        self.hud.extend(now, input::HUD_LINGER_MS);
        let request = match command {
            // `app::remote_control` starts it, whatever page is on top.
            Command::Play(_) => None,
            Command::Pause => Some(PlayerReq::Transport(Some(false))),
            Command::Resume => Some(PlayerReq::Transport(Some(true))),
            Command::Toggle => Some(PlayerReq::Transport(None)),
            Command::Stop => Some(PlayerReq::Exit),
            // While its tile is up, the next episode is what the tile starts: the one playing counts
            // as finished then.
            Command::Next if matches!(self.slot, ControlSlot::UpNext(_)) => Some(PlayerReq::PlayUpNext),
            Command::Next => Some(PlayerReq::Step { forward: true }),
            Command::Previous => {
                self.supersede_scrub();
                Some(PlayerReq::Step { forward: false })
            }
            Command::Rewind | Command::FastForward => {
                if let Some(target) = self.jump_target(ps, command == Command::FastForward, now) {
                    self.seek_soon(target);
                }
                None
            }
            Command::Seek(target) => {
                let duration = crate::player::duration_ns();
                if duration > 0 {
                    self.seek_soon(Scrub::clamp_target(target, duration));
                }
                None
            }
            Command::Audio(id) => track_menu::audio_track_commit(ps, meta, id).map(PlayerReq::CommitTrack),
            Command::Subtitle(id) => track_menu::subtitle_track_commit(ps, meta, id).map(PlayerReq::CommitTrack),
        };
        self.publish();
        nj_machine::idle::invalidate();
        request
    }

    /// Seek there as soon as the pipeline can take a seek: with the next `Tick`, or after the one it
    /// is busy with (`step_queued_jump`). A paused film stays paused.
    fn seek_soon(&mut self, target: i64) {
        self.supersede_scrub();
        self.queued_jump = Some(target);
    }
}

#[cfg(test)]
mod tests {
    use super::super::scrub_ownership_tests::{seeks, tick, Fixture};
    use super::*;
    use crate::catalog::session::{SkipInterval, StillWatching};
    use crate::player::{self, PlaybackState};
    use crate::route::PlaybackSession;

    const S: i64 = 1_000_000_000;

    struct Rig {
        page: PlayerScreen,
        ps: PlaybackSession,
        store: crate::stores::metadata::MetadataStore,
    }

    impl Rig {
        fn new() -> Self {
            Self { page: PlayerScreen::new(EntryId(9)), ps: PlaybackSession::IDLE, store: Default::default() }
        }
        fn ask(&mut self, command: Command, now: u32) -> Option<PlayerReq> {
            self.page.remote_command(&self.ps, self.store.view(), command, now)
        }
    }

    #[test]
    fn a_command_asks_what_the_key_for_it_asks_and_brings_the_transport_up() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(false);
        for (command, request) in [
            (Command::Pause, Some(PlayerReq::Transport(Some(false)))),
            (Command::Resume, Some(PlayerReq::Transport(Some(true)))),
            (Command::Toggle, Some(PlayerReq::Transport(None))),
            (Command::Next, Some(PlayerReq::Step { forward: true })),
            (Command::Previous, Some(PlayerReq::Step { forward: false })),
            (Command::Audio(3), None),
            (Command::Subtitle(3), None),
        ] {
            let mut rig = Rig::new();
            rig.page.hud.dismissed = true;
            assert!(!rig.page.hud_up(&rig.ps, 1_000));
            assert_eq!(rig.ask(command.clone(), 1_000), request, "{command:?}");
            assert!(rig.page.hud_up(&rig.ps, 1_000) && !rig.page.hud_up(&rig.ps, 1_000 + input::HUD_LINGER_MS), "{command:?}");
        }
        assert_eq!(Rig::new().ask(Command::Stop, 1_000), Some(PlayerReq::Exit));
    }

    #[test]
    fn jumps_use_the_apps_own_step_and_a_seek_goes_where_it_was_sent() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(true); // 100 s long, at 0, paused
        let _i = player_hud::SkipIntervalGuard::set(SkipInterval::Seconds10);
        let mut rig = Rig::new();
        for (command, at, target) in [
            (Command::FastForward, 1_000, 10 * S),
            (Command::FastForward, 1_300, 20 * S), // counted from the last one, which may not have landed
            (Command::Rewind, 1_600, 10 * S),
            (Command::Seek(42 * S), 1_900, 42 * S),
            (Command::Seek(4_000 * S), 2_200, 97 * S), // never into the last three seconds
        ] {
            assert_eq!(rig.ask(command.clone(), at), None);
            // CommitSeek keeps the paused film paused
            assert_eq!(seeks(tick(&mut rig.page, at + 16).1), vec![PlayerReq::CommitSeek(target)], "{command:?}");
            assert!(seeks(tick(&mut rig.page, at + 32).1).is_empty());
        }
        // a jump after a seek starts from where the playback is, not from the jumps before it
        assert_eq!(rig.ask(Command::FastForward, 2_300), None);
        assert_eq!(seeks(tick(&mut rig.page, 2_316).1), vec![PlayerReq::CommitSeek(10 * S)]);
    }

    #[test]
    fn a_seek_waits_for_the_one_the_pipeline_is_busy_with_and_the_last_one_counts() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(false);
        let mut rig = Rig::new();
        // over a preview somebody left on the bar
        rig.page.scrub.ns = 5 * S;
        rig.page.scrub.commit_at = 1_010;
        player::swap_state_for_test(PlaybackState::Seeking);
        assert_eq!(rig.ask(Command::Seek(30 * S), 1_000), None);
        assert!(seeks(tick(&mut rig.page, 1_016).1).is_empty());
        assert_eq!(rig.ask(Command::Seek(60 * S), 1_020), None);
        player::swap_state_for_test(PlaybackState::Playing);
        assert_eq!(seeks(tick(&mut rig.page, 1_032).1), vec![PlayerReq::CommitSeek(60 * S)]);
    }

    #[test]
    fn nothing_can_be_sought_without_a_length() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(false);
        player::SHARED.duration_ns.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut rig = Rig::new();
        for command in [Command::Seek(30 * S), Command::FastForward, Command::Rewind] {
            assert_eq!(rig.ask(command.clone(), 1_000), None);
            assert!(seeks(tick(&mut rig.page, 1_016).1).is_empty(), "{command:?}");
        }
    }

    #[test]
    fn under_a_failure_only_leaving_is_done() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(false);
        player::swap_state_for_test(PlaybackState::Error);
        for command in [Command::Resume, Command::Next, Command::FastForward, Command::Seek(S)] {
            assert_eq!(Rig::new().ask(command.clone(), 1_000), None, "{command:?}");
        }
        assert_eq!(Rig::new().ask(Command::Stop, 1_000), Some(PlayerReq::Exit));
    }

    /// "Are you still watching?" is answered by Next and by Stop; anything else starts its wait again.
    #[test]
    fn the_open_question_is_answered_or_waits_again() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(false);
        let mut rig = Rig::new();
        assert!(rig.page.still_watching.hold(StillWatching::Episodes2, 0, 60 * 60_000 * 3));
        let _ = tick(&mut rig.page, 1_000); // the card goes up
        let wait = crate::appkit::still_watching::ANSWER_MS;
        assert_eq!(rig.ask(Command::Pause, 900 + wait), None);
        assert!(!rig.page.still_watching.unanswered(1_000 + wait) && rig.page.still_watching.unanswered(900 + 2 * wait));
        assert_eq!(rig.ask(Command::Next, 1_000 + wait), Some(PlayerReq::PlayUpNext));
        assert_eq!(rig.ask(Command::Stop, 1_000 + wait), Some(PlayerReq::Exit));
    }

    /// While the credits offer the next episode, Next takes the offer, which counts this one as finished.
    #[test]
    fn next_takes_the_offer_of_the_next_episode() {
        let _g = nj_base::testlock::serial();
        let _f = Fixture::new(false);
        let mut rig = Rig::new();
        let credits = crate::metadata::Marker { kind: crate::metadata::MarkerKind::Credits, start_ms: 80_000, end_ms: 100_000, final_seg: true };
        rig.page.slot = player_hud::slot_for(Some(credits), true, crate::route::NextEpisodeMode::Countdown);
        assert!(matches!(rig.page.slot, ControlSlot::UpNext(_)), "premise");
        player::swap_state_for_test(PlaybackState::Seeking);
        assert_eq!(rig.ask(Command::Seek(30 * S), 900), None);
        assert_eq!(rig.ask(Command::Next, 1_000), Some(PlayerReq::PlayUpNext));
        assert_eq!(rig.page.take_queued_jump(), None, "a seek still waiting does not reach the next episode");
        assert_eq!(rig.ask(Command::Previous, 1_000), Some(PlayerReq::Step { forward: false }));
    }
}
