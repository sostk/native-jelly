//! Cross-source shelf merge, favourite ranking, and hub/tag/kind shelf building.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;
use crate::catalog::rendezvous_test_support::{guid, listed};
use crate::jf::models::BaseItemDto;

/// A Jellyfin search answer: title groups by type, in the order the server's groups are kept, and
/// the matching people.
fn found(titles: Vec<BaseItemDto>, people: Vec<BaseItemDto>) -> crate::jf::JfSearch {
    let groups = crate::jf::SEARCH_GROUPS.iter()
        .map(|(kind, _, _)| (*kind, titles.iter().filter(|it| it.kind == *kind).cloned().collect()))
        .collect();
    crate::jf::JfSearch { groups, people }
}

/// The drawn order is KINDS, not the order an answer lists things in: a shelf that moved under
/// the user's focus mid-word is the bug `KINDS` exists to prevent. Every matching person feeds
/// ONE shelf.
#[test]
fn hubs_map_onto_the_fixed_shelf_order_and_actor_plus_director_are_one_shelf() {
    let answer = found(
        vec![listed("Movie", 1971, "A Close Shave")],
        vec![listed("Person", 6059, "Peter Sallis"), listed("Person", 7, "Nick Park")],
    );

    let p = project_jf(&answer, ServerId::UNSET, NO_FAVS);
    assert_eq!(p[0].len(), 1, "Movies");
    assert!(p[1].is_empty() && p[2].is_empty(), "TV Shows / Episodes");
    assert_eq!(
        p[3].iter().map(|i| i.title()).collect::<Vec<_>>(),
        ["Peter Sallis", "Nick Park"],
        "actor and director are ONE shelf, in the answer's order"
    );
    assert!(p[4].is_empty(), "Collections");

    // …and the drawn order is KINDS
    let sh = merge_favs(&[Source {
        status: Status::Answered,
        items: p,
        ..Source::EMPTY
    }]);
    assert_eq!(
        sh.iter().map(|s| s.kind).collect::<Vec<_>>(),
        [Kind::Movie, Kind::Person]
    );
}

/// The same person on two SERVERS is one person. `project` folds per response, so it
/// cannot see across sources — [`merge`] is the only place both are in hand, and until it did
/// this a shared actor drew twice with a split count while `same_tag`'s own doc claimed the
/// round-robin brought them together.
#[test]
fn one_person_on_two_servers_is_one_row_after_the_merge() {
    let mk = |sid: u16, id: &str, thumb: &str, count: i64| {
        let mut p: Projection = Default::default();
        p[3].push(Item::Tag(TagHit {
            sid: ServerId::from_raw(sid),
            name: "Wallace Shawn".into(),
            tag_key: "gid-1".into(),
            id: id.into(),
            thumb: thumb.into(),
            count,
            ..Default::default()
        }));
        Source {
            status: Status::Answered,
            items: p,
            ..Source::EMPTY
        }
    };
    // Same guid, DIFFERENT local ids (they are server-local) and only one carries a face.
    let sh = merge_favs(&[mk(0, "921", "", 5), mk(1, "4471", "/t.jpg", 3)]);
    let people = &sh
        .iter()
        .find(|s| s.kind == Kind::Person)
        .expect("a Person shelf")
        .items;
    assert_eq!(people.len(), 1, "one person, not one per server");
    let Item::Tag(t) = &people[0] else {
        panic!("a person is a Tag row")
    };
    assert_eq!(t.count, 8, "their credits across both servers");
    assert_eq!(t.thumb, "/t.jpg", "the server with a face supplies it");
}

// ---- favourites RANK, and never filter (§6) --------------------------------------------
//
// The owner's direction was that the Favorite libraries switch affects the whole app, and the
// first reading of that was to REMOVE a non-favourite library's hits from Search. These grade
// the reading that shipped instead, and the four assertions are the argument for it: a
// non-favourite result is still here, it is merely later; its COUNT is untouched; a tag that
// straddles the two ranks favourite; and each server's own ranking survives the pass.

/// A media hit in a favourite library outranks one in a library switched off — **and the
/// switched-off one is still on the shelf.** Removing it would turn "I don't browse this
/// often" into "this does not exist" for a film the user owns and can play.
#[test]
fn a_non_favourite_library_is_ranked_later_and_never_removed() {
    let sid = ServerId::from_raw(0);
    let mk = |title: &str, sec: i64| {
        Item::Media(PmsMovie {
            sid,
            sec,
            title: title.into(),
            ..Default::default()
        })
    };
    let mut p: Projection = Default::default();
    // the SERVER's own order puts the non-favourite first, which is what makes this a test of
    // ranking rather than of the round robin
    p[0].push(mk("Off Shelf", 9));
    p[0].push(mk("Fav Shelf", 1));
    let sources = [Source {
        status: Status::Answered,
        items: p,
        ..Source::EMPTY
    }];
    let favs = [(sid, 1i64, true), (sid, 9i64, false)];
    let sh = merge(&sources, &favs);
    let titles: Vec<&str> = sh[0].items.iter().map(|i| i.title()).collect();
    assert_eq!(
        titles,
        vec!["Fav Shelf", "Off Shelf"],
        "the favourite is lifted and the other is still there"
    );
}

