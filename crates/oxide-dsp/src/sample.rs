//! Decoding runs on the control thread, before audio playback starts.
use std::{error::Error, fs::File, io::ErrorKind, path::Path};
use symphonia::core::{
    audio::SampleBuffer, codecs::DecoderOptions, errors::Error as DecodeError,
    formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
};

pub type SampleResult<T> = Result<T, Box<dyn Error>>;

#[derive(Clone)]
pub struct AudioSample {
    pub samples: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
}

impl AudioSample {
    /// Read a fractional frame from a validated mono or stereo sample.
    pub fn frame_at(&self, position: f64) -> [f32; 2] {
        let frames = self.samples.len() / self.channels;
        let index = position as usize;
        if index >= frames {
            return [0.0; 2];
        }
        let next = (index + 1).min(frames - 1);
        let fraction = (position - index as f64) as f32;
        std::array::from_fn(|channel| {
            let channel = channel.min(self.channels - 1);
            let a = self.samples[index * self.channels + channel];
            let b = self.samples[next * self.channels + channel];
            let value = a + (b - a) * fraction;
            if value.is_finite() {
                value
            } else {
                0.0
            }
        })
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.samples.is_empty()
            || self.sample_rate == 0
            || !(1..=2).contains(&self.channels)
            || !self.samples.len().is_multiple_of(self.channels)
        {
            return Err("Expected non-empty complete mono or stereo audio frames");
        }
        Ok(())
    }

    pub fn load(path: &Path) -> SampleResult<Self> {
        Self::load_with_limit(path, usize::MAX)
    }

    pub fn load_with_limit(path: &Path, max_samples: usize) -> SampleResult<Self> {
        let source = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|s| s.to_str()) {
            hint.with_extension(extension);
        }
        let mut format = symphonia::default::get_probe()
            .format(
                &hint,
                source,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )?
            .format;
        let track = format.default_track().ok_or("No default audio track")?;
        let id = track.id;
        let mut decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())?;
        let mut result = Self {
            samples: Vec::new(),
            channels: 0,
            sample_rate: 0,
        };
        loop {
            let packet = match format.next_packet() {
                Ok(packet) => packet,
                Err(DecodeError::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => break,
                Err(err) => return Err(err.into()),
            };
            if packet.track_id() != id {
                continue;
            }
            let decoded = decoder.decode(&packet)?;
            let spec = *decoded.spec();
            if !(1..=2).contains(&spec.channels.count()) {
                return Err("Expected mono or stereo audio".into());
            }
            if decoded.frames().saturating_mul(spec.channels.count())
                > max_samples.saturating_sub(result.samples.len())
            {
                return Err("Decoded audio exceeds the available Playlist memory".into());
            }
            if result.channels != 0
                && (result.channels != spec.channels.count() || result.sample_rate != spec.rate)
            {
                return Err("Audio format changed during decoding".into());
            }
            result.channels = spec.channels.count();
            result.sample_rate = spec.rate;
            let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
            buffer.copy_interleaved_ref(decoded);
            result.samples.extend_from_slice(buffer.samples());
        }
        result.validate()?;
        Ok(result)
    }
}
