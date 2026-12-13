//! Shared control-thread editing API. One successful batch is one undo action.
use crate::{
    notes::Note,
    project::{
        AudioClip, NamedPattern, NoteTrack, PatternClip, PatternTimeline, ProjectResult, TrackMix,
        MAX_NOTES_PER_TRACK, MAX_PLAYLIST_BARS,
    },
    sequencer::{ArrangementBar, Pattern, STEPS},
    Project,
};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, path::PathBuf};

/// Track selectors use stable IDs; step indices are zero-based.
/// Sample paths are stored references, relative to the project directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditCommand {
    SetStep {
        track_id: u64,
        step: usize,
        velocity: u8,
    },
    SetBpm {
        bpm: f64,
    },
    SetMasterVolume {
        volume: f32,
    },
    SetTrackMix {
        track_id: u64,
        mix: TrackMix,
    },
    SetNoteRelease {
        track_id: u64,
        release_ms: u32,
    },
    SetSample {
        track_id: u64,
        sample: Option<PathBuf>,
    },
    SetArrangement {
        bars: Vec<ArrangementBar>,
    },
    InsertBar {
        index: usize,
        bar: ArrangementBar,
    },
    ConvertArrangementToPatternClips {},
    AddPatternClip {
        clip: PatternClip,
    },
    MovePatternClip {
        clip_id: u64,
        lane: usize,
        start_step: usize,
    },
    RemovePatternClip {
        clip_id: u64,
    },
    AddPattern {
        pattern_id: u64,
        name: String,
        #[serde(default)]
        pattern: Pattern,
    },
    DuplicatePattern {
        source_pattern_id: Option<u64>,
        pattern_id: u64,
        name: String,
    },
    SetPatternStep {
        pattern_id: u64,
        track_id: u64,
        step: usize,
        velocity: u8,
    },
    SetPatternNotes {
        pattern_id: Option<u64>,
        track_id: u64,
        notes: Vec<Note>,
    },
    RenamePattern {
        pattern_id: u64,
        name: String,
    },
    RemovePattern {
        pattern_id: u64,
    },
    RemovePatternAndKeepBars {
        pattern_id: u64,
    },
    AddAudioClip {
        clip: AudioClip,
    },
    MoveAudioClip {
        clip_id: u64,
        lane: usize,
        start_step: usize,
    },
    RemoveAudioClip {
        clip_id: u64,
    },
    SetAudioClipStretch {
        clip_id: u64,
        stretch: f64,
    },
    TrimAudioClip {
        clip_id: u64,
        start_step: usize,
        source_in: f64,
        source_out: Option<f64>,
    },
    SplitAudioClip {
        clip_id: u64,
        new_clip_id: u64,
        step: usize,
    },
    SetAudioClipFades {
        clip_id: u64,
        fade_in: f64,
        fade_out: f64,
    },
    SetAudioClipGain {
        clip_id: u64,
        gain_db: f32,
    },
    SetAudioLaneCount {
        lanes: usize,
    },
}

/// Owns the editable document so callers cannot bypass validation or history.
/// History retains snapshots for at most 128 undo actions.
/// History is session-local and is never serialized into project documents.
pub struct ProjectEditor {
    project: Project,
    undo: VecDeque<Project>,
    redo: Vec<Project>,
}

impl ProjectEditor {
    pub const HISTORY_LIMIT: usize = 128;

