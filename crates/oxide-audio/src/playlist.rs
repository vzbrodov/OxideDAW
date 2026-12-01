//! Prepare audio clips off the callback and trigger them on the sequencer clock.
use oxide_core::{
    project::{ClipRegion, ProjectResult, MAX_CLIP_START_STEP},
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
    region: ClipRegion,
    gain: f32,
}

#[derive(Clone, Copy)]
struct ClipFrames {
    start: u64,
    length: u64,
    source_first: f64,
    source_per_frame: f64,
    fade_in: u64,
    fade_out: u64,
}

impl PreparedClip {
    fn frames(&self, sample: &AudioSample, rate: u32, bpm: f64) -> ClipFrames {
        let available = (sample.samples.len() / sample.channels) as f64;
        let source_rate = f64::from(sample.sample_rate);
        let rate = f64::from(rate);
        let first = (self.region.source_in * source_rate).min(available);
        let last = self
            .region
            .source_out
            .map_or(available, |end| (end * source_rate).min(available));
        let source_per_frame = source_rate / (rate * self.stretch);
        let position = self.start as f64 * rate * 15.0 / bpm;
        let start = position.round() as u64;
        let duration = (last - first).max(0.0) / source_per_frame;
        let length = if self.region.source_out.is_some() {
            ((position + duration).round() as u64).saturating_sub(start)
        } else {
            duration.ceil() as u64
        };
        ClipFrames {
            start,
            length,
            source_first: first,
            source_per_frame,
            fade_in: ((self.region.fade_in * rate).round() as u64).min(length),
            fade_out: ((self.region.fade_out * rate).round() as u64).min(length),
        }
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
                region: clip.region.clone(),
                gain: 10.0_f32.powf(clip.region.gain_db / 20.0),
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
                let frames = clip.frames(&self.samples[clip.sample_index], rate, bpm);
                frames.start + frames.length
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
}

#[derive(Default)]
pub(crate) struct ClipPlayer {
    audio: PlaylistAudio,
    active: Vec<ActiveClip>,
    frames: Vec<ClipFrames>,
}

impl ClipPlayer {
    pub(crate) fn new(audio: PlaylistAudio, rate: u32, bpm: f64) -> Self {
        let frames = audio
            .clips
            .iter()
            .map(|clip| clip.frames(&audio.samples[clip.sample_index], rate, bpm))
            .collect();
        Self {
            // Fractional bar rounding can carry a final frame over the wrap.
            active: Vec::with_capacity(audio.clips.len() * 2),
            audio,
            frames,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.active.clear();
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    fn start(&mut self, clip_index: usize, elapsed: u64) {
        if elapsed < self.frames[clip_index].length {
            self.active.push(ActiveClip {
                clip_index,
                elapsed,
            });
        }
    }

    pub(crate) fn start_step(&mut self, step: usize) {
        let clips = &self.audio.clips;
        let first = clips.partition_point(|clip| clip.start < step);
        let last = clips[first..].partition_point(|clip| clip.start == step) + first;
        for index in first..last {
            self.start(index, 0);
        }
    }

    pub(crate) fn seek(&mut self, step: usize, frame: u64) {
        self.clear();
        let prior = self.audio.clips.partition_point(|clip| clip.start < step);
        for index in 0..prior {
            let elapsed = frame.saturating_sub(self.frames[index].start);
            self.start(index, elapsed);
        }
    }

    pub(crate) fn mix(&mut self) -> [f32; 2] {
        let mut sum = [0.0; 2];
        self.active.retain_mut(|voice| {
            let clip = &self.audio.clips[voice.clip_index];
            let timing = self.frames[voice.clip_index];
            let fade_in = fade_gain(voice.elapsed, timing.fade_in);
            let fade_out = fade_gain(timing.length - 1 - voice.elapsed, timing.fade_out);
            let gain = clip.gain * fade_in.min(fade_out);
            let position = timing.source_first + voice.elapsed as f64 * timing.source_per_frame;
            let frame = self.audio.samples[clip.sample_index].frame_at(position);
            sum[0] += frame[0] * gain;
            sum[1] += frame[1] * gain;
            voice.elapsed += 1;
            voice.elapsed < timing.length
        });
        sum
    }
}

fn fade_gain(frame: u64, fade_frames: u64) -> f32 {
    if frame >= fade_frames {
        1.0
    } else {
        frame as f32 / fade_frames.saturating_sub(1).max(1) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::PatternRenderer;
    use oxide_core::sequencer::Pattern;

    #[test]
    fn a_loop_restarts_audio_at_the_matching_source_position() {
        use oxide_core::sequencer::LoopRange;

        let rate = 1000;
        let bpm = 120.0;
        let mono = AudioSample {
            samples: (0..1000).map(|frame| frame as f32 / 1024.0).collect(),
            channels: 1,
            sample_rate: rate,
        };
        let audio = PlaylistAudio {
            samples: vec![mono],
            clips: vec![PreparedClip {
                start: 0,
                sample_index: 0,
                stretch: 1.0,
                region: ClipRegion::default(),
                gain: 1.0,
            }],
        };
        let silent = std::array::from_fn(|_| AudioSample {
            samples: vec![0.0],
            channels: 1,
            sample_rate: rate,
        });
        let mut renderer =
            PatternRenderer::new(silent, Pattern::default(), rate, bpm, 1.0).unwrap();
        renderer.set_playlist(audio);
        renderer
            .set_loop_range(LoopRange { start: 2, end: 4 }, &[])
            .unwrap();
        renderer.play();
        let mut output = [[0.0; 2]; 750];
        for block in output.chunks_mut(217) {
            renderer.render_sequence(block, &[]);
        }
        for (i, frame) in output.iter().enumerate() {
            assert_eq!(*frame, [(250 + i % 250) as f32 / 1024.0; 2]);
        }
        renderer.pause();
        renderer.render_sequence(&mut output, &[]);
        assert_eq!(output, [[0.0; 2]; 750]);
        renderer.stop();
        renderer.play();
        renderer.render_sequence(&mut output[..1], &[]);
        assert_eq!(output[0], [250.0 / 1024.0; 2]);
    }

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
                region: ClipRegion::default(),
                gain: 1.0,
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
