// Keep mock workers inside an explicit test module for the production dependency gate.
#[cfg(test)]
mod tests {
    use super::super::*;

    /// A Jellyfin library of one title, so its first page is the whole of it; a count answers 3.
    #[cfg(feature = "devtriggers")]
    fn titles_server(path: &str) -> String {
        if path.contains("NameLessThan=q") {
            return "nonsense".into();
        }
        if path.contains("NameLessThan=") {
            return r#"{"Items":[],"TotalRecordCount":3}"#.into();
        }
        if path.starts_with("/Items?") {
            return r#"{"Items":[{"Id":"cccccccccccccccccccccccccccccccc","Name":"Alpha","SortName":"alpha"}],"TotalRecordCount":1}"#.into();
        }
        "{}".into()
    }

    /// Entering a library asks nothing about letters; one press is one count, under the listing's
    /// own filters; a newer query, or a count that keeps failing, leaves the grid where it is.
    #[test]
    #[cfg(feature = "devtriggers")]
    fn a_letter_is_counted_only_when_pressed_and_under_the_listings_filters() {
        use crate::stores::browse::{LibraryWork, SectionAddress};
        let _guard = nj_base::testlock::serial();
        assert!(nj_net::net::global_init());
        let server = crate::catalog::rendezvous_test_support::Rendezvous::start(&[], titles_server);
        let mut state = BrowseState::default();
        seed_registered_table_for_owner_test(&mut state, [server.sid, server.sid]);
        state.set_cur(0);
        state.sections[0].key = crate::jf::ids::intern("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        state.set_unwatched(true);
        let adapter = Arc::new(BrowseAdapter::default());
        let settle = |state: &mut BrowseState| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            // Not `pump_needs_work`: the seeded sources keep asking for their discovery.
            while state.states[0].total < 0 || state.jump_waiting().is_some()
                || adapter.fetching.load(Ordering::SeqCst) || adapter.jump_fetching.load(Ordering::SeqCst)
                || adapter.jump_result.lock().unwrap().is_some() {
                let _ = state.pump_owned_with_gate(&adapter, nj_machine::landgate::fixture_gate(), nj_machine::machine::Tick { dt_us: 100_000, ..Default::default() });
                assert!(std::time::Instant::now() < deadline, "the store never settled");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let press = |state: &mut BrowseState, letter| {
            let target = SectionAddress { epoch: state.table_epoch(), sid: server.sid, section: state.sections[0].key };
            assert!(state.addressed_with_adapter(&adapter, target, LibraryWork::Jump(letter)));
        };
        let counts = || server.seen().into_iter().filter(|p| p.contains("NameLessThan")).collect::<Vec<_>>();
        state.want(0, 1);
        settle(&mut state);
        assert_eq!(state.listing_snapshot().view().total(), 1);
        assert!(counts().is_empty() && !server.seen().iter().any(|p| p.contains("NameStartsWith")), "{:?}", server.seen());

        let before = server.seen().len();
        press(&mut state, 'M');
        settle(&mut state);
        assert_eq!(state.listing_snapshot().view().jump(), Some(('M', 3)));
        let sent: Vec<String> = server.seen().split_off(before).into_iter().filter(|p| p.starts_with("/Items")).collect();
        assert_eq!(sent.len(), 1, "{sent:?}");
        for term in ["NameLessThan=m", "Limit=0", "IncludeItemTypes=Movie", "Recursive=true", "ParentId=", "Filters=IsUnplayed"] {
            assert!(sent[0].contains(term), "{term}: {sent:?}");
        }

        // A new filter: the old place is not this listing's, nor is an answer still on the way.
        press(&mut state, 'N');
        let _ = state.pump_owned_with_gate(&adapter, nj_machine::landgate::fixture_gate(), nj_machine::machine::Tick::default());
        state.set_unwatched(false);
        assert_eq!(state.listing_snapshot().view().jump(), None);
        settle(&mut state);
        assert_eq!(state.listing_snapshot().view().jump(), None);

        // A failed count is asked again a little later, and a server that keeps failing is let go.
        press(&mut state, 'Q');
        settle(&mut state);
        assert_eq!(state.listing_snapshot().view().jump(), None);
        assert_eq!(counts().iter().filter(|p| p.contains("NameLessThan=q")).count(), JUMP_TRIES as usize);
    }

    #[test]
    #[cfg(feature = "devtriggers")]
    fn genres_read_in_the_ui_languages_order() {
        let _guard = nj_base::testlock::serial();
        let _ru = nj_platform::i18n::language_on_this_thread_for_test(nj_platform::i18n::Preference::Ru);
        assert!(nj_net::net::global_init());
        fn answer(path: &str) -> String {
            if path.starts_with("/Items/Filters2?") {
                return r#"{"Genres":[
                    {"Name":"Боевик","Id":"10000000000000000000000000000001"},
                    {"Name":"Драма","Id":"10000000000000000000000000000002"},
                    {"Name":"Фантастика","Id":"10000000000000000000000000000003"},
                    {"Name":"Комедия","Id":"10000000000000000000000000000004"},
                    {"Name":"Ужасы","Id":"10000000000000000000000000000005"}]}"#.into();
            }
            "{}".into()
        }
        let server = crate::catalog::rendezvous_test_support::Rendezvous::start(&[], answer);
        let client = crate::catalog::client_for(server.sid).unwrap();
        let section = crate::jf::ids::intern("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let genres = client.section_directory(section, "genre", Some(1)).expect("an answer");
        let mut list: Vec<FilterEntry> = genres.directory.iter()
            .map(|g| FilterEntry { id: g.key.clone(), title: g.title.clone() }).collect();
        order_values(FilterDim::Genre, &mut list);
        let names: Vec<&str> = list.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(names, ["Боевик", "Драма", "Комедия", "Ужасы", "Фантастика"]);
    }

    fn table_with_every_section_loaded() -> BrowseState {
        let mut state = BrowseState::default();
        let a = crate::catalog::register_for_test("poll-a", "10.0.0.1", 8096, "tok", "cid-a");
        let b = crate::catalog::register_for_test("poll-b", "10.0.0.2", 8096, "tok", "cid-b");
        seed_registered_table_for_owner_test(&mut state, [a, b]);
        for i in 0..state.sections.len() {
            let st = state.state_mut(i).unwrap();
            st.total = 1;
            st.items = SecItems::from_vec(vec![Some(PmsMovie::default())]);
            st.cursor = Some(Arc::new(Cursor { at: CursorAt::SlotIndex(0), scroll: 12.0 }));
        }
        state
    }

    /// A library change lets go of what a reader is not on at once, and of the grid they are on only
    /// when they leave it. Another server's sections keep everything.
    #[test]
    fn a_library_change_forgets_pages_but_never_under_the_reader() {
        let _guard = nj_base::testlock::serial();
        let mut state = table_with_every_section_loaded();
        let current = state.cur();
        let sid = state.section_sid(current).unwrap();
        let foreign = (0..state.sections.len()).find(|&i| state.section_sid(i) != Some(sid)).expect("a second server");
        let foreign_sid = state.section_sid(foreign).unwrap();

        let listed = state.query_gen();
        assert!(state.listings_changed(sid, true) || state.states[current].listing_stale);
        assert_eq!(state.query_gen(), listed, "forgetting other sections is not a new listing for this one");
        assert_eq!(state.states[current].total, 1, "the grid under the reader stands");
        assert!(state.states[current].cursor.is_some());
        assert_eq!(state.states[foreign].total, 1, "another server's section moves nothing");

        assert!(state.listings_changed(foreign_sid, true));
        assert_eq!(state.states[foreign].total, -1, "a section nobody is on fetches afresh next visit");
        assert!(state.states[foreign].cursor.is_none());

        state.set_cur(foreign);
        assert_eq!(state.states[current].total, -1, "the stale grid lets go when the reader leaves it");
        assert!(!state.states[current].listing_stale);
    }

    #[test]
    fn a_library_change_with_no_library_page_up_forgets_the_current_section_too() {
        let _guard = nj_base::testlock::serial();
        let mut state = table_with_every_section_loaded();
        let current = state.cur();
        let sid = state.section_sid(current).unwrap();
        let listed = state.query_gen();
        assert!(state.listings_changed(sid, false));
        assert_eq!(state.states[current].total, -1);
        assert_ne!(state.query_gen(), listed, "a forgotten listing is a new one: pages still out are dropped");
    }

    #[test]
    fn compound_show_sort_reverses_only_the_show_when_the_descending_key_is_absent() {
        let mut sort = SortEntry {
            key: "show.titleSort,season.index:nullsLast,episode.index:nullsLast,episode.id".into(),
            desc_key: String::new(), title: "Show".into(), default_desc: false,
        };
        assert_eq!(sort.query(false), sort.key);
        assert_eq!(sort.query(true),
            "show.titleSort:desc,season.index:nullsLast,episode.index:nullsLast,episode.id");
        sort.desc_key = "show.titleSort:desc,episode.id".into();
        assert_eq!(sort.query(true), sort.desc_key, "the server's expression takes precedence");
        sort.key = "addedAt".into();
        sort.desc_key.clear();
        assert_eq!(sort.query(false), "addedAt:asc", "simple sorts retain an explicit direction");
        assert_eq!(sort.query(true), "addedAt:desc");
    }

    #[test]
    fn tv_library_type_changes_query_and_preserves_each_sections_choice() {
        let _guard = nj_base::testlock::serial();
        let mut state = BrowseState::default();
        seed_two_source_table_for_owner_test(&mut state);
        let adapter = Arc::new(BrowseAdapter::default());
        state.set_cur(1);
        let target = crate::stores::browse::SectionAddress {
            epoch: state.table_epoch(), sid: state.section_sid(1).unwrap(), section: 2,
        };
        let old = state.listing_snapshot();
        let current = &mut state.states[1];
        current.total = 1;
        current.items = SecItems::from_vec(vec![Some(PmsMovie::default())]);
        current.sorts = Arc::new(vec![SortEntry {
            desc_key: String::new(),
            key: "addedAt".into(), title: "Date Added".into(), default_desc: true,
        }]);
        current.sort_desc = true;
        current.dims[FilterDim::Genre].chosen = vec![Arc::new(GenreEntry { id: "7".into(), title: "Drama".into() })];
        current.dims[FilterDim::Genre].fetch = SecFetch::Ready;
        current.cursor = Some(Arc::new(Cursor { at: CursorAt::SlotIndex(0), scroll: 12.0 }));
        current.unwatched = true;

        assert!(state.addressed_with_adapter(&adapter, target, crate::stores::browse::LibraryWork::Commit {
            select: false, choice: false,
            query: Some(crate::stores::browse::QueryEdit::LibraryType(LibraryType::Episodes)),
        }));
        let listing = state.listing_snapshot();
        assert_eq!(listing.view().library_type(), LibraryType::Episodes);
        assert_eq!(old.view().library_type(), LibraryType::Primary, "retained publication stays immutable");
        assert_ne!(listing.view().id().unwrap().query, old.view().id().unwrap().query);
        assert_eq!(listing.view().total(), -1);
        assert!(listing.view().item(0).is_none());
        assert!(listing.view().sorts().is_empty());
        assert!(!listing.view().sort_desc());
        assert!(listing.view().genre().is_none());
        assert!(listing.view().cursor().is_none());
        assert!(listing.view().unwatched());
        assert_eq!(state.states[1].dims[FilterDim::Genre].fetch, SecFetch::Loading);
        assert!(!state.set_pick_by_id(FilterDim::Genre, Some("7")));
        assert_eq!(state.states[1].query_filters(SecKind::Show),
            vec![("type".into(), "4".into()), ("unwatched".into(), "1".into())]);

        state.set_cur(3);
        assert_eq!(state.listing_snapshot().view().library_type(), LibraryType::Primary);
        assert!(state.set_library_type(LibraryType::Seasons));
        state.set_unwatched(true);
        assert_eq!(state.states[3].query_filters(SecKind::Show),
            vec![("type".into(), "3".into()), ("unwatchedLeaves".into(), "1".into())]);
        state.set_cur(1);
        assert_eq!(state.listing_snapshot().view().library_type(), LibraryType::Episodes);
        let gen = state.query_gen();
        assert!(state.set_library_type(LibraryType::Episodes));
        assert_eq!(state.query_gen(), gen, "reselecting the current type keeps the loaded listing");

        state.set_cur(0);
        let gen = state.query_gen();
        assert!(!state.set_library_type(LibraryType::Episodes));
        assert_eq!(state.query_gen(), gen);
        state.set_unwatched(true);
        assert_eq!(state.states[0].query_filters(SecKind::Movie), vec![("unwatched".into(), "1".into())]);
    }

    /// **Design A: a movie library lists its collections from the TYPE menu.** The listing asks
    /// for `type=18`, sends neither
    /// filter — a collection has no watch state or genre — and shows neither as applied. Unwatched
    /// is the section's own switch and comes back with its films; a genre belongs to one metadata
    /// type's menu, so a type change drops it, as it always has between TV types.
    #[test]
    fn a_movie_library_lists_its_collections_without_filters() {
        let _guard = nj_base::testlock::serial();
        assert_eq!(LibraryType::offered(SecKind::Movie), [LibraryType::Primary, LibraryType::Collections, LibraryType::Folders]);
        assert_eq!(LibraryType::offered(SecKind::Show),
            [LibraryType::Primary, LibraryType::Seasons, LibraryType::Episodes, LibraryType::Collections, LibraryType::Folders]);
        assert_eq!(LibraryType::Collections.plex_type(SecKind::Movie), Some(18));
        assert_eq!(LibraryType::Collections.plex_type(SecKind::Show), Some(18));
        assert_eq!(LibraryType::Primary.plex_type(SecKind::Movie), None, "films are still asked for untyped");

        let mut state = BrowseState::default();
        seed_two_source_table_for_owner_test(&mut state);
        state.set_cur(0);
        assert_eq!(state.sections[0].kind, SecKind::Movie);
        let gen = state.query_gen();
        assert!(!state.set_library_type(LibraryType::Seasons), "a movie library has no seasons");
        assert_eq!(state.query_gen(), gen);
        state.set_unwatched(true);
        state.states[0].dims[FilterDim::Genre].chosen = vec![Arc::new(GenreEntry { id: "7".into(), title: "Drama".into() })];
        assert!(state.set_library_type(LibraryType::Collections));
        assert_ne!(state.query_gen(), gen);
        assert_eq!(state.states[0].query_filters(SecKind::Movie), vec![("type".into(), "18".into())]);
        let listing = state.listing_snapshot();
        assert_eq!(listing.view().library_type(), LibraryType::Collections);
        assert!(!listing.view().unwatched() && listing.view().genre().is_none(),
            "neither filter reads as applied to a collections listing");
        assert!(!state.set_pick_by_id(FilterDim::Genre, Some("7")), "genres are the primary listing's");

        assert!(state.set_library_type(LibraryType::Primary));
        assert_eq!(state.states[0].query_filters(SecKind::Movie),
            vec![("unwatched".into(), "1".into())],
            "the films' Unwatched switch comes back with them");
    }

    /// **Every kind of library lists its folders, last in the TYPE menu.** A Folders listing is the
    /// library's top folder as it is on disk: it sends no `type=`, takes neither the Unwatched nor a
    /// value filter (both stay the section's for when its own type is listed again), asks the page
    /// read for the folder listing, and offers no letter strip — folders come before videos, so a
    /// letter has no one place in it.
    #[test]
    fn every_kind_of_library_lists_its_folders_without_filters() {
        let _guard = nj_base::testlock::serial();
        for kind in SecKind::ALL {
            assert_eq!(LibraryType::offered(kind).last(), Some(&LibraryType::Folders), "{kind:?}");
        }
        assert_eq!(LibraryType::offered(SecKind::Other), [LibraryType::Primary, LibraryType::Collections, LibraryType::Folders]);
        assert!(!LibraryType::Folders.filters());
        for kind in SecKind::ALL {
            assert_eq!(LibraryType::Folders.plex_type(kind), None);
        }

        let mut state = BrowseState::default();
        seed_two_source_table_for_owner_test(&mut state);
        state.set_cur(0);
        state.set_unwatched(true);
        state.states[0].dims[FilterDim::Genre].chosen = vec![Arc::new(GenreEntry { id: "7".into(), title: "Drama".into() })];
        let gen = state.query_gen();
        assert!(state.set_library_type(LibraryType::Folders));
        assert_ne!(state.query_gen(), gen);
        assert!(state.states[0].query_filters(SecKind::Movie).is_empty(), "no type and no filter term");
        let listing = state.listing_snapshot();
        assert_eq!(listing.view().library_type(), LibraryType::Folders);
        assert!(!listing.view().unwatched() && listing.view().genre().is_none());
        assert!(!listing.view().rail_available(), "folders first: no letter has one place in the listing");
        assert!(!state.set_pick_by_id(FilterDim::Genre, Some("7")));
        assert!(state.set_library_type(LibraryType::Primary));
        assert_eq!(state.states[0].query_filters(SecKind::Movie), vec![("unwatched".into(), "1".into())]);
    }

    #[test]
    fn tv_library_type_discards_directories_fetched_for_another_type() {
        let _guard = nj_base::testlock::serial();
        let (_cleanup, mut browse, _, client) = test_support::registered_page_source();
        browse.state.sections[0].kind = SecKind::Show;
        let captured_type = browse.state.states[0].library_type;
        assert!(browse.state.set_library_type(LibraryType::Episodes));
        let mail = Mutex::new(Some(DirectoryResult {
            epoch: browse.state.table_epoch(), sec: 0, client, token_gen: client.token_gen(),
            library_type: captured_type, asked_at: 0, list: Some(vec![FilterEntry { id: "7".into(), title: "Drama".into() }]),
            runs: Vec::new(),
        }));
        let fetching = AtomicBool::new(true);
        assert!(!browse.state.land_directory_owned(&fetching, &mail, |state, list| {
            state.land_values_answer(FilterDim::Genre, list, Vec::new(), 0);
        }));
        assert!(!fetching.load(Ordering::SeqCst));
        assert!(browse.state.states[0].dims[FilterDim::Genre].values.is_empty());
        assert_eq!(browse.state.states[0].dims[FilterDim::Genre].fetch, SecFetch::Loading);
    }

    #[cfg(feature = "devtriggers")]
    #[test]
    fn tv_library_type_scopes_wire_pages_and_confirms_the_active_sort() {
        use std::io::{BufRead, BufReader, Write};

        let _guard = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        let _cleanup = test_support::RegisteredCleanup;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port() as i32;
        let (tx, rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for body in [
                r#"{"MediaContainer":{"totalSize":121,"Metadata":[{"ratingKey":"unsorted"}],"Meta":{"Type":[{"active":false,"Sort":[{"key":"titleSort","title":"Title"}]},{"active":true,"Sort":[{"key":"show.titleSort,episode.index","descKey":"show.titleSort:desc,episode.index","title":"Show","defaultDirection":"asc"}]}]}}}"#,
                r#"{"MediaContainer":{"totalSize":121,"Metadata":[{"type":"episode","ratingKey":"11","title":"Episode","thumb":"/episode/still","grandparentThumb":"/show/poster"}]}}"#,
                r#"{"MediaContainer":{"totalSize":121,"Metadata":[{"type":"episode","ratingKey":"71"}]}}"#,
                r#"{"MediaContainer":{"totalSize":121,"Metadata":[{"type":"episode","ratingKey":"91"}]}}"#,
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = String::new();
                BufReader::new(&socket).read_line(&mut request).unwrap();
                tx.send(request).unwrap();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let sid = crate::catalog::register_for_test("library-type-fixture", "127.0.0.1", port, "", "fixture");
        let client = crate::catalog::client_for(sid).unwrap();
        let state = SecState { library_type: LibraryType::Episodes, unwatched: true, ..Default::default() };
        let filters = state.query_filters(SecKind::Show);
        let first = SectionQuery { section_key: 2, sort: "", filters: &filters, start: 0, size: 60, include_meta: true, folders: false };
        let ListingPage { items, total, sorts, .. } = fetch_listing_page(client, sid, &first, true, None, &[], &|| true);
        assert_eq!(total, 121);
        assert_eq!(items[0].rk, "11", "the unsorted discovery page must never be published");
        assert_eq!(items[0].still, "/episode/still");
        assert_eq!(items[0].thumb, "/show/poster");
        let sorts = sorts.unwrap();
        assert_eq!(sorts[0].key, "show.titleSort,episode.index");
        let ascending = sorts[0].query(false);
        let next = SectionQuery { start: 60, sort: &ascending, include_meta: false, ..first };
        let ListingPage { items, total, .. } = fetch_listing_page(client, sid, &next, true, None, &[], &|| true);
        assert_eq!(items[0].rk, "71");
        assert_eq!(total, 121);
        let descending = sorts[0].query(true);
        assert_eq!(descending, "show.titleSort:desc,episode.index");
        let reversed = SectionQuery { start: 0, sort: &descending, ..next };
        assert_eq!(fetch_listing_page(client, sid, &reversed, true, None, &[], &|| true).items[0].rk, "91");
        let requests: Vec<String> = (0..4).map(|_| rx.recv().unwrap()).collect();
        for request in &requests {
            assert!(request.contains("type=4"), "{request}");
            assert!(request.contains("unwatched=1"), "{request}");
            assert!(!request.contains("unwatchedLeaves"), "{request}");
            assert!(request.contains("X-Plex-Container-Size=60"), "{request}");
        }
        assert!(requests[0].contains("includeMeta=1"));
        assert!(requests[0].contains("X-Plex-Container-Start=0"));
        assert!(!requests[1].contains("includeMeta=1"));
        assert!(requests[1].contains("sort=show.titleSort%2Cepisode.index&"));
        assert!(requests[2].contains("sort=show.titleSort%2Cepisode.index&"));
        assert!(requests[2].contains("X-Plex-Container-Start=60"));
        assert!(requests[3].contains("sort=show.titleSort%3Adesc%2Cepisode.index&"));
        server.join().unwrap();
    }

    /// A Jellyfin library that is neither films nor shows (Home Videos, Music Videos, mixed)
    /// arrives as an assorted movie section; it is projected to its own type so it does not ride
    /// the Movies pill, and a real movie or TV library keeps its type.
    #[test]
    fn a_library_that_is_neither_films_nor_shows_projects_to_others() {
        let view = |id: &str, t: Option<&str>| crate::jf::models::BaseItemDto { id: id.into(), name: id.into(),
            kind: "CollectionFolder".into(), collection_type: t.map(Into::into), ..Default::default() };
        let mc = crate::catalog::MediaContainer {
            directory: [("aaaaaaaaaaaaa000000000000000000a", Some("movies")), ("bbbbbbbbbbbbb000000000000000000b", Some("tvshows")),
                ("ccccccccccccc000000000000000000c", Some("homevideos")), ("ddddddddddddd000000000000000000d", Some("musicvideos")),
                ("eeeeeeeeeeeee000000000000000000e", None)]
                .into_iter().filter_map(|(id, t)| crate::jf::convert::section(&view(id, t))).collect(),
            ..Default::default()
        };
        let kinds: Vec<SecKind> = project_sections(&mc).into_iter().map(|(_, _, kind, _)| kind).collect();
        assert_eq!(kinds, [SecKind::Movie, SecKind::Show, SecKind::Other, SecKind::Other, SecKind::Other]);
        for kind in SecKind::ALL {
            assert_eq!(SecKind::from_wire(kind.wire()), Some(kind), "a remembered library keeps its type");
            assert_eq!(SecKind::ALL[kind.index()], kind);
        }
        assert_eq!(TAB_KINDS, SecKind::ALL, "every type can have a pill");
    }

    /// "Clear filters" is one requery with no filter term left: the listed type and the sort are untouched, and with nothing on it asks for nothing.
    #[test]
    fn clearing_filters_sends_an_unfiltered_query_and_keeps_the_sort() {
        let _guard = nj_base::testlock::serial();
        let mut state = BrowseState::default();
        seed_two_source_table_for_owner_test(&mut state);
        state.set_cur(0);
        let entry = |id: &str| FilterEntry { id: id.into(), title: id.into() };
        state.states[0].land_values(FilterDim::Tag, vec![entry("4K")], Vec::new());
        state.states[0].land_values(FilterDim::Genre, vec![entry("7")], Vec::new());
        state.states[0].sort_idx = 1;
        state.states[0].sort_desc = true;
        assert!(state.set_unwatched(true));
        assert!(state.set_pick_by_id(FilterDim::Genre, Some("7")));
        assert!(state.set_pick_by_id(FilterDim::Tag, Some("4K")));
        let kind = state.sections[0].kind;
        let generation = state.query_gen();

        assert!(state.clear_filters());
        assert_ne!(state.query_gen(), generation, "one requery");
        let terms: Vec<String> = state.states[0].query_filters(kind).into_iter().map(|(term, _)| term).collect();
        assert!(terms.is_empty(), "{terms:?}");
        assert_eq!((state.states[0].sort_idx, state.states[0].sort_desc), (1, true));
        assert_eq!(state.states[0].library_type, LibraryType::Primary);

        let generation = state.query_gen();
        assert!(state.clear_filters());
        assert_eq!(state.query_gen(), generation, "nothing on, nothing asked");
    }

    /// A value list is ordered by index letter on the fetch's worker, without the unsendable tags.
    #[test]
    fn a_value_list_is_ordered_by_letter_with_each_letters_start() {
        let entry = |id: &str| FilterEntry { id: id.into(), title: id.into() };
        let mut list = vec![entry("Marvel"), entry("a|b"), entry("4K"), entry("anime"), entry("Action")];
        let runs = order_values(FilterDim::Tag, &mut list);
        let titles: Vec<_> = list.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["4K", "Action", "anime", "Marvel"]);
        assert_eq!(runs, [('#', 0), ('A', 1), ('M', 3)]);
    }

    /// **A tag filters like a genre, beside it.** The menu keeps only tags the listing can send
    /// (Jellyfin splits `Tags=` on `|`), a chosen tag goes out by name with the genre id, "All Tags" clears it alone, and a type change drops it.
    #[test]
    fn a_tag_filter_intersects_with_the_genre_and_never_survives_a_type_change() {
        let _guard = nj_base::testlock::serial();
        let mut state = BrowseState::default();
        seed_two_source_table_for_owner_test(&mut state);
        state.set_cur(0);
        let entry = |id: &str| FilterEntry { id: id.into(), title: id.into() };
        state.states[0].land_values(FilterDim::Tag, vec![entry("4K"), entry("a|b"), entry("Marvel")], Vec::new());
        state.states[0].land_values(FilterDim::Genre, vec![FilterEntry { id: "7".into(), title: "Drama".into() }], Vec::new());
        let tags: Vec<_> = state.listing_snapshot().view().values(FilterDim::Tag).iter().map(|t| t.id.clone()).collect();
        assert_eq!(tags, ["4K", "Marvel"], "a tag with a `|` cannot be sent, so it is not offered");
        assert_eq!(state.states[0].dims[FilterDim::Tag].fetch, SecFetch::Ready);

        assert!(!state.set_pick_by_id(FilterDim::Tag, Some("a|b")));
        assert!(state.set_pick_by_id(FilterDim::Genre, Some("7")));
        let gen = state.query_gen();
        assert!(state.set_pick_by_id(FilterDim::Tag, Some("4K")));
        assert_ne!(state.query_gen(), gen, "choosing a tag requeries");
        assert_eq!(state.states[0].query_filters(SecKind::Movie),
            vec![("genre".into(), "7".into()), ("tag".into(), "4K".into())]);
        let listing = state.listing_snapshot();
        assert_eq!(listing.view().chosen(FilterDim::Tag).unwrap().title, "4K");
        assert_eq!(listing.view().genre().unwrap().title, "Drama");

        assert!(state.set_pick_by_id(FilterDim::Tag, None));
        assert_eq!(state.states[0].query_filters(SecKind::Movie), vec![("genre".into(), "7".into())],
            "All Tags clears the tag and keeps the genre");

        assert!(state.set_pick_by_id(FilterDim::Tag, Some("Marvel")));
        assert!(state.set_library_type(LibraryType::Collections));
        assert_eq!(state.states[0].query_filters(SecKind::Movie), vec![("type".into(), "18".into())]);
        let listing = state.listing_snapshot();
        assert!(listing.view().chosen(FilterDim::Tag).is_none() && listing.view().values(FilterDim::Tag).is_empty());
        assert_eq!(state.states[0].dims[FilterDim::Tag].fetch, SecFetch::Loading, "the next type fetches its own tags");
        assert!(!state.set_pick_by_id(FilterDim::Tag, Some("Marvel")), "tags are the primary listing's");
    }
}
