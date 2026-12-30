//! **A seek lands on what the demuxer read after it, whatever lies near the target.**
//!
//! In steady playback the demux thread is parked in a push with an access unit from 5 to 10 s past
//! the playhead. A seek drains the lanes, which lets that unit in, and until the thread comes round
//! to the seek it goes on reading at the old position. With skips of 10 s the old position is a few
//! seconds from the target, so a keyframe from there was taken as the landing: the pipeline was
//! anchored on it, the next units were 5 to 9 s later, and picture and sound stood still until the
//! clock had crossed the gap.
//!
//! These drive the real `pump()` and the real feed on `native_seek_pump_tests::Rig`; the rig stands
//! in for the demux thread, which reads on ([`Rig::demuxer_reads`]) until it takes the seek
//! ([`Rig::demuxer_seeks`]). `ff::late_audio_tests` has the same case with the real demuxer.

use super::native_seek_pump_tests::{reloads, Rig, TARGET_NS};
use super::*;
use crate::player::ffi_host;

const SECOND_NS: i64 = 1_000_000_000;
/// Where the demuxer lands for [`TARGET_NS`]: the keyframe at or before it.
const LANDING_NS: i64 = TARGET_NS - 2 * SECOND_NS;
/// Past the pump's stuck-seek deadline, in ms.
const STUCK_MS: u32 = 1_300;

/// The positions the pipeline was anchored on, in ms.
fn anchors() -> Vec<i64> {
    ffi_host::seek_log_for_test()
}

fn frames(rig: &mut Rig, n: usize) {
    for _ in 0..n {
        rig.frame();
    }
}

/// Seek to [`TARGET_NS`] while the demuxer still reads at `old_ns`, let the pump meet what it reads
/// there, then let the demuxer take the seek and land.
fn seek_with_old_units_at(old_ns: i64) -> Rig {
    let mut rig = Rig::new(None);
    rig.arm(TARGET_NS);
    rig.demuxer_reads(old_ns);
    frames(&mut rig, 3);
    rig.demuxer_seeks();
    rig.demuxer_reads(LANDING_NS);
    frames(&mut rig, 3);
    rig
}

#[test]
fn an_old_keyframe_9_s_before_the_target_is_not_the_landing() {
    let _serial = nj_base::testlock::serial();
    let mut rig = seek_with_old_units_at(TARGET_NS - 9 * SECOND_NS);
    assert_eq!(anchors(), vec![LANDING_NS / 1_000_000], "anchored on the keyframe read after the seek, and once");
    assert_eq!(rig.eng().seek_base_pts, LANDING_NS);
    assert!(reloads().is_empty());
}

#[test]
fn an_old_keyframe_just_past_the_target_is_not_the_landing() {
    let _serial = nj_base::testlock::serial();
    let mut rig = seek_with_old_units_at(TARGET_NS + 3 * SECOND_NS);
    assert_eq!(anchors(), vec![LANDING_NS / 1_000_000], "anchored on the keyframe read after the seek, and once");
    assert_eq!(rig.eng().seek_base_pts, LANDING_NS);
    assert!(reloads().is_empty());
}

#[test]
fn old_audio_at_the_head_of_its_lane_is_not_fed_after_the_landing() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    rig.arm(TARGET_NS);
    rig.demuxer_reads_audio(TARGET_NS - 9 * SECOND_NS);
    rig.demuxer_seeks();
    rig.demuxer_reads(LANDING_NS);
    frames(&mut rig, 3);
    assert_eq!(anchors(), vec![LANDING_NS / 1_000_000], "PRECONDITION: the video landed");
    assert_eq!(rig.eng().max_fed_audio_pts, 0, "no audio from before the seek reaches the sink");
    rig.demuxer_reads_audio(LANDING_NS);
    frames(&mut rig, 3);
    assert_eq!(rig.eng().audio_start_fp, Some(LANDING_NS), "the landing's own audio opens the lane");
}

/// The second skip is pressed before the first has landed. The first one's landing is in the lane
/// (or on its way) when the pump goes over to the newer target.
#[test]
fn a_second_seek_before_the_first_lands_does_not_take_the_first_ones_landing() {
    let _serial = nj_base::testlock::serial();
    const FIRST_NS: i64 = TARGET_NS - 10 * SECOND_NS;
    let mut rig = Rig::new(None);
    rig.arm(FIRST_NS);
    rig.demuxer_seeks();
    crate::player::request_seek(TARGET_NS);
    rig.demuxer_reads(FIRST_NS - 2 * SECOND_NS);
    frames(&mut rig, 3);
    rig.now += STUCK_MS;
    frames(&mut rig, 3);
    assert_eq!(rig.eng().seek_retries, 1, "PRECONDITION: the pump went over to the newer target");
    rig.demuxer_seeks();
    rig.demuxer_reads(LANDING_NS);
    frames(&mut rig, 3);
    assert_eq!(anchors(), vec![LANDING_NS / 1_000_000], "anchored on the newer target's own landing");
    assert!(reloads().is_empty());
}

/// The pump asks again for a seek that is only slow. The landing that then comes is that seek's.
#[test]
fn a_slow_seek_that_was_asked_again_still_lands() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    rig.arm(TARGET_NS);
    rig.demuxer_seeks();
    rig.now += STUCK_MS;
    frames(&mut rig, 1);
    assert_eq!(rig.eng().seek_retries, 1, "PRECONDITION: the seek was asked again");
    rig.demuxer_reads(LANDING_NS);
    frames(&mut rig, 3);
    assert_eq!(anchors(), vec![LANDING_NS / 1_000_000]);
    assert!(reloads().is_empty());
}

/// `av_seek_frame` fails: the demuxer is still at the old position, so nothing it reads may land,
/// and the pump asks twice more and then reloads at the target.
#[test]
fn a_seek_the_demuxer_could_not_carry_out_ends_in_the_reload() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    rig.arm(TARGET_NS);
    for _ in 0..3 {
        rig.demuxer_fails_to_seek();
        rig.demuxer_reads(TARGET_NS - 9 * SECOND_NS);
        frames(&mut rig, 3);
        rig.now += STUCK_MS;
        frames(&mut rig, 1);
    }
    assert!(anchors().is_empty(), "nothing read at the old position is a landing");
    assert_eq!(reloads(), vec![TARGET_NS], "one reload, at the target");
}

/// A resume is a seek armed before the Load's first read: the fresh lanes take its landing.
#[test]
fn a_resume_lands_on_the_first_keyframe_of_the_fresh_load() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    super::super::engine::arm_seek(TARGET_NS);
    rig.eng().rebase_pending = true;
    rig.demuxer_seeks();
    rig.demuxer_reads(LANDING_NS);
    frames(&mut rig, 3);
    assert!(!rig.eng().rebase_pending, "landed");
    assert_eq!(SHARED.pts_shift.load(Relaxed), -LANDING_NS, "the landed keyframe is the new timeline's 0");
    assert!(anchors().is_empty(), "a fresh Load needs no Seek");
    assert!(reloads().is_empty());
}
