//! **How bright the app draws over an HDR picture**: the two settings, and whether they apply now.
//!
//! What a viewer sets and why is `docs/playback-settings.md`, "Brightness over HDR". The interface's
//! factor is the frame's `ui::InkGain`; the subtitles' caps their ink (`player_hud::subtitle_pen`).
//! Neither is anything but 1 without an HDR picture.
use super::picture::Range;
use crate::catalog::session::{HdrLight, HdrPart};
use std::cell::Cell;

/// The colour factor for 10, 20 ... 100 percent of the light: a colour is encoded, so the percentage
/// under the usual gamma of 2.2.
const FACTOR: [f32; 10] = [0.351, 0.481, 0.579, 0.659, 0.730, 0.793, 0.850, 0.904, 0.953, 1.0];

// The frame thread's alone: it takes the picks, draws, and watches the playback.
thread_local! {
    /// The viewer's picks, by [`HdrPart`]; boot restores them before anything plays.
    static LIGHT: [Cell<HdrLight>; 2] = Default::default();
    /// What [`Shown::observe`] last found, for the draws and the Style page.
    static ON_SCREEN: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn light(part: HdrPart) -> HdrLight {
    LIGHT.with(|l| l[part as usize].get())
}

fn set_light(part: HdrPart, light: HdrLight) {
    LIGHT.with(|l| l[part as usize].set(light));
}

/// Take the persisted picks without writing them back.
pub(crate) fn restore(saved: &crate::catalog::session::Session) {
    for part in [HdrPart::Interface, HdrPart::Subtitles] {
        set_light(part, saved.hdr_light(part));
    }
}

/// A pick: live on the next frame, then written like the caption size
/// (`route::select_subtitle_size`).
pub(crate) fn select(part: HdrPart, light: HdrLight, reply: Option<std::sync::mpsc::Sender<bool>>) {
    set_light(part, light);
    nj_machine::idle::invalidate();
    let _ = nj_base::storage_worker::submit_retained(move || {
        let saved = crate::catalog::session::update_with_outcome(|s| Some(s.with_hdr_light(part, light)))
            .is_some_and(|write| matches!(write.classify(),
                crate::catalog::session::async_persistence::CompletionOutcome::Durable(_)));
        if !saved {
            nj_base::eventlog::log("hdr light: durable write failed (live value kept for this session)");
        }
        if let Some(reply) = reply {
            let _ = reply.send(saved);
        }
        nj_machine::idle::invalidate();
    });
}

/// Is an HDR picture on the television? The Style page of the Subtitles menu offers its row while it is.
pub(crate) fn on_screen() -> bool {
    ON_SCREEN.get()
}

/// What to multiply `part`'s colours by in this frame.
pub(crate) fn gain(part: HdrPart) -> f32 {
    if on_screen() { FACTOR[usize::from(light(part).percent()) / 10 - 1] } else { 1.0 }
}

/// **The light changes when the picture does.** A stream decides with its first picture on the
/// television, and until then the last picture's answer stands: nothing flashes while a change of
/// quality or the next episode loads. Off the player's page or after a failure there is no picture.
#[derive(Default)]
pub(crate) struct Shown {
    hdr: bool,
    /// The stream that plays has decided.
    decided: bool,
}

impl Shown {
    /// Once a frame, before it draws. `player`: the player's page is on screen.
    pub(crate) fn observe(&mut self, player: bool, ps: &crate::route::PlaybackSession) {
        let playing = player && super::state(ps) != super::PlaybackState::Error;
        let changed = self.step(playing, super::seen_frame(), || super::picture::sent_range(
            *super::SHARED.picture.lock().unwrap(),
            &crate::route::stream_dovi(ps),
            &crate::route::stream_dv_decision(ps),
        ));
        if changed {
            ON_SCREEN.set(self.hdr);
            nj_base::eventlog::log(if self.hdr { "hdr light: over an HDR picture" } else { "hdr light: off" });
            nj_machine::idle::invalidate();
        }
    }

    fn step(&mut self, playing: bool, first_picture: bool, range: impl FnOnce() -> Option<Range>) -> bool {
        let was = self.hdr;
        let picture = playing && first_picture;
        if picture && !self.decided {
            self.hdr = range().is_some_and(|r| r != Range::Sdr);
        }
        self.decided = picture;
        self.hdr &= playing;
        self.hdr != was
    }
}

/// An HDR picture on screen for the length of a test, whatever the picks are left at.
#[cfg(test)]
pub(crate) struct HdrForTest;

#[cfg(test)]
impl HdrForTest {
    pub(crate) fn new() -> Self {
        ON_SCREEN.set(true);
        Self
    }
    pub(crate) fn pick(&self, part: HdrPart, percent: u64) {
        set_light(part, HdrLight::of_percent(percent));
    }
}

#[cfg(test)]
impl Drop for HdrForTest {
    fn drop(&mut self) {
        ON_SCREEN.set(false);
        restore(&crate::catalog::session::Session::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{DolbyHdrInfo, Dovi, DvDecision, DvPresentation};
    use crate::player::engine::LoadVideo;
    use crate::player::picture::{sent_range, Picture};
    use crate::player::vp9_hdr::ContainerHdr;

    /// 100 percent and SDR are exactly 1, so not a pixel moves; the rest follows the light.
    #[test]
    fn a_step_is_a_share_of_the_light_and_only_over_hdr() {
        for part in [HdrPart::Interface, HdrPart::Subtitles] {
            assert_eq!(gain(part), 1.0, "no HDR picture");
            let hdr = HdrForTest::new();
            for percent in HdrLight::LADDER.map(|l| l.percent()) {
                hdr.pick(part, percent.into());
                // light = gain ^ 2.2, so gain ^ 11 = light ^ 5
                let times = |x: f32, n: usize| [x].repeat(n).iter().product::<f32>();
                let ratio = times(gain(part), 11) / times(f32::from(percent) / 100.0, 5);
                assert!((ratio - 1.0).abs() < 0.02, "{percent} percent: {ratio}");
            }
            hdr.pick(part, 100);
            assert_eq!(gain(part), 1.0);
        }
        let hdr = HdrForTest::new();
        hdr.pick(HdrPart::Interface, 80);
        assert_ne!(gain(HdrPart::Interface), gain(HdrPart::Subtitles), "each part has its own");
    }

    /// What goes to the television decides, not what the file is.
    #[test]
    fn the_streams_that_are_drawn_over_in_another_light() {
        let sent = |trc| Some(Picture::of_container(LoadVideo::H265, 2, &[], ContainerHdr { trc, pri: 9, mc: 9, mastering: None, cll: None }));
        let dolby = Dovi { present: true, profile: 5, ..Dovi::NONE };
        let declared = DvDecision {
            capability: nj_platform::devcaps::dv::DvCapability::Supported,
            presentation: DvPresentation::Declare(DolbyHdrInfo { profile_id: 5, track_type: "single", encryption_type: "clear" }),
        };
        for (what, picture, dovi, decision, hdr) in [
            ("HDR10", sent(16), Dovi::NONE, DvDecision::NONE, true),
            ("HLG", sent(18), Dovi::NONE, DvDecision::NONE, true),
            ("Dolby Vision", sent(2), dolby, declared, true),
            ("SDR, a server's conversion of an HDR film included", sent(1), Dovi::NONE, DvDecision::NONE, false),
            ("nothing states it", None, Dovi::NONE, DvDecision::NONE, false),
        ] {
            let mut shown = Shown::default();
            shown.step(true, true, || sent_range(picture, &dovi, &decision));
            assert_eq!(shown.hdr, hdr, "{what}");
        }
    }

    /// The light moves with the picture: once, at a stream's first one, and never while it loads.
    #[test]
    fn the_light_changes_at_a_first_picture_and_not_before() {
        let mut shown = Shown::default();
        let (hdr, sdr) = (Some(Range::Hdr10), Some(Range::Sdr));
        for (what, playing, picture, range, want) in [
            ("the player opens", true, false, None, false),
            ("the film is known to be HDR, the picture is not there", true, false, hdr, false),
            ("its first picture", true, true, hdr, true),
            ("a change of quality loads", true, false, None, true),
            ("the same film again", true, true, hdr, true),
            ("the next episode is installed before the old picture goes", true, true, sdr, true),
            ("it loads", true, false, sdr, true),
            ("its first picture is SDR", true, true, sdr, false),
            ("another one loads", true, false, None, false),
            ("its first picture is HDR", true, true, hdr, true),
            ("the player closes with the picture still there", false, true, hdr, false),
            ("a new film loads", true, false, None, false),
            ("its first picture", true, true, hdr, true),
            ("it fails", false, true, hdr, false),
        ] {
            let was = shown.hdr;
            assert_eq!(shown.step(playing, picture, || range), want != was, "{what}: a frame is asked for on a change alone");
            assert_eq!(shown.hdr, want, "{what}");
        }
    }

    /// A pick is live at once and stored behind it.
    #[test]
    fn a_pick_is_live_at_once_and_durable_later() {
        let _serial = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("hdr-light");
        let _hdr = HdrForTest::new();
        for (part, percent) in [(HdrPart::Interface, 70), (HdrPart::Subtitles, 20)] {
            let (tx, rx) = std::sync::mpsc::channel();
            select(part, HdrLight::of_percent(percent), Some(tx));
            assert_eq!(u64::from(light(part).percent()), percent);
            assert!(rx.recv_timeout(std::time::Duration::from_secs(10)).expect("an answer"));
        }
        let saved = crate::catalog::session::load();
        assert_eq!((saved.hdr_interface_light.percent(), saved.hdr_subtitle_light.percent()), (70, 20));
    }
}
