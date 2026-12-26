//! **After a seek, no position from before it counts, and a stall hold does not keep a seek out.**
//!
//! The pipeline reports the picture that is on the panel (`player::sf_on_event`). Just after a seek's
//! Play that can still be the picture from before the seek. After a skip back it lay beyond all that
//! had been read, so a stall hold began at once, waited for the lanes to pass the OLD position, and
//! never ended on a film whose bitrate filled the sink first. A further skip could not end it either,
//! because the seek took the held clock for a transition in flight and waited for it for good.
//!
//! These drive the real `pump()` and the real callback on `native_seek_pump_tests::Rig`; the test
//! stands in for the demux thread and for the pipeline's position timer.

use super::native_seek_pump_tests::{reloads, Rig, TARGET_NS};
use super::*;
use crate::player::ffi_host;
use std::os::raw::c_int;

const SECOND_NS: i64 = 1_000_000_000;
const NEXT_NS: i64 = TARGET_NS + 10 * SECOND_NS;

fn frames(rig: &mut Rig, n: usize) {
    for _ in 0..n {
        rig.frame();
    }
}

/// The demux thread reads a keyframe at `ns` and 2.5 s of picture and sound from there.
fn read_from(rig: &mut Rig, ns: i64) {
    rig.land_keyframe_with_key(ns, 60, crate::aq::AU_KEY);
    let au = [0u8; 64];
    let qa = &mut **rig.eng().aq_audio.as_mut().unwrap() as *mut crate::aq::AuQueue;
    for i in 0..80 {
        crate::aq::aq_push(qa, au.as_ptr(), au.len() as c_int, ns + i * 32_000_000, 1, 2);
    }
    let end = ns + 2_500_000_000;
    SHARED.hls_video_tail_ns.store(end, Release);
    SHARED.hls_audio_tail_ns.store(end, Release);
}

/// The pipeline's position timer: the picture at `ns` is on the panel.
fn report(rig: &mut Rig, ns: i64) {
    let epoch = rig.eng().native_epoch;
    crate::player::sf_on_event(epoch, 0, ns, std::ptr::null());
}

/// Seek to `target`, land there and frame until the clock has been started.
fn seek_and_play(rig: &mut Rig, target: i64) {
    rig.arm(target);
    read_from(rig, target);
    for _ in 0..60 {
        rig.frame();
        if !rig.eng().prime_play {
            break;
        }
    }
    assert!(!rig.eng().prime_play, "PRECONDITION: the seek's Play was issued");
}

fn held(rig: &mut Rig) -> bool {
    rig.eng().direct_rebuffer_since_ms.is_some() || SHARED.hls_rebuffering.load(Relaxed)
}

/// A Direct Play film that stalls at `ns`: the last unit read is on the panel.
fn stall_at(rig: &mut Rig, ns: i64) {
    report(rig, ns);
    SHARED.hls_video_tail_ns.store(ns, Release);
    SHARED.hls_audio_tail_ns.store(ns, Release);
    frames(rig, 2);
    assert!(held(rig), "PRECONDITION: the stall holds the clock");
}

/// A seek whose first report is still the picture from before it, at `old`.
fn old_picture_after_a_seek(mode: SeekMode, old: i64) {
    let mut rig = Rig::new(None);
    crate::player::set_seek_mode(mode);
    seek_and_play(&mut rig, TARGET_NS);
    report(&mut rig, old);
    frames(&mut rig, 3);
    assert!(!held(&mut rig), "{mode:?}: the old picture is no stall");
    assert_eq!(SHARED.playpos_ns.load(Relaxed), TARGET_NS, "{mode:?}: the position stays at the target");
    assert_eq!(SHARED.frames.load(Relaxed), 0, "{mode:?}: nothing of the new timeline has been shown");

    report(&mut rig, TARGET_NS + SECOND_NS / 5);
    frames(&mut rig, 3);
    assert_eq!(SHARED.playpos_ns.load(Relaxed), TARGET_NS + SECOND_NS / 5, "{mode:?}: the new picture counts");
    assert_eq!(SHARED.frames.load(Relaxed), 1);
    assert!(!held(&mut rig), "{mode:?}: and the film plays on");
    assert!(reloads().is_empty());
}

#[test]
fn the_picture_from_before_a_seek_back_takes_no_hold() {
    let _serial = nj_base::testlock::serial();
    old_picture_after_a_seek(SeekMode::NativeSeek, TARGET_NS + 11 * SECOND_NS);
    old_picture_after_a_seek(SeekMode::Segment, TARGET_NS + 11 * SECOND_NS);
}