    pub fn new(project: Project) -> ProjectResult<Self> {
        project.validate()?;
        Ok(Self {
            project,
            undo: VecDeque::new(),
            redo: Vec::new(),
        })
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Validate each command on a private candidate before publishing anything.
    /// Errors and no-op batches leave both history branches unchanged.
    pub fn apply_batch(&mut self, commands: &[EditCommand]) -> ProjectResult<bool> {
        let mut candidate = self.project.clone();
        for command in commands {
            match command {
                EditCommand::SetStep {
                    track_id,
                    step,
                    velocity,
                } => {
                    let track = track_index(&candidate, *track_id)?;
                    candidate.pattern.set(track, *step, *velocity)?;
                }
                EditCommand::SetBpm { bpm } => candidate.bpm = *bpm,
                EditCommand::SetMasterVolume { volume } => candidate.master_volume = *volume,
                EditCommand::SetTrackMix { track_id, mix } => {
                    let track = track_index(&candidate, *track_id)?;
                    candidate.tracks[track].mix = *mix;
                }
                EditCommand::SetNoteRelease {
                    track_id,
                    release_ms,
                } => {
                    let track = track_index(&candidate, *track_id)?;
                    candidate.tracks[track].note_release_ms = *release_ms;
                }
                EditCommand::SetSample { track_id, sample } => {
                    let track = track_index(&candidate, *track_id)?;
                    candidate.tracks[track].sample = sample.clone();
                }
                EditCommand::SetArrangement { bars } => {
                    if candidate.pattern_timeline.is_some() {
                        return Err("Use pattern clip commands to edit this Playlist".into());
                    }
                    candidate.arrangement.clone_from(bars);
                }
                EditCommand::InsertBar { index, bar } => {
                    if candidate.pattern_timeline.is_some() {
                        return Err("Use pattern clip commands to edit this Playlist".into());
                    }
                    let count = candidate.arrangement.len();
                    if *index > count {
                        return Err(format!(
                            "Bar insertion index {index} exceeds bar count {count}"
                        )
                        .into());
                    }
                    candidate.arrangement.insert(*index, bar.clone());
                }
                EditCommand::ConvertArrangementToPatternClips {} => {
                    if candidate.pattern_timeline.is_none() {
                        let mut bars = std::mem::take(&mut candidate.arrangement);
                        if bars.len() > MAX_PLAYLIST_BARS {
                            return Err("Pattern timelines support at most 4096 bars".into());
                        }
                        if bars.is_empty() {
                            bars.push(ArrangementBar::Main {});
                        }
                        let min_bars = bars.len();
                        let clips = bars
                            .into_iter()
                            .enumerate()
                            .filter(|(_, source)| !matches!(source, ArrangementBar::Rest {}))
                            .map(|(index, source)| PatternClip {
                                id: index as u64 + 1,
                                lane: 0,
                                start_step: index * STEPS,
                                source,
                            })
                            .collect();
                        candidate.pattern_timeline = Some(PatternTimeline { min_bars, clips });
                        candidate.to_json()?;
                    }
                }
                EditCommand::AddPatternClip { clip } => {
                    pattern_timeline(&mut candidate)?.clips.push(clip.clone());
                }
                EditCommand::MovePatternClip {
                    clip_id,
                    lane,
                    start_step,
                } => {
                    let timeline = pattern_timeline(&mut candidate)?;
                    let index = pattern_clip_index(timeline, *clip_id)?;
                    let clip = &mut timeline.clips[index];
                    clip.lane = *lane;
                    clip.start_step = *start_step;
                }
                EditCommand::RemovePatternClip { clip_id } => {
                    let timeline = pattern_timeline(&mut candidate)?;
                    let index = pattern_clip_index(timeline, *clip_id)?;
                    timeline.clips.remove(index);
                }
                EditCommand::AddPattern {
                    pattern_id,
                    name,
                    pattern,
                } => {
                    candidate.patterns.push(NamedPattern {
                        id: *pattern_id,
                        name: name.clone(),
                        pattern: pattern.clone(),
                        note_tracks: Vec::new(),
                    });
                }
                EditCommand::DuplicatePattern {
                    source_pattern_id,
                    pattern_id,
                    name,
                } => {
                    let (pattern, note_tracks) = match source_pattern_id {
                        Some(id) => {
                            let source = &candidate.patterns[pattern_index(&candidate, *id)?];
                            (&source.pattern, &source.note_tracks)
                        }
                        None => (&candidate.pattern, &candidate.note_tracks),
                    };
                    candidate.patterns.push(NamedPattern {
                        id: *pattern_id,
                        name: name.clone(),
                        pattern: pattern.clone(),
                        note_tracks: note_tracks.clone(),
                    });
                }
                EditCommand::SetPatternStep {
                    pattern_id,
                    track_id,
                    step,
                    velocity,
                } => {
                    let track = track_index(&candidate, *track_id)?;
                    let index = pattern_index(&candidate, *pattern_id)?;
                    candidate.patterns[index]
                        .pattern
                        .set(track, *step, *velocity)?;
                }
                EditCommand::SetPatternNotes {
                    pattern_id,
                    track_id,
                    notes,
                } => {
                    track_index(&candidate, *track_id)?;
                    if notes.len() > MAX_NOTES_PER_TRACK {
                        return Err("A pattern track may contain at most 1024 notes".into());
                    }
                    let note_tracks = match pattern_id {
                        Some(id) => {
                            let index = pattern_index(&candidate, *id)?;
                            &mut candidate.patterns[index].note_tracks
                        }
                        None => &mut candidate.note_tracks,
                    };
                    let existing = note_tracks
                        .iter()
                        .position(|track| track.track_id == *track_id);
                    match (existing, notes.is_empty()) {
                        (Some(index), true) => {
                            note_tracks.remove(index);
                        }
                        (Some(index), false) => note_tracks[index].notes.clone_from(notes),
                        (None, false) => note_tracks.push(NoteTrack {
                            track_id: *track_id,
                            notes: notes.clone(),
                        }),
                        (None, true) => {}
                    }
                }
                EditCommand::RenamePattern { pattern_id, name } => {
                    let index = pattern_index(&candidate, *pattern_id)?;
                    candidate.patterns[index].name.clone_from(name);
                }
                EditCommand::RemovePattern { pattern_id } => {
                    let index = pattern_index(&candidate, *pattern_id)?;
                    candidate.patterns.remove(index);
                }
                EditCommand::RemovePatternAndKeepBars { pattern_id } => {
                    let index = pattern_index(&candidate, *pattern_id)?;
                    let NamedPattern {
                        pattern,
                        note_tracks,
                        ..
                    } = candidate.patterns.remove(index);
                    let mut detached = false;
                    let sources = candidate.pattern_timeline.iter_mut().flat_map(|timeline| {
                        timeline.clips.iter_mut().map(|clip| &mut clip.source)
                    });
                    for bar in candidate.arrangement.iter_mut().chain(sources) {
                        if matches!(bar, ArrangementBar::Pattern { pattern_id: id } if id == pattern_id)
                        {
                            if !note_tracks.is_empty() {
                                return Err("Remove or replace the linked bars or clips before deleting a pattern with notes".into());
                            }
                            *bar = ArrangementBar::Variation {
                                pattern: pattern.clone(),
                            };
                            detached = true;
                        }
                    }
                    // Independent variations occupy more space in the saved project.
                    if detached {
                        candidate.to_json()?;
                    }
                }
                EditCommand::AddAudioClip { clip } => candidate.audio_clips.push(clip.clone()),
                EditCommand::MoveAudioClip {
                    clip_id,
                    lane,
                    start_step,
                } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    let clip = &mut candidate.audio_clips[index];
                    clip.lane = *lane;
                    clip.start_step = *start_step;
                }
                EditCommand::RemoveAudioClip { clip_id } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    candidate.audio_clips.remove(index);
                }
                EditCommand::SetAudioClipStretch { clip_id, stretch } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    candidate.audio_clips[index].stretch = *stretch;
                }
                EditCommand::TrimAudioClip {
                    clip_id,
                    start_step,
                    source_in,
                    source_out,
                } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    let clip = &mut candidate.audio_clips[index];
                    clip.start_step = *start_step;
                    clip.region.source_in = *source_in;
                    clip.region.source_out = *source_out;
                }
                EditCommand::SplitAudioClip {
                    clip_id,
                    new_clip_id,
                    step,
                } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    let clip = &mut candidate.audio_clips[index];
                    let source_step = 15.0 / (candidate.bpm * clip.stretch);
                    let offset = step.saturating_sub(clip.start_step);
                    let cut = clip.region.source_in + offset as f64 * source_step;
                    if !(clip.region.source_in < cut && cut < clip.source_end()) {
                        return Err("Split point must be inside the audio clip".into());
                    }
                    let mut right = clip.clone();
                    right.id = *new_clip_id;
                    right.start_step = *step;
                    right.region.source_in = cut;
                    right.region.fade_in = 0.0;
                    clip.region.source_out = Some(cut);
                    clip.region.fade_out = 0.0;
                    candidate.audio_clips.insert(index + 1, right);
                }
                EditCommand::SetAudioClipFades {
                    clip_id,
                    fade_in,
                    fade_out,
                } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    let region = &mut candidate.audio_clips[index].region;
                    region.fade_in = *fade_in;
                    region.fade_out = *fade_out;
                }
                EditCommand::SetAudioClipGain { clip_id, gain_db } => {
                    let index = clip_index(&candidate, *clip_id)?;
                    candidate.audio_clips[index].region.gain_db = *gain_db;
                }
                EditCommand::SetAudioLaneCount { lanes } => candidate.audio_lanes = *lanes,
            }
            candidate.validate()?;
        }
        if candidate == self.project {
            return Ok(false);
        }
        self.undo
            .push_back(std::mem::replace(&mut self.project, candidate));
        if self.undo.len() > Self::HISTORY_LIMIT {
            self.undo.pop_front();
        }
        self.redo.clear();
        Ok(true)
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop_back() else {
            return false;
        };
        self.redo
            .push(std::mem::replace(&mut self.project, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo
            .push_back(std::mem::replace(&mut self.project, next));
        true
    }
}

