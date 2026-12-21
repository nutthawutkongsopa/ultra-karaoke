//! General MIDI names and instrument families (for the mixers and patch locks).

pub const PROGRAMS: [&str; 128] = [
    "Acoustic Grand Piano", "Bright Acoustic Piano", "Electric Grand Piano", "Honky-tonk Piano", "Electric Piano 1",
    "Electric Piano 2", "Harpsichord", "Clavinet", "Celesta", "Glockenspiel", "Music Box", "Vibraphone", "Marimba",
    "Xylophone", "Tubular Bells", "Dulcimer", "Drawbar Organ", "Percussive Organ", "Rock Organ", "Church Organ",
    "Reed Organ", "Accordion", "Harmonica", "Tango Accordion", "Nylon Guitar", "Steel Guitar", "Jazz Guitar",
    "Clean Guitar", "Muted Guitar", "Overdriven Guitar", "Distortion Guitar", "Guitar Harmonics", "Acoustic Bass",
    "Finger Bass", "Pick Bass", "Fretless Bass", "Slap Bass 1", "Slap Bass 2", "Synth Bass 1", "Synth Bass 2", "Violin",
    "Viola", "Cello", "Contrabass", "Tremolo Strings", "Pizzicato Strings", "Orchestral Harp", "Timpani",
    "String Ensemble 1", "String Ensemble 2", "Synth Strings 1", "Synth Strings 2", "Choir Aahs", "Voice Oohs",
    "Synth Voice", "Orchestra Hit", "Trumpet", "Trombone", "Tuba", "Muted Trumpet", "French Horn", "Brass Section",
    "Synth Brass 1", "Synth Brass 2", "Soprano Sax", "Alto Sax", "Tenor Sax", "Baritone Sax", "Oboe", "English Horn",
    "Bassoon", "Clarinet", "Piccolo", "Flute", "Recorder", "Pan Flute", "Blown Bottle", "Shakuhachi", "Whistle",
    "Ocarina", "Square Lead", "Saw Lead", "Calliope Lead", "Chiff Lead", "Charang Lead", "Voice Lead", "Fifths Lead",
    "Bass + Lead", "New Age Pad", "Warm Pad", "Polysynth Pad", "Choir Pad", "Bowed Pad", "Metallic Pad", "Halo Pad",
    "Sweep Pad", "Rain FX", "Soundtrack FX", "Crystal FX", "Atmosphere FX", "Brightness FX", "Goblins FX", "Echoes FX",
    "Sci-fi FX", "Sitar", "Banjo", "Shamisen", "Koto", "Kalimba", "Bagpipe", "Fiddle", "Shanai", "Tinkle Bell", "Agogo",
    "Steel Drums", "Woodblock", "Taiko Drum", "Melodic Tom", "Synth Drum", "Reverse Cymbal", "Guitar Fret Noise",
    "Breath Noise", "Seashore", "Bird Tweet", "Telephone Ring", "Helicopter", "Applause", "Gunshot",
];

/// GS drum kits on channel 10 (program number, name).
pub const DRUM_KITS: [(u8, &str); 9] = [
    (0, "Standard"),
    (8, "Room"),
    (16, "Power"),
    (24, "Electronic"),
    (25, "TR-808"),
    (32, "Jazz"),
    (40, "Brush"),
    (48, "Orchestra"),
    (56, "SFX"),
];

/// 16 GM families (program / 8) plus drums.
pub const GROUPS: [&str; 17] = [
    "Piano", "Chromatic", "Organ", "Guitar", "Bass", "Strings", "Ensemble", "Brass", "Reed", "Pipe", "Synth Lead",
    "Synth Pad", "Synth FX", "Ethnic", "Percussive", "Sound FX", "Drums",
];

pub fn is_bass(program: u8) -> bool {
    (32..40).contains(&program)
}

/// Synth-mixer instrument types (HandyKaraoke's layout): 26 melodic + 16 drum pieces.
/// (short label, Thai description)
pub const INST: [(&str, &str); 42] = [
    ("Piano", "เปียโน"), ("Organ", "ออร์แกน"), ("Accordion", "หีบเพลง"), ("Chromatic", "เครื่องตีมีโน้ต"),
    ("Percussive", "เครื่องตีอื่นๆ"), ("Bass", "เบส"), ("Nylon", "กีตาร์โปร่งสายไนลอน"), ("Steel", "กีตาร์โปร่งสายเหล็ก"),
    ("Jazz Gtr", "กีตาร์แจ๊ส"), ("Clean Gtr", "กีตาร์คลีน"), ("Overdrive", "กีตาร์โอเวอร์ไดรฟ์"), ("Distortion", "กีตาร์ดิสทอร์ชั่น"),
    ("Harmonics", "กีตาร์ฮาร์โมนิกส์"), ("Trumpet", "ทรัมเป็ต"), ("Brass", "เครื่องทองเหลือง"), ("Synth Brass", "ซินธ์บราส"),
    ("Sax", "แซกโซโฟน"), ("Reed", "เครื่องลิ้น"), ("Pipe", "ขลุ่ย/เครื่องเป่า"), ("Strings", "เครื่องสาย"),
    ("Ensemble", "วงเครื่องสาย/คอรัส"), ("Synth Lead", "ซินธ์ลีด"), ("Synth Pad", "ซินธ์แพด"), ("Synth FX", "ซินธ์เอฟเฟกต์"),
    ("Ethnic", "เครื่องดนตรีพื้นเมือง"), ("Sound FX", "เสียงเอฟเฟกต์"),
    ("Kick", "กระเดื่อง"), ("Snare", "สแนร์"), ("Side Stick", "ไซด์สติ๊ก"), ("Hi Tom", "ทอมสูง"), ("Mid Tom", "ทอมกลาง"),
    ("Low Tom", "ทอมต่ำ"), ("Hi-hat", "ไฮแฮต"), ("Cowbell", "คาวเบล"), ("Crash", "แครช"), ("Ride", "ไรด์"),
    ("Bongo", "บองโก"), ("Conga", "คองก้า"), ("Timbale", "ทิมบาเล่"), ("ฉิ่ง", "ฉิ่ง"), ("ฉาบ", "ฉาบ"), ("Perc", "เครื่องเคาะอื่นๆ"),
];

