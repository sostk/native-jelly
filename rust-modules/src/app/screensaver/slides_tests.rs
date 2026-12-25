use super::*;
use std::collections::{HashMap, HashSet, VecDeque};

/// A library whose answers and pictures a test decides.
#[derive(Default)]
struct Fake {
    /// The answers of the asks to come: `None` is a server that did not answer.
    answers: VecDeque<Option<Vec<Slide>>>,
    asks: usize,
    /// The libraries on Home are not known yet.
    unknown: bool,
    /// A short answer is not all there is.
    part: bool,
    /// The image store is busy with something else and starts no picture.
    busy: bool,
    /// Every title whose picture was wanted, in order.
    wanted: Vec<String>,
    /// Pictures that are not simply there.
    art: HashMap<String, Picture>,
    logo: HashMap<String, Picture>,
    held: HashSet<String>,
    most_held: usize,
}

impl Library for Fake {
    fn known(&self) -> bool { !self.unknown }
    fn ask(&mut self) -> Option<Receiver<Titles>> {
        self.asks += 1;
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(items) = self.answers.pop_front().flatten() { tx.send(Titles { all: items.len() < BATCH && !self.part, slides: items }).unwrap(); }
        Some(rx)
    }
    fn want(&mut self, s: &mut Slide) -> Pictures {
        if self.held.insert(s.art.clone()) { self.wanted.push(s.art.clone()); }
        self.most_held = self.most_held.max(self.held.len());
        if self.busy && s.own_art.is_none() { return Pictures { art: Picture::Waiting, logo: Picture::Waiting }; }
        s.own_art = Some(true);
        let of = |t: &HashMap<String, Picture>| t.get(&s.art).copied().unwrap_or(Picture::Ready);
        Pictures { art: of(&self.art), logo: of(&self.logo) }
    }
    fn release(&mut self, s: &Slide) { assert!(self.held.remove(&s.art), "{} was not held", s.art); }
}

fn titles(range: std::ops::Range<usize>) -> Vec<Slide> {
    range.map(|i| Slide::new(ServerId::UNSET, i.to_string(), format!("Title {i}"), format!("art{i}"), false)).collect()
}

/// Steps of 100 ms from `from` to `to`, and what was on screen at each: the artwork, and the name if lit.
fn run(s: &mut Slides, lib: &mut Fake, from: u32, to: u32) -> Vec<(u32, Option<String>, bool)> {
    (from..=to).step_by(100).map(|now| {
        s.step(now, lib, true);
        let lit = s.scene(now).name.is_some_and(|n| n.alpha > 0.0);
        (now, s.showing.as_ref().map(|p| p.slide.art.clone()), lit)
    }).collect()
}

fn on(s: &Slides) -> Option<(&str, bool)> {
    s.showing.as_ref().map(|p| (p.slide.art.as_str(), p.right))
}

#[test]
fn a_picture_comes_out_of_black_without_the_name_and_the_next_one_in_the_other_corner() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    let mut s = Slides::new(0);
    let seen = run(&mut s, &mut lib, 0, 14_900);
    assert!(seen.iter().all(|(.., name)| !name), "the name is not flashed before the picture");
    assert!(seen.iter().any(|(now, art, _)| *now <= 500 && art.is_some()), "it does not wait for anything else");
    assert_eq!(on(&s), Some(("art0", false)));
    let turned = s.turned.unwrap();
    run(&mut s, &mut lib, 15_000, turned + STAY_MS - 100);
    assert_eq!(on(&s), Some(("art0", false)), "a whole stay");
    run(&mut s, &mut lib, turned + STAY_MS, turned + STAY_MS + 100);
    assert_eq!(on(&s), Some(("art1", true)));
    assert_eq!(s.leaving.as_ref().map(|p| p.slide.art.as_str()), Some("art0"), "under the one that fades in");
    run(&mut s, &mut lib, turned + 2 * STAY_MS, turned + 2 * STAY_MS + 200);
    assert_eq!(on(&s), Some(("art2", false)));
}

