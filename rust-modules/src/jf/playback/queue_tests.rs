//! Real HTTP queue contract, using invented series GUIDs and no household data.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

/// The order the fixture's server "randomly" returns the series in.
const SHUFFLED: [usize; 4] = [3, 1, 4, 2];
fn guid(index: usize) -> String { format!("9aab{index:09x}0000000000000000000") }
fn episode(index: usize) -> serde_json::Value {
    serde_json::json!({"Id": guid(index), "Type": "Episode", "Name": "Synthetic episode",
        "SeriesId": guid(100), "SeriesName": "Synthetic series", "IndexNumber": index,
        "ParentIndexNumber": 1, "MediaSources": [{"Id":guid(index),"Container":"mkv"}]})
}
struct Server { port: i32, invalid: Arc<AtomicBool>, stop: Arc<AtomicBool>, join: Option<std::thread::JoinHandle<()>> }
impl Server {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as i32;
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let invalid = Arc::new(AtomicBool::new(false));
        let bad = invalid.clone();
        let join = std::thread::spawn(move || while !stopped.load(Ordering::Relaxed) {
            match nj_base::testnet::accept(&listener) {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                    let mut reader = BufReader::new(socket.try_clone().unwrap());
                    let mut request = String::new();
                    reader.read_line(&mut request).unwrap();
                    loop { let mut header = String::new(); reader.read_line(&mut header).unwrap();
                        if header == "\r\n" || header.is_empty() { break; } }
                    let path = request.split_whitespace().nth(1).unwrap();
                    let body = if path.starts_with("/Items/") {
                        let id = path.split('/').nth(2).unwrap().split('?').next().unwrap();
                        episode((1..=4).find(|&i| guid(i) == id).unwrap())
                    } else if path.starts_with("/Items?") {
                        // Answered out of request order, as the server is free to.
                        let ids = path.split("Ids=").nth(1).unwrap().split('&').next().unwrap();
                        let mut asked: Vec<usize> = ids.split("%2C").map(|id| (1..=4).find(|&i| guid(i) == id).unwrap()).collect();
                        asked.sort_unstable();
                        serde_json::json!({"Items": asked.into_iter().map(episode).collect::<Vec<_>>()})
                    } else if path.contains("SortBy=Random") {
                        assert!(path.starts_with(&format!("/Shows/{}/Episodes", guid(100))));
                        assert!(path.contains("IsMissing=false") && !path.contains("Limit="), "the whole series is shuffled");
                        serde_json::json!({"Items": SHUFFLED.iter().map(|&i| episode(i)).collect::<Vec<_>>()})
                    } else {
                        assert!(path.contains("AdjacentTo="), "bounded neighbour query");
                        assert!(path.contains("Limit=3") && path.contains("IsMissing=false"));
                        let i = (1..=4).find(|&i| path.contains(&format!("AdjacentTo={}", guid(i)))).unwrap();
                        serde_json::json!({"Items": if bad.load(Ordering::Relaxed) { vec![episode(100)] }
                            else { ((i.saturating_sub(1).max(1))..=(i+1).min(4)).map(episode).collect::<Vec<_>>() }})
                    }.to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(2)),
                Err(e) => panic!("accept: {e}"),
            }
        });
        Self { port, invalid, stop, join: Some(join) }
    }
}
impl Drop for Server { fn drop(&mut self) {
    self.stop.store(true, Ordering::Relaxed);
    self.join.take().unwrap().join().unwrap();
} }

#[test]
fn refreshed_neighbourhood_keeps_previous_after_next_and_marks_the_selected_row() {
    let _g = nj_base::testlock::serial();
    let server = Server::new();
    let sid = crate::catalog::register_for_test("navigation-fixture", "127.0.0.1", server.port, "fixture", "fixture");
    let client = crate::catalog::client_for(sid).unwrap();
    super::super::seat::register_with(client.origin(), super::super::seat::Seat { user_id: guid(99), ..Default::default() });
    let rk2 = ids::intern(&guid(2)).to_string();
    let q = client.create_play_queue(&rk2, true, &[]).unwrap();
    assert_eq!(q.items.len(), 3);
    let at = crate::catalog::queue_index_of(&q.items, q.selected_item_id, sid, &rk2).unwrap();
    assert_eq!(at, 1, "middle episode remains selected");
    assert_eq!(q.items[0].index, 1);
    let next = q.next.unwrap();
    assert_eq!(next.index, 3);
    let q3 = client.create_play_queue(&next.rk, true, &[]).unwrap();
    let at3 = crate::catalog::queue_index_of(&q3.items, q3.selected_item_id, sid, &next.rk).unwrap();
    assert_eq!(q3.items[at3-1].rk, rk2, "Previous returns to the outgoing episode");
    assert_eq!(q3.items[at3-1].item_id, q.selected_item_id, "stable client queue identity");
    let lone = client.create_play_queue(&rk2, false, &[]).unwrap();
    assert_eq!(lone.items.len(), 1, "extras do not acquire neighbours");
    let first = client.create_play_queue(&ids::intern(&guid(1)).to_string(), true, &[]).unwrap();
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.items[0].item_id, first.selected_item_id);
    let last = client.create_play_queue(&ids::intern(&guid(4)).to_string(), true, &[]).unwrap();
    assert!(last.next.is_none());
    assert_eq!(last.items[1].item_id, last.selected_item_id);
    server.invalid.store(true, Ordering::Relaxed);
    let missing = client.create_play_queue(&rk2, true, &[]).unwrap();
    assert_eq!(missing.items.len(), 1, "a missing selection cannot become a different episode");
    assert_eq!(missing.items[0].rk, rk2);
    assert!(missing.next.is_none());
    super::super::seat::forget(client.origin());
}

