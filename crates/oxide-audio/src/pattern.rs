//! Four-track offline/realtime renderer with bounded polyphony and no render-time allocation.
use crate::playlist::{ClipPlayer, PlaylistAudio};
use oxide_core::notes::NoteSequence;
use oxide_core::project::{validate_note_release, TrackMix, DEFAULT_NOTE_RELEASE_MS};
use oxide_core::sequencer::{LoopRange, Pattern, PlaybackBar, SequenceEvent, Transport, TRACKS};
use oxide_dsp::{sample::AudioSample, SamplerVoice};

pub const VOICES_PER_TRACK: usize = 8;
const MIX_RAMP_MS: u32 = 5;

fn release_frames(sample_rate: u32, release_ms: u32) -> u64 {
    (u64::from(sample_rate) * u64::from(release_ms)).div_ceil(1000)
}

/// Validated stereo gains for the four Rack channels, prepared off the audio thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixerGains([[f32; 2]; TRACKS]);

impl Default for MixerGains {
    fn default() -> Self {
        Self([[1.0; 2]; TRACKS])
    }
}

impl MixerGains {
    pub fn new(settings: [TrackMix; TRACKS]) -> Result<Self, &'static str> {
        for setting in &settings {
            setting.validate()?;
        }
        let any_solo = settings.iter().any(|setting| setting.solo);
        Ok(Self(settings.map(|setting| {
            if !setting.audible(any_solo) {
                return [0.0; 2];
            }
            let gain = 10.0_f32.powf(setting.gain_db / 20.0);
            [
                gain * (1.0 - setting.pan.max(0.0)),
                gain * (1.0 + setting.pan.min(0.0)),
            ]
        })))
    }
}

struct Track {
    sample: AudioSample,
    voices: [Voice; VOICES_PER_TRACK],
    next_voice: usize,
    release_frames: u64,
    gain: [f32; 2],
    target_gain: [f32; 2],
    ramp_left: u32,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    sampler: SamplerVoice,
    gate: Option<Gate>,
}

#[derive(Clone, Copy)]
struct Gate {
    end_tick: u64,
    end_frame: u64,
}

impl Voice {
    fn begin_release_if_due(&mut self, frame: u64, release_frames: u64) {
        if self.gate.is_some_and(|gate| frame >= gate.end_frame) {
            self.gate = None;
            self.sampler.release(release_frames);
        }
    }
}

impl Track {
    fn trigger(&mut self, velocity: u8, ratio: f64, gate: Option<Gate>) {
        // Round-robin stealing replaces the oldest trigger when the pool is full.
        let voice = &mut self.voices[self.next_voice];
        voice.sampler.trigger_pitched(velocity, ratio);
        voice.gate = gate;
        self.next_voice = (self.next_voice + 1) % VOICES_PER_TRACK;
    }

    fn clear(&mut self) {
        self.voices.fill(Voice::default());
        self.next_voice = 0;
    }

    fn mix(&mut self, rate: u32, frame: u64) -> [f32; 2] {
        let mut sum = [0.0; 2];
        for voice in &mut self.voices {
            voice.begin_release_if_due(frame, self.release_frames);
            let frame = voice.sampler.next_frame(&self.sample, rate);
            sum[0] += frame[0];
            sum[1] += frame[1];
        }
        if self.ramp_left != 0 {
            for (gain, target) in self.gain.iter_mut().zip(self.target_gain) {
                *gain += (target - *gain) / self.ramp_left as f32;
            }
            self.ramp_left -= 1;
        }
        [sum[0] * self.gain[0], sum[1] * self.gain[1]]
    }
}

pub struct PatternRenderer {
    pattern: Pattern,
    notes: NoteSequence,
    transport: Transport,
    tracks: [Track; TRACKS],
    clips: ClipPlayer,
    sample_rate: u32,
    volume: f32,
    paused: bool,
    peaks: [f32; TRACKS + 2],
}

