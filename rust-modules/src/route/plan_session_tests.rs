//! Playback-session classification tests: which queue rows arm Up Next.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;

#[test]
fn a_clip_queue_row_does_not_arm_up_next() {
    let clip = crate::catalog::QueueRow {
        kind: "clip".into(),
        rk: "9".into(),
        part: "/p".into(),
        ..Default::default()
    };
    assert!(up_next_of(&clip).is_none());
}

/// A movie follows another only inside a drawn list, and then carries what its context line names.
#[test]
fn a_movie_queue_row_arms_up_next_as_a_film() {
    let movie = crate::catalog::QueueRow {
        kind: "movie".into(),
        rk: "1".into(),
        year: 2001,
        content_rating: "PG".into(),
        ..Default::default()
    };
    assert_eq!(up_next_of(&movie).and_then(|u| u.film), Some((2001, "PG".into())));
}
