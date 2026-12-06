//! A voice owns only playback state. Sample storage stays with the caller.
use crate::sample::AudioSample;

#[derive(Clone, Copy, Default)]
pub struct SamplerVoice {
    position: f64,
    gain: f32,
    active: bool,
    rate_ratio: f64,
    release: Option<Release>,
}

#[derive(Clone, Copy)]
struct Release {
    frames: u32,
    remaining: u32,
}

impl SamplerVoice {
    pub fn trigger(&mut self, velocity: u8) {
        self.trigger_pitched(velocity, 1.0);
    }

    pub fn trigger_pitched(&mut self, velocity: u8, rate_ratio: f64) {
        self.position = 0.0;
        self.gain = velocity.min(127) as f32 / 127.0;
        self.rate_ratio = rate_ratio;
        self.active = velocity != 0 && rate_ratio.is_finite() && rate_ratio > 0.0;
        self.release = None;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Fade linearly over the supplied number of output frames, or cut at zero.
    pub fn release(&mut self, frames: u32) {
        if frames == 0 {
            self.active = false;
        } else if self.active && self.release.is_none() {
            self.release = Some(Release {
                frames,
                remaining: frames,
            });
        }
    }

    /// Linear interpolation; samples and output rate must be validated up front.
    /// No clipping here: the mixer limits the sum once all voices are added.
    pub fn next_frame(&mut self, sample: &AudioSample, output_rate: u32) -> [f32; 2] {
        if !self.active {
            return [0.0; 2];
        }
        let mut gain = self.gain;
        if let Some(release) = &mut self.release {
            gain *= release.remaining as f32 / release.frames as f32;
            release.remaining -= 1;
            self.active = release.remaining != 0;
        }
        let output = sample.frame_at(self.position).map(|value| value * gain);
        self.position += sample.sample_rate as f64 / output_rate as f64 * self.rate_ratio;
        if self.position >= (sample.samples.len() / sample.channels) as f64 {
            self.active = false;
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_mono_and_silences_after_end() {
        let sample = AudioSample {
            samples: vec![0.0, 1.0],
            channels: 1,
            sample_rate: 2,
        };
        let mut voice = SamplerVoice::default();
        voice.trigger(127);
        for expected in [0.0, 0.5, 1.0, 1.0, 0.0] {
            assert_eq!(voice.next_frame(&sample, 4), [expected; 2]);
        }
        assert!(!voice.is_active());
    }
}
