//! The set's sound output, read over `luna://com.webos.service.audio/getSoundOutput` for
//! [`crate::devcaps::sound_output`], with its link: the digital sound output setting
//! (`settingsservice/getSystemSettings`) and the receiver's descriptors (`arccontroller/getARCState`).
//!
//! The reply (`{"returnValue":true,"soundOutput":"external_arc","lastSoundOutput":"tv_speaker"}`)
//! was seen on an LG C1 (webOS 6) through `luna-send`; the jailed app reaches the same service's
//! `getVolume` there. A refusal is final and quiet: one log line, and from then on every request is
//! answered at once as unknown (which keeps DTS passthrough off), without asking the bus again.

use crate::devcaps::sound_output::{Sad, SoundOutput};

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
const GET_SOUND_OUTPUT: &str = "luna://com.webos.service.audio/getSoundOutput";
/// The TV's digital sound output setting and the eARC state with the receiver's formats, read
/// beside the output for the audio routes' Automatic choice (`devcaps::sound_output::Link`).
#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
const GET_SETTINGS: &str = "luna://com.webos.settingsservice/getSystemSettings";
#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
const GET_ARC_STATE: &str = "luna://com.webos.service.arccontroller/getARCState";

/// The reply's `soundOutput`, or `None` for a refusal or any other shape.
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn parse(reply: &str) -> Option<SoundOutput> {
    let value: serde_json::Value = serde_json::from_str(reply).ok()?;
    if value.get("returnValue").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    value.get("soundOutput").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty()).map(SoundOutput::named)
}

/// `soundOutputDigital` out of a `getSystemSettings` reply: `Some(true)` for Pass Through.
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn parse_digital_output(reply: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(reply).ok()?;
    let setting = value.pointer("/settings/soundOutputDigital")?.as_str()?;
    Some(setting.eq_ignore_ascii_case("passThrough"))
}

