//! Worker request/response plumbing: addressed requests, endpoint outcomes, retry backoff,
//! and landing arrival handling.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;
use super::test_support::land;

#[test]
fn request_addresses_do_not_alias_across_sources_or_profile_resets() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    crate::catalog::reset_servers_for_test();
    let a_sid = crate::catalog::register_for_test("request-a", "a.invalid", 32400, "test", "cid");
    let b_sid = crate::catalog::register_for_test("request-b", "b.invalid", 32400, "test", "cid");
    let ca = crate::catalog::client_for(a_sid).unwrap();
    let cb = crate::catalog::client_for(b_sid).unwrap();
    let mut first = Src::new(a_sid, String::new());
    let mut second = Src::new(b_sid, String::new());
    let mint = || o.adapter.next_request.fetch_add(1, Ordering::Relaxed);
    let mut held = None;
    kick_with(o.state.hub_gen, &o.adapter, &mut first, |request| { held = Some(request); true });
    let a = held.unwrap().seq;
    kick_with(o.state.hub_gen, &o.adapter, &mut first, |_| panic!("an in-flight source must not invoke the adapter again"));
    assert!(first.begin_request(ca, 1, || panic!("single flight must not mint again")).is_none());
    let b = second.begin_request(cb, 1, mint).unwrap().seq;
    first.fetching = false; // the prior attempt completed
    let retry = first.begin_request(ca, 1, mint).unwrap().seq;
    reset(&mut o.state, &o.adapter);
    let next_profile = Src::new(a_sid, String::new()).begin_request(ca, 2, mint).unwrap().seq;
    let mut ids = vec![a, b, retry, next_profile];
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 4);
    crate::catalog::reset_servers_for_test();
}

#[test]
fn endpoint_outcomes_cover_missing_client_refusal_and_failed_arrival() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    crate::catalog::reset_servers_for_test();
    reset(&mut o.state, &o.adapter);
    let mut missing = Src::new(sid(0), String::new());
    assert_eq!(kick_with(o.state.hub_gen, &o.adapter, &mut missing, |_| panic!("missing client cannot spawn")).unwrap().sid, sid(0));
    assert_eq!(missing.state, HubState::Failed);
    assert_eq!(missing.retry_s, RETRY_MIN_S);

    let id = crate::catalog::register_for_test("endpoint-hub", "127.0.0.1", 9, "synthetic", "cid");
    let mut s = Src::new(id, String::new());
    assert_eq!(kick_with(o.state.hub_gen, &o.adapter, &mut s, |_| false).unwrap().sid, id);
    assert!(!s.fetching);
    assert_eq!(s.retry_s, RETRY_MIN_S);
    seed(&mut o.state, vec![s]);
    land(&o.state, &o.adapter, id.raw(), None);
    let result = take_landings(&o.adapter).pop().unwrap();
    let outcome = super::land(&mut o.state, &o.adapter, &result);
    assert_eq!(outcome.endpoints.iter().map(|r| r.sid).collect::<Vec<_>>(), [id]);
    assert_eq!(o.state.srcs[0].retry_n, 2);
    reset(&mut o.state, &o.adapter);
    crate::catalog::reset_servers_for_test();
}

#[test]
fn a_prepared_request_keeps_its_original_context_without_running_an_adapter() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    crate::catalog::reset_servers_for_test();
    let sid = crate::catalog::register_for_test("request", "old.invalid", 32400, "old", "cid");
    let client = crate::catalog::client_for(sid).unwrap();
    let token_gen = client.token_gen();
    let mut source = Src::new(sid, String::new());
    source.last = Some(build_test(2));
    source.state = HubState::Failed;
    source.retry_n = 3;
    source.retry_s = 8.0;
    let generation = o.state.hub_gen;
    let request = source.begin_request(client, generation, || 23).unwrap();
    assert!(source.fetching);
    assert_eq!(source.state, HubState::Loading);
    assert_eq!(source.retry_s, 0.0);
    assert_eq!(source.retry_n, 3, "admission is not a successful fetch");
    assert_eq!(source.last.as_ref().unwrap().shelves[0].items.len(), 2);
    assert_eq!(source.seq, 23);
    client.set_token("new");
    assert_eq!(crate::catalog::register_for_test("request", "new.invalid", 32400, "new", "cid"), sid);
    reset(&mut o.state, &o.adapter); // a different account epoch must not retag the request already handed out
    assert_ne!(o.state.hub_gen, generation);
    let result = request.complete(None);
    assert_eq!((result.gen, result.seq, result.sid, result.token_gen), (generation, 23, sid, token_gen));
    assert!(std::ptr::eq(result.client.unwrap().resource, client));
    assert!(result.build.is_none(), "a failed request is not an empty success");
    crate::catalog::reset_servers_for_test();
}

