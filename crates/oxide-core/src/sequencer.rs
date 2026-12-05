//! Fixed-size 4/4 step sequencer. Scheduling uses absolute sample positions so
//! rounding never accumulates from one step or loop to the next.
use crate::notes::{NoteSequence, TICKS_PER_STEP};
use serde::{Deserialize, Serialize};
pub const TRACKS: usize = 4;
pub const STEPS: usize = 16;
pub const PATTERN_LANES: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PatternData")]
pub struct Pattern {
    /// Zero means no trigger; other values are MIDI-style velocities (1..=127).
    steps: [[u8; STEPS]; TRACKS],
}

/// Each arrangement entry occupies one full 16-step bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArrangementBar {
    // Empty struct variants let Serde reject extra fields.
    Main {},
    Variation { pattern: Pattern },
    Pattern { pattern_id: u64 },
    Rest {},
}

/// A bar with its pattern references resolved on the control thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackBar {
    Main {},
    Variation {
        pattern: Pattern,
    },
    Layers {
        patterns: Box<[Pattern; PATTERN_LANES]>,
    },
    Rest {},
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatternData {
    steps: [[u8; STEPS]; TRACKS],
}

impl TryFrom<PatternData> for Pattern {
    type Error = &'static str;

    fn try_from(data: PatternData) -> Result<Self, Self::Error> {
        if data.steps.iter().flatten().any(|&velocity| velocity > 127) {
            return Err("Pattern velocities must be between 0 and 127");
        }
        Ok(Self { steps: data.steps })
    }
}

impl Pattern {
    pub fn get(&self, track: usize, step: usize) -> Option<u8> {
        self.steps
            .get(track)
            .and_then(|steps| steps.get(step))
            .copied()
    }

    pub fn drum_demo() -> Self {
        let mut pattern = Self::default();
        for step in (0..STEPS).step_by(4) {
            pattern.steps[0][step] = 127;
        }
        for step in [4, 12] {
            pattern.steps[1][step] = 110;
        }
        for step in (0..STEPS).step_by(2) {
            pattern.steps[2][step] = 80;
        }
        pattern.steps[3][14] = 100;
        pattern
    }

    pub fn set(&mut self, track: usize, step: usize, velocity: u8) -> Result<(), &'static str> {
        if track >= TRACKS || step >= STEPS || velocity > 127 {
            return Err("Invalid track, step or velocity");
        }
        self.steps[track][step] = velocity;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Trigger {
    pub track: usize,
    pub step: usize,
    pub velocity: u8,
    pub offset: usize,
}

pub enum SequenceEvent {
    Step {
        step: usize,
        offset: usize,
        loop_restart_frame: Option<u64>,
    },
    Trigger(Trigger),
    Note {
        track: usize,
        velocity: u8,
        rate_ratio: f64,
        end_tick: u64,
        end_frame: u64,
        offset: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopRange {
    pub start: usize,
    pub end: usize,
}

impl LoopRange {
    pub fn contains(self, step: usize) -> bool {
        (self.start..self.end).contains(&step)
    }
}

pub struct Transport {
    sample_rate: u32,
    bpm: f64,
    position: u64,
    next_step: u64,
    anchor_step: f64,
    anchor_frame: u64,
    playing: bool,
    looping: bool,
    loop_range: Option<LoopRange>,
    pending_notes: Option<PendingNotes>,
}

struct PendingNotes {
    sequence_step: usize,
    emitted: [usize; PATTERN_LANES],
}

impl Transport {
    pub fn new(sample_rate: u32, bpm: f64) -> Result<Self, &'static str> {
        if sample_rate == 0 || !bpm.is_finite() || !(1.0..=999.0).contains(&bpm) {
            return Err("Expected a positive sample rate and BPM between 1 and 999");
        }
        // A step must occupy at least one frame.
        if sample_rate as f64 * 15.0 / bpm < 1.0 {
            return Err("Sample rate too low for this tempo");
        }
        Ok(Self {
            sample_rate,
            bpm,
            position: 0,
            next_step: 0,
            anchor_step: 0.0,
            anchor_frame: 0,
            playing: false,
            looping: true,
            loop_range: None,
            pending_notes: None,
        })
    }

    pub fn play(&mut self) {
        self.playing = true;
    }
    pub fn pause(&mut self) {
        self.playing = false;
    }
    pub fn stop(&mut self) {
        self.playing = false;
        self.anchor_step = 0.0;
        self.anchor_frame = 0;
        self.next_step = self.loop_range.map_or(0, |range| range.start as u64);
        self.position = self.step_frame(self.next_step);
        self.pending_notes = None;
    }
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
        if !looping {
            self.loop_range = None;
        }
    }
    pub fn position(&self) -> u64 {
        self.position
    }
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    pub fn set_loop_range(
        &mut self,
        range: LoopRange,
        bars: &[PlaybackBar],
    ) -> Result<(), &'static str> {
        if range.start >= range.end || range.end > sequence_step_count(bars) {
            return Err("Loop range must be inside the sequence");
        }
        self.loop_range = Some(range);
        self.looping = true;
        self.seek_sequence_step(range.start, bars)
    }

