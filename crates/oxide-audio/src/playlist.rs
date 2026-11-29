//! Prepare audio clips off the callback and trigger them on the sequencer clock.
use oxide_core::{
    project::{ProjectResult, MAX_CLIP_START_STEP},
    sequencer::{PlaybackBar, Transport, STEPS},
    Project,
};
use oxide_dsp::sample::AudioSample;
use std::{collections::HashMap, path::Path};

pub const MAX_PLAYLIST_SAMPLES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub struct PlaylistAudio {
    samples: Vec<AudioSample>,
    clips: Vec<PreparedClip>,
}

struct PreparedClip {
    start: usize,
    sample_index: usize,
    stretch: f64,
}

impl PreparedClip {
    fn output_frames(&self, sample: &AudioSample, rate: u32) -> u64 {
        let frames = (sample.samples.len() / sample.channels) as f64;
        (frames * f64::from(rate) * self.stretch / f64::from(sample.sample_rate)).ceil() as u64
    }
}

impl PlaylistAudio {
    /// Decode each distinct path once, with a combined 128 MiB PCM budget.
    pub fn load(project: &Project, media_base: &Path) -> ProjectResult<Self> {
        project.validate()?;
        let mut audio = Self::default();
        let mut paths = HashMap::new();
        let mut remaining = MAX_PLAYLIST_SAMPLES;
        for clip in &project.audio_clips {
            let path = media_base.join(&clip.sample);
            let index = match paths.entry(path) {
                std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let path = entry.key();
                    let sample =
                        AudioSample::load_with_limit(path, remaining).map_err(|error| {
                            format!(
                                "Audio clip {}: cannot load {}: {error}",
                                clip.id,
                                path.display()
                            )
                        })?;
                    remaining -= sample.samples.len();
                    let index = audio.samples.len();
                    audio.samples.push(sample);
                    *entry.insert(index)
                }
            };
            audio.clips.push(PreparedClip {
                start: clip.start_step,
                sample_index: index,
                stretch: clip.stretch,
            });
        }
        audio.clips.sort_by_key(|clip| clip.start);
        Ok(audio)
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub(crate) fn extend_arrangement(
        &self,
        bars: &mut Vec<PlaybackBar>,
        rate: u32,
        bpm: f64,
    ) -> Result<(), &'static str> {
        if self.is_empty() {
            return Ok(());
        }
        let clock = Transport::new(rate, bpm)?;
        let end_frame = self
            .clips
            .iter()
            .map(|clip| {
                clock.step_frame(clip.start as u64)
                    + clip.output_frames(&self.samples[clip.sample_index], rate)
            })
            .max()
            .unwrap_or(0);
        // Use the clock's rounding at the loop boundary. Compare the exact frame
        // so a clip ending on a bar line does not create an extra silent bar.
        let max_bars = (MAX_CLIP_START_STEP + 1) / STEPS;
        if clock.step_frame((max_bars * STEPS) as u64) < end_frame {
            return Err("Audio clips extend beyond bar 4096");
        }
        let mut left = 1;
        let mut right = max_bars;
        while left < right {
            let middle = (left + right) / 2;
            if clock.step_frame((middle * STEPS) as u64) < end_frame {
                left = middle + 1;
            } else {
                right = middle;
            }
        }
        if bars.is_empty() {
            bars.push(PlaybackBar::Main {});
        }
        bars.resize(bars.len().max(left), PlaybackBar::Rest {});
        Ok(())
    }
}

struct ActiveClip {
    clip_index: usize,
    elapsed: u64,
    length: u64,
    source_per_output_frame: f64,
}

#[derive(Default)]
pub(crate) struct ClipPlayer {
    audio: PlaylistAudio,
    active: Vec<ActiveClip>,
}

impl ClipPlayer {
    pub(crate) fn new(audio: PlaylistAudio) -> Self {
        Self {
            // Fractional bar rounding can carry a final frame over the wrap.
            active: Vec::with_capacity(audio.clips.len() * 2),
            audio,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.active.clear();
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    fn start(&mut self, clip_index: usize, elapsed: u64, rate: u32) {
        let clip = &self.audio.clips[clip_index];
        let sample = &self.audio.samples[clip.sample_index];
        let length = clip.output_frames(sample, rate);
        if elapsed < length {
            self.active.push(ActiveClip {
                clip_index,
                elapsed,
                length,
                source_per_output_frame: f64::from(sample.sample_rate)
                    / (f64::from(rate) * clip.stretch),
            });
        }
    }

    pub(crate) fn start_step(&mut self, step: usize, rate: u32) {
        let clips = &self.audio.clips;
        let first = clips.partition_point(|clip| clip.start < step);
        let last = clips[first..].partition_point(|clip| clip.start == step) + first;
        for index in first..last {
            self.start(index, 0, rate);
        }
    }

    pub(crate) fn seek(&mut self, step: usize, clock: &Transport, rate: u32) {
        self.clear();
        let prior = self.audio.clips.partition_point(|clip| clip.start < step);
        for index in 0..prior {
            let start = self.audio.clips[index].start;
            let elapsed = clock.position() - clock.step_frame(start as u64);
            self.start(index, elapsed, rate);
        }
    }

    pub(crate) fn mix(&mut self) -> [f32; 2] {
        let mut sum = [0.0; 2];
        self.active.retain_mut(|voice| {
            let clip = &self.audio.clips[voice.clip_index];
            let frame = self.audio.samples[clip.sample_index]
                .frame_at(voice.elapsed as f64 * voice.source_per_output_frame);
            sum[0] += frame[0];
            sum[1] += frame[1];
            voice.elapsed += 1;
            voice.elapsed < voice.length
        });
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::PatternRenderer;
    use oxide_core::sequencer::Pattern;

    #[test]
    fn pause_and_seek_inside_a_clip_match_uninterrupted_playback() {
        let rate = 8000;
        let bpm = 137.25;
        let mono = AudioSample {
            samples: (0..10_000).map(|frame| frame as f32 / 10_000.0).collect(),
            channels: 1,
            sample_rate: rate,
        };
        let audio = PlaylistAudio {
            samples: vec![mono],
            clips: vec![PreparedClip {
                start: 2,
                sample_index: 0,
                stretch: 2.0,
            }],
        };
        let mut bars = Vec::new();
        audio.extend_arrangement(&mut bars, rate, bpm).unwrap();
        let silent = std::array::from_fn(|_| AudioSample {
            samples: vec![0.0],
            channels: 1,
            sample_rate: rate,
        });
        let mut renderer =
            PatternRenderer::new(silent, Pattern::default(), rate, bpm, 1.0).unwrap();
        renderer.set_playlist(audio);
        let clock = Transport::new(rate, bpm).unwrap();
        let target = clock.step_frame(4) as usize;
        let clip_start = clock.step_frame(2) as usize;
        let mut linear = vec![[0.0; 2]; target + 32];
        renderer.play();
        for block in linear.chunks_mut(127) {
            renderer.render_sequence(block, &bars);
        }
        assert_eq!(linear[clip_start - 1], [0.0; 2]);
        assert_eq!(linear[clip_start + 1], [0.00005; 2]);
        renderer.pause();
        renderer.seek_sequence_step(4, &bars).unwrap();
        let mut actual = [[1.0; 2]; 32];
        renderer.render_sequence(&mut actual, &bars);
        assert_eq!(actual, [[0.0; 2]; 32]);
        renderer.play();
        renderer.render_sequence(&mut actual, &bars);
        assert_eq!(actual, linear[target..]);
    }
}
