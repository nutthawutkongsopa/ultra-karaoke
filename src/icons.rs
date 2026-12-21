//! Built-in instrument pictures, embedded so default groups have pictures on a fresh install
//! and in the single-file .exe. A group's icon is either a file path or `builtin:<name>`.
//!
//! - `assets/icons/gen/`: 118 instruments generated for this project with ChatGPT (owned by the
//!   project author), cut out of one sheet and made transparent.
//! - `assets/icons/*.png`: Microsoft Fluent Emoji 3D (MIT, `assets/icons/LICENSE-fluentui-emoji`),
//!   listed as `fluent_*`.

pub const PREFIX: &str = "builtin:";

pub static BUILTIN: &[(&str, &[u8])] = &[
    ("grand_piano", include_bytes!("../assets/icons/gen/grand_piano.png")),
    ("upright_piano", include_bytes!("../assets/icons/gen/upright_piano.png")),
    ("grand_piano_2", include_bytes!("../assets/icons/gen/grand_piano_2.png")),
    ("keyboard", include_bytes!("../assets/icons/gen/keyboard.png")),
    ("pipe_organ", include_bytes!("../assets/icons/gen/pipe_organ.png")),
    ("electric_guitar", include_bytes!("../assets/icons/gen/electric_guitar.png")),
    ("acoustic_guitar", include_bytes!("../assets/icons/gen/acoustic_guitar.png")),
    ("electric_guitar_2", include_bytes!("../assets/icons/gen/electric_guitar_2.png")),
    ("violin", include_bytes!("../assets/icons/gen/violin.png")),
    ("cello", include_bytes!("../assets/icons/gen/cello.png")),
    ("double_bass", include_bytes!("../assets/icons/gen/double_bass.png")),
    ("harp", include_bytes!("../assets/icons/gen/harp.png")),
    ("zither", include_bytes!("../assets/icons/gen/zither.png")),
    ("koto", include_bytes!("../assets/icons/gen/koto.png")),
    ("banjo", include_bytes!("../assets/icons/gen/banjo.png")),
    ("mandolin", include_bytes!("../assets/icons/gen/mandolin.png")),
    ("lute", include_bytes!("../assets/icons/gen/lute.png")),
    ("acoustic_guitar_2", include_bytes!("../assets/icons/gen/acoustic_guitar_2.png")),
    ("electric_bass", include_bytes!("../assets/icons/gen/electric_bass.png")),
    ("electric_bass_2", include_bytes!("../assets/icons/gen/electric_bass_2.png")),
    ("banjo_2", include_bytes!("../assets/icons/gen/banjo_2.png")),
    ("sitar", include_bytes!("../assets/icons/gen/sitar.png")),
    ("mandolin_2", include_bytes!("../assets/icons/gen/mandolin_2.png")),
    ("lute_2", include_bytes!("../assets/icons/gen/lute_2.png")),
    ("saxophone", include_bytes!("../assets/icons/gen/saxophone.png")),
    ("trumpet", include_bytes!("../assets/icons/gen/trumpet.png")),
    ("trombone", include_bytes!("../assets/icons/gen/trombone.png")),
    ("tuba", include_bytes!("../assets/icons/gen/tuba.png")),
    ("french_horn", include_bytes!("../assets/icons/gen/french_horn.png")),
    ("trumpet_2", include_bytes!("../assets/icons/gen/trumpet_2.png")),
    ("flute", include_bytes!("../assets/icons/gen/flute.png")),
    ("piccolo", include_bytes!("../assets/icons/gen/piccolo.png")),
    ("clarinet", include_bytes!("../assets/icons/gen/clarinet.png")),
    ("clarinet_2", include_bytes!("../assets/icons/gen/clarinet_2.png")),
    ("bassoon", include_bytes!("../assets/icons/gen/bassoon.png")),
    ("oboe", include_bytes!("../assets/icons/gen/oboe.png")),
    ("english_horn", include_bytes!("../assets/icons/gen/english_horn.png")),
    ("pan_flute", include_bytes!("../assets/icons/gen/pan_flute.png")),
    ("harmonica", include_bytes!("../assets/icons/gen/harmonica.png")),
    ("accordion", include_bytes!("../assets/icons/gen/accordion.png")),
    ("accordion_2", include_bytes!("../assets/icons/gen/accordion_2.png")),
    ("melodica", include_bytes!("../assets/icons/gen/melodica.png")),
    ("recorder", include_bytes!("../assets/icons/gen/recorder.png")),
    ("recorder_2", include_bytes!("../assets/icons/gen/recorder_2.png")),
    ("ocarina", include_bytes!("../assets/icons/gen/ocarina.png")),
    ("shakuhachi", include_bytes!("../assets/icons/gen/shakuhachi.png")),
    ("trumpet_3", include_bytes!("../assets/icons/gen/trumpet_3.png")),
    ("trumpet_4", include_bytes!("../assets/icons/gen/trumpet_4.png")),
    ("cornet", include_bytes!("../assets/icons/gen/cornet.png")),
    ("flugelhorn", include_bytes!("../assets/icons/gen/flugelhorn.png")),
    ("french_horn_2", include_bytes!("../assets/icons/gen/french_horn_2.png")),
    ("french_horn_3", include_bytes!("../assets/icons/gen/french_horn_3.png")),
    ("tuba_2", include_bytes!("../assets/icons/gen/tuba_2.png")),
    ("euphonium", include_bytes!("../assets/icons/gen/euphonium.png")),
    ("sousaphone", include_bytes!("../assets/icons/gen/sousaphone.png")),
    ("trombone_2", include_bytes!("../assets/icons/gen/trombone_2.png")),
    ("violin_2", include_bytes!("../assets/icons/gen/violin_2.png")),
    ("viola", include_bytes!("../assets/icons/gen/viola.png")),
    ("cello_2", include_bytes!("../assets/icons/gen/cello_2.png")),
    ("marimba", include_bytes!("../assets/icons/gen/marimba.png")),
    ("vibraphone", include_bytes!("../assets/icons/gen/vibraphone.png")),
    ("glockenspiel", include_bytes!("../assets/icons/gen/glockenspiel.png")),
    ("xylophone", include_bytes!("../assets/icons/gen/xylophone.png")),
    ("xylophone_2", include_bytes!("../assets/icons/gen/xylophone_2.png")),
    ("timpani", include_bytes!("../assets/icons/gen/timpani.png")),
    ("snare_drum", include_bytes!("../assets/icons/gen/snare_drum.png")),
    ("bass_drum", include_bytes!("../assets/icons/gen/bass_drum.png")),
    ("cymbal", include_bytes!("../assets/icons/gen/cymbal.png")),
    ("hihat", include_bytes!("../assets/icons/gen/hihat.png")),
    ("triangle", include_bytes!("../assets/icons/gen/triangle.png")),
    ("tambourine", include_bytes!("../assets/icons/gen/tambourine.png")),
    ("djembe", include_bytes!("../assets/icons/gen/djembe.png")),
    ("bongos", include_bytes!("../assets/icons/gen/bongos.png")),
    ("congas", include_bytes!("../assets/icons/gen/congas.png")),
    ("drum_kit", include_bytes!("../assets/icons/gen/drum_kit.png")),
    ("djembe_2", include_bytes!("../assets/icons/gen/djembe_2.png")),
    ("djembe_3", include_bytes!("../assets/icons/gen/djembe_3.png")),
    ("chimes", include_bytes!("../assets/icons/gen/chimes.png")),
    ("sleigh_bells", include_bytes!("../assets/icons/gen/sleigh_bells.png")),
    ("castanets", include_bytes!("../assets/icons/gen/castanets.png")),
    ("guiro", include_bytes!("../assets/icons/gen/guiro.png")),
    ("shaker", include_bytes!("../assets/icons/gen/shaker.png")),
    ("maracas", include_bytes!("../assets/icons/gen/maracas.png")),
    ("bongos_2", include_bytes!("../assets/icons/gen/bongos_2.png")),
    ("claves", include_bytes!("../assets/icons/gen/claves.png")),
    ("wood_block", include_bytes!("../assets/icons/gen/wood_block.png")),
    ("cabasa", include_bytes!("../assets/icons/gen/cabasa.png")),
    ("cowbell", include_bytes!("../assets/icons/gen/cowbell.png")),
    ("jakhe", include_bytes!("../assets/icons/gen/jakhe.png")),
    ("kalimba", include_bytes!("../assets/icons/gen/kalimba.png")),
    ("shamisen", include_bytes!("../assets/icons/gen/shamisen.png")),
    ("moon_lute", include_bytes!("../assets/icons/gen/moon_lute.png")),
    ("saw_u", include_bytes!("../assets/icons/gen/saw_u.png")),
    ("pipa", include_bytes!("../assets/icons/gen/pipa.png")),
    ("moon_lute_2", include_bytes!("../assets/icons/gen/moon_lute_2.png")),
    ("zither_2", include_bytes!("../assets/icons/gen/zither_2.png")),
    ("khim", include_bytes!("../assets/icons/gen/khim.png")),
    ("harp_2", include_bytes!("../assets/icons/gen/harp_2.png")),
    ("ocarina_2", include_bytes!("../assets/icons/gen/ocarina_2.png")),
    ("khlui", include_bytes!("../assets/icons/gen/khlui.png")),
    ("pan_flute_2", include_bytes!("../assets/icons/gen/pan_flute_2.png")),
    ("bamboo_flute", include_bytes!("../assets/icons/gen/bamboo_flute.png")),
    ("didgeridoo", include_bytes!("../assets/icons/gen/didgeridoo.png")),
    ("bagpipe", include_bytes!("../assets/icons/gen/bagpipe.png")),
    ("concertina", include_bytes!("../assets/icons/gen/concertina.png")),
    ("hurdy_gurdy", include_bytes!("../assets/icons/gen/hurdy_gurdy.png")),
    ("lute_3", include_bytes!("../assets/icons/gen/lute_3.png")),
    ("fiddle", include_bytes!("../assets/icons/gen/fiddle.png")),
    ("bagpipe_2", include_bytes!("../assets/icons/gen/bagpipe_2.png")),
    ("klong_tad", include_bytes!("../assets/icons/gen/klong_tad.png")),
    ("steel_drum", include_bytes!("../assets/icons/gen/steel_drum.png")),
    ("gong", include_bytes!("../assets/icons/gen/gong.png")),
    ("ching_bell", include_bytes!("../assets/icons/gen/ching_bell.png")),
    ("chimes_2", include_bytes!("../assets/icons/gen/chimes_2.png")),
    ("wind_chime", include_bytes!("../assets/icons/gen/wind_chime.png")),
    ("khong", include_bytes!("../assets/icons/gen/khong.png")),
    ("ranat", include_bytes!("../assets/icons/gen/ranat.png")),
    ("khong_2", include_bytes!("../assets/icons/gen/khong_2.png")),
    ("fluent_musical_keyboard", include_bytes!("../assets/icons/musical_keyboard.png")),
    ("fluent_accordion", include_bytes!("../assets/icons/accordion.png")),
    ("fluent_guitar", include_bytes!("../assets/icons/guitar.png")),
    ("fluent_banjo", include_bytes!("../assets/icons/banjo.png")),
    ("fluent_violin", include_bytes!("../assets/icons/violin.png")),
    ("fluent_saxophone", include_bytes!("../assets/icons/saxophone.png")),
    ("fluent_trumpet", include_bytes!("../assets/icons/trumpet.png")),
    ("fluent_postal_horn", include_bytes!("../assets/icons/postal_horn.png")),
    ("fluent_flute", include_bytes!("../assets/icons/flute.png")),
    ("fluent_drum", include_bytes!("../assets/icons/drum.png")),
    ("fluent_long_drum", include_bytes!("../assets/icons/long_drum.png")),
    ("fluent_maracas", include_bytes!("../assets/icons/maracas.png")),
    ("fluent_bell", include_bytes!("../assets/icons/bell.png")),
    ("fluent_bellhop_bell", include_bytes!("../assets/icons/bellhop_bell.png")),
    ("fluent_control_knobs", include_bytes!("../assets/icons/control_knobs.png")),
    ("fluent_level_slider", include_bytes!("../assets/icons/level_slider.png")),
    ("fluent_musical_score", include_bytes!("../assets/icons/musical_score.png")),
    ("fluent_musical_notes", include_bytes!("../assets/icons/musical_notes.png")),
    ("fluent_speaker_high_volume", include_bytes!("../assets/icons/speaker_high_volume.png")),
    ("fluent_wind_chime", include_bytes!("../assets/icons/wind_chime.png")),
];