/// A picture on its way for three seconds: black, then the name, then the picture.
#[test]
fn the_name_stands_in_after_three_seconds_and_gives_way_to_a_late_picture() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    lib.art.insert("art0".into(), Picture::Waiting);
    let mut s = Slides::new(0);
    for (now, art, name) in run(&mut s, &mut lib, 0, 6_000) {
        assert_eq!(art, None);
        assert_eq!(name, now > NAME_AFTER_MS, "at {now}");
    }
    lib.art.clear();
    run(&mut s, &mut lib, 6_100, 6_600);
    let (turned, mid) = (s.turned.unwrap(), s.scene(6_600));
    assert_eq!(on(&s), Some(("art0", false)));
    assert!(mid.name.unwrap().alpha < 1.0 && mid.turn > 0.0, "one fades into the other");
    run(&mut s, &mut lib, 6_700, turned + FADE_MS);
    assert_eq!(s.scene(turned + FADE_MS).name, None);
}

/// Neither an empty library nor a dead server leaves the screen black, says anything, or is asked again
/// at once.
#[test]
fn with_nothing_to_show_it_is_the_name_at_once_and_one_ask_in_two_minutes() {
    for answer in [Some(vec![]), None] {
        let mut lib = Fake { answers: [answer].into(), ..Default::default() };
        let mut s = Slides::new(0);
        let seen = run(&mut s, &mut lib, 0, 3_600_000);
        assert!(seen.iter().find(|(now, ..)| *now == 500).unwrap().2, "certain at once, so no waiting");
        assert!(seen.iter().all(|(_, art, _)| art.is_none()));
        assert!((29..=31).contains(&lib.asks), "{} asks in an hour", lib.asks);
    }
}

/// Until it is known which libraries are on Home nothing is asked for; pictures begin as soon as it is.
#[test]
fn it_is_the_name_until_the_libraries_on_home_are_known() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), unknown: true, ..Default::default() };
    let mut s = Slides::new(0);
    for (now, art, name) in run(&mut s, &mut lib, 0, 6_000) {
        assert_eq!((art, name), (None, now > NAME_AFTER_MS), "at {now}");
    }
    assert_eq!(lib.asks, 0);
    lib.unknown = false;
    run(&mut s, &mut lib, 6_100, 6_600);
    assert_eq!((lib.asks, on(&s)), (1, Some(("art0", false))));
}

#[test]
fn a_picture_that_cannot_be_loaded_is_passed_over_and_a_batch_of_them_is_nothing() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH)), None].into(), ..Default::default() };
    lib.art.insert("art0".into(), Picture::Failed);
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 1_000);
    assert_eq!(on(&s).map(|o| o.0), Some("art1"));

    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    lib.art = (0..BATCH).map(|i| (format!("art{i}"), Picture::Failed)).collect();
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 100_000);
    assert_eq!((lib.asks, lib.wanted.len()), (1, MISSES as usize), "the server is left alone");
    assert!(s.name_since.is_some() && lib.held.is_empty());
}

/// The image store never gives up on a server that answers 503 or not at all. One such picture does not
/// stop the rest, and a server that sends none is asked for a few in two minutes.
#[test]
fn a_picture_that_never_comes_is_passed_over_in_time() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    lib.art.insert("art1".into(), Picture::Waiting);
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 1_000);
    let turned = s.turned.unwrap();
    run(&mut s, &mut lib, 1_100, turned + STAY_MS + 200);
    assert_eq!(on(&s).map(|o| o.0), Some("art2"), "on time");
    assert!(!lib.held.contains("art1"));

    let mut lib = Fake { answers: (0..40).map(|n| Some(titles(n * BATCH..(n + 1) * BATCH))).collect(), ..Default::default() };
    lib.art = (0..40 * BATCH).map(|i| (format!("art{i}"), Picture::Waiting)).collect();
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 3_600_000);
    assert!(lib.asks <= 31 && lib.wanted.len() <= 31 * MISSES as usize, "{} asks, {} pictures", lib.asks, lib.wanted.len());
}

/// Something else holds the image store for a while: no title is given up for it, and the show goes on after.
#[test]
fn a_picture_that_could_not_be_started_is_not_a_missing_one() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 200);
    lib.busy = true;
    s.front = None;
    run(&mut s, &mut lib, 300, 25_000);
    assert_eq!((s.titles.slides.len(), s.misses), (BATCH, 0));
    lib.busy = false;
    run(&mut s, &mut lib, 25_100, 26_500);
    assert!(on(&s).is_some_and(|(art, _)| art != "art0"));
}

/// Two titles, one of them without a picture that loads: the other takes turns with the name.
#[test]
fn the_one_good_title_of_two_comes_back() {
    let mut lib = Fake { answers: [Some(titles(0..2))].into(), ..Default::default() };
    lib.art.insert("art1".into(), Picture::Failed);
    let mut s = Slides::new(0);
    let seen = run(&mut s, &mut lib, 0, 200_000);
    let (mut ups, mut was) = (0, false);
    for (_, art, _) in seen { if art.is_some() && !was { ups += 1 } was = art.is_some(); }
    assert!(ups >= 4, "up {ups} times in 200 s");
    assert_eq!(lib.asks, 1);
}