    pub fn clear_loop_range(&mut self) {
        self.loop_range = None;
    }

    /// Change tempo without moving the playhead in musical time or retriggering hits.
    /// Already sounding samples keep their original playback rate.
    pub fn set_bpm(&mut self, bpm: f64) -> Result<(), &'static str> {
        Self::new(self.sample_rate, bpm)?;
        if bpm == self.bpm {
            return Ok(());
        }
        if self.loop_range.is_some() {
            return Err("Restart the loop range to change tempo");
        }
        self.anchor_step = if self.step_frame(self.next_step) == self.position {
            self.next_step as f64
        } else {
            self.anchor_step
                + (self.position as f64 - self.anchor_frame as f64) * self.bpm
                    / (self.sample_rate as f64 * 15.0)
        };
        self.anchor_frame = self.position;
        self.bpm = bpm;
        Ok(())
    }

    /// Jump to a zero-indexed step in the current pattern, preserving play/pause.
    /// The destination triggers on the next nonempty block after playback resumes.
    pub fn seek_step(&mut self, step: usize) -> Result<(), &'static str> {
        self.seek_sequence_step(step, &[])
    }

    /// Jump to an absolute step within the sequence, preserving play/pause.
    pub fn seek_sequence_step(
        &mut self,
        step: usize,
        bars: &[PlaybackBar],
    ) -> Result<(), &'static str> {
        if step >= sequence_step_count(bars) {
            return Err("Step is outside the sequence");
        }
        if self.loop_range.is_some_and(|range| !range.contains(step)) {
            return Err("Step is outside the loop range");
        }
        self.position = (step as f64 * self.sample_rate as f64 * 15.0 / self.bpm).round() as u64;
        self.anchor_frame = 0;
        self.anchor_step = 0.0;
        self.next_step = step as u64;
        self.pending_notes = None;
        Ok(())
    }

    /// Continuous musical position, including completed loops.
    pub fn position_steps(&self) -> f64 {
        let step = self.anchor_step
            + (self.position as f64 - self.anchor_frame as f64) * self.bpm
                / (self.sample_rate as f64 * 15.0);
        if let Some(range) = self.loop_range {
            let start = range.start as f64;
            start
                + (step - start)
                    .max(0.0)
                    .rem_euclid((range.end - range.start) as f64)
        } else {
            step
        }
    }

    pub fn step_frame(&self, step: u64) -> u64 {
        self.musical_frame(step as f64)
    }

    pub fn tick_frame(&self, tick: u64) -> u64 {
        self.musical_frame(tick as f64 / TICKS_PER_STEP as f64)
    }

    fn musical_frame(&self, step: f64) -> u64 {
        (self.anchor_frame as f64
            + (step - self.anchor_step) * self.sample_rate as f64 * 15.0 / self.bpm)
            .round() as u64
    }

    /// Scheduled end of the first pattern, using the current tempo anchor.
    pub fn one_shot_end_frame(&self) -> u64 {
        self.sequence_end_frame(&[])
    }

    /// Scheduled end of a sequence. An empty arrangement plays one bar.
    pub fn sequence_end_frame(&self, bars: &[PlaybackBar]) -> u64 {
        self.step_frame(sequence_step_count(bars) as u64)
    }

    /// Emit events for [position, position + frames). Caller supplies the sink;
    /// scheduling itself neither allocates nor locks. Stop resets; pause resumes.
    pub fn process(&mut self, frames: usize, pattern: &Pattern, emit: impl FnMut(Trigger)) {
        self.process_arrangement(frames, pattern, &[], emit);
    }

    /// Schedule a sequence of bars using the same absolute clock as a single pattern.
    /// The arrangement must stay fixed while the sequence is playing.
    pub fn process_arrangement(
        &mut self,
        frames: usize,
        main: &Pattern,
        bars: &[PlaybackBar],
        mut emit: impl FnMut(Trigger),
    ) {
        self.process_sequence(frames, main, bars, |event| {
            if let SequenceEvent::Trigger(trigger) = event {
                emit(trigger);
            }
        });
    }

    /// Include the position of each step, even on silent bars.
    pub fn process_sequence(
        &mut self,
        frames: usize,
        main: &Pattern,
        bars: &[PlaybackBar],
        emit: impl FnMut(SequenceEvent),
    ) {
        self.process_sequence_with_notes(frames, main, bars, &NoteSequence::default(), emit);
    }

    /// The prepared note sources and the arrangement stay fixed until the next seek or stop.
    pub fn process_sequence_with_notes(
        &mut self,
        frames: usize,
        main: &Pattern,
        bars: &[PlaybackBar],
        notes: &NoteSequence,
        mut emit: impl FnMut(SequenceEvent),
    ) {
        if !self.playing || frames == 0 {
            return;
        }
        let total_steps = sequence_step_count(bars) as u64;
        let end = self.position.saturating_add(frames as u64);
        loop {
            if let Some(mut pending) = self.pending_notes.take() {
                if !self.emit_step_notes(notes, &mut pending, end, &mut emit) {
                    self.pending_notes = Some(pending);
                    break;
                }
            }
            if !self.looping && self.next_step >= total_steps {
                break;
            }
            let frame = self.step_frame(self.next_step);
            if frame >= end {
                break;
            }
            let (sequence_step, loop_restart_frame) = if let Some(range) = self.loop_range {
                let start = range.start as u64;
                let step = start + (self.next_step - start) % (range.end - range.start) as u64;
                let restart = (step == start).then(|| self.step_frame(start));
                (step, restart)
            } else {
                (self.next_step % total_steps, None)
            };
            self.next_step += 1;
            let offset = frame.saturating_sub(self.position) as usize;
            emit(SequenceEvent::Step {
                step: sequence_step as usize,
                offset,
                loop_restart_frame,
            });
            if !notes.is_empty() {
                self.pending_notes = Some(PendingNotes {
                    sequence_step: sequence_step as usize,
                    emitted: [0; PATTERN_LANES],
                });
            }
            let patterns = match bars.get((sequence_step / STEPS as u64) as usize) {
                Some(PlaybackBar::Rest {}) => continue,
                Some(PlaybackBar::Layers { patterns }) => patterns.as_slice(),
                Some(PlaybackBar::Variation { pattern }) => std::slice::from_ref(pattern),
                Some(PlaybackBar::Main {}) | None => std::slice::from_ref(main),
            };
            let step = (sequence_step % STEPS as u64) as usize;
            for pattern in patterns {
                for (track, steps) in pattern.steps.iter().enumerate() {
                    let velocity = steps[step];
                    if velocity != 0 {
                        emit(SequenceEvent::Trigger(Trigger {
                            track,
                            step,
                            velocity,
                            offset,
                        }));
                    }
                }
            }
        }
        self.position = end;
        if !self.looping {
            let end_frame = self.step_frame(total_steps);
            if end >= end_frame {
                self.position = end_frame;
                self.playing = false;
            }
        }
    }

    /// Merge the starts on the four lanes without allocating an event buffer.
    fn emit_step_notes(
        &self,
        notes: &NoteSequence,
        pending: &mut PendingNotes,
        block_end: u64,
        emit: &mut impl FnMut(SequenceEvent),
    ) -> bool {
        let step_tick = (self.next_step - 1) * TICKS_PER_STEP;
        let lanes = notes.step_notes(pending.sequence_step);
        loop {
            let Some((lane, note)) = lanes
                .iter()
                .enumerate()
                .filter_map(|(lane, notes)| {
                    notes.get(pending.emitted[lane]).map(|note| (lane, note))
                })
                .min_by_key(|(_, note)| note.start_tick % TICKS_PER_STEP)
            else {
                return true;
            };
            let start_tick = step_tick + note.start_tick % TICKS_PER_STEP;
            let frame = self.tick_frame(start_tick).max(self.position);
            if frame >= block_end {
                return false;
            }
            let end_tick = start_tick + note.duration_ticks;
            let end_frame = self.tick_frame(end_tick);
            if end_frame > frame {
                emit(SequenceEvent::Note {
                    track: note.track,
                    velocity: note.velocity,
                    rate_ratio: note.rate_ratio,
                    end_tick,
                    end_frame,
                    offset: (frame - self.position) as usize,
                });
            }
            pending.emitted[lane] += 1;
        }
    }
}