#[test]
fn addressed_arrivals_and_retry_ticks_do_not_drain_the_mailbox() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Ready, Some(build_test(2)))]);
    land(&o.state, &o.adapter, 0, None);
    let failed = take_landings(&o.adapter).pop().unwrap();
    land(&o.state, &o.adapter, 0, Some(build_test(5)));
    let _outcome = apply_landing(&mut o.state, &o.adapter, &failed);
    assert_eq!(hub_len(&o.state, 0), 2, "a failure retains the last successful catalog");
    assert_eq!(hub_state(&o.state), HubState::Failed);
    assert_eq!(o.state.srcs[0].retry_s, RETRY_MIN_S, "delivery spends no retry time");
    let _outcome = tick(&mut o.state, &o.adapter, 0.5);
    assert_eq!(o.state.srcs[0].retry_s, RETRY_MIN_S - 0.5);
    assert_eq!(hub_len(&o.state, 0), 2, "the tick cannot consume the later success");
    let success = take_landings(&o.adapter).pop().unwrap();
    let _outcome = apply_landing(&mut o.state, &o.adapter, &success);
    assert_eq!(hub_len(&o.state, 0), 5);
    assert_eq!(hub_state(&o.state), HubState::Ready);
    reset(&mut o.state, &o.adapter);
}

#[test]
fn a_captured_batch_does_not_consume_later_worker_arrivals() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Ready, Some(build_test(2)))]);
    land(&o.state, &o.adapter, 0, Some(build_test(3)));
    let batch = take_landings(&o.adapter);
    assert_eq!(batch.len(), 1);
    assert!(take_landings(&o.adapter).is_empty(), "a drain transfers ownership once");
    assert_eq!(hub_len(&o.state, 0), 2, "capture alone must not apply an arrival");

    // The next worker can post while the captured batch is being observed. Applying that
    // batch must neither hold the mailbox lock nor silently pick up this later arrival.
    land(&o.state, &o.adapter, 0, Some(build_test(5)));
    let _outcome = pump_with_landings(&mut o.state, &o.adapter, 0.0, || batch);
    assert_eq!(hub_len(&o.state, 0), 3);
    let _outcome = pump_with_landings(&mut o.state, &o.adapter, 0.0, Vec::new);
    assert_eq!(hub_len(&o.state, 0), 3, "an empty supplied batch does not drain live work");
    pump(&mut o.state, &o.adapter, 0.0);
    assert_eq!(hub_len(&o.state, 0), 5, "the later arrival belongs to the next live drain");
    let generation = o.state.catalog_gen;
    pump(&mut o.state, &o.adapter, 0.0);
    assert_eq!(o.state.catalog_gen, generation, "an arrival is not applied twice");
    reset(&mut o.state, &o.adapter);
}

#[test]
fn a_captured_batch_is_still_rejected_after_an_identity_reset() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Ready, Some(build_test(2)))]);
    land(&o.state, &o.adapter, 0, Some(build_test(9)));
    let batch = take_landings(&o.adapter);
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Ready, Some(build_test(3)))]);
    let _outcome = pump_with_landings(&mut o.state, &o.adapter, 0.0, || batch);
    assert_eq!(hub_len(&o.state, 0), 3);
    assert_eq!(hub_state(&o.state), HubState::Ready);
    reset(&mut o.state, &o.adapter);
}

#[test]
fn a_same_slot_repoint_drops_the_old_flight_and_rearms_home() {
    let _g = nj_base::testlock::serial();
    crate::catalog::reset_servers_for_test();
    let sid = crate::catalog::register_for_test("home-life", "10.0.0.1", 32400, "old", "cid");
    let old = crate::catalog::client_for(sid).unwrap();
    let old_gen = old.token_gen();
    let mut s = Src::new(sid, String::new());
    s.state = HubState::Ready;
    s.fetching = true;
    s.last = Some(build_test(2));
    assert_eq!(
        crate::catalog::register_for_test("home-life", "10.0.0.2", 32400, "new", "cid"),
        sid
    );

    assert!(refresh_src_lifecycle(&mut s));
    assert_eq!(s.state, HubState::Loading);
    assert!(!s.fetching);
    assert!(
        s.last.is_some(),
        "old shelves remain until the fresh lifecycle answers"
    );
    assert!(!crate::catalog::client_for(sid)
        .is_some_and(|now| { std::ptr::eq(now, old) && now.token_gen() == old_gen }));
    crate::catalog::reset_servers_for_test();
}