fn track_index(project: &Project, id: u64) -> ProjectResult<usize> {
    project
        .tracks
        .iter()
        .position(|track| track.id == id)
        .ok_or_else(|| format!("Unknown track ID: {id}").into())
}

fn pattern_index(project: &Project, id: u64) -> ProjectResult<usize> {
    project
        .patterns
        .iter()
        .position(|pattern| pattern.id == id)
        .ok_or_else(|| format!("Unknown pattern ID: {id}").into())
}

fn clip_index(project: &Project, id: u64) -> ProjectResult<usize> {
    project
        .audio_clips
        .iter()
        .position(|clip| clip.id == id)
        .ok_or_else(|| format!("Unknown audio clip ID: {id}").into())
}

fn pattern_timeline(project: &mut Project) -> ProjectResult<&mut PatternTimeline> {
    project
        .pattern_timeline
        .as_mut()
        .ok_or_else(|| "Convert pattern bars before editing pattern clips".into())
}

fn pattern_clip_index(timeline: &PatternTimeline, id: u64) -> ProjectResult<usize> {
    timeline
        .clips
        .iter()
        .position(|clip| clip.id == id)
        .ok_or_else(|| format!("Unknown pattern clip ID {id}").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_pattern_cannot_expand_a_project_past_the_save_limit() {
        let project = Project {
            patterns: vec![NamedPattern {
                id: 42,
                name: "Verse".into(),
                pattern: Pattern::default(),
                note_tracks: Vec::new(),
            }],
            arrangement: vec![ArrangementBar::Pattern { pattern_id: 42 }; 32_768],
            ..Project::default()
        };
        assert!(project.to_json().is_ok());
        let mut editor = ProjectEditor::new(project.clone()).unwrap();
        let error = editor
            .apply_batch(&[EditCommand::RemovePatternAndKeepBars { pattern_id: 42 }])
            .unwrap_err();
        assert!(error.to_string().contains("16 MiB size limit"));
        assert_eq!(editor.project(), &project);
        assert!(!editor.undo());
    }

    #[test]
    fn insert_bar_checks_position_before_changing_project_or_history() {
        let mut editor = ProjectEditor::new(Project::default()).unwrap();
        let insert = EditCommand::InsertBar {
            index: 0,
            bar: ArrangementBar::Main {},
        };
        editor.apply_batch(std::slice::from_ref(&insert)).unwrap();
        let arranged = editor.project().clone();
        assert!(editor.undo());
        assert!(editor
            .apply_batch(&[
                insert,
                EditCommand::InsertBar {
                    index: usize::MAX,
                    bar: ArrangementBar::Rest {}
                }
            ])
            .is_err());
        assert_eq!(editor.project(), &Project::default());
        assert!(editor.redo());
        assert_eq!(editor.project(), &arranged);
    }

    #[test]
    fn batch_uses_stable_ids_and_undo_redo_restores_every_field() {
        let mut original = Project::default();
        original.tracks[0].id = 42;
        let mut editor = ProjectEditor::new(original.clone()).unwrap();
        let commands = [
            EditCommand::SetStep {
                track_id: 42,
                step: 15,
                velocity: 127,
            },
            EditCommand::SetBpm { bpm: 123.5 },
            EditCommand::SetMasterVolume { volume: 0.25 },
            EditCommand::SetSample {
                track_id: 42,
                sample: Some("samples/kick.wav".into()),
            },
        ];
        assert!(editor.apply_batch(&commands).unwrap());
        let changed = editor.project().clone();
        assert_eq!(changed.pattern.get(0, 15), Some(127));
        assert_eq!(changed.bpm, 123.5);
        assert_eq!(changed.master_volume, 0.25);
        assert_eq!(changed.tracks[0].sample, Some("samples/kick.wav".into()));
        assert!(editor.undo());
        assert_eq!(editor.project(), &original);
        assert!(!editor.undo());
        assert!(editor.redo());
        assert_eq!(editor.project(), &changed);
        assert!(!editor.redo());
        assert!(editor
            .apply_batch(&[EditCommand::SetSample {
                track_id: 42,
                sample: None
            }])
            .unwrap());
        assert_eq!(editor.project().tracks[0].sample, None);
    }

    #[test]
    fn invalid_commands_roll_back_the_entire_batch_and_preserve_redo() {
        let mut editor = ProjectEditor::new(Project::default()).unwrap();
        editor
            .apply_batch(&[EditCommand::SetBpm { bpm: 120.0 }])
            .unwrap();
        editor.undo();
        let original = editor.project().clone();
        for invalid in [
            EditCommand::SetBpm { bpm: f64::NAN },
            EditCommand::SetBpm { bpm: 1000.0 },
            EditCommand::SetMasterVolume {
                volume: f32::INFINITY,
            },
            EditCommand::SetMasterVolume { volume: -0.1 },
            EditCommand::SetStep {
                track_id: 99,
                step: 0,
                velocity: 127,
            },
            EditCommand::SetStep {
                track_id: 1,
                step: 16,
                velocity: 127,
            },
            EditCommand::SetStep {
                track_id: 1,
                step: 0,
                velocity: 128,
            },
            EditCommand::SetSample {
                track_id: 1,
                sample: Some("".into()),
            },
            EditCommand::SetSample {
                track_id: 0,
                sample: None,
            },
        ] {
            assert!(editor
                .apply_batch(&[EditCommand::SetBpm { bpm: 90.0 }, invalid])
                .is_err());
            assert_eq!(editor.project(), &original);
        }
        assert!(!editor.apply_batch(&[]).unwrap());
        assert!(!editor
            .apply_batch(&[EditCommand::SetBpm { bpm: original.bpm }])
            .unwrap());
        assert!(editor.redo());
        assert_eq!(editor.project().bpm, 120.0);
    }

    #[test]
    fn new_edits_discard_redo_and_history_is_bounded() {
        let mut editor = ProjectEditor::new(Project::default()).unwrap();
        for i in 0..130 {
            editor
                .apply_batch(&[EditCommand::SetBpm {
                    bpm: 200.0 + i as f64,
                }])
                .unwrap();
        }
        for _ in 0..ProjectEditor::HISTORY_LIMIT {
            assert!(editor.undo());
        }
        assert!(!editor.undo());
        assert_eq!(editor.project().bpm, 201.0);
        assert!(editor.redo());
        editor
            .apply_batch(&[EditCommand::SetBpm { bpm: 90.0 }])
            .unwrap();
        assert!(!editor.redo());
    }

    #[test]
    fn command_json_is_strict_and_invalid_initial_projects_are_rejected() {
        for json in [
            r#"{"command":"set_bpm","bpm":120,"typo":true}"#,
            r#"{"command":"unknown"}"#,
            r#"{"command":"set_step","track_id":1,"step":0,"velocity":256}"#,
            r#"{"command":"set_arrangement","bars":[{"type":"main","typo":true}]}"#,
        ] {
            assert!(serde_json::from_str::<EditCommand>(json).is_err());
        }
        assert!(ProjectEditor::new(Project {
            bpm: 0.0,
            ..Project::default()
        })
        .is_err());
    }
}