/// First drum-piece index in `INST`.
pub const DRUM_INST: usize = 26;

pub fn inst_of_program(p: u8) -> usize {
    match p {
        0..=7 => 0,
        16..=20 => 1,
        21..=23 => 2,
        8..=15 => 3,
        112..=119 => 4,
        32..=39 => 5,
        24 => 6,
        25 => 7,
        26 => 8,
        27 | 28 => 9,
        29 => 10,
        30 => 11,
        31 => 12,
        56 => 13,
        57..=61 => 14,
        62 | 63 => 15,
        64..=67 => 16,
        68..=71 => 17,
        72..=79 => 18,
        40..=47 => 19,
        48..=55 => 20,
        80..=87 => 21,
        88..=95 => 22,
        96..=103 => 23,
        104..=111 => 24,
        _ => 25, // 120..=127
    }
}

pub fn inst_of_drum(note: u8) -> usize {
    DRUM_INST
        + match note {
            35 | 36 => 0,
            38 | 40 => 1,
            37 => 2,
            48 | 50 => 3,
            45 | 47 => 4,
            41 | 43 => 5,
            42 | 44 | 46 => 6,
            56 => 7,
            49 | 52 | 55 | 57 => 8,
            51 | 59 => 9,
            60 | 61 => 10,
            62..=64 => 11,
            65 | 66 => 12,
            80 | 81 => 13, // ฉิ่ง (open/mute triangle slots in Thai kits)
            82 | 83 => 14, // ฉาบ
            _ => 15,
        }
}

/// SoundFont map presets, switched from the synth mixer (genre names as in HandyKaraoke).
pub const SF_PRESETS: [&str; 11] = ["ทั่วไป", "ลูกทุ่ง", "ลูกกรุง", "เพื่อชีวิต", "60's", "สตริง", "ร็อค", "รีมิกซ์", "ลำซิ่ง", "แจ๊ส", "ดนตรีไทย"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instrument_types() {
        assert_eq!(INST[inst_of_program(0)].0, "Piano");
        assert_eq!(INST[inst_of_program(33)].0, "Bass");
        assert_eq!(INST[inst_of_program(29)].0, "Overdrive");
        assert_eq!(INST[inst_of_program(65)].0, "Sax");
        assert_eq!(INST[inst_of_program(127)].0, "Sound FX");
        assert_eq!(INST[inst_of_drum(36)].0, "Kick");
        assert_eq!(INST[inst_of_drum(40)].0, "Snare");
        assert_eq!(INST[inst_of_drum(82)].0, "ฉาบ");
        assert_eq!(INST[inst_of_drum(99)].0, "Perc");
        // every program maps somewhere melodic
        assert!((0..=127u8).all(|p| inst_of_program(p) < DRUM_INST));
    }
}

/// GM percussion note names (channel 10), notes 27..=87.
pub fn drum_note_name(n: u8) -> &'static str {
    const NAMES: [&str; 61] = [
        "High Q", "Slap", "Scratch Push", "Scratch Pull", "Sticks", "Square Click", "Metronome Click", "Metronome Bell",
        "Acoustic Bass Drum", "Bass Drum 1", "Side Stick", "Acoustic Snare", "Hand Clap", "Electric Snare", "Low Floor Tom",
        "Closed Hi-hat", "High Floor Tom", "Pedal Hi-hat", "Low Tom", "Open Hi-hat", "Low-Mid Tom", "Hi-Mid Tom",
        "Crash Cymbal 1", "High Tom", "Ride Cymbal 1", "Chinese Cymbal", "Ride Bell", "Tambourine", "Splash Cymbal",
        "Cowbell", "Crash Cymbal 2", "Vibraslap", "Ride Cymbal 2", "Hi Bongo", "Low Bongo", "Mute Hi Conga",
        "Open Hi Conga", "Low Conga", "High Timbale", "Low Timbale", "High Agogo", "Low Agogo", "Cabasa", "Maracas",
        "Short Whistle", "Long Whistle", "Short Guiro", "Long Guiro", "Claves", "Hi Wood Block", "Low Wood Block",
        "Mute Cuica", "Open Cuica", "Mute Triangle", "Open Triangle", "Shaker", "Jingle Bell", "Bell Tree", "Castanets",
        "Mute Surdo", "Open Surdo",
    ];
    if (27..=87).contains(&n) { NAMES[(n - 27) as usize] } else { "" }
}
