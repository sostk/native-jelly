# Multichannel PCM while the TV mixes, on an LG G6 — 2026-12-23

Which channels of multichannel PCM reach the receiver, with the TV mixing the sound and with it
passed through. *PCM via GStreamer* and *GStreamer* on the PCM row send PCM this way
([audio-bypass.md](../audio-bypass.md#pcm)).

**Result:** while the TV mixes, the four surrounds of 8-channel PCM are lost and the fronts, the
centre and the LFE are kept. 6-channel PCM keeps all six channels in both modes, and so does 7.1
PCM passed through. The same 7.1 track converted to AC-3 keeps all eight channels while the TV
mixes. Apart from that, some first playbacks of multichannel PCM after the TV wakes lose every channel
but the front left and right ([below](#the-first-playback-after-the-tv-wakes)).

## Setup

- **TV:** an LG OLED65G6 (webOS 26, release 11.2.0) with an LG S80TR soundbar on eARC, screen off.
- **Mode:** Digital Sound Output set through the settings service on the `media` input: `auto`, in
  which the TV mixes, or `passThrough`. The mode in effect is the last number of the TV's eARC
  output type, read during each playback: 1 while the TV mixes, 0 when it does not.
- **Builds:** debug packages of `30895bc1` merged with `main` (*new*), and of `52ad4f6e` (*old*).
- **Clips:** FLAC at 48 kHz (24-bit PCM for 5.1) with one steady sine per channel, each of another
  frequency, all channels at once. *7.1* and *7.1(wide)* hold the same samples and differ only in the
  layout they name: the last two channels are SL and SR in one and FLC and FRC, which the app mixes
  into FL and FR, in the other.
- **Measure:** a microphone at a fixed place and soundbar volume. Each number is the median level of
  that channel's sine from 8 s on, in dB over the noise beside it. Up to about 6 is silence. The
  numbers compare one channel between rows, not the channels with each other: each has its own
  frequency and path to the microphone.

## Results

| Clip | Sent as | Build | eARC output type | FL | FR | FC | LFE | BL | BR | SL | SR |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 7.1 | PCM, mixed | new | `2,1,8,0,1` | 35 | 36 | 54 | 32 | **3** | **4** | **2** | **3** |
| 7.1, repeated | PCM, mixed | new | `2,1,8,0,1` | 39 | 37 | 56 | 33 | **4** | **4** | **2** | **3** |
| 7.1 | PCM, mixed | old | `2,1,8,0,1` | 35 | 37 | 55 | 34 | **4** | **4** | **1** | **2** |
| 7.1 | PCM, passed through | new | `2,1,8,0,0` | 38 | 37 | 57 | 33 | 38 | 32 | 24 | 36 |
| 7.1 | PCM, passed through | old | `2,1,8,0,0` | 37 | 38 | 56 | 32 | 37 | 32 | 25 | 36 |
| 7.1, only FC, SL and SR | PCM, mixed | new | `2,1,8,0,1` | – | – | 58 | – | – | – | **0** | **3** |
| 7.1, only FC, SL and SR | PCM, passed through | new | `2,1,8,0,0` | – | – | 57 | – | – | – | 26 | 37 |
| 5.1 | PCM, mixed | new | `2,1,6,0,1` | 44 | 38 | 35 | 28 | – | – | 21 | 36 |
| 5.1 | PCM, mixed | old | `2,1,6,0,1` | 41 | 36 | 33 | 26 | – | – | 21 | 36 |
| 5.1 | PCM, passed through | new | `2,1,6,0,0` | 32 | 26 | 21 | 23 | – | – | 13 | 23 |
| 5.1 | PCM, passed through | old | `2,1,6,0,0` | 41 | 39 | 34 | 26 | – | – | 24 | 37 |
| 7.1 | *Convert to AC-3*, mixed | new | `2,7,0,0,1` | 38 | 38 | 57 | 34 | 36 | 28 | 23 | 38 |
| 7.1 | *PCM via System*, which the TV mixes to stereo | new | `2,1,0,0,1` | 33 | 30 | 38 | 7 | 41 | 33 | **2** | **2** |

| Clip | Sent as | Build | eARC output type | FL | FR | FC | LFE | BL | BR | FLC | FRC |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 7.1(wide) | PCM, mixed | new | `2,1,8,0,1` | 27 | 28 | 47 | 26 | **5** | **6** | 27 | 35 |
| 7.1(wide) | PCM, passed through | new | `2,1,8,0,0` | 28 | 29 | 49 | 25 | 31 | 25 | 32 | 38 |

Nothing the app sends depends on the mode, and all eight channels arrive when the TV does not mix. So
the TV's mixing drops the surrounds, not the app's order of channels. *PCM via System*, played once,
goes through the TV's own player: its stereo mix left out SL and SR.

## The first playback after the TV wakes

The first playback after each wake from standby, in four rounds. A bad one had only the front left and
right, with every other channel silent.

| Multichannel PCM | First playbacks | Bad |
|---|---|---|
| The TV mixes (5.1, 6.0 and 7.1) | 10 | 4 |
| Passed through (5.1) | 4 | 0 |

- Four passed-through playbacks are too few to show that the fault never happens there.
- A bad playback stayed so to the end of the recording, 57 s in the longest, with the front left and
  right 4 to 15 dB lower than in a good one.
- In the three rounds that played something after a bad start, the next playback had its centre. No
  playback after the first one had this fault.
- The three mixed first playbacks that were paused and then seeked were all good, so whether a pause
  or a seek brings the channels back is not known.
- The time since the wake does not separate good from bad: with the TV mixing, one started 36 s after
  the TV's boot was bad, one at 46 s good, and those at about 78 s were both.
- The app's log does not separate them either. The soundbar reported the signal lost and back once in
  three of the four bad starts and twice in nearly all good ones. That fits a soundbar that misses the
  change from the idle stereo signal to multichannel, which is an inference.
- Something else, seen in good first and later playbacks alike: at the start, the surrounds, the LFE or
  all channels can come in some seconds late. That is not counted as bad here.
- The 5.1 clip's left surround is weak at the microphone and near the noise in some good playbacks, so
  good or bad was judged by the centre and the right surround.

## Not covered

- **WOW Orchestra and the TV's own speakers** also play through the TV's mix, so 7.1 PCM probably
  loses its surrounds there too. That is an inference: no channel-by-channel test was made there. Their
  first playback after a wake was not tested either.
- **First playbacks of 6.0 and 7.1 with the sound passed through.**
- **Other TVs and receivers.**