/// An empty arrangement uses the main pattern for one bar.
pub fn sequence_step_count(bars: &[PlaybackBar]) -> usize {
    bars.len().max(1) * STEPS
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pattern() -> Pattern {
        let mut pattern = Pattern::default();
        for track in 0..TRACKS {
            for step in 0..STEPS {
                pattern.set(track, step, 100).unwrap();
            }
        }
        pattern
    }
    fn render(chunks: &[usize], bpm: f64) -> Vec<(u64, usize, usize)> {
        let mut clock = Transport::new(48000, bpm).unwrap();
        clock.play();
        let pattern = pattern();
        let mut result = Vec::new();
        for &frames in chunks {
            let start = clock.position();
            clock.process(frames, &pattern, |event| {
                result.push((start + event.offset as u64, event.track, event.step))
            });
        }
        result
    }
    #[test]
    fn block_boundaries_do_not_change_event_positions() {
        assert_eq!(
            render(&[24000], 120.0),
            render(&[6000, 1, 5999, 12000], 120.0)
        );
        let events = render(&[6000, 1], 120.0);
        assert_eq!(events.len(), 8);
        assert_eq!(events[4], (6000, 0, 1));
    }
    #[test]
    fn fractional_tempo_has_no_accumulated_loop_rounding() {
        let events = render(&[1_000_000], 137.0);
        for &(frame, _, step) in &events {
            let absolute_step = (frame as f64 * 137.0 / (48000.0 * 15.0)).round() as u64;
            assert_eq!(
                frame,
                (absolute_step as f64 * 48000.0 * 15.0 / 137.0).round() as u64
            );
            assert_eq!(step, absolute_step as usize % STEPS);
        }
        assert_eq!(events, render(&vec![1000; 1000], 137.0));
    }
    #[test]
    fn stop_restarts_and_pause_preserves_position() {
        let mut clock = Transport::new(48000, 120.0).unwrap();
        clock.play();
        clock.process(100, &pattern(), |_| {});
        clock.pause();
        clock.process(100, &pattern(), |_| panic!("paused"));
        assert_eq!(clock.position(), 100);
        clock.play();
        clock.process(100, &pattern(), |_| panic!("duplicate start"));
        clock.stop();
        assert_eq!(clock.position(), 0);
        clock.play();
        let mut count = 0;
        clock.process(1, &pattern(), |_| count += 1);
        assert_eq!(count, 4);
    }
    #[test]
    fn one_shot_stops_at_bar_end() {
        let mut clock = Transport::new(48000, 120.0).unwrap();
        clock.set_looping(false);
        clock.play();
        let mut count = 0;
        clock.process(200000, &pattern(), |_| count += 1);
        assert_eq!(count, 64);
        assert_eq!(clock.position(), 96000);
        assert!(!clock.is_playing());
    }
    #[test]
    fn tempo_change_preserves_phase_and_pending_boundary() {
        let mut clock = Transport::new(48000, 120.0).unwrap();
        clock.play();
        clock.process(3000, &pattern(), |_| {});
        clock.set_bpm(240.0).unwrap();
        assert_eq!(clock.position(), 3000);
        let mut events = Vec::new();
        clock.process(1501, &pattern(), |event| events.push(event));
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].step, 1);
        assert_eq!(events[0].offset, 1500);
        // Changing tempo exactly at a pending boundary emits it once at offset zero.
        clock.seek_step(4).unwrap();
        clock.set_bpm(90.0).unwrap();
        events.clear();
        clock.process(1, &pattern(), |event| events.push(event));
        assert_eq!(events.len(), 4);
        assert_eq!((events[0].step, events[0].offset), (4, 0));
        clock.set_bpm(120.0).unwrap();
        clock.process(1, &pattern(), |_| panic!("duplicate trigger"));
    }

    #[test]
    fn tempo_change_keeps_rounded_boundary_due_and_rejects_too_fast_tempo() {
        let mut clock = Transport::new(48000, 137.0).unwrap();
        clock.play();
        let boundary = clock.step_frame(1);
        clock.process(boundary as usize, &pattern(), |_| {});
        clock.set_bpm(1.0).unwrap();
        let mut events = Vec::new();
        clock.process(1, &pattern(), |event| events.push(event));
        assert_eq!(events.len(), 4);
        assert_eq!((events[0].step, events[0].offset), (1, 0));
        let mut slow = Transport::new(8, 120.0).unwrap();
        assert!(slow.set_bpm(121.0).is_err());
        slow.play();
        let mut steps = Vec::new();
        slow.process(2, &pattern(), |event| steps.push(event.step));
        assert_eq!(steps, vec![0, 0, 0, 0, 1, 1, 1, 1]);
    }

    #[test]
    fn changed_tempo_is_independent_of_block_sizes() {
        fn after_change(chunks: &[usize]) -> Vec<(u64, usize, usize)> {
            let mut clock = Transport::new(48000, 137.0).unwrap();
            clock.play();
            clock.process(12345, &pattern(), |_| {});
            clock.set_bpm(173.25).unwrap();
            let mut events = Vec::new();
            for &frames in chunks {
                let start = clock.position();
                clock.process(frames, &pattern(), |event| {
                    events.push((start + event.offset as u64, event.track, event.step));
                });
            }
            events
        }
        assert_eq!(after_change(&[1_000_000]), after_change(&[1000; 1000]));
    }

    #[test]
    fn one_shot_end_follows_live_tempo_change() {
        let mut clock = Transport::new(48000, 120.0).unwrap();
        clock.set_looping(false);
        clock.play();
        clock.process(45000, &pattern(), |_| {});
        clock.set_bpm(60.0).unwrap();
        let mut steps = Vec::new();
        clock.process(200000, &pattern(), |event| steps.push(event.step));
        assert_eq!(steps.len(), 32);
        assert!(steps.iter().all(|&step| (8..16).contains(&step)));
        assert_eq!(clock.position(), 147000);
        assert!(!clock.is_playing());
    }

    #[test]
    fn seek_preserves_pause_and_one_shot_end() {
        let mut clock = Transport::new(48000, 120.0).unwrap();
        clock.set_looping(false);
        clock.seek_step(15).unwrap();
        assert!(!clock.is_playing());
        clock.process(10, &pattern(), |_| panic!("stopped"));
        clock.play();
        let mut steps = Vec::new();
        clock.process(12000, &pattern(), |event| steps.push(event.step));
        assert_eq!(steps, vec![15; 4]);
        assert_eq!(clock.position(), 96000);
        assert!(!clock.is_playing());
        clock.seek_step(0).unwrap();
        clock.set_bpm(60.0).unwrap();
        clock.play();
        clock.process(1, &pattern(), |event| assert_eq!(event.step, 0));
        clock.pause();
        let before = clock.position();
        assert!(clock.seek_step(16).is_err());
        assert!(clock.set_bpm(f64::NAN).is_err());
        assert_eq!(clock.position(), before);
        assert!(!clock.is_playing());
    }

    #[test]
    fn rejects_invalid_configuration() {
        for bpm in [0.0, f64::NAN, f64::INFINITY, 1000.0] {
            assert!(Transport::new(48000, bpm).is_err());
        }
        assert!(Transport::new(0, 120.0).is_err());
        assert!(Pattern::default().set(4, 0, 127).is_err());
        assert!(Pattern::default().set(0, 16, 127).is_err());
        assert!(Pattern::default().set(0, 0, 128).is_err());
    }
}