/// The server goes away in the middle: the last picture does not stay lit, and it comes back by itself.
#[test]
fn a_picture_without_a_successor_gives_way_to_the_name() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH)), Some(titles(0..BATCH))].into(), ..Default::default() };
    lib.art = (1..BATCH).map(|i| (format!("art{i}"), Picture::Waiting)).collect();
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 1_000);
    let turned = s.turned.unwrap();
    run(&mut s, &mut lib, 1_100, turned + 2 * STAY_MS - 100);
    assert_eq!(on(&s).map(|o| o.0), Some("art0"));
    run(&mut s, &mut lib, turned + 2 * STAY_MS, turned + 2 * STAY_MS + 2_000);
    assert_eq!(on(&s), None);
    assert!(s.scene(turned + 2 * STAY_MS + 2_000).name.is_some_and(|n| n.alpha == 1.0));
    lib.art.clear();
    run(&mut s, &mut lib, turned + 2 * STAY_MS + 2_100, ASK_MS + 1_000);
    assert!(on(&s).is_some());
}

#[test]
fn a_title_waits_a_moment_for_its_logo_and_is_text_after_that() {
    let mut first = titles(0..BATCH);
    first[0].logo = true;
    for (logo, by, keeps) in [(Picture::Ready, 300, true), (Picture::Waiting, LOGO_GRACE_MS + 300, false)] {
        let mut lib = Fake { answers: [Some(first.clone())].into(), ..Default::default() };
        lib.logo.insert("art0".into(), logo);
        let mut s = Slides::new(0);
        run(&mut s, &mut lib, 0, by);
        assert_eq!(s.showing.as_ref().map(|p| p.slide.logo), Some(keeps), "{logo:?}");
    }
    // The next one is loaded a whole stay ahead: its logo has until the turn.
    let mut titles = titles(0..BATCH);
    titles[1].logo = true;
    let mut lib = Fake { answers: [Some(titles)].into(), ..Default::default() };
    lib.logo.insert("art1".into(), Picture::Waiting);
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 10_000);
    lib.logo.clear();
    run(&mut s, &mut lib, 10_100, 16_000);
    assert_eq!(s.showing.as_ref().map(|p| (p.slide.art.as_str(), p.slide.logo)), Some(("art1", true)));
}

/// An hour of it: at most two pictures held at once, one ask for each quarter of an hour, and all
/// of it let go of at the end.
#[test]
fn it_holds_the_picture_on_screen_and_the_next_one_and_lets_go_of_the_rest() {
    let mut lib = Fake { answers: (0..9).map(|n| Some(titles(n * BATCH..(n + 1) * BATCH))).collect(), ..Default::default() };
    let mut s = Slides::new(0);
    let seen = run(&mut s, &mut lib, 0, 3_600_000);
    let shown: HashSet<_> = seen.iter().filter_map(|(_, art, _)| art.clone()).collect();
    assert!((230..=241).contains(&shown.len()), "{} pictures", shown.len());
    assert!(lib.most_held <= 2, "{} held at once", lib.most_held);
    assert!(lib.asks <= 5, "{} asks", lib.asks);
    s.end(&mut lib);
    assert!(lib.held.is_empty());
}

/// A library smaller than a batch starts over without asking; one title takes turns with the name.
#[test]
fn a_small_library_goes_round_without_more_asks_and_no_picture_stays_lit() {
    for size in [1, 2, 5] {
        let mut lib = Fake { answers: [Some(titles(0..size))].into(), ..Default::default() };
        let mut s = Slides::new(0);
        let (mut art, mut lit) = (None, 0);
        for (now, on, _) in run(&mut s, &mut lib, 0, 600_000) {
            if on.is_some() && on == art { lit += 100 } else { lit = 0 }
            assert!(lit <= 2 * STAY_MS, "{size} titles: {on:?} at {now}");
            art = on;
        }
        assert_eq!(lib.asks, 1);
        s.end(&mut lib);
        assert!(lib.held.is_empty());
    }
}

