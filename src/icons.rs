//! Built-in instrument pictures (Microsoft Fluent Emoji 3D, MIT — assets/icons/LICENSE-fluentui-emoji),
//! embedded so default groups have pictures on a fresh install and in the single-file .exe.
//! A group's icon is either a file path or `builtin:<name>`.

pub const PREFIX: &str = "builtin:";

pub const BUILTIN: [(&str, &[u8]); 20] = [
    ("musical_keyboard", include_bytes!("../assets/icons/musical_keyboard.png")),
    ("accordion", include_bytes!("../assets/icons/accordion.png")),
    ("guitar", include_bytes!("../assets/icons/guitar.png")),
    ("banjo", include_bytes!("../assets/icons/banjo.png")),
    ("violin", include_bytes!("../assets/icons/violin.png")),
    ("saxophone", include_bytes!("../assets/icons/saxophone.png")),
    ("trumpet", include_bytes!("../assets/icons/trumpet.png")),
    ("postal_horn", include_bytes!("../assets/icons/postal_horn.png")),
    ("flute", include_bytes!("../assets/icons/flute.png")),
    ("drum", include_bytes!("../assets/icons/drum.png")),
    ("long_drum", include_bytes!("../assets/icons/long_drum.png")),
    ("maracas", include_bytes!("../assets/icons/maracas.png")),
    ("bell", include_bytes!("../assets/icons/bell.png")),
    ("bellhop_bell", include_bytes!("../assets/icons/bellhop_bell.png")),
    ("control_knobs", include_bytes!("../assets/icons/control_knobs.png")),
    ("level_slider", include_bytes!("../assets/icons/level_slider.png")),
    ("musical_score", include_bytes!("../assets/icons/musical_score.png")),
    ("musical_notes", include_bytes!("../assets/icons/musical_notes.png")),
    ("speaker_high_volume", include_bytes!("../assets/icons/speaker_high_volume.png")),
    ("wind_chime", include_bytes!("../assets/icons/wind_chime.png")),
];

/// Default picture per `gm::INST` entry (HandyKaraoke's 26 instrument types + 16 drum pieces).
pub const DEFAULT: [&str; 42] = [
    "musical_keyboard", "musical_keyboard", "accordion", "bell", "drum", "guitar", "guitar", "guitar",
    "guitar", "guitar", "guitar", "guitar", "guitar", "trumpet", "postal_horn", "control_knobs",
    "saxophone", "saxophone", "flute", "violin", "musical_score", "control_knobs", "level_slider", "musical_notes",
    "banjo", "speaker_high_volume",
    // drums: kick, snare, side stick, hi/mid/low tom, hi-hat, cowbell, crash, ride, bongo, conga, timbale, ฉิ่ง, ฉาบ, perc
    "drum", "drum", "drum", "long_drum", "long_drum", "long_drum", "bellhop_bell", "bell", "bellhop_bell", "bellhop_bell",
    "long_drum", "long_drum", "drum", "bell", "bellhop_bell", "maracas",
];

pub fn bytes(icon: &str) -> Option<&'static [u8]> {
    let name = icon.strip_prefix(PREFIX)?;
    BUILTIN.iter().find(|b| b.0 == name).map(|b| b.1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn builtins_decode_and_defaults_exist() {
        for (name, data) in super::BUILTIN {
            let img = image::load_from_memory(data).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((img.width(), img.height()), (128, 128), "{name}");
        }
        for d in super::DEFAULT {
            assert!(super::bytes(&format!("{}{d}", super::PREFIX)).is_some(), "{d}");
        }
    }
}