impl PatternRenderer {
    /// Samples, voices and pattern are prepared before entering the audio callback.
    pub fn new(
        samples: [AudioSample; TRACKS],
        pattern: Pattern,
        sample_rate: u32,
        bpm: f64,
        volume: f32,
    ) -> Result<Self, &'static str> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err("Volume must be between 0 and 1");
        }
        for sample in &samples {
            sample.validate()?;
        }
        let transport = Transport::new(sample_rate, bpm)?;
        Ok(Self {
            pattern,
            notes: NoteSequence::default(),
            transport,
            tracks: samples.map(|sample| Track {
                sample,
                voices: [Voice::default(); VOICES_PER_TRACK],
                next_voice: 0,
                release_frames: release_frames(sample_rate, DEFAULT_NOTE_RELEASE_MS),
                gain: [1.0; 2],
                target_gain: [1.0; 2],
                ramp_left: 0,
            }),
            clips: ClipPlayer::default(),
            sample_rate,
            volume,
            paused: false,
            peaks: [0.0; TRACKS + 2],
        })
    }

    pub(crate) fn set_playlist(&mut self, audio: PlaylistAudio) {
        self.clips = ClipPlayer::new(audio, self.sample_rate, self.transport.bpm());
    }

    pub(crate) fn set_notes(&mut self, notes: NoteSequence) {
        self.notes = notes;
    }

    pub(crate) fn set_note_releases(
        &mut self,
        releases_ms: [u32; TRACKS],
    ) -> Result<(), &'static str> {
        for release_ms in releases_ms {
            validate_note_release(release_ms)?;
        }
        for (track, release_ms) in self.tracks.iter_mut().zip(releases_ms) {
            track.release_frames = release_frames(self.sample_rate, release_ms);
        }
        Ok(())
    }

    pub(crate) fn set_mixer(&mut self, mixer: MixerGains, smooth: bool) {
        let frames = (u64::from(self.sample_rate) * u64::from(MIX_RAMP_MS)).div_ceil(1000) as u32;
        for (track, target) in self.tracks.iter_mut().zip(mixer.0) {
            if !smooth {
                track.gain = target;
                track.ramp_left = 0;
            } else if target != track.target_gain {
                track.ramp_left = frames;
            }
            track.target_gain = target;
        }
    }

    pub(crate) fn set_loop_range(
        &mut self,
        range: LoopRange,
        arrangement: &[PlaybackBar],
    ) -> Result<(), &'static str> {
        self.transport.set_loop_range(range, arrangement)
    }

    pub(crate) fn clear_loop_range(&mut self) {
        self.transport.clear_loop_range();
    }

    pub fn play(&mut self) {
        self.paused = false;
        self.transport.play();
    }
    /// Pause freezes both the clock and sample tails.
    pub fn pause(&mut self) {
        self.paused = true;
        self.transport.pause();
    }
    pub fn stop(&mut self) {
        self.transport.stop();
        self.paused = false;
        self.clear_voices();
        self.clips.clear();
    }
    fn clear_voices(&mut self) {
        for track in &mut self.tracks {
            track.clear();
        }
    }
    pub fn set_looping(&mut self, looping: bool) {
        self.transport.set_looping(looping);
    }

    pub fn set_bpm(&mut self, bpm: f64) -> Result<(), &'static str> {
        let changed = bpm != self.transport.bpm();
        self.transport.set_bpm(bpm)?;
        if changed {
            for voice in self.tracks.iter_mut().flat_map(|track| &mut track.voices) {
                if let Some(gate) = &mut voice.gate {
                    gate.end_frame = self.transport.tick_frame(gate.end_tick);
                }
            }
        }
        Ok(())
    }

    /// Seeking cuts existing tails; it never starts a paused/stopped transport.
    pub fn seek_step(&mut self, step: usize) -> Result<(), &'static str> {
        self.seek_sequence_step(step, &[])
    }

    pub(crate) fn seek_sequence_step(
        &mut self,
        step: usize,
        arrangement: &[PlaybackBar],
    ) -> Result<(), &'static str> {
        self.transport.seek_sequence_step(step, arrangement)?;
        self.clear_voices();
        self.clips.seek(step, self.transport.position());
        Ok(())
    }

    pub fn peaks(&self) -> [f32; TRACKS + 2] {
        self.peaks
    }

    pub fn position_steps(&self) -> f64 {
        self.transport.position_steps()
    }

    pub(crate) fn sequence_end_frame(&self, arrangement: &[PlaybackBar]) -> u64 {
        self.transport.sequence_end_frame(arrangement)
    }

    /// A small validated snapshot swaps atomically between render blocks.
    pub fn set_state(
        &mut self,
        pattern: Pattern,
        bpm: f64,
        volume: f32,
    ) -> Result<(), &'static str> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err("Volume must be between 0 and 1");
        }
        self.set_bpm(bpm)?;
        self.pattern = pattern;
        self.volume = volume;
        Ok(())
    }

    /// Render stereo frames, placing triggers at their exact offsets in this block.
    /// One-shot playback drains sample tails after the final step.
    pub fn render(&mut self, output: &mut [[f32; 2]]) {
        self.render_sequence(output, &[]);
    }

    pub(crate) fn render_sequence(&mut self, output: &mut [[f32; 2]], arrangement: &[PlaybackBar]) {
        output.fill([0.0; 2]);
        self.peaks.fill(0.0);
        let draining = !self.transport.is_playing() && self.transport.position() != 0;
        if !self.transport.is_playing() && !draining {
            return;
        }
        // A paused transport must preserve voices; one-shot completion may drain them.
        if self.paused {
            return;
        }
        let mut cursor = 0;
        let tracks = &mut self.tracks;
        let clips = &mut self.clips;
        let rate = self.sample_rate;
        let volume = self.volume;
        let peaks = &mut self.peaks;
        let start = self.transport.position();
        self.transport.process_sequence_with_notes(
            output.len(),
            &self.pattern,
            arrangement,
            &self.notes,
            |event| {
                let offset = match &event {
                    SequenceEvent::Step { offset, .. } | SequenceEvent::Note { offset, .. } => {
                        *offset
                    }
                    SequenceEvent::Trigger(trigger) => trigger.offset,
                };
                mix(
                    tracks,
                    clips,
                    rate,
                    volume,
                    peaks,
                    start + cursor as u64,
                    &mut output[cursor..offset],
                );
                cursor = offset;
                match event {
                    SequenceEvent::Step {
                        step,
                        loop_restart_frame,
                        ..
                    } => {
                        if let Some(frame) = loop_restart_frame {
                            for track in &mut *tracks {
                                track.clear();
                            }
                            clips.seek(step, frame);
                        }
                        clips.start_step(step);
                    }
                    SequenceEvent::Trigger(trigger) => {
                        tracks[trigger.track].trigger(trigger.velocity, 1.0, None);
                    }
                    SequenceEvent::Note {
                        track,
                        velocity,
                        rate_ratio,
                        end_tick,
                        end_frame,
                        ..
                    } => {
                        tracks[track].trigger(
                            velocity,
                            rate_ratio,
                            Some(Gate {
                                end_tick,
                                end_frame,
                            }),
                        );
                    }
                }
            },
        );
        mix(
            tracks,
            clips,
            rate,
            volume,
            peaks,
            start + cursor as u64,
            &mut output[cursor..],
        );
        for track in tracks {
            for voice in &mut track.voices {
                voice.begin_release_if_due(self.transport.position(), track.release_frames);
            }
        }
    }

    /// After the one-shot boundary, return only frames with remaining voices.
    pub(crate) fn render_tail(&mut self, output: &mut [[f32; 2]]) -> usize {
        debug_assert!(!self.transport.is_playing() && !self.paused);
        self.peaks.fill(0.0);
        for (index, frame) in output.iter_mut().enumerate() {
            if !self
                .tracks
                .iter()
                .any(|track| track.voices.iter().any(|voice| voice.sampler.is_active()))
                && !self.clips.is_active()
            {
                return index;
            }
            mix(
                &mut self.tracks,
                &mut self.clips,
                self.sample_rate,
                self.volume,
                &mut self.peaks,
                self.transport.position(),
                std::slice::from_mut(frame),
            );
        }
        output.len()
    }
}

