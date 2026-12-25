# Lossless audio to a receiver

Many LG televisions cannot decode DTS, and none plays Dolby TrueHD from an app. With an AV receiver
or soundbar, Native Jelly can send these soundtracks to it unchanged, and the receiver decodes them.

**Set it up**

1. Connect the receiver by HDMI eARC/ARC or optical, and make it the TV's sound output
   (*Settings → Sound → Sound Out*).
2. Set *Settings → Sound → Advanced Settings → Digital Sound Output* to **Pass Through**.
3. In Native Jelly, open *Settings → Video & playback → Audio output*. Each format has a row
   (Dolby TrueHD, DTS, DTS-HD, PCM / FLAC / ALAC); choose how it leaves the app. Dolby Digital and
   Dolby Digital Plus are always played by the TV, and its Digital Sound Output decides whether
   the receiver gets them unchanged. The first time the page opens it may show a spinner while
   the app looks at what the TV can do.

The app keeps to a choice, with two exceptions. **GStreamer** sends PCM instead of the unchanged
soundtrack when the soundtrack's sample rate cannot be sent, or when the TV's own speakers play the
sound (WOW Orchestra included). The **liblxa** choices need a receiver on HDMI ARC or eARC that takes
Dolby Digital Plus, and **liblxa + HBR Plugin** one on eARC; with another output or receiver, DTS goes
as with **Passthrough** and TrueHD is converted to AC-3. The app looks at the output at every start, so
the choice works again as soon as such a receiver is back. A choice that needs something this TV does not have is shown greyed
out; a row already set to one plays that format through the Jellyfin server's transcode.
The panel beside the list says what the focused choice does and what it needs.

**The choices**

| Choice | What happens | Works when |
|---|---|---|
| GStreamer | The soundtrack goes out unchanged through the app's own audio pipeline (on the PCM row: the app's PCM), or as PCM where it cannot | the TV has GStreamer audio (tested on webOS 25 and 26); a bitstream needs an eARC receiver |
| liblxa + HBR Plugin | Unchanged inside LG's Dolby Digital Plus pass-through, on the 8-channel high-bitrate link | the TV has LG's liblxa (2019–2021 LG TVs) and the HBR Plugin (rooted TV, see below); the receiver is on eARC and takes Dolby Digital Plus |
| liblxa, Core via liblxa | The DTS core inside LG's Dolby Digital Plus pass-through | the TV has LG's liblxa; the receiver is on ARC or eARC and takes Dolby Digital Plus |
| System, Core via System | The DTS core to the TV's own decoder | the TV decodes DTS |
| Passthrough, Core via Passthrough | The DTS core through the TV's sound output to the receiver | the TV's Digital Sound Output is on Pass Through |
| PCM via GStreamer, PCM via System | The app decodes the soundtrack and sends PCM, through its own pipeline or to the TV's player | as GStreamer; always |
| Convert to E-AC-3, Convert to AC-3 | The app decodes the soundtrack and encodes Dolby Digital Plus or Dolby Digital | always |
| Server transcode | The Jellyfin server converts it | always |

The defaults are what Native Jelly always did: TrueHD and PCM convert to AC-3, DTS and DTS-HD go
to the TV's decoder (on a TV without one, to the server). A TV that had *DTS to receiver* or
*Dolby TrueHD to receiver* on keeps the route it had, written once into the rows. One thing changes
there: on webOS 6 without the HBR Plugin, DTS-HD MA now reaches the receiver as its DTS 5.1 core,
where up to v0.13.0 the lossless stream went out when it fitted. The HBR Plugin sends it whole.

