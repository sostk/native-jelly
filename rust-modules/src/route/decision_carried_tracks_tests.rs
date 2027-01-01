//! The next title keeps the audio and subtitle track of the one before, and a title the viewer
//! comes back to keeps its own, as in the Jellyfin web client. Every case goes through the real
//! request, resolve and landing against a loopback server, with invented tracks.
use super::test_support::*;
use super::*;

const FIRST: &str = JF_GUID;
const SECOND: &str = "fedcba9876543210fedcba9876543210";

/// Both episodes hold the same tracks: English audio (the file's default) and Japanese; an English
/// subtitle flagged default, which the mode "Default" starts, and a Chinese one.
const STREAMS: &str = concat!(
    r#"{"Type":"Video","Codec":"hevc","Index":0,"Width":1920,"Height":1080},"#,
    r#"{"Type":"Audio","Codec":"eac3","Index":1,"Channels":6,"Language":"eng","IsDefault":true,"DisplayTitle":"English"},"#,
    r#"{"Type":"Audio","Codec":"eac3","Index":2,"Channels":6,"Language":"jpn","DisplayTitle":"Japanese"},"#,
    r#"{"Type":"Subtitle","Codec":"subrip","Index":3,"Language":"eng","IsDefault":true,"DisplayTitle":"English"},"#,
    r#"{"Type":"Subtitle","Codec":"subrip","Index":4,"Language":"chi","DisplayTitle":"Chinese"}"#,
);
// Track ids are the stream's index + 1 (`jf::ids::track_id`).
const ENGLISH_SUB: i64 = 4;
const CHINESE_SUB: i64 = 5;
const JAPANESE_AUDIO: i64 = 3;

const REFUSAL: &str = r#"{"MediaSources":[],"ErrorCode":"NoCompatibleStream"}"#;

/// An episode as the server answers for it, naming `audio` and `subtitle` as the default indices.
fn episode(guid: &str, audio: i64, subtitle: i64) -> String {
    format!(
        r#"{{"Id":"{guid}","Type":"Episode","Name":"NJ Episode","MediaSources":[{{"Id":"{guid}","Container":"mkv","Protocol":"File","DefaultAudioStreamIndex":{audio},"DefaultSubtitleStreamIndex":{subtitle},"MediaStreams":[{STREAMS}]}}]}}"#
    )
}

struct Show {
    lb: JfLoopback,
    ps: PlaybackSession,
    meta: crate::stores::metadata::MetadataStore,
    _serial: nj_base::testlock::Serial,
}

impl Show {
    /// A server with two episodes, for a user who has `configuration` beside the mode "Default".
    /// `first` and `second` are the default indices it names for each.
    fn new(configuration: &str, first: (i64, i64), second: (i64, i64)) -> Self {
        let mut ps = PlaybackSession::IDLE;
        let serial = fresh_registry(&mut ps);
        reset_session(&mut ps);
        reset_player_control_for_test(&ps);
        assert!(nj_net::net::global_init() && crate::curlio::available());
        restore_quality(Quality::Original);
        let lb = JfLoopback::start(playback_info(true, "mkv", STREAMS, None), Self::me(configuration));
        lb.answer_item(FIRST, &episode(FIRST, first.0, first.1));
        lb.answer_item(SECOND, &episode(SECOND, second.0, second.1));
        crate::jf::ids::rating_key(SECOND);
        Show { lb, ps, meta: Default::default(), _serial: serial }
    }