fn mix(
    tracks: &mut [Track; TRACKS],
    clips: &mut ClipPlayer,
    rate: u32,
    volume: f32,
    peaks: &mut [f32; TRACKS + 2],
    start_frame: u64,
    output: &mut [[f32; 2]],
) {
    for (offset, frame) in output.iter_mut().enumerate() {
        let mut sum = [0.0; 2];
        for (index, track) in tracks.iter_mut().enumerate() {
            let value = track.mix(rate, start_frame + offset as u64);
            peaks[index] = peaks[index].max(value[0].abs()).max(value[1].abs());
            sum[0] += value[0];
            sum[1] += value[1];
        }
        let clip = clips.mix();
        sum[0] += clip[0];
        sum[1] += clip[1];
        *frame = sum.map(|value| (value * volume).clamp(-1.0, 1.0));
        peaks[TRACKS] = peaks[TRACKS].max(frame[0].abs());
        peaks[TRACKS + 1] = peaks[TRACKS + 1].max(frame[1].abs());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_core::{notes::Note, project::NoteTrack, Project};

    fn samples(values: &[f32], channels: usize) -> [AudioSample; TRACKS] {
        std::array::from_fn(|_| AudioSample {
            samples: values.to_vec(),
            channels,
            sample_rate: 8,
        })
    }

    fn renderer(values: &[f32], pattern: Pattern) -> PatternRenderer {
        let mut renderer =
            PatternRenderer::new(samples(values, 1), pattern, 8, 120.0, 1.0).unwrap();
        renderer.play();
        renderer
    }

    fn note_renderer(start_tick: u64, duration_ticks: u64, rate: u32) -> PatternRenderer {
        let project = Project {
            note_tracks: vec![NoteTrack {
                track_id: 1,
                notes: vec![Note {
                    pitch: 60,
                    velocity: 127,
                    start_tick,
                    duration_ticks,
                }],
            }],
            ..Project::default()
        };
        let mut renderer = PatternRenderer::new(
            samples(&[0.25; 64], 1),
            project.pattern.clone(),
            rate,
            120.0,
            1.0,
        )
        .unwrap();
        renderer.set_notes(project.pattern_notes(None).unwrap());
        renderer
    }

    #[test]
    fn audible_impulses_match_across_blocks_and_loop_boundary() {
        // At 8 Hz / 120 BPM each step is one frame and a bar is 16 frames.
        let mut pattern = Pattern::default();
        for (track, step) in [(0, 0), (1, 3), (2, 7), (3, 15)] {
            pattern.set(track, step, 127).unwrap();
        }
        let mut whole = renderer(&[0.25], pattern.clone());
        let mut split = renderer(&[0.25], pattern);
        let mut expected = [[0.0; 2]; 33];
        whole.render(&mut expected);
        for (index, frame) in expected.iter().enumerate() {
            assert_eq!(
                *frame,
                [if [0, 3, 7, 15].contains(&(index % 16)) {
                    0.25
                } else {
                    0.0
                }; 2]
            );
        }
        let mut actual = [[0.0; 2]; 33];
        let mut start = 0;
        for size in [3, 1, 11, 1, 1, 16] {
            split.render(&mut actual[start..start + size]);
            start += size;
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn overlapping_voices_are_bounded_and_stop_clears_tails() {
        let mut pattern = Pattern::default();
        for step in 0..16 {
            pattern.set(0, step, 127).unwrap();
        }
        let mut renderer = renderer(&[0.0625; 64], pattern);
        let mut output = [[0.0; 2]; 20];
        renderer.render(&mut output);
        for (index, frame) in output.iter().enumerate() {
            assert_eq!(
                *frame,
                [((index + 1).min(VOICES_PER_TRACK) as f32) * 0.0625; 2]
            );
        }
        renderer.pause();
        renderer.render(&mut output);
        assert_eq!(output, [[0.0; 2]; 20]);
        renderer.play();
        renderer.render(&mut output[..1]);
        assert_eq!(output[0], [0.5; 2]);
        renderer.stop();
        renderer.render(&mut output);
        assert_eq!(output, [[0.0; 2]; 20]);
        renderer.play();
        renderer.render(&mut output[..1]);
        assert_eq!(output[0], [0.0625; 2]);
    }

    #[test]
    fn note_gates_follow_tempo_and_transport_across_blocks() {
        let mut renderer = note_renderer(4, 480, 480);
        renderer.play();
        let mut frame = [[0.0; 2]; 1];
        renderer.render(&mut frame);
        assert_eq!(frame, [[0.0; 2]]);
        renderer.render(&mut frame);
        assert_eq!(frame, [[0.25; 2]]);
        renderer.pause();
        renderer.render(&mut frame);
        assert_eq!(frame, [[0.0; 2]]);
        renderer.set_bpm(60.0).unwrap();
        renderer.play();
        let mut output = [[0.0; 2]; 242];
        renderer.render(&mut output[..239]);
        assert_eq!(&output[..238], &[[0.25; 2]; 238]);
        assert_eq!(output[238], [0.25; 2]);
        renderer.pause();
        renderer.render(&mut frame);
        assert_eq!(frame, [[0.0; 2]]);
        renderer.play();
        renderer.render(&mut output[239..]);
        assert_eq!(
            &output[239..],
            &[[0.25 * (2.0 / 3.0); 2], [0.25 / 3.0; 2], [0.0; 2]]
        );
        renderer.seek_step(1).unwrap();
        renderer.render(&mut frame);
        assert_eq!(frame, [[0.0; 2]]);
        renderer.stop();
        renderer.play();
        renderer.render(&mut output[..3]);
        assert_eq!(&output[..3], &[[0.0; 2], [0.0; 2], [0.25; 2]]);

        renderer.set_bpm(120.0).unwrap();
        renderer
            .set_loop_range(LoopRange { start: 0, end: 1 }, &[])
            .unwrap();
        renderer.render(&mut output[..62]);
        assert_eq!(&output[59..62], &[[0.25; 2], [0.0; 2], [0.25; 2]]);
    }

    #[test]
    fn note_release_drains_after_the_last_sequence_frame() {
        let create = || {
            let mut renderer = note_renderer(3836, 4, 800);
            renderer.set_looping(false);
            renderer.play();
            renderer
        };
        let mut whole = create();
        let mut expected = [[0.0; 2]; 1606];
        whole.render(&mut expected);
        assert_eq!(
            &expected[1598..1606],
            &[
                [0.25; 2],
                [0.25; 2],
                [0.25; 2],
                [0.1875; 2],
                [0.125; 2],
                [0.0625; 2],
                [0.0; 2],
                [0.0; 2],
            ]
        );

        let mut split = create();
        let mut actual = [[0.0; 2]; 1606];
        split.render(&mut actual[..1600]);
        assert_eq!(split.render_tail(&mut actual[1600..1601]), 1);
        assert_eq!(split.render_tail(&mut actual[1601..]), 3);
        assert_eq!(actual, expected);
    }

    #[test]
    fn stereo_velocity_master_volume_and_final_limiting() {
        let mut pattern = Pattern::default();
        for track in 0..TRACKS {
            pattern.set(track, 0, 64).unwrap();
        }
        let mut renderer =
            PatternRenderer::new(samples(&[1.0, -0.5], 2), pattern, 8, 120.0, 0.75).unwrap();
        renderer.play();
        let mut output = [[0.0; 2]; 1];
        renderer.render(&mut output);
        assert_eq!(output[0][0], 1.0);
        assert!((output[0][1] - (-0.5 * 4.0 * 64.0 / 127.0 * 0.75)).abs() < 1e-6);
    }

    #[test]
    fn mixer_ramps_existing_voices_and_measures_the_mixed_signal() {
        let mut pattern = Pattern::default();
        pattern.set(0, 0, 127).unwrap();
        pattern.set(1, 0, 127).unwrap();
        let mut loaded = samples(&[0.25; 32], 1);
        for sample in &mut loaded {
            sample.sample_rate = 1000;
        }
        let mut renderer = PatternRenderer::new(loaded, pattern, 1000, 120.0, 1.0).unwrap();
        renderer.play();
        let mut output = [[0.0; 2]; 1];
        renderer.render(&mut output);
        assert_eq!(output, [[0.5; 2]]);

        let mut settings = [TrackMix::default(); TRACKS];
        settings[1].solo = true;
        settings[1].pan = -1.0;
        let mixer = MixerGains::new(settings).unwrap();
        renderer.set_mixer(mixer, true);
        renderer.render(&mut output);
        assert!((output[0][0] - 0.45).abs() < 1e-6);
        assert!((output[0][1] - 0.40).abs() < 1e-6);
        renderer.set_mixer(mixer, true);
        renderer.render(&mut [[0.0; 2]; 4]);
        renderer.render(&mut output);
        assert_eq!(output, [[0.25, 0.0]]);
        assert_eq!(renderer.peaks(), [0.0, 0.25, 0.0, 0.0, 0.25, 0.0]);

        settings[1].muted = true;
        renderer.set_mixer(MixerGains::new(settings).unwrap(), true);
        renderer.render(&mut [[0.0; 2]; 5]);
        renderer.render(&mut output);
        assert_eq!(output, [[0.0; 2]]);
        settings[1].solo = false;
        renderer.set_mixer(MixerGains::new(settings).unwrap(), true);
        renderer.render(&mut [[0.0; 2]; 5]);
        renderer.render(&mut output);
        assert_eq!(output, [[0.25; 2]]);
    }

    #[test]
    fn one_shot_drains_tail_without_retriggering() {
        let mut pattern = Pattern::default();
        pattern.set(0, 15, 127).unwrap();
        let mut renderer = renderer(&[0.5; 3], pattern);
        renderer.set_looping(false);
        let mut output = [[0.0; 2]; 16];
        renderer.render(&mut output);
        assert_eq!(output[15], [0.5; 2]);
        let mut tail = [[0.0; 2]; 32];
        renderer.render(&mut tail);
        assert_eq!(&tail[..2], &[[0.5; 2]; 2]);
        assert!(tail[2..].iter().all(|frame| *frame == [0.0; 2]));
    }

    #[test]
    fn seeking_cuts_tails_and_preserves_paused_state() {
        let mut pattern = Pattern::default();
        pattern.set(0, 0, 127).unwrap();
        pattern.set(0, 4, 64).unwrap();
        let mut renderer = renderer(&[0.25; 32], pattern);
        let mut output = [[0.0; 2]; 1];
        renderer.render(&mut output);
        assert_eq!(output[0], [0.25; 2]);
        assert!(renderer.seek_step(16).is_err());
        renderer.render(&mut output);
        assert_eq!(output[0], [0.25; 2]);
        renderer.seek_step(3).unwrap();
        renderer.render(&mut output);
        assert_eq!(output[0], [0.0; 2]);
        renderer.pause();
        renderer.seek_step(4).unwrap();
        renderer.set_bpm(60.0).unwrap();
        renderer.render(&mut output);
        assert_eq!(output[0], [0.0; 2]);
        renderer.play();
        renderer.render(&mut output);
        assert_eq!(output[0], [0.25 * 64.0 / 127.0; 2]);
        renderer.stop();
        renderer.play();
        renderer.render(&mut output);
        assert_eq!(output[0], [0.25; 2]);
    }

    #[test]
    fn tempo_change_preserves_sample_tails_and_retimes_next_hit() {
        let mut pattern = Pattern::default();
        pattern.set(0, 0, 127).unwrap();
        pattern.set(0, 2, 127).unwrap();
        let mut renderer = renderer(&[0.25; 32], pattern);
        let mut output = [[0.0; 2]; 1];
        renderer.render(&mut output);
        renderer.set_bpm(60.0).unwrap();
        let mut output = [[0.0; 2]; 4];
        renderer.render(&mut output);
        assert_eq!(output, [[0.25; 2], [0.25; 2], [0.5; 2], [0.5; 2]]);
    }

    #[test]
    fn meters_measure_channel_peaks_and_stereo_output_and_clear_when_paused() {
        let mut pattern = Pattern::default();
        pattern.set(0, 0, 127).unwrap();
        let mut renderer =
            PatternRenderer::new(samples(&[0.25, -0.5], 2), pattern, 8, 120.0, 0.5).unwrap();
        renderer.play();
        renderer.render(&mut [[0.0; 2]; 1]);
        assert_eq!(renderer.peaks(), [0.5, 0.0, 0.0, 0.0, 0.125, 0.25]);
        renderer.pause();
        renderer.render(&mut [[0.0; 2]; 1]);
        assert_eq!(renderer.peaks(), [0.0; TRACKS + 2]);
    }

    #[test]
    fn state_snapshot_validates_before_changing_pattern_tempo_or_gain() {
        let mut original = Pattern::default();
        original.set(0, 0, 127).unwrap();
        let mut replacement = Pattern::default();
        replacement.set(0, 1, 127).unwrap();
        let mut renderer = renderer(&[0.25], original);
        assert!(renderer
            .set_state(replacement.clone(), 60.0, f32::NAN)
            .is_err());
        let mut output = [[0.0; 2]; 2];
        renderer.render(&mut output);
        assert_eq!(output, [[0.25; 2], [0.0; 2]]);
        assert_eq!(renderer.position_steps(), 2.0);
        renderer.stop();
        renderer.set_state(replacement, 60.0, 0.5).unwrap();
        renderer.play();
        let mut output = [[0.0; 2]; 3];
        renderer.render(&mut output);
        assert_eq!(output, [[0.0; 2], [0.0; 2], [0.125; 2]]);
        assert_eq!(renderer.position_steps(), 1.5);
    }

    #[test]
    fn rejects_invalid_samples_and_configuration() {
        for (channels, rate, values) in [
            (0, 8, vec![1.0]),
            (3, 8, vec![1.0; 3]),
            (2, 8, vec![1.0]),
            (1, 0, vec![1.0]),
            (1, 8, vec![]),
        ] {
            let invalid = std::array::from_fn(|_| AudioSample {
                samples: values.clone(),
                channels,
                sample_rate: rate,
            });
            assert!(PatternRenderer::new(invalid, Pattern::default(), 8, 120.0, 1.0).is_err());
        }
        for volume in [-1.0, 1.1, f32::NAN] {
            assert!(
                PatternRenderer::new(samples(&[0.5], 1), Pattern::default(), 8, 120.0, volume)
                    .is_err()
            );
        }
    }
}