#[test]
fn cinema_intros_keep_provider_order_and_fail_open() {
    use crate::catalog::rendezvous_test_support::Rendezvous;

    let _guard = nj_base::testlock::serial();
    assert!(nj_net::net::global_init());
    let server = Rendezvous::start(&[], |path| {
        if path == format!("/Items/{}/Intros", guid(1)) {
            serde_json::json!({"Items": [
                {"Id": guid(4), "Name": "Welcome", "MediaSources": [{"Id": guid(5)}]}, {"Id": ""}, {"Id": guid(1)}, {"Id": guid(3)}
            ]}).to_string()
        } else if path == format!("/Items/{}/Intros", guid(2)) {
            r#"{"Items":[]}"#.into()
        } else {
            "invalid JSON".into()
        }
    });
    let client = crate::catalog::client_for(server.sid).unwrap();
    let jf = client.jf().unwrap();
    let key = |n| ids::rating_key(&guid(n));
    assert!(jf.cinema_intros("").is_empty());
    assert!(server.seen().is_empty());
    let clips = jf.cinema_intros(&key(1));
    assert_eq!(clips.iter().map(|c| c.rk.clone()).collect::<Vec<_>>(), [key(4), key(3)]);
    assert_eq!(clips[0].title, "Welcome");
    assert!(clips[0].part.contains(&guid(5)));
    assert!(clips[1].part.is_empty());
    assert!(jf.cinema_intros(&key(2)).is_empty());
    assert!(jf.cinema_intros(&key(3)).is_empty());
    assert_eq!(server.seen().len(), 3);
}

#[test]
fn a_shuffled_series_queues_its_neighbours_in_the_shuffled_order() {
    let _g = nj_base::testlock::serial();
    let server = Server::new();
    let sid = crate::catalog::register_for_test("shuffle-fixture", "127.0.0.1", server.port, "fixture", "fixture");
    let client = crate::catalog::client_for(sid).unwrap();
    super::super::seat::register_with(client.origin(), super::super::seat::Seat { user_id: guid(99), ..Default::default() });
    let rk = |i: usize| ids::intern(&guid(i)).to_string();
    let order = client.shuffled_episodes(&rk(100)).unwrap();
    assert_eq!(order, SHUFFLED.map(rk), "the server's random order, unchanged");
    let q = client.create_play_queue(&rk(1), true, &order).unwrap();
    let indexes: Vec<i64> = q.items.iter().map(|r| r.index).collect();
    assert_eq!(indexes, [3, 1, 4], "neighbours come from the order, not the series");
    assert_eq!(crate::catalog::queue_index_of(&q.items, q.selected_item_id, sid, &rk(1)), Some(1));
    assert_eq!(q.next.unwrap().index, 4);
    assert!(!q.items[0].part.is_empty(), "every row can be started without another read");
    let last = client.create_play_queue(&rk(2), true, &order).unwrap();
    assert!(last.next.is_none(), "the shuffle ends with its last episode");
    let elsewhere = client.create_play_queue(&rk(2), true, &[rk(3)]).unwrap();
    assert_eq!(elsewhere.items.iter().map(|r| r.index).collect::<Vec<_>>(), [1, 2, 3],
        "an episode outside the order falls back to series order");
    super::super::seat::forget(client.origin());
}