/// The dimension a `getSystemSettings` reply says it read, as `audioInput=hdmi2` (each key and
/// value, sorted, comma-separated); empty when the reply names none.
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn reply_dimension(reply: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(reply) else { return String::new() };
    let Some(dimension) = value.get("dimension").and_then(serde_json::Value::as_object) else { return String::new() };
    let mut parts: Vec<String> = dimension.iter().map(|(k, v)| format!("{k}={}", v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect();
    parts.sort();
    parts.join(",")
}

/// The eARC state out of a `getARCState` reply: whether the link runs as eARC, and every
/// descriptor (`hexSAD`, three bytes: channels minus one in bits 16-18, the rate bits in 8-14).
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn parse_arc_state(reply: &str) -> (Option<bool>, Vec<Sad>) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(reply) else { return (None, Vec::new()) };
    let earc = value.get("arcActivation").and_then(serde_json::Value::as_str).map(|a| a == "eARC");
    let mut sads = Vec::new();
    for sad in value.get("advancedEarcCapability").and_then(serde_json::Value::as_array).into_iter().flatten() {
        let Some(format) = sad.get("audioCodingType").and_then(serde_json::Value::as_str) else { continue };
        let hex = sad.get("hexSAD").and_then(serde_json::Value::as_str).unwrap_or("");
        let Ok(word) = u32::from_str_radix(hex.trim_start_matches("0x"), 16) else { continue };
        sads.push(Sad { format: format.to_owned(), channels: ((word >> 16) & 7) as u8 + 1, rates: ((word >> 8) & 0x7f) as u8 });
    }
    (earc, sads)
}

/// Tests read no sound output: nothing is published, so no test moves another's reading.
#[cfg(any(test, feature = "test-support"))]
pub fn refresh() {}

/// The host simulator has no sound output to read: it answers at once, unknown, as a set that cannot
/// be read does, so a play start does not wait out its budget.
#[cfg(all(feature = "hostsim", not(any(test, feature = "test-support"))))]
pub fn refresh() {
    crate::devcaps::sound_output::publish_link(crate::devcaps::sound_output::Link::default());
    crate::devcaps::sound_output::publish(SoundOutput::default());
}

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
pub fn refresh() {
    use std::sync::mpsc;
    use std::sync::OnceLock;
    static REQUESTS: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
    let requests = REQUESTS.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        nj_base::task::spawn("webos sound output", move || serve(rx)).map(|_| tx)
    });
    let Some(tx) = requests else {
        // No reader: answered here, so that a play start does not wait for an answer that never comes.
        crate::devcaps::sound_output::publish_link(crate::devcaps::sound_output::Link::default());
        crate::devcaps::sound_output::publish(SoundOutput::default());
        return;
    };
    // Full: a request is already waiting, and its answer is this one's too.
    let _ = tx.try_send(());
}

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
fn serve(requests: std::sync::mpsc::Receiver<()>) {
    use super::ls2::{self, Fail};
    use crate::devcaps::sound_output::{publish, publish_link, Link};
    const BUDGET: std::time::Duration = std::time::Duration::from_secs(1);
    const LINK_BUDGET: std::time::Duration = std::time::Duration::from_millis(400);

    // A set that cannot be read (no bus registration, or `getSoundOutput` refused, which is
    // final) still answers every request at once, unknown, so a play start does not wait for it.
    let mut registration = match ls2::register() {
        Ok(registration) => Some(registration),
        Err(e) => {
            nj_base::eventlog::log(&format!("sound output: {GET_SOUND_OUTPUT} not asked: {e}"));
            None
        }
    };
    let mut logged: Option<String> = None;
    let mut logged_link: Option<String> = None;
    while requests.recv().is_ok() {
        let Some(bus) = registration.as_ref() else {
            publish_link(Link::default());
            publish(SoundOutput::default());
            continue;
        };
        // The link first, then the output, so one published output (`devcaps::sound_output::seq`)
        // stands for a pair read in the same round: whoever sees it (`answered_since`) has a fresh link
        // beside it, and a page redrawn on it sees both. The cost: the output's answer waits for
        // the two link calls, tens of milliseconds as a rule, up to twice `LINK_BUDGET` at worst;
        // `getSoundOutput`'s own `BUDGET` comes on top. A play start whose route depends on the
        // output waits for this answer with its spinner turning, so these three are the longest it
        // can wait: 1.8 s.
        // The setting is stored per audio input (its dimension `audioInput`): the reply names the
        // one this read used, which goes into the log line beside the value.
        let settings = bus.call(GET_SETTINGS, r#"{"category":"sound","keys":["soundOutputDigital"]}"#, LINK_BUDGET).ok();
        let digital = settings.as_deref().and_then(parse_digital_output);
        let dimension = settings.as_deref().map(reply_dimension).unwrap_or_default();
        let arc = bus.call(GET_ARC_STATE, "{}", LINK_BUDGET);
        let (earc, sads) = match &arc {
            Ok(reply) => parse_arc_state(reply),
            Err(_) => (None, Vec::new()),
        };
        let link = Link { digital_passthrough: digital, earc, sads };
        let receiver: Vec<String> = link.sads.iter().map(|s| format!("{} {}ch {:#04x}", s.format, s.channels, s.rates)).collect();
        let link_line = format!(
            "digital output pass-through {:?} ({dimension}), eARC {:?}, receiver [{}]{}",
            link.digital_passthrough, link.earc, receiver.join(", "),
            if arc.is_err() { " (getARCState did not answer)" } else { "" }
        );
        publish_link(link);
        if logged_link.as_deref() != Some(link_line.as_str()) {
            // The raw eARC reply beside the reading, while the fields Kodi reads are confirmed here.
            let raw = arc.as_deref().map(|r| r.chars().take(400).collect::<String>()).unwrap_or_default();
            nj_base::eventlog::log(&format!("sound output: {link_line}; getARCState {raw}"));
            logged_link = Some(link_line);
        }
        let (output, outcome) = match bus.call(GET_SOUND_OUTPUT, "{}", BUDGET) {
            Ok(reply) => match parse(&reply) {
                Some(output) => (output, "answered"),
                None => (SoundOutput::default(), "refused"),
            },
            Err(Fail::Timeout) => (SoundOutput::default(), "timeout"),
            Err(Fail::Setup { stage, .. }) => (SoundOutput::default(), stage),
        };
        let line = format!("{outcome} {}", output.label());
        publish(output);
        if logged.as_deref() != Some(line.as_str()) {
            nj_base::eventlog::log(&format!("sound output: {GET_SOUND_OUTPUT} {line}"));
            logged = Some(line);
        }
        if outcome == "refused" {
            nj_base::eventlog::log("sound output: refused; every later request answers unknown at once");
            registration = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, parse_arc_state, parse_digital_output, reply_dimension, SoundOutput};

    #[test]
    fn the_reply_seen_on_the_set_reads_as_its_output() {
        assert_eq!(
            parse(r#"{"returnValue":true,"soundOutput":"external_arc","lastSoundOutput":"tv_speaker"}"#),
            Some(SoundOutput::named("external_arc"))
        );
    }

    #[test]
    fn anything_else_is_no_reading() {
        for reply in [
            "not json",
            "[]",
            r#"{"returnValue":false,"errorText":"Denied method call"}"#,
            r#"{"soundOutput":"external_arc"}"#,
            r#"{"returnValue":true}"#,
            r#"{"returnValue":true,"soundOutput":""}"#,
            r#"{"returnValue":true,"soundOutput":3}"#,
        ] {
            assert_eq!(parse(reply), None, "{reply}");
        }
    }

    #[test]
    fn the_digital_output_and_the_earc_state_read_as_kodi_reads_them() {
        assert_eq!(parse_digital_output(r#"{"returnValue":true,"settings":{"soundOutputDigital":"passThrough"}}"#), Some(true));
        assert_eq!(parse_digital_output(r#"{"returnValue":true,"settings":{"soundOutputDigital":"auto"}}"#), Some(false));
        assert_eq!(parse_digital_output(r#"{"returnValue":false}"#), None);
        // The S80TR on plain ARC, as logged.
        let arc = r#"{"lgHarmonyDevice":true,"arcActivation":"ARC","advancedEarcCapability":[
            {"audioCodingType":"DD+","maxChannelNumber":8,"hexSAD":"570603"},{"audioCodingType":"DD","maxChannelNumber":6,"hexSAD":"150750"},
            {"audioCodingType":"PCM","maxChannelNumber":2,"hexSAD":"097f07"}]}"#;
        let (earc, sads) = parse_arc_state(arc);
        assert_eq!(earc, Some(false));
        let link = crate::devcaps::sound_output::Link { sads, ..Default::default() };
        assert_eq!((link.channels("PCM"), link.rates("PCM", 2), link.rates("PCM", 6)), (2, 0x7f, 0));
        assert_eq!((link.channels("DD+"), link.rates("DD+", 6)), (8, 0x06));
        assert!(link.declares(&["DD"], 6, 32_000) && !link.declares(&["MAT2PCM", "TrueHD"], 2, 48_000));
        // The S80TR on eARC: the logged entries (the log cuts the reply), and the rest rebuilt
        // from the rates and channels decoded from the full reply.
        let earc_reply = r#"{"arcActivation":"eARC","advancedEarcCapability":[
            {"audioCodingType":"AAC","hexSAD":"350750"},{"audioCodingType":"DTSHD_MA","hexSAD":"5f7e01"},
            {"audioCodingType":"DTSX_P1","hexSAD":"5f7e03"},{"audioCodingType":"DTS","hexSAD":"3d1e00"},
            {"audioCodingType":"PCM","hexSAD":"0x0f7f07"},{"audioCodingType":"DD","hexSAD":"150750"},
            {"audioCodingType":"DD+","hexSAD":"570403"},{"audioCodingType":"MAT2PCM","hexSAD":"7f7e01"},
            {"audioCodingType":"Bad","hexSAD":"zz"}]}"#;
        let (earc, sads) = parse_arc_state(earc_reply);
        assert_eq!((earc, sads.len()), (Some(true), 8));
        let link = crate::devcaps::sound_output::Link { sads, ..Default::default() };
        let truehd = crate::devcaps::sound_output::sad_names("truehd");
        assert!(link.declares(truehd, 8, 48_000) && link.declares(truehd, 8, 192_000) && !link.declares(truehd, 8, 32_000));
        assert!(link.declares(crate::devcaps::sound_output::sad_names("dts"), 6, 48_000) && !link.declares(crate::devcaps::sound_output::sad_names("dts"), 6, 32_000));
        assert!(link.declares(&["PCM"], 8, 96_000) && !link.declares(&["PCM"], 8, 50_000));
        assert!(crate::devcaps::sound_output::sad_names("flac").is_empty());
        // A receiver with two PCM entries: stereo up to 192 kHz, eight channels up to 96 kHz.
        let two = r#"{"arcActivation":"eARC","advancedEarcCapability":[
            {"audioCodingType":"PCM","hexSAD":"097f07"},{"audioCodingType":"PCM","hexSAD":"0f1f07"}]}"#;
        let link = crate::devcaps::sound_output::Link { sads: parse_arc_state(two).1, ..Default::default() };
        assert_eq!((link.channels("PCM"), link.rates("PCM", 2), link.rates("PCM", 6)), (8, 0x7f, 0x1f));
        assert_eq!(parse_arc_state(r#"{"arcActivation":"ARC"}"#).0, Some(false));
        assert_eq!(parse_arc_state("not json"), (None, Vec::new()));
    }

    /// The reply names the audio input the read used (the key is stored per input); a reply
    /// without one, or not JSON, gives nothing.
    #[test]
    fn the_reply_names_the_audio_input_it_read() {
        // As the G6 answered with no app in front (2026-12-16).
        let reply = r#"{"subscribed":false,"category":"sound","method":"getSystemSettings","dimension":{"audioInput":"hdmi2"},"settings":{"soundOutputDigital":"auto"},"returnValue":true}"#;
        assert_eq!((parse_digital_output(reply), reply_dimension(reply).as_str()), (Some(false), "audioInput=hdmi2"));
        let both = r#"{"dimension":{"soundOutput":"external_arc","audioInput":"media"}}"#;
        assert_eq!(reply_dimension(both), "audioInput=media,soundOutput=external_arc");
        assert_eq!(reply_dimension(r#"{"settings":{}}"#), "");
        assert_eq!(reply_dimension("not json"), "");
    }
}
