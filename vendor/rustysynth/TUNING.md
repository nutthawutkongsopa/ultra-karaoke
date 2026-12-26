# Vendored rustysynth 1.3.8 (MIT, see LICENSE.txt)

Copied from crates.io `rustysynth-1.3.8` with two changes. In `src/voice.rs`:

- A note's gain (velocity + initial attenuation) is clamped at **+4 dB** instead of 0 dB
  (`MAX_NOTE_GAIN_DB`). BASSMIDI, which HandyKaraoke uses, lets presets with negative initial
  attenuation (often piano and bass in karaoke SoundFonts) sit about 4 dB above the other
  parts. With the 0 dB clamp they sank into the accompaniment and the mix sounded flat.

In `src/soundfont.rs`, `SoundFont::mapped` leaves the samples in the file (memory-mapped), for
Android TVs with 2 GB; it needs `memmap2`.

`src/player.rs` `SYNTH_GAIN` then brings the overall level back to HandyKaraoke's.

Measured on one karaoke song, rendered with the same SoundFont in HandyKaraoke 2.4.1
(BASSMIDI) and here, per-channel level relative to the whole mix:

| | difference from BASSMIDI (rms over channels) |
|---|---|
| upstream rustysynth | 2.94 dB (accompaniment ~3.5 dB too loud) |
| this copy | 0.87 dB |

Re-measure with the ignored test `reference_render` in `src/player.rs`.
Line endings are CRLF as in the upstream package; keep them so `diff` shows only the change.