/// A short answer from a large library: it goes round until more may be asked for.
#[test]
fn a_short_answer_that_is_not_all_is_followed_by_another_ask_and_not_at_once() {
    let mut lib = Fake { answers: (0..40).map(|n| Some(titles(n * 3..(n + 1) * 3))).collect(), part: true, ..Default::default() };
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 3_600_000);
    assert!((20..=30).contains(&lib.asks), "{} asks in an hour", lib.asks);
}

/// Before a viewer is chosen nobody's titles are asked for, and any that were up are gone in that frame.
#[test]
fn the_pages_before_a_viewer_is_chosen_show_the_name_alone() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    let mut s = Slides::new(0);
    s.step(0, &mut lib, false);
    s.step(5_000, &mut lib, false);
    assert_eq!((lib.asks, s.showing.is_some()), (0, false));
    assert!(s.scene(5_000).name.is_some_and(|n| n.alpha == 1.0));
    run(&mut s, &mut lib, 5_100, 6_000);
    assert!(s.showing.is_some());
    s.step(6_100, &mut lib, false);
    assert!(s.showing.is_none() && s.leaving.is_none() && lib.held.is_empty());
}

/// Even growth for as long as a picture is seen: it starts at the size of the screen, a stay adds a
/// twentieth, and neither the next picture's arrival nor its own departure stops it or sets it back.
#[test]
fn a_picture_grows_evenly_from_its_first_moment_to_its_last() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    let mut s = Slides::new(0);
    let mut sizes: HashMap<String, Vec<(u32, f32)>> = HashMap::new();
    for now in (0..=2 * STAY_MS + 5_000).step_by(16) {
        s.step(now, &mut lib, true);
        let scene = s.scene(now);
        for (placed, zoom) in [(&s.leaving, scene.zoom[0]), (&s.showing, scene.zoom[1])] {
            assert_eq!(placed.is_some(), zoom.is_some());
            if let (Some(placed), Some(zoom)) = (placed, zoom) { sizes.entry(placed.slide.art.clone()).or_default().push((now, zoom)); }
        }
    }
    let seen = &sizes["art0"];
    let ((from, first), (to, last)) = (seen[0], seen[seen.len() - 1]);
    assert_eq!(first, 1.0);
    assert!((STAY_MS + FADE_MS - 100..=STAY_MS + FADE_MS + 100).contains(&(to - from)), "seen for {} ms", to - from);
    assert!((last - 1.0533).abs() < 0.001, "{last} as it is gone");
    let at = |ms: u32| seen.iter().find(|(now, _)| *now >= from + ms).unwrap().1;
    assert!((at(STAY_MS) - 1.05).abs() < 0.001, "{} after a stay", at(STAY_MS));
    // The furthest a corner of the screen is from its centre, in pixels.
    let corner = (SCR_W * 0.5).hypot(SCR_H * 0.5);
    let step = 16.0 + ZOOM_STEP_MS as f32;
    for pair in seen.windows(2) {
        let grown = pair[1].1 - pair[0].1;
        assert!(grown >= 0.0 && grown * corner <= 0.25, "{} px at {}", grown * corner, pair[1].0);
        let even = 1.0 + (pair[1].0 - from) as f32 * ZOOM_PER_MS;
        assert!((pair[1].1 - even).abs() <= step * ZOOM_PER_MS, "off the even pace at {}", pair[1].0);
    }
    assert_eq!(sizes["art1"][0].1, 1.0, "the next one starts at the size of the screen");
}

#[test]
fn a_zoomed_picture_keeps_its_centre_and_shows_nothing_from_outside_it() {
    for uv in [[0.0, 0.0, 1.0, 1.0], [0.1, 0.0, 0.8, 1.0]] {
        assert_eq!(zoomed(uv, 1.0), uv);
        let [u, v, w, h] = zoomed(uv, 1.1);
        assert!((u + w * 0.5 - (uv[0] + uv[2] * 0.5)).abs() < 1e-6 && (v + h * 0.5 - (uv[1] + uv[3] * 0.5)).abs() < 1e-6);
        assert!((uv[2] / w - 1.1).abs() < 1e-5 && (uv[3] / h - 1.1).abs() < 1e-5, "the same both ways");
        assert!(u >= uv[0] && v >= uv[1] && u + w <= uv[0] + uv[2] && v + h <= uv[1] + uv[3]);
    }
}

