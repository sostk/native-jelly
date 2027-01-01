//! A read at the start of a playback that fails is not the answer "there is none": the item, the
//! account's settings, an episode's neighbours and the channel list. Against a loopback server
//! that refuses one of them, with invented titles.
use super::test_support::*;
use super::*;

const SERIES: &str = "00000000000ffaaaaaaaaaaaaaaaaaaa";
const SECOND: &str = "fedcba9876543210fedcba9876543210";
/// English audio (the file's default) and Japanese.
const STREAMS: &str = concat!(
    r#"{"Type":"Video","Codec":"hevc","Index":0,"Width":1920,"Height":1080},"#,
    r#"{"Type":"Audio","Codec":"eac3","Index":1,"Channels":6,"Language":"eng","IsDefault":true},"#,
    r#"{"Type":"Audio","Codec":"eac3","Index":2,"Channels":6,"Language":"jpn"}"#,
);
const ENGLISH: i64 = 2;
const JAPANESE: i64 = 3;

fn item(guid: &str) -> String {
    format!(
        r#"{{"Id":"{guid}","Type":"Episode","SeriesId":"{SERIES}","Name":"NJ Episode","MediaSources":[{{"Id":"{guid}","Container":"mkv","Protocol":"File","MediaStreams":[{STREAMS}]}}]}}"#
    )
}

/// The read of the playing item alone: the queue's read of it names its fields.
fn item_read(guid: &str) -> String {
    format!("GET /Items/{guid}?userId=user-loopback HTTP")
}

struct Rig {
    lb: JfLoopback,
    ps: PlaybackSession,
    meta: crate::stores::metadata::MetadataStore,
    _serial: nj_base::testlock::Serial,
}

impl Rig {
    fn new(audio_language: Option<&str>) -> Self {
        let mut ps = PlaybackSession::IDLE;
        let serial = fresh_registry(&mut ps);
        reset_player_control_for_test(&ps);
        assert!(nj_net::net::global_init() && crate::curlio::available());
        crate::jf::preferences::forget_last_read_for_test();
        let lb = JfLoopback::start(playback_info(true, "mkv", STREAMS, None),
            user_config(audio_language, false, None, "Default"));
        lb.answer_item(JF_GUID, &item(JF_GUID));
        lb.answer_item(SECOND, &item(SECOND));
        crate::jf::ids::rating_key(SECOND);
        Rig { lb, ps, meta: Default::default(), _serial: serial }
    }