    fn me(configuration: &str) -> String {
        user_config(None, true, None, "Default")
            .replacen(r#""SubtitleMode""#, &format!(r#"{configuration}"SubtitleMode""#), 1)
    }

    fn part(guid: &str) -> String {
        format!("/Videos/{guid}/stream.mkv?static=true&MediaSourceId={guid}")
    }

    /// Wait for the resolve, install it, and let the start succeed.
    fn land(&mut self) {
        for _ in 0..1000 {
            if pump_play(&mut self.ps, &mut self.meta).is_some() {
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

    /// Play the first episode from its page.
    fn play_first(&mut self) {
        let rk = jf_rk();
        assert!(request_play(&mut self.ps, &mut self.meta, self.lb.sid, &rk, &Self::part(FIRST), "hevc", "eac3", "NJ", "", 0));
        self.land();
    }

    /// The way the end of an episode, Up Next, Next and Previous all go.
    fn play_second(&mut self) {
        self.play_neighbour(SECOND);
    }

    fn play_first_again_as_next(&mut self) {
        self.play_neighbour(FIRST);
    }

    fn play_neighbour(&mut self, guid: &str) {
        self.ask_neighbour(guid);
        self.land();
    }

    fn ask_neighbour(&mut self, guid: &str) {
        let next = UpNext {
            rk: crate::jf::ids::rating_key(guid),
            part: Self::part(guid),
            vcodec: "hevc".into(),
            acodec: "eac3".into(),
            ..Default::default()
        };
        assert!(request_play_up_next(&mut self.ps, &mut self.meta, next, "", 0));
    }

    fn pick_subtitle(&mut self, id: i64) {
        let playing = self.meta.view().playing().expect("playing item");
        let ordinal = playing.subs.iter().position(|s| s.id == id)
            .map_or(-1, |i| crate::metadata::sub_render_ordinal(&playing.subs, i));
        commit_subtitle_selection(&mut self.ps, ordinal, id, true);
    }

    fn pick_audio(&mut self, id: i64) {
        let playing = self.meta.view().playing().expect("playing item");
        let ordinal = playing.audio.iter().position(|a| a.id == id).expect("audio track");
        let audio = CarriedAudio::from_stream(&playing.audio[ordinal], ordinal as i32);
        commit_audio_selection(&mut self.ps, audio);
    }

    /// Ask, and let a server that refuses it answer.
    fn land_refused(&mut self) {
        for _ in 0..1000 {
            let _ = pump_play(&mut self.ps, &mut self.meta);
            if !play_pending() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!has_url(&self.ps), "refused");
    }

    /// The server stops answering for playback, *Try again* fails, the server comes back and
    /// *Try again* is pressed once more.
    fn retry_twice_over_an_outage(&mut self) {
        self.lb.answer_playback_info(REFUSAL);
        assert!(retry_current_play(&mut self.ps, &mut self.meta, 0, None));
        self.land_refused();
        self.lb.answer_playback_info(&playback_info(true, "mkv", STREAMS, None));
        assert!(retry_current_play(&mut self.ps, &mut self.meta, 0, None));
        self.land();
    }

    fn tracks(&self) -> (i64, i64) {
        (cur_audio_sid(&self.ps), cur_sub_sid(&self.ps))
    }

    fn finish(mut self) {
        cancel_play(&mut self.ps);
        reset_session(&mut self.ps);
        self.lb.finish();
    }
}

#[test]
#[cfg(feature = "devtriggers")]
fn the_next_episode_keeps_the_subtitle_that_was_on() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    assert_eq!(show.tracks().1, ENGLISH_SUB, "the rule's own answer");
    show.pick_subtitle(CHINESE_SUB);
    show.play_second();
    assert_eq!(show.tracks().1, CHINESE_SUB);
    show.finish();
}

#[test]
#[cfg(feature = "devtriggers")]
fn off_picked_by_hand_carries_to_the_next_episode() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    show.pick_subtitle(0);
    show.play_second();
    assert_eq!(show.tracks().1, 0);
    // …and on to the one after, which was not picked by hand there.
    show.play_first_again_as_next();
    assert_eq!(show.tracks().1, 0);
    show.finish();
}

#[test]
#[cfg(feature = "devtriggers")]
fn a_title_the_viewer_comes_back_to_keeps_the_tracks_the_server_remembers() {
    // The server names Japanese audio and the Chinese subtitle, neither of which its rule gives.
    let mut show = Show::new("", (2, 4), (1, -1));
    show.play_first();
    assert_eq!(show.tracks(), (JAPANESE_AUDIO, CHINESE_SUB));
    show.finish();
    let mut show = Show::new("", (1, -1), (1, 3));
    show.play_first();
    assert_eq!(show.tracks().1, 0, "Off is remembered");
    show.finish();
}

#[test]
#[cfg(feature = "devtriggers")]
fn with_the_remember_settings_off_every_title_starts_by_the_rule() {
    let off = r#""RememberSubtitleSelections":false,"RememberAudioSelections":false,"#;
    let mut show = Show::new(off, (2, 4), (1, 3));
    show.play_first();
    assert_eq!(show.tracks().1, ENGLISH_SUB);
    show.pick_subtitle(CHINESE_SUB);
    show.play_second();
    assert_eq!(show.tracks().1, ENGLISH_SUB);
    show.finish();
}

impl Show {
    /// Ask for the second episode of a server that refuses it, after Chinese was on in the first.
    fn refused_second() -> Self {
        let mut show = Show::new("", (1, 3), (1, 3));
        show.play_first();
        show.pick_subtitle(CHINESE_SUB);
        show.lb.answer_playback_info(REFUSAL);
        show.ask_neighbour(SECOND);
        show.land_refused();
        show.lb.answer_playback_info(&playback_info(true, "mkv", STREAMS, None));
        show
    }
}

/// A title that never started had no tracks on: asking again, and going on from it, still keep the
/// ones of the title before.
#[test]
#[cfg(feature = "devtriggers")]
fn a_retry_of_a_title_that_never_started_still_keeps_the_tracks() {
    let mut show = Show::refused_second();
    assert!(retry_current_play(&mut show.ps, &mut show.meta, 0, None));
    show.land();
    assert_eq!(show.tracks().1, CHINESE_SUB);
    show.finish();
}

#[test]
#[cfg(feature = "devtriggers")]
fn going_on_from_a_title_that_never_started_still_keeps_the_tracks() {
    let mut show = Show::refused_second();
    show.play_first_again_as_next();
    assert_eq!(show.tracks().1, CHINESE_SUB);
    show.finish();
}

/// The configuration is read for every title, so a switch turned off here or on another device
/// holds for the next one, without a restart.
#[test]
#[cfg(feature = "devtriggers")]
fn a_remember_setting_turned_off_holds_for_the_next_title() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    show.pick_subtitle(CHINESE_SUB);
    show.lb.answer_me(&Show::me(r#""RememberSubtitleSelections":false,"#));
    show.play_second();
    assert_eq!(show.tracks().1, ENGLISH_SUB);
    show.finish();
}

/// Off turned by hand is told to the server, which names it again when the title is played anew.
#[test]
#[cfg(feature = "devtriggers")]
fn a_subtitle_turned_off_stays_off_when_the_same_title_is_played_again() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    show.pick_subtitle(0);
    // Leaving: the real stop report.
    let report = Some((jf_rk(), 1_000, 7_200_000));
    scrobble_stop(&mut show.ps, report, None, true);
    drain_scrobble();
    let stored = show.lb.seen().iter().rev()
        .find(|r| r.line.starts_with("POST /Sessions/Playing/Stopped"))
        .and_then(|r| r.json()["SubtitleStreamIndex"].as_i64())
        .expect("a stop report naming the subtitle");
    assert_eq!(stored, -1);
    // The server keeps what it was told and names it as the title's default.
    show.lb.answer_item(FIRST, &episode(FIRST, 1, stored));
    clear_url(&mut show.ps);
    show.play_first();
    assert_eq!(show.tracks().1, 0);
    show.finish();
}

/// A retry that fails installs no tracks, so the one after it still asks for those that were on.
#[test]
#[cfg(feature = "devtriggers")]
fn a_second_retry_keeps_the_tracks_that_were_on() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    show.pick_subtitle(CHINESE_SUB);
    show.pick_audio(JAPANESE_AUDIO);
    show.retry_twice_over_an_outage();
    assert_eq!(show.tracks(), (JAPANESE_AUDIO, CHINESE_SUB));
    show.finish();
}

#[test]
#[cfg(feature = "devtriggers")]
fn off_stays_off_through_a_retry_that_fails() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    show.pick_subtitle(0);
    show.retry_twice_over_an_outage();
    assert_eq!(show.tracks().1, 0);
    show.finish();
}

/// The failed retry's title still holds its tracks; another title asked for plainly does not
/// take them over.
#[test]
#[cfg(feature = "devtriggers")]
fn a_new_title_after_a_failed_retry_starts_without_the_old_tracks() {
    let mut show = Show::new("", (1, 3), (1, 3));
    show.play_first();
    show.pick_subtitle(CHINESE_SUB);
    show.pick_audio(JAPANESE_AUDIO);
    show.lb.answer_playback_info(REFUSAL);
    assert!(retry_current_play(&mut show.ps, &mut show.meta, 0, None));
    show.land_refused();
    show.lb.answer_playback_info(&playback_info(true, "mkv", STREAMS, None));
    let rk = crate::jf::ids::rating_key(SECOND);
    assert!(request_play(&mut show.ps, &mut show.meta, show.lb.sid, &rk, &Show::part(SECOND), "hevc", "eac3", "NJ", "", 0));
    show.land();
    assert_eq!(show.tracks().1, ENGLISH_SUB);
    assert_ne!(show.tracks().0, JAPANESE_AUDIO);
    show.finish();
}