/// The bug the fetch state machine exists for: a failed fetch used to commit an EMPTY catalog,
/// so one unreachable moment blanked a populated Home for good. A failure must leave every one
/// of the three statics exactly as it found them.
#[test]
fn a_failed_landing_never_blanks_a_populated_home() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Ready, Some(build_test(3)))]);
    assert_eq!(hub_count(&o.state), 1);
    assert_eq!(hub_len(&o.state, 0), 3);

    land(&o.state, &o.adapter, 0, None);
    pump(&mut o.state, &o.adapter, 0.0);

    assert_eq!(
        hub_state(&o.state),
        HubState::Failed,
        "the failure must be distinguishable"
    );
    assert_eq!(hub_count(&o.state), 1, "the shelves survive a failed refetch");
    assert_eq!(hub_len(&o.state, 0), 3);
    assert!(
        o.state.srcs[0].retry_s > 0.0,
        "and the next attempt is armed"
    );
    reset(&mut o.state, &o.adapter);
}

/// A landing that carries a build commits it, and a success retires that source's backoff so
/// its next failure starts at the bottom of the ladder instead of inheriting a 30s wait.
#[test]
fn a_successful_landing_commits_and_retires_the_backoff() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Loading, None)]);
    {
        landed_fail(&mut o.state.srcs[0]);
        landed_fail(&mut o.state.srcs[0]);
    }
    assert_eq!(hub_state(&o.state), HubState::Failed);

    land(&o.state, &o.adapter, 0, Some(build_test(2)));
    pump(&mut o.state, &o.adapter, 0.0);

    assert_eq!(hub_state(&o.state), HubState::Ready);
    assert_eq!(hub_len(&o.state, 0), 2);
    assert_eq!(o.state.srcs[0].retry_n, 0);
    assert_eq!(o.state.srcs[0].retry_s, 0.0);
    reset(&mut o.state, &o.adapter);
}

/// An answer of "nothing" is an ANSWER: it must land as Ready (Home's empty state), not as a
/// failure, or the screen would apologise for a server that is simply empty — and retry it
/// forever.
#[test]
fn a_server_with_no_hubs_is_ready_and_empty_not_failed() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    seed(&mut o.state, vec![src(0, "", HubState::Loading, None)]);
    land(&o.state, &o.adapter, 0, Some(SourceBuild::default()));
    pump(&mut o.state, &o.adapter, 0.0);
    assert_eq!(hub_state(&o.state), HubState::Ready);
    assert_eq!(hub_count(&o.state), 0);
    reset(&mut o.state, &o.adapter);
}

/// The countdown is real time (seconds of `dt`), not frames like `browse.rs`'s — a device
/// that drops to 30fps must still retry on the same wall clock. NB `retry_due` keeps
/// reporting due once it is spent; what makes an attempt happen only once is `kick`
/// re-latching that source's single flight, not this.
#[test]
fn the_retry_countdown_fires_when_the_backoff_elapses() {
    let mut s = src(0, "", HubState::Loading, None);
    landed_fail(&mut s); // arms RETRY_MIN_S
    for _ in 0..3 {
        assert!(
            !retry_due(&mut s, 0.5),
            "0.5s at a time must not fire before the 2s wait is spent"
        );
    }
    assert!(retry_due(&mut s, 0.5), "the fourth half-second spends it");
}

/// A retry still in flight when the account changes must not commit the PREVIOUS identity's
/// hubs over the new one's: its landing carries the old generation and is dropped whole —
/// neither committed nor blamed on the current fetch. The same drop catches a SUPERSEDED
/// attempt at the same source within one generation, which is what the per-source seq is for:
/// an authoritative fetch releases every single-flight latch, so without it the worker that
/// call abandoned could still land on top of the one that replaced it.
#[test]
fn a_stale_or_superseded_landing_is_dropped_whole() {
    let _g = nj_base::testlock::serial();
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    let stale = o.state.hub_gen;
    reset(&mut o.state, &o.adapter); // the identity change
    seed(&mut o.state, vec![src(0, "", HubState::Ready, Some(build_test(2)))]); // …and the new identity's catalog
    let s0 = sid(0);
    let cur = o.state.hub_gen;
    {
        let mut r = o.adapter.results.lock().unwrap_or_else(|e| e.into_inner());
        r.push(Landing {
            gen: stale,
            seq: 0,
            sid: s0,
            client: None,
            token_gen: 0,
            build: Some(build_test(9)),
        });
        r.push(Landing {
            gen: cur,
            seq: 99,
            sid: s0,
            client: None,
            token_gen: 0,
            build: Some(build_test(7)),
        });
    }
    pump(&mut o.state, &o.adapter, 0.0);
    assert_eq!(hub_len(&o.state, 0), 2, "neither may replace the current catalog");
    assert_eq!(
        hub_state(&o.state),
        HubState::Ready,
        "nor be counted as a failure of the current one"
    );
    reset(&mut o.state, &o.adapter);
}

