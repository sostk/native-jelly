//! `friendly_codec`: the track menu's and the Info card's name for every codec the app handles, in
//! every spelling it accepts. Written before the names moved into the audio format table
//! (`devcaps::AUDIO_FORMATS`), and unchanged by the move.

use super::*;

#[test]
fn friendly_codec_names_every_codec_in_every_spelling() {
    for (codec, name) in [
        ("truehd", "Dolby TrueHD"), ("TrueHD", "Dolby TrueHD"), ("TRUEHD", "Dolby TrueHD"),
        ("eac3", "Dolby Digital Plus"), ("EAC3", "Dolby Digital Plus"), ("ec-3", "Dolby Digital Plus"), ("EC-3", "Dolby Digital Plus"),
        ("ac3", "Dolby Digital"), ("AC3", "Dolby Digital"),
        ("dts", "DTS"), ("DTS", "DTS"), ("dca", "DTS"), ("DCA", "DTS"),
        ("aac", "AAC"), ("AAC", "AAC"),
        ("flac", "FLAC"), ("Flac", "FLAC"),
        ("opus", "Opus"), ("OPUS", "Opus"), ("Opus", "Opus"),
        ("mp3", "MP3"), ("MP3", "MP3"),
        ("alac", "ALAC"), ("vorbis", "VORBIS"), ("mlp", "MLP"),
        ("pcm_s16le", "PCM_S16LE"), ("pcm_bluray", "PCM_BLURAY"), ("PCM_S24BE", "PCM_S24BE"),
        ("srt", "SRT"), ("pgs", "PGS"), ("ass", "ASS"), ("h264", "H264"), ("", ""),
    ] {
        assert_eq!(friendly_codec(codec), name, "{codec:?}");
    }
}
