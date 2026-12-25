//! The television, as everything outside the port sees it (step L15, docs/module-layers.md).
pub mod device;
pub mod home;
pub mod sandbox;
pub mod secure;
pub mod sink;
pub mod toast;
pub mod window;

use std::os::raw::c_void;
use std::sync::OnceLock;

/// What the platform's settings service said about the locale. i18n owns the parse and the log lines.
#[cfg_attr(any(feature = "hostsim", test, feature = "test-support"), allow(dead_code))] // Reply/Unavailable: TV arm only
pub enum LocaleReply { NoPlatform, Unavailable, Reply(String) }

pub struct Port {
    pub probe_device: fn(),
    pub start_capability_probe: fn(),
    pub repair_sandbox: fn() -> Result<(), sandbox::Failure>,
    pub seal: fn(&[u8]) -> Option<secure::Sealed>,
    pub open: fn(&secure::Sealed) -> Option<Vec<u8>>,
    pub remove: fn(&secure::Backend, &str),
    pub system_locale: fn() -> LocaleReply,
    pub go_home: fn(),
    pub poll_home: fn(),
    /// Show another installed app instead of the television's Home. A refusal falls back to Home.
    pub launch_app: fn(&str),
    pub deliver_toast: fn(&str, toast::Identity) -> toast::Sent,
    pub bind_window: fn(*mut c_void),
    pub grab_surface: fn(*mut c_void),
    pub release_surface: fn(),
    pub arm_opaque_region: fn(),
    pub opaque_route: fn(bool),
    pub clear_opaque_region: fn(),
    pub pump_bus: fn(),
    pub frame_probe_request: fn(),
    pub frame_probe_waiting: fn(),
    pub frame_probe_acquired: fn(),
    pub frame_probe_fields: fn() -> String,
    /// Ask the set for its volume and mute without waiting; the answer lands in `devcaps::volume`.
    pub refresh_volume: fn(),
    /// Ask the set where its sound goes without waiting; the answer lands in `devcaps::sound_output`.
    pub refresh_sound_output: fn(),
    /// Run a shell command as root through Homebrew Channel (rooted TVs only) and answer its
    /// output, or why it could not run. Blocking, up to a minute: call it from a worker thread.
    pub root_exec: fn(&str) -> Result<String, String>,
    /// Replace this process with a fresh start of the same program, keeping its pid. Returns only
    /// when that failed, with the reason. Called once, after the ordinary shutdown
    /// (`home::restart_if_requested`).
    pub exec_self: fn() -> String,
    /// Whether Homebrew Channel says this TV is rooted; `None` when it does not answer. Blocking.
    pub root_status: fn() -> Option<bool>,
    /// Open a client of the set's audio service (`com.webos.service.audio`) that lives until it
    /// is dropped, or why none could be opened. Blocking: never on the frame thread.
    pub audio_session: fn() -> Result<Box<dyn AudioSession>, String>,
    /// What the set's audio libraries and converter device offer the GStreamer audio routes,
    /// looked at without loading or opening them (`devcaps::readiness`).
    pub audio_libraries: fn() -> AudioLibraries,
    /// Whether the set's decoder plugin is there and takes no DTS (`devcaps::dts_decoder_from`).
    /// Reads the file once per run, on the first call.
    pub decoder_plugin_lacks_dts: fn() -> bool,
    /// The Starfish-shaped verb sink (see `sink::VideoSink`); the OS-neutral sink is step L15b.
    /// Read only by [`sink::installed`], the one way out of `tv` for it.
    pub sink: &'static dyn sink::VideoSink,
}

fn nothing() {}

/// No port installed: host unit tests (nothing calls `nj_run`). Every entry is what today's
/// `cfg(any(hostsim, test))` arm answered, minus the off-device log lines the other entries would
/// write (`deliver_toast` keeps its one).
static ABSENT: Port = Port {
    probe_device: nothing,
    start_capability_probe: nothing,
    repair_sandbox: || Err(sandbox::Failure::Unsupported),
    seal: |_| None,
    open: |_| None,
    remove: |_, _| {},
    system_locale: || LocaleReply::NoPlatform,
    go_home: nothing,
    poll_home: nothing,
    launch_app: |_| {},
    deliver_toast: toast::deliver_without_port,
    bind_window: |_| {},
    grab_surface: |_| {},
    release_surface: nothing,
    arm_opaque_region: nothing,
    opaque_route: |_| {},
    clear_opaque_region: nothing,
    pump_bus: nothing,
    frame_probe_request: nothing,
    frame_probe_waiting: nothing,
    frame_probe_acquired: nothing,
    frame_probe_fields: String::new,
    refresh_volume: nothing,
    refresh_sound_output: nothing,
    root_exec: |_| Err("no television".into()),
    exec_self: || "no port installed".into(),
    root_status: || None,
    audio_session: || Err("no television".into()),
    audio_libraries: AudioLibraries::default,
    decoder_plugin_lacks_dts: || false,
    sink: &sink::NoSink,
};

