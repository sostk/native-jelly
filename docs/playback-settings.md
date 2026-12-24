# Playback settings

Settings has **Video & playback** and **Audio & subtitle languages** pages. Quality and Direct Play
are saved on this television; language preferences are saved to the signed-in Jellyfin user on
the server and are shared with that user's other Jellyfin clients.

## Quality and Direct Play

Default quality uses the same ladder and saved preference as the player's More menu. Settings
changes apply to the next playback; the player menu retains its existing current-playback behavior.

Direct Play defaults to **Auto**, which uses device capabilities and normal routing.
**Disabled** excludes original-file playback while allowing a remux or transcode.
**Force Direct Play (advanced)** attempts original playback through supported engine paths,
overrides the saved quality and disables automatic remux/transcode fallback. It does not add
codec implementations of its own: TrueHD and the other formats the app converts to AC-3 play under
Force exactly as under Auto. It cannot guarantee that the TV accepts a stream.

Entering Force requires an explicit acknowledgement, initially focused on Cancel. The warning
names missing sound, incorrect pictures, freezes, crashes and the possibility that the app
cannot recover gracefully. It instructs the user to enable Force only if they know how to
restart the app and return to Auto. An enabled-state warning remains visible in Settings;
the quality controls explain that the saved quality is overridden. Returning to Auto or
Disabled needs no confirmation.

Audio passthrough remains the television's Digital Sound Output setting.

## Audio routes

The audio routes are designed against four rules, in this order of concern: resample as little as
possible and never turn lossless audio lossy where it can be avoided; as few branches as possible;
one clear, uniform logic rather than a case per situation; and it has to hold on many different TV
models, not only the one it was measured on.

This section covers the settings: the rows, what each route does, when a route is offered, and how
the output is fitted. How the bitstream routes work is in [audio-bypass.md](audio-bypass.md) (the
*GStreamer* routes) and [starfish-audio-routes.md](starfish-audio-routes.md) (the liblxa routes,
HBR and the PCM core); which TVs have what they need is in [lg-audio-stacks.md](lg-audio-stacks.md).
The owner's guide is [lossless-audio.md](lossless-audio.md).

**Playback → Audio output** has a row per format, each with its own route, then the
E-AC-3 bitrate, the eARC multichannel rates and, where liblxa is, the HBR Plugin. Saved on this
television as `audio_output`: `truehd`, `dts`, `dtshd`, `lpcm`, each one of `gst_passthrough`,
`liblxa_hbr`, `liblxa`, `decode_on_tv`, `passthrough`, `gst_lpcm`, `tv_pcm`, `convert_eac3`,
`convert_ac3`, `server_transcode`; `eac3_rate` (`high` or `standard`); `earc_rates` (the rates in
Hz; unset is 48, 96 and 192 kHz). There is no automatic choice: a chosen route is followed as
chosen, except where *GStreamer*'s bitstream goes as PCM or a liblxa
route does without liblxa (both below).

