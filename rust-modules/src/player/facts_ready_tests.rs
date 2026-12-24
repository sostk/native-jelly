//! The two conditions of a streamed start's Load, the opened stream and the sound output
//! (`engine::facts_ready`).

use super::*;
use crate::player::load_facts::{LoadFacts, StreamFacts};
use nj_platform::devcaps::{sound_output::{self, SoundOutput}, AudioRoute, Caps};

/// A DTS track on Passthrough asks for the output once its stream is open, holds the Load until
/// the answer, and is still the track that is declared when another was picked meanwhile.
#[test]
fn a_streamed_load_waits_for_the_stream_and_then_for_the_output() {
    let _serial = nj_base::testlock::serial();
    let mut ps = crate::route::PlaybackSession::IDLE;
    let routes = [AudioRoute::ConvertAc3, AudioRoute::Passthrough, AudioRoute::Passthrough, AudioRoute::ConvertAc3];
    crate::route::set_attempt_caps_for_test(&mut ps, std::sync::Arc::new(Caps { audio_routes: routes, ..Caps::assumed() }));
    let mut eng = streaming_engine_for_test(1);
    SHARED.load_handoff.reset();
    sound_output::publish(SoundOutput::named("tv_speaker"));
    assert!(!facts_ready(&mut ps, &mut eng) && eng.output_asked.is_none(), "no stream yet, nothing asked");

    let load = LoadFacts { vcodec: "hevc".into(), acodec: "dts".into(), channels: 6, rate: 48_000, ..LoadFacts::default() };
    let demux = std::thread::spawn(move || SHARED.load_handoff.exchange(StreamFacts { load, ..StreamFacts::default() }));
    while eng.facts.is_none() {
        assert!(!facts_ready(&mut ps, &mut eng), "the output read before the stream was open does not count");
        std::thread::yield_now();
    }
    assert!(!facts_ready(&mut ps, &mut eng) && eng.output_asked.is_some());
    crate::route::set_stream_acodec(&mut ps, "aac");
    sound_output::publish(SoundOutput::named("external_arc"));
    assert!(facts_ready(&mut ps, &mut eng), "both are in");
    let codec = crate::route::stream_acodec(&ps);
    assert_eq!(nj_platform::devcaps::audio_codec_id(&codec), "dts", "the Load is for the stream that is open");

    SHARED.load_handoff.close();
    assert_eq!(demux.join().unwrap(), None);
    SHARED.load_handoff.reset();
    sound_output::publish(SoundOutput::default());
}