fn shelf_row(id: &str, key: &str) -> Shelf {
    Shelf { title: id.into(), hub_id: id.into(), key: key.into(),
        items: vec![PmsMovie { title: "item".into(), ..Default::default() }] }
}

/// Home as a server with these shelves answers it; a name after `!` is one whose request failed.
fn answered(names: &[&str]) -> SourceBuild {
    let mut b = SourceBuild::default();
    for (at, name) in names.iter().enumerate() {
        match name.strip_prefix('!') {
            Some(name) => b.unanswered.push(crate::jf::Unanswered { at, identifier: "home".into(), key: name.into() }),
            None => b.shelves.push(shelf_row("home", name)),
        }
    }
    b
}

fn shelf_keys(s: &Src) -> Vec<&str> {
    s.last.iter().flat_map(|b| b.shelves.iter().map(|h| h.key.as_str())).collect()
}

/// Seen on the TV: a Home refresh whose `/LiveTv/Channels` side request failed landed without the
/// On Now shelf, the tab bar withdrew the Live TV pill while that very tab was open, and focus fell
/// to the account chip. A library's Recently Added is a side request of the same kind. A failed
/// request says nothing about the server: keep the shelf, where it stood.
#[test]
fn a_refresh_keeps_each_shelf_whose_request_failed_in_its_place() {
    for (next, shown) in [
        (vec!["!live", "films", "shows"], vec!["live", "films", "shows"]),
        (vec!["live", "!films", "shows"], vec!["live", "films", "shows"]),
        (vec!["!live", "films", "!shows"], vec!["live", "films", "shows"]),
        (vec!["!live", "!films", "!shows"], vec!["live", "films", "shows"]),
        // The answer moved on around the gap: a library is gone, and one that never answered is new.
        (vec!["!new", "!films", "shows"], vec!["films", "shows"]),
        (vec!["shows", "!new", "!films"], vec!["shows", "films"]),
        // An answer without the shelf is not a failure.
        (vec!["films"], vec!["films"]),
    ] {
        let mut s = Src::new(sid(0), String::new());
        landed_ok(&mut s, answered(&["live", "films", "shows"]));
        landed_ok(&mut s, answered(&next));
        assert_eq!(shelf_keys(&s), shown, "{next:?}");
        assert!(s.last.as_ref().unwrap().unanswered.is_empty(), "the kept shelf is the build's own now");
    }
}

#[test]
fn a_failed_shelf_with_nothing_to_keep_is_not_shown() {
    let mut s = Src::new(sid(0), String::new());
    landed_ok(&mut s, answered(&["!live", "films"]));
    assert_eq!(shelf_keys(&s), ["films"]);
}

/// Continue Watching is in-progress titles, then Next Up. When only Next Up fails, the titles in
/// progress are the new ones and the next episodes are kept, but none of a series now in progress.
#[test]
fn a_failed_next_up_keeps_the_next_episodes_and_nothing_else() {
    let item = |rk: &str, show: &str, resume_ms: i64| CwItem { last_viewed_at: 0,
        m: PmsMovie { rk: rk.into(), show_rk: show.into(), resume_ms, ..Default::default() } };
    let deck = |cw: Vec<CwItem>, cw_partial: bool| SourceBuild { cw, cw_partial, ..Default::default() };
    let rks = |s: &Src| s.last.as_ref().unwrap().cw.iter().map(|c| c.m.rk.clone()).collect::<Vec<_>>();
    let mut s = Src::new(sid(0), String::new());
    landed_ok(&mut s, deck(vec![item("film", "", 9), item("a2", "a", 0), item("b5", "b", 0)], false));
    landed_ok(&mut s, deck(vec![item("other", "", 9), item("b5", "b", 9)], true));
    assert_eq!(rks(&s), ["other", "b5", "a2"], "the finished film left, the started episode is listed once");
    landed_ok(&mut s, deck(vec![item("other", "", 9)], false));
    assert_eq!(rks(&s), ["other"], "an answer without next episodes is an answer");
}