/// What it asks for: every frame of a fade, 15 a second while a picture stands, and none while the name does.
#[test]
fn it_asks_for_no_more_frames_than_can_be_seen() {
    let mut lib = Fake { answers: [Some(titles(0..BATCH))].into(), ..Default::default() };
    let mut s = Slides::new(0);
    run(&mut s, &mut lib, 0, 5_000);
    let frames = |s: &mut Slides, lib: &mut Fake, from: u32, to: u32| {
        let mut drawn = s.scene(from);
        (from..to).step_by(16).filter(|&now| {
            s.step(now, lib, true);
            let scene = s.scene(now);
            std::mem::replace(&mut drawn, scene) != scene
        }).count() as u32
    };
    let owed = frames(&mut s, &mut lib, 5_000, 13_000);
    assert!((8 * 15 - 2..=8 * 15 + 3).contains(&owed), "{owed} frames in 8 s of a picture");
    let mut none = Fake::default();
    let mut s = Slides::new(0);
    run(&mut s, &mut none, 0, 14_000);
    let owed = frames(&mut s, &mut none, 14_000, 14_000 + STAY_MS);
    assert!((2 * NAME_FADE_MS / 16 - 2..=2 * NAME_FADE_MS / 16 + 3).contains(&owed), "{owed} frames in one stay of the name");
}

/// The burn-in rule of the name: no place is lit for longer than one stay, all are lit equally, and two
/// places in a row do not overlap.
#[test]
fn the_name_never_stays_and_visits_every_place_equally() {
    let at = |i: u32| { let l = look(i * STAY_MS + STAY_MS / 2); assert_eq!(l.alpha, 1.0); (l.x as i32, l.y as i32) };
    let visited: std::collections::BTreeSet<_> = (0..CELLS).map(at).collect();
    assert_eq!(visited.len() as u32, CELLS);
    for i in 0..CELLS {
        let (a, b) = (at(i), at(i + 1));
        assert!(a.0 != b.0 && a.1 != b.1, "{a:?} -> {b:?}");
        assert_eq!(look(i * STAY_MS).alpha, 0.0, "it moves while it is dark");
    }
}

/// A library taken off Home is not drawn from; with none taken off there is one ask for all of them.
#[test]
fn it_draws_from_the_libraries_on_home_and_from_each_in_turn() {
    let (here, there) = (ServerId::from_raw(1), ServerId::from_raw(2));
    assert_eq!(home_sections(here, &[(there, 9, true)]), None, "not known is not all");
    assert_eq!(home_sections(here, &[(here, 7, true), (here, 8, true), (there, 9, false)]), Some(vec![None]));
    assert_eq!(home_sections(here, &[(here, 7, true), (here, 8, false), (here, 9, true), (there, 1, true)]), Some(vec![Some(7), Some(9)]));
    assert_eq!(home_sections(here, &[(here, 7, false), (there, 1, true)]), Some(vec![]), "none is not all");
    assert!(Viewer { sections: Some(vec![]) }.ask().is_none());

    let some = |range| titles(range).into_iter().map(Some).collect::<Vec<_>>();
    let mixed = merge(vec![Some(some(0..2)), Some(some(100..130))], 30);
    assert_eq!(mixed.slides.iter().take(5).map(|s| s.rk.as_str()).collect::<Vec<_>>(), ["0", "100", "1", "101", "102"]);
    assert_eq!((mixed.slides.len(), mixed.all), (32, false), "the second library has more");
    assert!(merge(vec![Some(some(0..2)), Some(vec![None])], 30).all);
    assert!(!merge(vec![Some(some(0..2)), None], 30).all, "one did not answer");
}

#[test]
fn a_title_becomes_a_slide_only_with_artwork() {
    let dto = |json: serde_json::Value| serde_json::from_value::<crate::jf::models::BaseItemDto>(json).unwrap();
    let id = "9aab0000000100000000000000000000";
    let whole = dto(serde_json::json!({"Id": id, "Name": "Invented Film", "Type": "Movie", "BackdropImageTags": ["b1"], "ImageTags": {"Logo": "l1"}}));
    let slide = slide_of(ServerId::from_raw(1), &whole).unwrap();
    assert_eq!((slide.title.as_str(), slide.logo), ("Invented Film", true));
    assert!(slide.art.contains("/art/") && slide.art.ends_with("b1"));
    let plain = dto(serde_json::json!({"Id": id, "Name": "Invented Film", "BackdropImageTags": ["b1"]}));
    assert!(!slide_of(ServerId::from_raw(1), &plain).unwrap().logo);
    assert!(slide_of(ServerId::from_raw(1), &dto(serde_json::json!({"Id": id, "Name": "Invented Film"}))).is_none());
}