**DTS without sound.** Some TVs cannot decode DTS, but Native Jelly cannot tell, because they lack
LG's decoder plugin and their own list of formats names DTS: by their firmware, the B5, B6,
NANO80A6, NU850B6, UR78 and a 2022 QNED816 still on webOS 22. With the defaults, DTS there is
likely to play without sound. On such a TV, set the DTS and DTS-HD rows to **Server transcode**.
This is read from LG's firmware, not tested on these TVs
([lg-audio-stacks.md](lg-audio-stacks.md#dts-decoders)).

**Which TVs**

Native Jelly does not go by the model: it checks what the TV has, and greys out the choices this
TV cannot use.

- **GStreamer** needs LG's own audio module, which the C, G and M series OLEDs have from 2022 on
  (webOS 23 and later). It is tested on a 2026 G6 on webOS 26, and DTS / DTS-HD / DTS:X on a
  2025 G5 on webOS 25 (TrueHD not yet tested on G5). LG's own firmware for the C2, C3, C4, G4 and
  C5 has everything it needs, but those TVs have not been tested with Native Jelly yet. The B
  series OLEDs and the other LCD models checked (QNED, NANO, UT, UA, NU) do not have it, so the
  choice is greyed out there; one 2023 LCD platform (QNED756RA, UR91) does.
- **liblxa** is on LG TVs from 2019 to 2021 (webOS 4.5 to 6), such as the CX and C1. Digital Sound
  Output must be on **Pass Through**; otherwise DTS and TrueHD through liblxa can play without sound.
- For lossless DTS and TrueHD through GStreamer, the receiver must be on eARC and take the format,
  Digital Sound Output must be on **Pass Through**, and WOW Orchestra must be off.
- For 7.1 PCM through GStreamer, the receiver must be on eARC and Digital Sound Output on
  **Pass Through**. Otherwise the TV mixes the sound, and on a G6 the four surrounds of 7.1 are then
  silent; 5.1 keeps all its channels ([measured](measurements/pcm-7.1-mixing-g6-2026-12-23.md)).
- If multichannel PCM through GStreamer plays with only the front left and right in the first playback
  after the TV wakes, start the playback again. A G6 did this in some first playbacks while the TV
  mixed the sound; every later one had its centre.

The evidence for each TV is in [lg-audio-stacks.md](lg-audio-stacks.md).

**E-AC-3 bitrate** sets Convert to E-AC-3's bitrate. **eARC rates** (its page is *eARC
multichannel rates*) sets the sample rates at which PCM with more than two channels goes over
eARC; some TVs and receivers play other rates silent (an LG G6 with an S80TR plays only 48, 96 and
192 kHz, the default).

During playback the Info card shows the soundtrack, the choice it took and the format the app
actually sends.

**What reaches the receiver**

| Soundtrack | GStreamer | liblxa + HBR Plugin | Passthrough, liblxa |
|---|---|---|---|
| DTS | DTS | DTS | DTS 5.1 core |
| DTS-HD MA | full rate | full rate | its DTS 5.1 core |
| DTS:X | DTS:X | DTS:X | its DTS core |
| Dolby TrueHD / Atmos | TrueHD and Atmos | TrueHD and Atmos | not offered |

With WOW Orchestra the TV mixes everything itself, so GStreamer sends PCM there, and it becomes the
TV's mix.

**The HBR Plugin on rooted TVs.** Full-rate DTS-HD MA, DTS:X and TrueHD/Atmos through liblxa need
the TV's HDMI eARC link in its 8-channel high-bitrate mode, which LG does not open to an app. On a
rooted TV the `earc_route` kernel module from [dts_restore_plus](https://github.com/josippapez/dts_restore_plus)
can. Native Jelly uses it whenever a package on the TV provides the module's `/dev/earc_route`
lease node in Native Jelly's sandbox. On a TV with liblxa there are two ways to install it, both
opt-in:

- **From Native Jelly.** *Audio output → HBR Plugin → Install* (greyed out where Homebrew
  Channel reports that the TV is not rooted). Native Jelly downloads the module from this repository at a pinned
  commit, refuses it unless its SHA-256 matches the one built into the app, and installs it as root
  through the Homebrew Channel, loaded now and at every start of the TV. The module is built for
  the kernel of webOS 6 TVs; on another kernel the install is refused with the reason and nothing is
  left on the TV. **Do not install** removes it again.
- **With Native Jelly HBR**, a small companion app in [`companion/hbr/`](../companion/hbr/) that does
  the same in five guided steps.

The module runs in the TV's kernel, so use it at your own risk. dts_restore_plus's **DTS Enabler**
(2.86.9 and later) ships the same module with these HBR hooks, switched off, and leaves apps to
switch them on themselves. With it installed, Native Jelly's install uses DTS Enabler's module
instead of loading a second one: it only switches HBR on and puts the lease node in Native Jelly's
sandbox, and **Do not install** puts DTS Enabler's settings back. Tested on an LG C1 (webOS 6) with
a Sony STR-DN1080 and with an LG soundbar on eARC.

For developers: the settings are in [playback-settings.md](playback-settings.md#audio-routes),
and how the routes work in [audio-bypass.md](audio-bypass.md) and
[starfish-audio-routes.md](starfish-audio-routes.md).
