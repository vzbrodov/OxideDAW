//! Control-thread preparation for pitched sample playback.
use crate::{
    project::{NoteTrack, ProjectResult},
    sequencer::{ArrangementBar, PATTERN_LANES, STEPS},
    Project,
};
pub use oxide_midi::Note;
use std::collections::HashMap;

pub const TICKS_PER_QUARTER: u64 = 960;
pub const TICKS_PER_BAR: u64 = 4 * TICKS_PER_QUARTER;
pub(crate) const TICKS_PER_STEP: u64 = TICKS_PER_BAR / STEPS as u64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoteSequence {
    sources: Vec<Vec<PreparedNote>>,
    lanes: [Vec<Placement>; PATTERN_LANES],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PreparedNote {
    pub track: usize,
    pub velocity: u8,
    pub rate_ratio: f64,
    pub start_tick: u64,
    pub duration_ticks: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct Placement {
    step: usize,
    source: usize,
}

impl NoteSequence {
    pub(crate) fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    fn place(&mut self, source: Option<usize>, lane: usize, step: usize) {
        if let Some(source) = source {
            self.lanes[lane].push(Placement { step, source });
        }
    }

    /// Same-lane placements never overlap. Each lane supplies at most one
    /// sorted list of starts for the requested step, even for shifted clips.
    pub(crate) fn step_notes(&self, step: usize) -> [&[PreparedNote]; PATTERN_LANES] {
        self.lanes.each_ref().map(|lane| {
            let previous = lane.partition_point(|clip| clip.step <= step);
            let Some(clip) = previous.checked_sub(1).and_then(|index| lane.get(index)) else {
                return &[][..];
            };
            let start = (step - clip.step) as u64 * TICKS_PER_STEP;
            let notes = &self.sources[clip.source];
            let from = notes.partition_point(|note| note.start_tick < start);
            let to = notes.partition_point(|note| note.start_tick < start + TICKS_PER_STEP);
            &notes[from..to]
        })
    }
}

impl Project {
    pub fn pattern_notes(&self, pattern_id: Option<u64>) -> ProjectResult<NoteSequence> {
        self.validate()?;
        let tracks = match pattern_id {
            Some(id) => {
                &self
                    .patterns
                    .iter()
                    .find(|pattern| pattern.id == id)
                    .ok_or_else(|| format!("Unknown pattern ID: {id}"))?
                    .note_tracks
            }
            None => &self.note_tracks,
        };
        let mut sequence = NoteSequence::default();
        let source = self.prepare_note_source(&mut sequence, tracks);
        sequence.place(source, 0, 0);
        Ok(sequence)
    }

    pub fn arrangement_notes(&self) -> ProjectResult<NoteSequence> {
        if self.pattern_timeline.is_none() && self.arrangement.is_empty() {
            return self.pattern_notes(None);
        }
        self.validate()?;
        let mut sequence = NoteSequence::default();
        let named: HashMap<_, _> = self
            .patterns
            .iter()
            .map(|p| (p.id, &p.note_tracks))
            .collect();
        let mut sources = HashMap::new();
        let mut place = |bar: &ArrangementBar, lane, step| -> Result<(), &'static str> {
            let id = match bar {
                ArrangementBar::Main {} => None,
                ArrangementBar::Pattern { pattern_id } => Some(*pattern_id),
                ArrangementBar::Variation { .. } | ArrangementBar::Rest {} => return Ok(()),
            };
            let tracks = match id {
                Some(id) => named.get(&id).ok_or("Unknown pattern note source")?,
                None => &self.note_tracks,
            };
            let source = *sources
                .entry(id)
                .or_insert_with(|| self.prepare_note_source(&mut sequence, tracks));
            sequence.place(source, lane, step);
            Ok(())
        };
        if let Some(timeline) = &self.pattern_timeline {
            for clip in &timeline.clips {
                place(&clip.source, clip.lane, clip.start_step)?;
            }
            for lane in &mut sequence.lanes {
                lane.sort_unstable_by_key(|clip| clip.step);
            }
        } else {
            for (index, bar) in self.arrangement.iter().enumerate() {
                place(bar, 0, index * STEPS)?;
            }
        }
        Ok(sequence)
    }

    fn prepare_note_source(
        &self,
        sequence: &mut NoteSequence,
        tracks: &[NoteTrack],
    ) -> Option<usize> {
        if tracks.is_empty() {
            return None;
        }
        let mut notes = Vec::new();
        for (track, channel) in self.tracks.iter().enumerate() {
            if let Some(part) = tracks.iter().find(|part| part.track_id == channel.id) {
                notes.extend(part.notes.iter().map(|note| PreparedNote {
                    track,
                    velocity: note.velocity,
                    rate_ratio: ((f64::from(note.pitch) - 60.0) / 12.0).exp2(),
                    start_tick: note.start_tick,
                    duration_ticks: note.duration_ticks,
                }));
            }
        }
        notes.sort_by_key(|note| note.start_tick);
        let source = sequence.sources.len();
        sequence.sources.push(notes);
        Some(source)
    }
}
