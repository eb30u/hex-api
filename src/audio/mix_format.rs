//! Shared-mode WASAPI mix format parsing and mono f32 decoding.

use std::fmt;

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const SUBTYPE_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

pub fn float_format_bytes(channels: u16, sample_rate: u32, channel_mask: u32) -> Vec<u8> {
    let block_align = channels * 4;
    let mut bytes = Vec::with_capacity(40);
    bytes.extend(WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(sample_rate.to_le_bytes());
    bytes.extend((sample_rate * u32::from(block_align)).to_le_bytes());
    bytes.extend(block_align.to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    bytes.extend(22_u16.to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    bytes.extend(channel_mask.to_le_bytes());
    bytes.extend(u32::from(WAVE_FORMAT_IEEE_FLOAT).to_le_bytes());
    bytes.extend(SUBTYPE_TAIL);
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    Float,
    Int,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MixFormat {
    pub tag: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub block_align: u16,
    pub bits_per_sample: u16,
    pub valid_bits: u16,
    pub channel_mask: u32,
    pub sample: Option<Sample>,
}

impl MixFormat {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        let tag = u16_at(0)?;
        let bits_per_sample = u16_at(14)?;
        let mut format = Self {
            tag,
            channels: u16_at(2)?,
            sample_rate: u32_at(4)?,
            block_align: u16_at(12)?,
            bits_per_sample,
            valid_bits: bits_per_sample,
            channel_mask: 0,
            sample: match tag {
                WAVE_FORMAT_PCM => Some(Sample::Int),
                WAVE_FORMAT_IEEE_FLOAT => Some(Sample::Float),
                _ => None,
            },
        };
        if tag == WAVE_FORMAT_EXTENSIBLE && u16_at(16)? >= 22 {
            format.valid_bits = u16_at(18)?;
            format.channel_mask = u32_at(20)?;
            let subformat = bytes.get(24..40)?;
            format.sample = if subformat[4..] != SUBTYPE_TAIL {
                None
            } else {
                match u32_at(24)? {
                    1 => Some(Sample::Int),
                    3 => Some(Sample::Float),
                    _ => None,
                }
            };
        }
        Some(format)
    }

    fn sample_bytes(&self) -> Option<usize> {
        let bytes = usize::from(self.bits_per_sample / 8);
        let decodable = match self.sample? {
            Sample::Float => matches!(bytes, 4 | 8),
            Sample::Int => matches!(bytes, 2..=4),
        };
        (decodable
            && self.channels > 0
            && usize::from(self.block_align) == bytes * usize::from(self.channels))
        .then_some(bytes)
    }

    pub fn is_decodable(&self) -> bool {
        self.sample_bytes().is_some()
    }

    pub fn decode_mono(&self, bytes: &[u8]) -> Vec<f32> {
        let Some(width) = self.sample_bytes() else {
            return Vec::new();
        };
        let channels = usize::from(self.channels);
        let decode = |sample: &[u8]| -> f32 {
            match (self.sample, width) {
                (Some(Sample::Float), 4) => f32::from_le_bytes(sample.try_into().unwrap_or([0; 4])),
                (Some(Sample::Float), _) => {
                    f64::from_le_bytes(sample.try_into().unwrap_or([0; 8])) as f32
                }
                (_, 2) => f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0,
                (_, 3) => {
                    i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) as f32
                        / 2_147_483_648.0
                }
                _ => {
                    i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f32
                        / 2_147_483_648.0
                }
            }
        };
        bytes
            .chunks_exact(width * channels)
            .map(|frame| frame.chunks_exact(width).map(decode).sum::<f32>() / channels as f32)
            .collect()
    }
}

impl fmt::Display for MixFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sample = match self.sample {
            Some(Sample::Float) => "float",
            Some(Sample::Int) => "int",
            None => "unknown",
        };
        write!(
            f,
            "{} ch, {} Hz, {}-bit {sample}",
            self.channels, self.sample_rate, self.bits_per_sample
        )
    }
}