/// Default picture per `gm::INST` entry (HandyKaraoke's 26 instrument types + 16 drum pieces).
pub const DEFAULT: [&str; 42] = ["grand_piano", "pipe_organ", "accordion", "vibraphone", "steel_drum", "electric_bass", "acoustic_guitar", "acoustic_guitar_2", "sitar", "electric_guitar", "electric_guitar_2", "electric_guitar", "acoustic_guitar", "trumpet", "trombone", "french_horn_2", "saxophone", "clarinet", "flute", "violin", "cello", "melodica", "keyboard", "wind_chime", "pipa", "chimes", "bass_drum", "snare_drum", "claves", "bongos", "klong_tad", "timpani", "hihat", "cowbell", "cymbal", "hihat", "bongos_2", "congas", "djembe", "ching_bell", "cymbal", "maracas"];

/// The previous defaults (Fluent set), to upgrade groups that still use them.
pub const OLD_DEFAULT: [&str; 42] = ["fluent_musical_keyboard", "fluent_musical_keyboard", "fluent_accordion", "fluent_bell", "fluent_drum", "fluent_guitar", "fluent_guitar", "fluent_guitar", "fluent_guitar", "fluent_guitar", "fluent_guitar", "fluent_guitar", "fluent_guitar", "fluent_trumpet", "fluent_postal_horn", "fluent_control_knobs", "fluent_saxophone", "fluent_saxophone", "fluent_flute", "fluent_violin", "fluent_musical_score", "fluent_control_knobs", "fluent_level_slider", "fluent_musical_notes", "fluent_banjo", "fluent_speaker_high_volume", "fluent_drum", "fluent_drum", "fluent_drum", "fluent_long_drum", "fluent_long_drum", "fluent_long_drum", "fluent_bellhop_bell", "fluent_bell", "fluent_bellhop_bell", "fluent_bellhop_bell", "fluent_long_drum", "fluent_long_drum", "fluent_drum", "fluent_bell", "fluent_bellhop_bell", "fluent_maracas"];

pub fn key(name: &str) -> String {
    format!("{PREFIX}{name}")
}

pub fn bytes(icon: &str) -> Option<&'static [u8]> {
    let name = icon.strip_prefix(PREFIX)?;
    // icons saved before the Fluent set was renamed used its bare names
    let fluent = format!("fluent_{name}");
    BUILTIN.iter().find(|b| b.0 == name || b.0 == fluent).map(|b| b.1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn builtins_decode_and_defaults_exist() {
        for (name, data) in super::BUILTIN {
            let img = image::load_from_memory(data).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((img.width(), img.height()), (128, 128), "{name}");
            assert!(img.to_rgba8().pixels().any(|p| p[3] == 0), "{name}: no transparency");
        }
        for d in super::DEFAULT.iter().chain(super::OLD_DEFAULT.iter()) {
            assert!(super::bytes(&super::key(d)).is_some(), "{d}");
        }
        assert!(super::bytes("builtin:guitar").is_some()); // pre-rename name still resolves
    }
}
