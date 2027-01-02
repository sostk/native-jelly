//! Dedicated FF/REW taps, distinct from ordinary D-pad preview gestures.
use super::*;

pub(super) fn seek_stays_hidden(ps: &crate::route::PlaybackSession, dismissed: bool) -> bool {
    use crate::player::{self, PlaybackState};
    if !dismissed { return false; }
    let state = player::state(ps);
    state == PlaybackState::Seeking || (state == PlaybackState::Buffering
        && !player::SHARED.hls_rebuffering.load(std::sync::atomic::Ordering::Relaxed)
        && player::SHARED.seek_display_ns.load(std::sync::atomic::Ordering::Relaxed) >= 0)
}

impl PlayerScreen {
    /// The newest tap remains the viewer's position until it can safely reach the pipeline.
    pub(super) fn jump_position(&self, ps: &crate::route::PlaybackSession) -> i64 {
        self.queued_jump.unwrap_or_else(|| crate::player::intended_pos_ns(ps))
    }

    /// Background suspension saves this target into its reload, consuming the deferred request.
    pub(crate) fn take_queued_jump(&mut self) -> Option<i64> { self.queued_jump.take() }

    pub(super) fn step_queued_jump<H: AppLike>(&mut self, ps: &crate::route::PlaybackSession,
        fx: &mut Effects<'_, H>) {
        use crate::player::{self, PlaybackState};
        match player::state(ps) {
            PlaybackState::Error => { self.queued_jump = None; }
            PlaybackState::Playing if !player::seek_preroll_active() => {
                if let Some(target) = self.queued_jump.take() {
                    Self::ask(fx, PlayerReq::CommitSeek(target));
                }
            }
            _ => {}
        }
    }

    pub(super) fn drop_transport_tap(&mut self) {
        if self.transport_tap {
            self.transport_tap = false;
            self.scrub.ns = -1;
            self.scrub.disengage();
            self.scrub.commit_at = 0;
        }
    }

    /// A later jump supersedes a pending target, a scrub's or a jump queued behind a busy
    /// pipeline: the jump is what the viewer asked for last, so neither may land after it.
    pub(super) fn supersede_scrub(&mut self) {
        self.queued_jump = None;
        self.instant_press_armed = false;
        self.scrub.ns = -1;
        self.scrub.disengage();
        self.scrub.commit_at = 0;
    }

    /// Where one Skip interval on or back leads, counted from the last jump of a quick row of them.
    /// `None` while the length is unknown and for a live channel, where nothing can be sought.
    pub(super) fn jump_target(&mut self, ps: &crate::route::PlaybackSession, forward: bool, now: u32) -> Option<i64> {
        let duration = crate::player::duration_ns();
        if duration <= 0 { return None; }
        let step = input::scrub_step_ns() * if forward { 1 } else { -1 };
        let position = self.jump_position(ps);
        Some(self.seek_burst.jump(now, position, step, duration))
    }

    fn commit_jump<H: AppLike>(&mut self, ps: &crate::route::PlaybackSession,
        forward: bool, now: u32, fx: &mut Effects<'_, H>) {
        let Some(target) = self.jump_target(ps, forward, now) else { return };
        self.supersede_scrub();
        self.instant_press_armed = true;
        self.dismiss_transport();
        // A second av_seek while the first keyframe is still queued can anchor stale packets.
        // Keep only the latest destination until both the seek and paused-frame prime finish.
        if crate::player::loading(ps) || crate::player::seek_preroll_active() {
            self.queued_jump = Some(target);
        } else {
            self.queued_jump = None;
            Self::ask(fx, PlayerReq::CommitSeek(target));
        }
        self.publish();
    }

    /// **A LEFT/RIGHT under Instant D-pad seeking, on a hidden transport.** The press jumps one
    /// Skip interval at once, as a tap always has. A key held for `ui::hold::DRAG_AFTER_MS`
    /// (0.4 s, counted from the press) turns into the same drag a held
    /// direction runs on a visible transport: the transport comes up with its preview on the
    /// jump's target, each step moves it one interval, and it commits once the target has settled.
    /// Steps before that point do nothing: the jump was the whole gesture.
    fn instant_key<H: AppLike>(&mut self, ps: &crate::route::PlaybackSession, forward: bool,
        edge: Edge, held_ms: u32, now: u32, fx: &mut Effects<'_, H>) {
        match edge {
            Edge::Down => self.commit_jump(ps, forward, now, fx),
            Edge::Repeat if held_ms >= crate::ui::hold::DRAG_AFTER_MS => {
                // Only a fresh press on this screen arms one drag. A drag that has already settled
                // and committed while the key is still down (at the end of the film), or a held
                // key carried across playback replacement, must not start a drag again.
                if self.scrub.dir == 0 {
                    if !self.instant_press_armed {
                        return;
                    }
                    self.instant_press_armed = false;
                    // Start the drag where the jump left the viewer: the queued target if the
                    // pipeline has not taken it yet, the playback position otherwise.
                    // A jump the pipeline already took is where playback is: a drag that settles
                    // before it has moved anything commits nothing (`reveal`, retired by real
                    // travel). A queued one is the viewer's position still to be sought, and the
                    // drag takes it over, so it must commit when it settles.
                    let from = self.jump_position(ps);
                    let queued = self.queued_jump.is_some();
                    self.scrub.begin(now, forward);
                    self.scrub.ns = from;
                    self.scrub.reveal = !queued;
                    self.hud.nav.focus = 0;
                    self.seek_burst.reset();
                }
                self.hud.dismissed = false;
                self.key_scrub_repeat(now, held_ms);
                self.hud.extend(now, input::HUD_LINGER_MS);
                self.publish();
            }
            _ => {} // a drag commits once its target has settled (`step_settle_commit`)
        }
    }

    pub(super) fn jump_key<H: AppLike>(&mut self, ps: &crate::route::PlaybackSession,
        key: consts::Key, edge: Edge, held_ms: u32, now: u32, fx: &mut Effects<'_, H>) -> bool {
        let (forward, transport) = match key {
            consts::Key::Left { alt } => (false, alt),
            consts::Key::Right { alt } => (true, alt),
            _ => return false,
        };
        if !transport {
            if edge == Edge::Down { self.drop_transport_tap(); }
            if crate::route::instant_dpad_seeking() == crate::route::InstantDpadSeeking::On
                && !self.hud.visible_at_press {
                self.instant_key(ps, forward, edge, held_ms, now, fx);
                return true;
            }
            self.seek_burst.reset();
            return false;
        }
        if crate::player::duration_ns() <= 0 {
            self.drop_transport_tap();
            return true;
        }
        match edge {
            Edge::Down => {
                self.transport_tap = true;
                self.scrub.begin(now, forward);
                self.scrub.ns = self.jump_position(ps);
                self.scrub.reveal = true;
                self.hud.nav.focus = 0;
                if !self.hud.visible_at_press { self.hud.until = 0; self.hud.dismissed = true; }
            }
            Edge::Repeat => {
                self.transport_tap = false;
                self.queued_jump = None;
                self.seek_burst.reset();
                self.hud.dismissed = false;
                self.key_scrub_repeat(now, held_ms);
                self.hud.extend(now, input::HUD_LINGER_MS);
            }
            Edge::Up => {
                if self.transport_tap {
                    self.transport_tap = false;
                    self.commit_jump(ps, forward, now, fx);
                } // a held drag commits once its target has settled (`step_settle_commit`)
            }
        }
        self.publish();
        true
    }
}