    /// Ask for `guid` and let the resolve land, whatever it says.
    fn play(&mut self, guid: &str) {
        let part = format!("/Videos/{guid}/stream.mkv?static=true&MediaSourceId={guid}");
        let rk = crate::jf::ids::rating_key(guid);
        assert!(request_play(&mut self.ps, &mut self.meta, self.lb.sid, &rk, &part, "hevc", "eac3", "NJ", "", 0));
        for _ in 0..1000 {
            let landed = pump_play(&mut self.ps, &mut self.meta).is_some();
            if landed || !play_pending() {
                if let Some(start) = pending_route_start() {
                    if let Some(attempt) = claim_route_start_attempt(start) {
                        assert!(settle_route_start(&mut self.ps, attempt, RouteStartResult::Started));
                    }
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the resolve never landed");
    }

    fn finish(mut self) {
        cancel_play(&mut self.ps);
        reset_session(&mut self.ps);
        self.lb.finish();
    }
}

#[test]
fn an_unreadable_item_fails_the_start_and_try_again_reads_it() {
    let mut rig = Rig::new(None);
    rig.lb.refuse(&item_read(JF_GUID), 1);
    rig.play(JF_GUID);
    assert_eq!(play_resolution_failure(&rig.ps),
        Some(ResolveFailure::Server(crate::catalog::NoAnswer::Status(500))), "not a film without tracks");
    assert!(!has_url(&rig.ps));
    rig.play(JF_GUID);
    assert!(has_url(&rig.ps) && play_resolution_failure(&rig.ps).is_none());
    assert_eq!(rig.meta.view().playing().map(|p| p.audio.len()), Some(2));
    rig.finish();
}

/// Segments only give Skip Intro and the credits marker: a server or plugin that fails them must
/// not keep a title from playing.
#[test]
fn unreadable_segments_leave_the_title_playing() {
    let mut rig = Rig::new(None);
    rig.lb.refuse("GET /MediaSegments/", u32::MAX);
    rig.play(JF_GUID);
    assert!(has_url(&rig.ps) && play_resolution_failure(&rig.ps).is_none());
    assert_eq!(rig.meta.view().playing().map(|p| (p.audio.len(), p.markers.len())), Some((2, 0)));
    assert!(rig.lb.seen().iter().any(|r| r.line.contains("GET /MediaSegments/")), "the fixture: asked");
    rig.finish();
}

#[test]
fn unreadable_settings_leave_the_ones_read_last() {
    let mut rig = Rig::new(Some("jpn"));
    rig.play(JF_GUID);
    assert_eq!(cur_audio_sid(&rig.ps), JAPANESE);
    rig.lb.refuse("GET /Users/Me", u32::MAX);
    rig.play(SECOND);
    assert_eq!(cur_audio_sid(&rig.ps), JAPANESE, "the preference read a moment ago stands");
    rig.finish();
}

#[test]
fn settings_that_were_never_read_are_the_defaults() {
    let mut rig = Rig::new(Some("jpn"));
    rig.lb.refuse("GET /Users/Me", u32::MAX);
    rig.play(JF_GUID);
    assert!(has_url(&rig.ps));
    assert_eq!(cur_audio_sid(&rig.ps), ENGLISH);
    rig.finish();
}

fn episodes() -> String {
    format!(r#"{{"Items":[{},{}]}}"#, item(JF_GUID), item(SECOND))
}

/// A channel list of two, the playing channel first.
fn channels() -> String {
    format!(r#"{{"Items":[{{"Id":"{JF_GUID}","Type":"TvChannel","Name":"NJ One","ChannelNumber":"1"}},{{"Id":"{SECOND}","Type":"TvChannel","Name":"NJ Two","ChannelNumber":"2"}}]}}"#)
}

fn channel(guid: &str) -> String {
    format!(r#"{{"Id":"{guid}","Type":"TvChannel","Name":"NJ One"}}"#)
}

#[test]
fn unreadable_neighbours_are_no_queue_rather_than_a_lone_episode() {
    let rig = Rig::new(None);
    rig.lb.answer("GET /Shows/", &episodes());
    rig.lb.refuse("GET /Shows/", 1);
    let client = crate::catalog::client_for(rig.lb.sid).unwrap();
    assert!(client.create_play_queue(&jf_rk(), true, &[]).is_none(), "not an episode without neighbours");
    assert!(client.create_play_queue(&jf_rk(), true, &[]).unwrap().next.is_some());
    rig.finish();
}

#[test]
fn an_unreadable_channel_list_is_no_queue_rather_than_one_channel() {
    let rig = Rig::new(None);
    rig.lb.answer_item(JF_GUID, &channel(JF_GUID));
    rig.lb.answer("GET /LiveTv/Channels", &channels());
    rig.lb.refuse("GET /LiveTv/Channels", 1);
    let client = crate::catalog::client_for(rig.lb.sid).unwrap();
    assert!(client.create_play_queue(&jf_rk(), true, &[]).is_none(), "not a lineup of one channel");
    assert_eq!(client.create_play_queue(&jf_rk(), true, &[]).unwrap().items.len(), 2);
    rig.finish();
}

const CONTROLS: QueueNeeds = QueueNeeds { controls: true, up_next: false, channel_entry: false };
const HIDDEN: QueueNeeds = QueueNeeds { controls: false, up_next: false, channel_entry: false };
const UP_NEXT: QueueNeeds = QueueNeeds { controls: false, up_next: true, channel_entry: false };

impl Rig {
    /// Frames until the repeated read has answered, and the press it hands back.
    fn settle_queue(&mut self) -> Option<ChannelPress> {
        for _ in 0..1000 {
            let press = pump_queue(&mut self.ps).flatten();
            if self.ps.repeat.answer.is_none() {
                return press;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the queue read never answered");
    }

    /// How many requests so far hold `needle`.
    fn asked(&self, needle: &str) -> usize {
        self.lb.seen().iter().filter(|r| r.line.contains(needle)).count()
    }

    /// An episode playing whose neighbours were refused `times` times.
    fn episode_with_unread_neighbours(times: u32) -> Self {
        let mut rig = Rig::new(None);
        rig.lb.answer("GET /Shows/", &episodes());
        rig.lb.refuse("GET /Shows/", times);
        rig.play(JF_GUID);
        assert!(has_url(&rig.ps), "the title plays");
        assert!(up_next(&rig.ps).is_none() && adjacent_episode(&rig.ps, true).is_none());
        rig
    }
}

#[test]
fn unread_neighbours_are_read_when_the_controls_are_shown() {
    let mut rig = Rig::episode_with_unread_neighbours(1);
    note_queue_needs(&mut rig.ps, HIDDEN);
    assert_eq!(rig.asked("GET /Shows/"), 1, "nothing needs them yet");
    note_queue_needs(&mut rig.ps, CONTROLS);
    assert_eq!(rig.settle_queue(), None);
    assert_eq!(episode_neighbours(&rig.ps), (false, true));
    assert_eq!(adjacent_episode(&rig.ps, true).map(|u| u.rk), Some(crate::jf::ids::rating_key(SECOND)));
    assert_eq!(up_next(&rig.ps).map(|u| u.rk.clone()), Some(crate::jf::ids::rating_key(SECOND)));
    rig.finish();
}

#[test]
fn unread_neighbours_are_read_where_up_next_would_be_offered() {
    let mut rig = Rig::episode_with_unread_neighbours(1);
    note_queue_needs(&mut rig.ps, UP_NEXT);
    rig.settle_queue();
    assert!(up_next(&rig.ps).is_some());
    rig.finish();
}

#[test]
fn neighbours_that_never_answer_are_asked_once_per_need() {
    let mut rig = Rig::episode_with_unread_neighbours(u32::MAX);
    for _ in 0..3 {
        note_queue_needs(&mut rig.ps, CONTROLS);
        rig.settle_queue();
    }
    assert_eq!(rig.asked("GET /Shows/"), 2, "the start's, and one for the controls being shown");
    note_queue_needs(&mut rig.ps, HIDDEN);
    note_queue_needs(&mut rig.ps, CONTROLS);
    rig.settle_queue();
    assert_eq!(rig.asked("GET /Shows/"), 3, "shown again");
    assert!(has_url(&rig.ps) && play_resolution_failure(&rig.ps).is_none(), "and nothing says wrong");
    assert_eq!(episode_neighbours(&rig.ps), (false, false));
    rig.finish();
}

#[test]
fn a_title_with_no_neighbours_asks_nothing_more() {
    let mut rig = Rig::new(None);
    rig.lb.answer("GET /Shows/", &format!(r#"{{"Items":[{}]}}"#, item(JF_GUID)));
    rig.play(JF_GUID);
    note_queue_needs(&mut rig.ps, CONTROLS);
    note_queue_needs(&mut rig.ps, UP_NEXT);
    assert!(rig.ps.repeat.answer.is_none());
    assert_eq!(rig.asked("GET /Shows/"), 1);
    rig.finish();
}

#[test]
fn a_channel_key_waits_for_an_unread_channel_list() {
    let mut rig = Rig::new(None);
    rig.lb.answer_item(JF_GUID, &channel(JF_GUID));
    rig.lb.answer("GET /LiveTv/Channels", &channels());
    rig.lb.refuse("GET /LiveTv/Channels", 1);
    rig.lb.answer_playback_info(&live_info());
    let rk = jf_rk();
    let part = crate::jf::convert::live_part(JF_GUID);
    assert!(request_play(&mut rig.ps, &mut rig.meta, rig.lb.sid, &rk, &part, "", "", "NJ One", "", 0));
    for _ in 0..1000 {
        if pump_play(&mut rig.ps, &mut rig.meta).is_some() || !play_pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(has_url(&rig.ps) && is_live(&rig.ps));
    assert!(adjacent_channel(&rig.ps, true).is_none() && channel_lineup(&rig.ps).is_empty());
    press_for_queue(&mut rig.ps, ChannelPress::Step { up: true });
    assert_eq!(rig.settle_queue(), Some(ChannelPress::Step { up: true }));
    assert_eq!(adjacent_channel(&rig.ps, true).map(|r| r.rk), Some(crate::jf::ids::rating_key(SECOND)));
    assert_eq!(channel_lineup(&rig.ps).len(), 2);

    // Left before the list arrived: the press is dropped.
    rig.ps.queue = SharedQueue::UNREAD;
    press_for_queue(&mut rig.ps, ChannelPress::Step { up: true });
    rig.ps.url.clear();
    assert_eq!(rig.settle_queue(), None);
    rig.finish();
}