| Row | Routes, in order (label on that row) | Default |
|---|---|---|
| Dolby Digital / Digital Plus | System only: the TV plays them, and its Digital Sound Output decides whether a receiver gets them unchanged | System |
| Dolby TrueHD | GStreamer, liblxa + HBR Plugin, PCM via GStreamer, PCM via System, Convert to E-AC-3, Convert to AC-3, Server transcode | Convert to AC-3 |
| DTS (no HD extension) | GStreamer, liblxa, System, Passthrough, PCM via GStreamer, PCM via System, Convert to E-AC-3, Convert to AC-3, Server transcode | System |
| DTS-HD (MA, HRA, DTS:X; by the track's profile, `metadata::Stream::is_dts_hd`) | GStreamer, liblxa + HBR Plugin, PCM via GStreamer, PCM via System, Core via liblxa, Core via System, Core via Passthrough, Convert to E-AC-3, Convert to AC-3, Server transcode | Core via System |
| PCM / FLAC / ALAC | GStreamer, System, Convert to E-AC-3, Convert to AC-3, Server transcode | Convert to AC-3 |

The defaults are what the app did before the rows existed. The label names what happens to the
track (`appkit::track_menu::audio_route_label`): unchanged, only the path (*GStreamer*, the app's
own audio pipeline; *liblxa*, LG's Dolby Digital Plus pass-through; *System*, the TV's decoder;
*Passthrough*, the TV's sound output to the receiver); changed first, what it becomes (*Core via*,
*PCM via*, *Convert to*). The UI says PCM, never LPCM.

**What each route does**

- *GStreamer*: TrueHD, DTS and DTS-HD go out unchanged through the app's own GStreamer pipeline
  ([audio-bypass.md](audio-bypass.md)); a DTS row's core rides a 2-channel carrier at four times its
  rate, DTS-HD and TrueHD the 8-channel 192 kHz one. On the PCM row, and as *PCM via GStreamer* on
  the others, the app decodes the track and sends PCM through the same pipeline.
- *liblxa + HBR Plugin*: the whole TrueHD or DTS-HD frame on the DD+ carrier with HBR. *liblxa* and
  *Core via liblxa*: the DTS core alone on the DD+ carrier, no lease
  ([starfish-audio-routes.md](starfish-audio-routes.md)).
- *System*, *Core via System*: the track to the TV's DTS decoder, the core alone.
- *Passthrough*, *Core via Passthrough*: the DTS core as IEC 61937 bursts in the TV's PCM input (the
  PCM core, [starfish-audio-routes.md](starfish-audio-routes.md#the-pcm-core)), only while the sound
  output is a receiver.
- The routes through the TV's own output (*Passthrough*, *Core via Passthrough*, *liblxa*, *Core via
  liblxa*, *liblxa + HBR Plugin*) send DTS on only while the sound goes to a receiver; elsewhere the
  TV's decoder gets the track, or the server where the TV has none. So DTS is declared to the server
  past the TV's codec table for them only while the output is a receiver
  (`devcaps::dts_through_tv_output`), judged on the last reading, as before the rows existed: the
  first play after the output changes may be transcoded. The engine judges again on the reading made
  for the start; an output it could not read is not taken for a receiver, because on the TV's
  speakers these bursts are noise at full volume. The output is read only when such a route is
  chosen. TrueHD on *liblxa + HBR Plugin* away from a receiver is converted to AC-3 in the app.
- *PCM via System* (*System* on the PCM row): the app decodes the track and feeds the TV's own PCM
  input, declared `PCM` with `pcmInfo` (`S16LE`/`S24LE`/`S32LE` by the source's width, 24-bit for a
  decoded bitstream; `stereo` or `<N>-channel`; the rate in kHz).
- *Convert to E-AC-3*, *Convert to AC-3*: the app decodes the track and encodes it, declared
  `AC3 PLUS` or `AC3`.
- *Server transcode*: the format is not declared to the server. The device profile is built in one
  pass over the audio format table (`devcaps::AUDIO_FORMATS`, one entry per codec and profile set,
  each with its row): a codec none of whose formats is declared is dropped
  (`Caps::without_server_formats`), and one declared in part stays listed with a CodecProfile
  naming its declared format's tracks by `AudioProfile` (`Caps::partly_declared_audio`). DTS is the
  one such codec: with only the DTS-HD row on the server the DTS-HD profiles are refused, with only
  the DTS row there only they are taken. A row set to a route this TV lacks counts as the server's,
  as playback follows it. Should the server still send such a
  track, the demuxer refuses it before any audio is fed (`ff::demux`'s `audio_to_server`), so the server
  converts it. A conversion's audio list (`Capabilities::conversion_audio_codecs`) holds only what
  the TV plays under these rows ([jellyfin-playback.md](jellyfin-playback.md) names its codecs); a
  row on the server takes its codec off it, so the server never copies such a track through. What the server
  then copies or encodes is read from the stream that arrives, and the Load is declared from it. The server's answers are recorded in
  [jellyfin-audio-profile-probes-2026-12-16.md](measurements/jellyfin-audio-profile-probes-2026-12-16.md).

**Greyed out.** A route needs some of four abilities of the TV (`devcaps::needs`, one judgement
`devcaps::unmet`):
- *GStreamer*, for both GStreamer routes: the audio check `devcaps::readiness` passes
  ([audio-bypass.md](audio-bypass.md#the-audio-check)).
- *liblxa*: LG's liblxa sound stack, told by its GStreamer sink plugin
  ([starfish-audio-routes.md](starfish-audio-routes.md#finding-liblxa)).
- *HBR Plugin*: the `earc_route` lease node in the sandbox.
- *DTS decoder* (`devcaps::dts_decoder_from`): `DTS` in the TV's codec table, no refusal of a DTS
  Load stored for this firmware build, of any width, and LG's decoder plugin not saying otherwise.

The codec table alone is not trusted: where the TV has LG's decoder plugin and it takes no DTS, the
TV has no DTS decoder ([lg-audio-stacks.md](lg-audio-stacks.md#dts-decoders)). An LG G6 is the case:
its table (`/etc/umediaserver/device_codec_capability_config.json`, dated 2018-03-09, still listing
DRA, RA6 and Vorbis) lists `dts`, while its `lgaudiodec` registers no DTS decoder and its pipeline
answers a `DTS` Load with `type=18 num=601`; *System* and *Core via System* read as unavailable there
from the first start. A TV without that plugin keeps the table and the stored refusals, as before the
rows existed; on some such TVs the table is wrong, and the owner's guide tells their owners to set
the DTS and DTS-HD rows to *Server transcode* ([lg-audio-stacks.md](lg-audio-stacks.md#dts-decoders)).
A dts_restore_plus trusted by the `dtsrestore` trigger (below) counts as a DTS decoder: it decodes
through its own switch. A 601 does not name the audio, so it is stored only on proof
(`route::open_recovery`): the server's transcode rescued the play with the video copied and only the
audio converted, and that Load showed its first picture; two such rescues on one firmware build
(`LEARNED_REFUSAL_PROOFS`) apply it.

A route that lacks an ability stays listed, greyed out, and OK does nothing on it; the panel beside
the list says what the focused route does and lists its conditions, each ticked or crossed. A row
already set to a greyed-out route keeps it, its value greyed, and plays that format through the
server's transcode (`devcaps::playable_route`). What another setting decides (the sound output,
Digital Sound Output, the receiver's formats, WOW Orchestra) never greys a route; the panel says
where the TV's Digital Sound Output must be on Pass Through.

**GStreamer's bitstream as PCM.** *GStreamer* on the TrueHD, DTS and DTS-HD rows plays as *PCM via
GStreamer* where the bitstream cannot go out: on the TV's own mix, or at a sample rate its carrier
does not fit ([audio-bypass.md](audio-bypass.md#when-a-bitstream-goes-as-pcm)). The server is told the
same either way (`devcaps::attempt_caps`): the app handles both routes itself.

**A liblxa route without liblxa.** The liblxa routes play the DTS rows as *Passthrough* and TrueHD as
*Convert to AC-3* where the output or the receiver is known not to take LG's Dolby Digital Plus
pass-through, judged anew at every start
([starfish-audio-routes.md](starfish-audio-routes.md#when-the-dd-carrier-is-used)).

**dts_restore_plus on newer TVs (issue #50, unverified).** On the webOS 25/26 sets it targets,
[dts_restore_plus](https://github.com/josippapez/dts_restore_plus) adds its own DTS decoder to LG's
GStreamer pipeline and binds its own `/etc/gst/gstcool.conf`, which names its decoder switch
`adecswitch`. `devcaps::dts_restore_active` detects that line and the boot log says so. LG's own DTS
decoders stay ranked 0 there, so without more the app still converts DTS on the server. Whether
dts_restore_plus's decoder also serves this app's buffer-stream feed (and not only LG's own player)
has not been seen on a set, so the app keeps DTS for it only under the `dtsrestore` developer trigger
(`/tmp/nativejelly-dtsrestore`, a debug build). A TV whose own decoder plugin takes DTS is
unaffected.

**Fitting** (`route::audio_output::fit`: the value if offered, else the next one up, else the highest; 1, 3, 4,
5 and 7 channels padded by position to 2, 6 or 8, the missing channels silent, mono on both
sides). *PCM via GStreamer* on the TV's own mix (`tv_speaker*`, WOW Orchestra included) goes at the
track's rate; to an `external_arc` receiver its channels are fitted to the 2, 6 or 8 the receiver's
PCM descriptors take (a downmix when fewer: stereo, or 7.1 into 5.1), its rate to the rates they
declare for that many and, past stereo, to the ticked eARC multichannel rates; with none ticked it
folds to stereo (`route::audio_output::gst_lpcm`). *PCM via System* goes with the track's channels on the TV's
speakers, the receiver's PCM channels on an eARC or ARC receiver, stereo elsewhere, at 32, 44.1 or
48 kHz (`route::audio_output::tv_pcm`; higher rates to 48). *Convert to AC-3* takes the track's rate fitted to
32, 44.1 or 48 kHz (`route::audio_output::ac3_rate`), at most 5.1, 640 kb/s. *Convert to E-AC-3* always goes at
48 kHz, at most 5.1, at the E-AC-3 bitrate: 2 Mb/s (three-block frames) or 1 Mb/s (the standard
six-block frames every decoder takes). The app resamples with the bundled libswresample (64-tap
filter, phase shift 14, cutoff 0.95) and dithers only a 16-bit output whose samples it changed.
PCM's fit, *GStreamer*'s choice between the bitstream and PCM, and the liblxa routes' check read, at
the start, the sound output and the receiver's descriptors, both from a round of readings asked for
once the stream is open and its audio track is known. A start whose track plays on one of these
routes, or on *Passthrough*, issues its Load when the answer is in (`player::engine::facts_ready`);
the spinner keeps turning, and a TV that does not answer reads as unknown after at most 1.8 s.
Each round reads the receiver first (`getSystemSettings`, `getARCState`) and the output last, so the
output's answer stands for the pair; the cost is that the output's answer waits for the two receiver
calls, tens of milliseconds as a rule. Only the two bitstream checks use the eARC state. An unknown
output counts as neither the speakers nor a receiver: *PCM via System* goes in stereo and *PCM via
GStreamer* as the track is, padded. A receiver with no descriptors read, or none for PCM, takes
stereo at 32, 44.1 and 48 kHz. A set whose sound output cannot be read (no bus registration, or
`getSoundOutput` refused) answers every later request at once as unknown, and so does the host
simulator.

**eARC multichannel rates** (the row reads *eARC rates*; a multi-select of 32, 44.1, 48, 88.2, 96,
176.4 and 192 kHz: OK ticks or unticks a rate and stays, Back saves; the row lists up to three
ticked rates and more as the lowest to the highest with how many, "32–192 kHz (7)") says which rates
audio with more than two channels goes over eARC at. A TV's eARC output can play fewer rates than
the receiver declares, and nothing on the TV says which: a rate it lacks is silent, while one left
unticked only costs a resample to the next. They also decide which DTS cores *GStreamer* sends as
they are ([audio-bypass.md](audio-bypass.md#when-a-bitstream-goes-as-pcm)). Hence the default, the
48 kHz family; an owner whose TV plays more can tick them. Stereo PCM, plain ARC, WOW Orchestra,
the TV's speakers and the encoders are not affected.

**Migration.** The rows replaced *DTS to receiver* and *Dolby TrueHD to receiver*
(`dts_passthrough`, `truehd_passthrough`). At the first boot each row the owner has not set is
written once as its earlier setting reads on this TV, so a later plugin or firmware never moves it
(`Session::with_audio_output_migrated`). An old On used liblxa on webOS 6 only, so only there, with
liblxa, is DTS On *liblxa* (DTS-HD *liblxa + HBR Plugin* with the plugin, else *Core via liblxa*)
and TrueHD On *liblxa + HBR Plugin* with the plugin. Otherwise DTS On is *Passthrough* (*Core via
Passthrough* on DTS-HD) and TrueHD On *Convert to AC-3*, as they played before, and the owner can
choose a liblxa route by hand. Off is the default. The PCM row never reads them. A stored route the
row does not offer reads as unset.

**What the owner sees and the log.** During playback the Info card shows three lines under its
tag row: *Audio track* (the source's codec, channels and rate), *Audio output* (the route by its
row's label; *System* for a track no row covers) and *Output format*, written like the track, from
the pipeline's own state (`player::audio_format`): the converter's output, a DTS core's own header,
or the demuxed stream as it is, the server's transcode included. The event log has, at boot,
`audio routes: truehd=… dts=… dtshd=… lpcm=… eac3_rate=… earc_rates=…` by the stored names, a
`settings: audio routes migrated` line with each moved row's value before and after, and for each
playback `start_bufferfeed: audio route …` and `audio out: <codec> <channels> ch <rate> Hz`.

**Debug triggers** (a debug build, for one boot, never saved): `/tmp/nativejelly-passthrough` holds
comma-separated `row=route` pairs as stored (`truehd=gst_passthrough,dtshd=server_transcode`),
`eac3_rate=high|standard` and `earc_rates=44100,48000,96000` (or `earc_rates=none`).
`/tmp/nativejelly-settings` opens `advanced-audio`, `picker-audio-dolby`, `picker-audio-truehd`,
`picker-audio-dts`, `picker-audio-dtshd`, `picker-audio-lpcm`, `picker-eac3-rate`,
`picker-earc-rates` or `picker-hbr-plugin`.

## Jellyfin user preferences

**Audio & subtitle languages** edits the four playback fields of the signed-in user's Jellyfin
`UserConfiguration` (`jf/preferences.rs`, issue #41):

| Row | Field | Options |
|---|---|---|
| Preferred audio language | `AudioLanguagePreference` | No preference, or one of the server's languages |
| Subtitles | `SubtitleMode` | As the file marks them (`Default`), When audio isn't in the subtitle language (`Smart`), Always, Only forced subtitles (`OnlyForced`), Off (`None`) |
| Subtitle language | `SubtitleLanguagePreference` | No preference, or one of the server's languages |
| Default audio track | `PlayDefaultAudioTrack` | Play the file's default track, or Prefer my audio language |

The values live on the server, per user, so every Jellyfin client of that user shares them, and
nothing is stored on the television. Playback reads them from `/Users/Me` at each start
(`Jf::language_prefs`), so a save applies from the next playback.

A load reads `GET /Users/Me` (its `Id` must be the signed-in user, or the answer is refused as
stale) and `GET /Localization/Cultures`. The languages are the server's list, keyed by
`ThreeLetterISOLanguageName` (`eng`, `fre`): the codes the server stores and reports on a stream,
and the list jellyfin-web's settings page offers. A stored code the server no longer lists stays
visible and selected.

`POST /Users/Configuration?userId=` replaces the WHOLE configuration, so a save reads
`/Users/Me` again, changes only the field picked, and sends every other field back as the server
gave it. If the four fields no longer match what the page showed (another client changed them),
the save is refused as stale and the page reloads instead of overwriting a change nobody saw. A
pick of the value already checked sends nothing. Confirmed values stay authoritative if a save
fails; the page offers Retry. A request captured under one sign-in cannot be saved under another.

Jellyfin has no forced-subtitle preference beside the mode, so the Plex-era *Forced subtitles*
row is gone; `OnlyForced` is a Subtitles mode.

## Verification boundary

Host tests drive the load and save against a fake server (`jf/preferences_tests.rs`). A real
user's preferences must not be changed as part of verification: use a throwaway user on a test
server.

Host tests cannot establish DTS sound, synchronization, resource allocation or DTS-HD core
acceptance. Those require the synthetic DTS fixture and server-backed playback on the television.
A muted device run proves pipeline behavior, not audible output.

A DTS track is judged by the core it is fed as, not by its declared width. Every DTS stream is
fed as its core (`ff::dts_core_packet`), and a DTS core is at most 5.1, so a decoder whose table
row takes six channels is offered any DTS source, DTS-HD MA 7.1 included
(`devcaps::fed_audio_channels`, `devcaps::source_channel_ceiling`); a narrower DTS row or a learned
refusal still bounds it, and a track with no usable channel count still converts. The demuxer proves
the claim per packet: it reads the core's own AMODE and LFE bits (`ff::dts_core_channels`) and a
core wider than 5.1 refuses the native feed, before any audio is fed, as an unsupported header
that the open recovery converts on the server.

### Implementation verification — 2026-09-27

- `make check` passed: default and hostsim Rust suites, feature checks, native helpers and the
  Python harness. After the final initial-load focus correction, all ten composed Settings
  tests passed, including load/retry focus, save focus, and Force confirmation/cancellation.
- Shipping-feature check (`--no-default-features`, `CARGO_INCREMENTAL=0`), ARM cross-build,
  ELF assertions, and the supported firmware loader matrix passed. No new FFI was introduced.
- All three committed replay anchors were freshly recorded after the state-shape change and
  passed both Targets and Resolve: six runs, every difference counter zero. The alphabet adds
  only source-backed Direct Play enum values and fixed Settings copy.
- Simulator: full account language picker, initial focus, regional-code save to the mock,
  warning with Cancel selected, and persistent Force/quality-override presentation inspected.
- LG webOS 4.10.2 debug install: Force warning and persistent enabled-state copy captured and
  inspected. A server-backed H.264/AC3 case passed while Force was persisted, using the managed
  Guest test identity. Direct Play was then returned to Auto.
- Native H.264/DTS 5.1 synthetic playback passed all pipeline assertions, including declaration,
  video binding, clock progress, displayed frames and in-place seeking.
- DTS-HD MA 5.1 core playback passed the same assertions using a temporary interoperability
  fixture. The public source sample's truncated tail was removed before looping its valid first
  3.4 seconds; every one of the resulting 5,532 audio packets contained a complete core. The
  malformed packet guard remains intact. The sample media is not distributed in this repository.

The television remained muted with its panel off. These results do not claim audible output
verification, and no real Plex account language preferences were written. The throwaway-account
PMS propagation measurement was never made, and is moot since #41: the page no longer writes plex.tv.