#[test]
fn the_picture_from_before_a_seek_forward_is_not_its_position() {
    let _serial = nj_base::testlock::serial();
    old_picture_after_a_seek(SeekMode::NativeSeek, TARGET_NS - 11 * SECOND_NS);
    old_picture_after_a_seek(SeekMode::Segment, TARGET_NS - 11 * SECOND_NS);
}

/// The landed keyframe itself is a position of the new timeline: the still of a paused seek.
#[test]
fn the_landed_picture_counts_for_a_paused_seek() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    assert!(crate::player::pause(&mut rig.pa));
    assert!(TX.begin_paused_seek());
    seek_and_play(&mut rig, TARGET_NS);
    let fed = rig.eng().seek_base_pts - 1; // fed a nanosecond early (`engine::pts_nudge_ns`)
    report(&mut rig, fed);
    frames(&mut rig, 1);
    assert_eq!(SHARED.frames.load(Relaxed), 1);
    assert_eq!(SHARED.playpos_ns.load(Relaxed), fed);
}

/// Pause and play before the first report must not move the landing the reports are measured from.
#[test]
fn a_pause_before_the_first_report_does_not_shut_the_new_timeline_out() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    seek_and_play(&mut rig, TARGET_NS);
    assert!(crate::player::pause(&mut rig.pa));
    frames(&mut rig, 2);
    assert!(crate::player::resume(&mut rig.pa));
    frames(&mut rig, 5);
    assert!(!rig.eng().prime_play, "the clock runs again");
    report(&mut rig, TARGET_NS + SECOND_NS / 5);
    frames(&mut rig, 1);
    assert_eq!(SHARED.playpos_ns.load(Relaxed), TARGET_NS + SECOND_NS / 5);
}

fn seek_during_a_stall(next: i64) {
    let mut rig = Rig::new(None);
    seek_and_play(&mut rig, TARGET_NS);
    stall_at(&mut rig, TARGET_NS + SECOND_NS);
    seek_and_play(&mut rig, next);
    assert_eq!(
        ffi_host::seek_log_for_test(),
        vec![TARGET_NS / 1_000_000, next / 1_000_000],
        "the seek was carried out and landed"
    );
    assert!(!held(&mut rig), "the hold ended with it");
    report(&mut rig, next + SECOND_NS / 5);
    frames(&mut rig, 3);
    assert_eq!(SHARED.playpos_ns.load(Relaxed), next + SECOND_NS / 5);
    assert!(!held(&mut rig));
    assert!(reloads().is_empty());
}

#[test]
fn a_seek_back_during_a_stall_hold_is_carried_out() {
    let _serial = nj_base::testlock::serial();
    seek_during_a_stall(TARGET_NS - 10 * SECOND_NS);
}

#[test]
fn a_seek_forward_during_a_stall_hold_is_carried_out() {
    let _serial = nj_base::testlock::serial();
    seek_during_a_stall(NEXT_NS);
}

/// Pause and play leave a stall hold as it is, and it ends when the lanes are full again.
#[test]
fn pause_and_play_during_a_stall_hold_leave_it_to_the_lanes() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    seek_and_play(&mut rig, TARGET_NS);
    let at = TARGET_NS + 2 * SECOND_NS;
    stall_at(&mut rig, at);
    assert!(crate::player::pause(&mut rig.pa));
    frames(&mut rig, 3);
    assert!(crate::player::resume(&mut rig.pa));
    frames(&mut rig, 3);
    assert!(held(&mut rig), "nothing has come in");
    read_from(&mut rig, at);
    frames(&mut rig, 5);
    assert!(!held(&mut rig), "the lanes are full: the film plays on");
}

/// The end of the file comes in during a hold: less than the hold waits for, and no more will come.
#[test]
fn a_stall_hold_ends_when_the_file_does() {
    let _serial = nj_base::testlock::serial();
    let mut rig = Rig::new(None);
    rig.eng().stage = Stage::Streaming;
    seek_and_play(&mut rig, TARGET_NS);
    let at = rig.eng().max_fed_video_pts;
    stall_at(&mut rig, at);
    rig.land_keyframe_with_key(at + 40_000_000, 10, crate::aq::AU_KEY);
    let eng = rig.eng();
    for q in [eng.aq_video.as_mut(), eng.aq_audio.as_mut()].into_iter().flatten() {
        crate::aq::aq_set_eof(&mut **q);
    }
    frames(&mut rig, 5);
    assert!(rig.eng().eos_pushed, "PRECONDITION: the last unit has been fed");
    assert!(!held(&mut rig), "nothing can fill the lanes any further: the rest plays");
}
