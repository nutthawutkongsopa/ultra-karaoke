#![allow(dead_code)]

use std::io::Read;

use crate::binary_reader::BinaryReader;
use crate::error::SoundFontError;
use crate::four_cc::FourCC;
use crate::instrument::Instrument;
use crate::preset::Preset;
use crate::sample_header::SampleHeader;
use crate::soundfont_info::SoundFontInfo;
use crate::soundfont_parameters::SoundFontParameters;
use crate::soundfont_sampledata::SoundFontSampleData;

/// The samples: read into memory, or left in the file.
#[derive(Debug)]
pub(crate) enum Wave {
    Owned(Vec<i16>),
    /// Byte offset of the first sample, and how many there are.
    Mapped(memmap2::Mmap, usize, usize),
}

impl std::ops::Deref for Wave {
    type Target = [i16];

    fn deref(&self) -> &[i16] {
        match self {
            Wave::Owned(v) => v,
            // SAFETY: `SoundFont::mapped` checked that the range is inside the map and even.
            Wave::Mapped(m, at, n) => unsafe {
                std::slice::from_raw_parts(m.as_ptr().add(*at) as *const i16, *n)
            },
        }
    }
}

/// Reperesents a SoundFont.
#[derive(Debug)]
#[non_exhaustive]
pub struct SoundFont {
    pub(crate) info: SoundFontInfo,
    pub(crate) bits_per_sample: i32,
    pub(crate) wave_data: Wave,
    pub(crate) sample_headers: Vec<SampleHeader>,
    pub(crate) presets: Vec<Preset>,
    pub(crate) instruments: Vec<Instrument>,
}

impl SoundFont {
    /// Loads a SoundFont from the stream.
    ///
    /// # Arguments
    ///
    /// * `reader` - The data stream used to load the SoundFont.
    pub fn new<R: Read>(reader: &mut R) -> Result<Self, SoundFontError> {
        Self::with_samples(reader, None)
    }

    fn with_samples<R: Read>(reader: &mut R, samples: Option<Wave>) -> Result<Self, SoundFontError> {
        let chunk_id = BinaryReader::read_four_cc(reader)?;
        if chunk_id != b"RIFF" {
            return Err(SoundFontError::RiffChunkNotFound);
        }

        let _size = BinaryReader::read_i32(reader)?;

        let form_type = BinaryReader::read_four_cc(reader)?;
        if form_type != b"sfbk" {
            return Err(SoundFontError::InvalidRiffChunkType {
                expected: FourCC::from_bytes(*b"sfbk"),
                actual: form_type,
            });
        }

        let info = SoundFontInfo::new(reader)?;
        let sample_data = SoundFontSampleData::new(reader)?;
        let parameters = SoundFontParameters::new(reader)?;

        let sound_font = Self {
            info,
            bits_per_sample: sample_data.bits_per_sample,
            wave_data: samples.unwrap_or(Wave::Owned(sample_data.wave_data)),
            sample_headers: parameters.sample_headers,
            presets: parameters.presets,
            instruments: parameters.instruments,
        };

        sound_font.sanity_check()?;

        Ok(sound_font)
    }

    /// Loads a SoundFont whose samples stay in the file: the system reads the parts that are
    /// played and drops them again when memory runs short.
    pub fn mapped(map: memmap2::Mmap) -> Result<Self, SoundFontError> {
        // the chunks of a SoundFont: RIFF size sfbk, then LIST INFO, LIST sdta, LIST pdta
        let long = |at: usize| map.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
        let mut at = 12;
        while map.get(at..at + 4) == Some(b"LIST") && map.get(at + 8..at + 12) != Some(b"sdta") {
            at += 8 + long(at + 4).unwrap_or(0);
        }
        let (Some(list), Some(size)) = (long(at + 4), long(at + 16)) else {
            return Err(SoundFontError::SampleDataNotFound);
        };
        let start = at + 20;
        let fits = start.checked_add(size).is_some_and(|end| end <= map.len());
        let raw = map.get(start..start + 4) != Some(b"OggS");
        if map.get(at + 12..at + 16) != Some(b"smpl") || start % 2 != 0 || size % 2 != 0 || !fits || !raw {
            return Self::new(&mut &map[..]); // odd files the usual way
        }
        // everything but the samples is parsed from a copy without them
        let mut small = map[..at].to_vec();
        small.extend(b"LIST\x10\0\0\0sdtasmpl\x04\0\0\0\0\0\0\0");
        small.extend(map.get(at + 8 + list..).unwrap_or_default());
        Self::with_samples(&mut &small[..], Some(Wave::Mapped(map, start, size / 2)))
    }

    fn sanity_check(&self) -> Result<(), SoundFontError> {
        // https://github.com/sinshu/rustysynth/issues/22
        // https://github.com/sinshu/rustysynth/issues/33
        // https://github.com/sinshu/rustysynth/pull/51
        for instrument in &self.instruments {
            for region in &instrument.regions {
                let start = region.get_sample_start();
                let end = region.get_sample_end();
                let start_loop = region.get_sample_start_loop();
                let end_loop = region.get_sample_end_loop();
                // let loop_mode = region.get_sample_modes();

                if start < 0
                    || start_loop < 0
                    || end as usize >= self.wave_data.len()
                    || end_loop as usize >= self.wave_data.len()
                    || end <= start
                // An invalid loop range no longer rejects the whole file.
                // The oscillator plays such a region once without looping.
                // https://github.com/sinshu/rustysynth/issues/55
                // || (loop_mode != LoopMode::NoLoop && start_loop >= end_loop)
                {
                    return Err(SoundFontError::SanityCheckFailed);
                }
            }
        }

        Ok(())
    }

    /// Gets the information of the SoundFont.
    pub fn get_info(&self) -> &SoundFontInfo {
        &self.info
    }

    /// Gets the bits per sample of the sample data.
    pub fn get_bits_per_sample(&self) -> i32 {
        self.bits_per_sample
    }

    /// Gets the sample data.
    pub fn get_wave_data(&self) -> &[i16] {
        &self.wave_data[..]
    }

    /// Gets the samples of the SoundFont.
    pub fn get_sample_headers(&self) -> &[SampleHeader] {
        &self.sample_headers[..]
    }

    /// Gets the presets of the SoundFont.
    pub fn get_presets(&self) -> &[Preset] {
        &self.presets[..]
    }

    /// Gets the instruments of the SoundFont.
    pub fn get_instruments(&self) -> &[Instrument] {
        &self.instruments[..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{fs::File, path::PathBuf};

    fn samples_dir_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("samples")
    }

    #[test]
    fn test_load_reject_sf3() {
        let path = samples_dir_path().join("dummy.sf3");
        let mut file = File::open(&path).unwrap();
        assert!(matches!(
            SoundFont::new(&mut file),
            Err(SoundFontError::UnsupportedSampleFormat)
        ));
    }

    // smpl sub-chunk exists, but is zero-length.
    #[test]
    fn test_load_empty_samples() {
        let path = samples_dir_path().join("test_empty_samples.sf2");
        let mut file = File::open(&path).unwrap();
        assert!(matches!(
            SoundFont::new(&mut file),
            Err(SoundFontError::SampleDataNotFound)
        ));
    }
}