/// A collection holding a movie, a series of two episodes (one only announced), a song and the
/// movie again; and the items its queue reads by id.
fn list_server() -> crate::catalog::rendezvous_test_support::Rendezvous {
    crate::catalog::rendezvous_test_support::Rendezvous::start(&[], |path| {
        let row = |i: usize, kind: &str| serde_json::json!({"Id": guid(i), "Type": kind, "Name": "Synthetic title",
            "MediaSources": [{"Id": guid(i), "Container": "mkv"}]});
        if path.starts_with(&format!("/Shows/{}/Episodes", guid(101))) {
            serde_json::json!({"Items": []})
        } else if path.starts_with(&format!("/Shows/{}/Episodes", guid(100))) {
            let mut announced = row(3, "Episode");
            announced["LocationType"] = "Virtual".into();
            serde_json::json!({"Items": [row(2, "Episode"), announced, row(4, "Episode")]})
        } else if let Some(ids) = path.split("Ids=").nth(1) {
            // Title 5 has been deleted since the list was drawn.
            let asked = ids.split('&').next().unwrap().split("%2C");
            serde_json::json!({"Items": asked.filter(|id| *id != guid(5))
                .map(|id| row((1..=6).find(|&i| guid(i) == id).unwrap(), "Movie")).collect::<Vec<_>>()})
        } else if path.starts_with("/Items/") {
            row((1..=6).find(|&i| path.contains(&guid(i))).unwrap(), "Movie")
        } else if path.contains(&format!("ParentId={}", guid(51))) {
            // A series' episodes listed by themselves ahead of the series.
            serde_json::json!({"Items": [row(1, "Movie"), row(2, "Episode"), row(4, "Episode"), row(100, "Series")]})
        } else if path.contains("IncludeItemTypes=") {
            // The recursive listing asks for leaves by type, as the server filters them.
            serde_json::json!({"Items": [row(1, "Movie"), row(2, "Episode"), row(4, "Episode")]})
        } else {
            serde_json::json!({"Items": [row(1, "Movie"), row(101, "Series"), row(100, "Series"), row(6, "Audio"), row(1, "Movie")]})
        }.to_string()
    })
}

#[test]
fn a_list_is_drawn_as_its_playable_titles_in_page_order_or_the_servers_random_one() {
    use crate::catalog::{ListRequest, ListSource};
    let _g = nj_base::testlock::serial();
    assert!(nj_net::net::global_init());
    let server = list_server();
    let client = crate::catalog::client_for(server.sid).unwrap();
    super::super::seat::register_with(client.origin(), super::super::seat::Seat { user_id: guid(99), ..Default::default() });
    let rk = |i: usize| ids::rating_key(&guid(i));
    ids::intern(&guid(101));
    let collection = ListSource::Collection(rk(50));
    let repeating = ListSource::Collection(rk(51));
    ids::intern(&guid(51));
    ids::intern(&guid(50));
    let ask = |list: &ListSource, shuffle, from: Option<String>| client.list_order(&ListRequest { list: list.clone(), shuffle, from });

    let (order, start) = ask(&collection, false, None).unwrap();
    assert_eq!(order, [1, 2, 4].map(rk), "a series stands as its episodes, in its own place");
    assert_eq!(start, 0);
    assert_eq!(ask(&collection, false, Some(rk(100))).unwrap().1, 1, "a series starts at its first episode");
    assert_eq!(ask(&collection, false, Some(rk(1))).unwrap().1, 0, "a repeated title keeps its first place");
    assert!(ask(&collection, false, Some(rk(101))).is_none(), "a series with nothing to play starts nothing");
    assert_eq!(ask(&repeating, false, Some(rk(100))).unwrap().1, 1,
        "a series whose episodes are already listed starts at its first one there");
    assert!(ask(&collection, false, Some(rk(6))).is_none(),
        "nothing to play from a song");

    ask(&collection, true, None).unwrap();
    let shuffled = server.seen().pop().unwrap();
    assert!(shuffled.contains("SortBy=Random") && shuffled.contains("Recursive=true")
        && shuffled.contains("IncludeItemTypes=Movie%2CEpisode%2CVideo%2CMusicVideo"), "{shuffled}");
    let playlist = ListSource::Playlist(guid(60));
    ask(&playlist, false, None).unwrap();
    let listed = server.seen().into_iter().rfind(|p| p.contains(&format!("ParentId={}", guid(60)))).unwrap();
    assert!(!listed.contains("SortBy"), "the playlist's own order: {listed}");
    ask(&playlist, true, None).unwrap();
    let shuffled = server.seen().into_iter().rfind(|p| p.contains(&format!("ParentId={}", guid(60)))).unwrap();
    assert!(shuffled.contains("SortBy=Random") && !shuffled.contains("Recursive"), "{shuffled}");
    super::super::seat::forget(client.origin());
}

#[test]
fn a_listed_movie_is_followed_by_the_lists_next_title_until_one_is_gone() {
    let _g = nj_base::testlock::serial();
    assert!(nj_net::net::global_init());
    let server = list_server();
    let client = crate::catalog::client_for(server.sid).unwrap();
    super::super::seat::register_with(client.origin(), super::super::seat::Seat { user_id: guid(99), ..Default::default() });
    let rk = |i: usize| ids::intern(&guid(i)).to_string();
    let order = [1, 2, 4, 5].map(rk);
    let q = client.create_play_queue(&rk(2), true, &order).unwrap();
    assert_eq!(q.items.iter().map(|r| r.rk.clone()).collect::<Vec<_>>(), [1, 2, 4].map(rk));
    assert_eq!(q.next.unwrap().rk, rk(4));
    let before_the_gap = client.create_play_queue(&rk(4), true, &order).unwrap();
    assert!(before_the_gap.next.is_none(), "the deleted title ends the queue");
    assert_eq!(before_the_gap.items.len(), 2);
    let alone = client.create_play_queue(&rk(1), true, &[]).unwrap();
    assert_eq!(alone.items.len(), 1, "a movie played on its own stays alone");
    super::super::seat::forget(client.origin());
}