/// **Within a pass the server's own ranking survives**, because the only ranking any server
/// hands over is the order of its own list. Two favourites from one server keep their order,
/// and the round robin between servers keeps its interleave — the sort is STABLE and must not
/// become a comparison that reorders inside a group.
#[test]
fn ranking_is_stable_so_each_servers_own_order_survives_the_pass() {
    let mk = |sid: u16, title: &str, sec: i64| {
        Item::Media(PmsMovie {
            sid: ServerId::from_raw(sid),
            sec,
            title: title.into(),
            ..Default::default()
        })
    };
    // the source's OWN sid rides on each item; the store keys a slot by array position, which
    // is what the two calls below stand in for
    let src = |rows: Vec<Item>| {
        let mut p: Projection = Default::default();
        p[0] = rows;
        Source {
            status: Status::Answered,
            items: p,
            ..Source::EMPTY
        }
    };
    let a = src(vec![mk(0, "A-off", 9), mk(0, "A-fav1", 1), mk(0, "A-fav2", 1)]);
    let b = src(vec![mk(1, "B-fav", 1), mk(1, "B-off", 9)]);
    let favs = [
        (ServerId::from_raw(0), 1i64, true),
        (ServerId::from_raw(0), 9i64, false),
        (ServerId::from_raw(1), 1i64, true),
        (ServerId::from_raw(1), 9i64, false),
    ];
    let sh = merge(&[a, b], &favs);
    let titles: Vec<&str> = sh[0].items.iter().map(|i| i.title()).collect();
    // round robin gives A-off, B-fav, A-fav1, B-off, A-fav2; the stable lift keeps that order
    // inside each group
    assert_eq!(
        titles,
        vec!["B-fav", "A-fav1", "A-fav2", "A-off", "B-off"],
        "favourites first, each in the order the round robin produced them"
    );
}

/// **The cap bounds what is DRAWN, not what is COUNTED.** The fill used to `break` out the
/// moment the shelf was full, so once the favourite pass had filled it a later duplicate could
/// no longer augment an already displayed tag — a person's total silently became however many
/// the servers reported before the cap. The fold now runs to completion and the truncation is
/// last.
#[test]
fn a_duplicate_past_the_shelf_cap_still_augments_a_displayed_tags_count() {
    let sid = ServerId::from_raw(0);
    let person = |name: &str, key: &str, count: i64| {
        Item::Tag(TagHit {
            sid,
            name: name.into(),
            tag_key: key.into(),
            count,
            fav: true,
            ..Default::default()
        })
    };
    // Server A leads with our subject, so it is certainly drawn, and fills out behind it.
    let mut a: Projection = Default::default();
    a[3].push(person("Wallace Shawn", "gid-1", 5));
    for i in 1..SHELF_MAX {
        a[3].push(person(&format!("A filler {i}"), &format!("gid-a{i}"), 1));
    }
    // Server B repeats the subject as its LAST row. The merge is round robin by DEPTH, so the
    // shelf is full around depth `SHELF_MAX / 2` and this duplicate is not even LOOKED at until
    // depth `SHELF_MAX - 1` — which is the whole point: under the old `break` the fill had long
    // since stopped and this row was never folded at all.
    let mut b: Projection = Default::default();
    for i in 1..SHELF_MAX {
        b[3].push(person(&format!("B filler {i}"), &format!("gid-b{i}"), 1));
    }
    b[3].push(person("Wallace Shawn", "gid-1", 3));
    let src = |items: Projection| Source {
        status: Status::Answered,
        items,
        ..Source::EMPTY
    };
    let sh = merge(&[src(a), src(b)], NO_FAVS);
    let people = &sh
        .iter()
        .find(|s| s.kind == Kind::Person)
        .expect("a Person shelf")
        .items;
    assert_eq!(people.len(), SHELF_MAX, "the shelf is capped as it always was");
    let Item::Tag(t) = &people[0] else {
        panic!("a person is a Tag row")
    };
    assert_eq!(
        t.count, 8,
        "the fold outlived the cap: 5 + 3, not the 5 a break would have left"
    );
}