/// Home's frames for `ms`, or until its state is `end`. Returns it, with the time that took.
fn frames(o: &mut Owner, ms: u64, end: HubState) -> (HubState, std::time::Duration) {
    let began = std::time::Instant::now();
    loop {
        let adapter = Arc::clone(&o.adapter);
        let _endpoints = pump_with_landings(&mut o.state, &adapter, 0.005, || take_landings(&adapter));
        let state = hub_state(&o.state);
        if state == end || began.elapsed().as_millis() as u64 >= ms { return (state, began.elapsed()); }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Home of somebody signed in at `server`, which has one library with one film.
fn home_at(server: &network::testing::Server) -> Owner {
    crate::catalog::reset_servers_for_test();
    crate::jf::seat::reset_for_test();
    crate::jf::seat::register_with(&server.origin, crate::jf::seat::Seat { user_id: "1".repeat(32), ..Default::default() });
    crate::catalog::register_for_test("", server.origin.host(), server.origin.port(), "token", "cid");
    let mut o = Owner::default();
    reset(&mut o.state, &o.adapter);
    o
}

fn one_film(path: &str) -> String {
    let (library, film) = ("a".repeat(32), "b".repeat(32));
    if path.starts_with("/UserViews") {
        format!(r#"{{"Items":[{{"Id":"{library}","Name":"Films","Type":"CollectionFolder","CollectionType":"movies"}}],"TotalRecordCount":1}}"#)
    } else if path.starts_with("/Items/Latest") {
        format!(r#"[{{"Id":"{film}","Name":"A film","Type":"Movie","ImageTags":{{"Primary":"p"}}}}]"#)
    } else {
        r#"{"Items":[],"TotalRecordCount":0}"#.into()
    }
}

/// The television was just switched on: it has no network when Home asks. That is no failure of the
/// server's, so Home goes on loading, and has its shelves as soon as there is a network.
#[test]
fn home_loads_until_the_television_has_its_network() {
    let _g = nj_base::testlock::serial();
    let server = network::testing::Server::start(one_film);
    let mut o = home_at(&server);
    let television = network::testing::Television::without_network(&server.origin);
    let (state, _) = frames(&mut o, 500, HubState::Failed);
    assert_eq!(state, HubState::Loading);
    assert!(!server.requests().is_empty(), "and it did ask");

    server.up();
    television.gets_a_network();
    let (state, took) = frames(&mut o, 5_000, HubState::Ready);
    assert_eq!(state, HubState::Ready);
    assert!(took.as_millis() < 1_500, "{took:?}");
    assert_eq!(hub_count(&o.state), 1);
    crate::catalog::reset_servers_for_test();
    crate::jf::seat::reset_for_test();
}

/// Without a network for too long, Home says that the server cannot be reached, and is as quick to
/// ask again when the network comes after all, whatever was left of its wait.
#[test]
fn home_fails_without_a_network_and_asks_again_as_soon_as_there_is_one() {
    let _g = nj_base::testlock::serial();
    let server = network::testing::Server::start(one_film);
    let mut o = home_at(&server);
    let television = network::testing::Television::without_network(&server.origin);
    television.has_waited();
    assert_eq!(frames(&mut o, 5_000, HubState::Failed).0, HubState::Failed);
    (o.state.srcs[0].retry_n, o.state.srcs[0].retry_s) = (5, 30.0);
    assert_eq!(frames(&mut o, 200, HubState::Ready).0, HubState::Failed);

    server.up();
    television.gets_a_network();
    let (state, took) = frames(&mut o, 5_000, HubState::Ready);
    assert_eq!(state, HubState::Ready);
    assert!(took.as_millis() < 1_500, "{took:?}");
    crate::catalog::reset_servers_for_test();
    crate::jf::seat::reset_for_test();
}

/// On a television with a network, a server that does not answer is said to at once.
#[test]
fn home_fails_at_once_when_only_the_server_is_away() {
    let _g = nj_base::testlock::serial();
    let server = network::testing::Server::start(one_film);
    let mut o = home_at(&server);
    let _television = network::testing::Television::with_network(&server.origin);
    let (state, took) = frames(&mut o, 5_000, HubState::Failed);
    assert_eq!(state, HubState::Failed);
    assert!(took.as_millis() < 1_500, "{took:?}");
    assert!(o.state.srcs[0].retry_s > 1.0, "and asked again after the usual wait");
    crate::catalog::reset_servers_for_test();
    crate::jf::seat::reset_for_test();
}