static INSTALLED: OnceLock<&'static Port> = OnceLock::new();

/// Once, first thing in `nj_run`. A second call is refused and changes nothing.
pub fn install(port: &'static Port) -> Result<(), &'static Port> { INSTALLED.set(port) }

/// The installed port. Only `tv`'s own modules read the table, so no other module can issue a
/// verb the interfaces below do not offer; the sink leaves through [`sink::installed`].
pub(in crate::tv) fn port() -> &'static Port { INSTALLED.get().copied().unwrap_or_else(absent) }

/// Nothing installed. A host test expects that; the shipping build never should, and a silent
/// fall back to the no-port defaults would read as a television that does nothing, so say it once.
fn absent() -> &'static Port {
    #[cfg(not(any(test, feature = "test-support")))]
    {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| nj_base::eventlog::log("tv: port not installed - using the no-port defaults"));
    }
    &ABSENT
}

pub fn probe_device() { (port().probe_device)() }
pub fn start_capability_probe() { (port().start_capability_probe)() }
pub fn system_locale() -> LocaleReply { (port().system_locale)() }
pub fn refresh_volume() { (port().refresh_volume)() }
pub fn refresh_sound_output() { (port().refresh_sound_output)() }
pub fn root_exec(command: &str) -> Result<String, String> { (port().root_exec)(command) }
pub fn root_status() -> Option<bool> { (port().root_status)() }
pub fn audio_session() -> Result<Box<dyn AudioSession>, String> { (port().audio_session)() }
pub fn audio_libraries() -> AudioLibraries { (port().audio_libraries)() }
pub fn decoder_plugin_lacks_dts() -> bool { (port().decoder_plugin_lacks_dts)() }

/// What the set's audio libraries and converter device offer the GStreamer audio routes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioLibraries {
    /// The functions the format event goes through are defined.
    pub lg_events: bool,
    /// The set's player makes its pipeline through a call the app's export can see.
    pub libpf_hook: bool,
    /// The sample-rate converter's control is writable.
    pub converter: bool,
    /// LG's `audiosink` plugin file ([`LGAUDIOSINK_PLUGIN`]) is there.
    pub sink_plugin: bool,
}

/// The sink plugin of LG's audio module, on the C, G and M series OLEDs from 2022 on and some LCD
/// platforms (`docs/lg-audio-stacks.md`): it renders itself, so a `liblxa.so` such a set kept in
/// its BSP partition (overlaid onto `/usr` at boot) is not the one playing.
pub const LGAUDIOSINK_PLUGIN: &str = "/usr/lib/gstreamer-1.0/libgstlgaudiosink.so";

/// One stream the audio bypass registers with the set's audio service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioStream {
    /// The bypass's own pipeline id for this playback.
    pub pipeline_id: String,
    /// TrueHD (else DTS-HD or multichannel PCM), and whether it carries Atmos.
    pub truehd: bool,
    pub atmos: bool,
    /// The channels the input carries.
    pub channels: u32,
}

/// What one step of the audio service said: `Ok` with the reply when it answered
/// `returnValue: true`, `Err` with its words otherwise.
pub type AudioAnswer = (&'static str, Result<String, String>);

/// A client of the set's audio service, open until dropped: the service ties what a client
/// registered to that client, so one session spans a stream from its registration to its removal.
/// Blocking, one round trip a step: never on the frame thread.
pub trait AudioSession: Send {
    /// Register `stream` and connect it to the set's main output, as the set's own player does when
    /// its sound starts: each step's name and answer, in order.
    fn connect(&self, stream: &AudioStream) -> Vec<AudioAnswer>;
    /// Disconnect and remove the stream `pipeline_id` names, the same way.
    fn disconnect(&self, pipeline_id: &str) -> Vec<AudioAnswer>;
}