/// An unclassified row ranks as a FAVOURITE, in both directions — the server said nothing
/// about its library, or the section table has not enumerated it yet. Demoting what cannot be
/// classified would push a user's own results down the shelf on the frame the app boots, which
/// is the same trap `pms::item_pinned` documents at the same join.
#[test]
fn an_unclassified_row_ranks_as_a_favourite_rather_than_being_demoted() {
    let sid = ServerId::from_raw(0);
    let favs = [(sid, 1i64, true), (sid, 9i64, false)];
    assert!(
        section_is_fav(&favs, sid, 0),
        "the server sent no librarySectionID"
    );
    assert!(
        section_is_fav(&favs, sid, 77),
        "a library nobody has enumerated yet"
    );
    assert!(!section_is_fav(&favs, sid, 9), "…and a known Off one is not");
    assert!(
        section_is_fav(&favs, ServerId::from_raw(1), 9),
        "a section key is server-local: another server's 9 is not this one's"
    );
}

/// Sources are taken ROUND ROBIN, so a second server's best match sits second rather than
/// twenty-fifth — and a source that has not answered (pending) or cannot (failed) contributes
/// nothing at all instead of a gap.
#[test]
fn the_merge_round_robins_every_answered_source_and_skips_the_rest() {
    let sources = [
        answered(0, vec![media("ours-1"), media("ours-2"), media("ours-3")]),
        failed(),
        answered(0, vec![media("theirs-1"), media("theirs-2")]),
        Source::EMPTY, // still pending
    ];
    let sh = merge_favs(&sources);
    assert_eq!(sh.len(), 1, "an empty type draws nothing at all");
    assert_eq!(
        titles(&sh[0]),
        ["ours-1", "theirs-1", "ours-2", "theirs-2", "ours-3"]
    );
}

/// Neither a source's own list nor the merged shelf may exceed the per-shelf cap, the data layer's
/// `MAX_SHELF_ITEMS` (a `CardRow` itself animates a row of any length).
#[test]
fn a_merged_shelf_is_capped_at_the_shelf_cap() {
    let many = |p: &str| {
        (0..SHELF_MAX)
            .map(|i| media(&format!("{p}{i}")))
            .collect::<Vec<_>>()
    };
    let sh = merge_favs(&[answered(0, many("a")), answered(0, many("b"))]);
    assert_eq!(sh[0].items.len(), SHELF_MAX);
    // …and the cap falls on a ROUND boundary rather than on one source: both are represented
    assert_eq!(titles(&sh[0])[..4], ["a0", "b0", "a1", "b1"]);
}

/// The count read-out and the heading, which are the only strings this store hands the screen.
/// The two counts are different questions and a Collections shelf answers both at once: three
/// collections found ("3 results"), one of which holds twelve films ("12 items").
#[test]
fn a_person_shelf_counts_people_and_everything_else_counts_results() {
    assert_eq!(
        (Kind::Person.title(), Kind::Person.count_label(1)),
        ("Cast & Crew", "1 person".to_owned())
    );
    assert_eq!(Kind::Person.count_label(2), "2 people");
    assert_eq!(Kind::Movie.count_label(1), "1 result");
    assert_eq!(Kind::Collection.count_label(0), "0 results");

    // The OTHER count — a collection's members, "12 items", `ui::fmt::item_count` — is the UI's
    // formatter, so its half of this contrast is graded beside the screen that draws both:
    // `screens/search/tests.rs`, `a_collection_shelf_counts_results_and_its_tiles_count_items`.
    assert_eq!(Kind::Collection.count_label(3), "3 results");
}

/// **A BoxSet is a collection hit**: a KIND-4 card carrying both of a collection's ids, the
/// ratingKey the page loads and the tag id (`IndexNumber`). A film on the same answer is still an
/// ordinary card.
#[test]
fn collection_rows_become_kind_four_hits_and_other_rows_stay_ordinary_cards() {
    let sid = ServerId::from_raw(3);
    let collection = BaseItemDto {
        index_number: Some(7),
        child_count: Some(12),
        ..listed("BoxSet", 50007, "Aardman Shorts")
    };
    let answer = found(vec![collection, listed("Movie", 1971, "A Close Shave")], Vec::new());

    let p = project_jf(&answer, sid, NO_FAVS);
    let Item::Collection(hit) = &p[4][0] else { panic!("a collection row is a collection hit") };
    assert_eq!(hit.item.kind, crate::catalog_fetch::KIND_COLLECTION);
    assert_eq!((hit.item.sid, hit.item.rk.as_str(), hit.item.sec), (sid, "50007", 0));
    assert_eq!((hit.tag, hit.item.child_count), (7, 12));
    assert_eq!(hit.item.thumb, format!("/library/metadata/50007/thumb/{}-p", guid(50007)));
    assert_eq!(p[4][0].title(), "Aardman Shorts");
    // (what `hit.route()` makes of these fields -- `ContentArg::Collection(..)`, the screen
    // registry's -- is graded in `screens/search/tests.rs`, which may name the screens.)
    let Item::Media(film) = &p[0][0] else { panic!("a film stays an ordinary card") };
    assert_eq!((film.kind, film.rk.as_str()), (0, "1971"));
}
