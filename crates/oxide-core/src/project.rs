//! Versioned project documents. File I/O and validation belong on the control thread.
use crate::notes::{Note, TICKS_PER_BAR};
use crate::sequencer::{
    ArrangementBar, Pattern, PlaybackBar, Transport, PATTERN_LANES, STEPS, TRACKS,
};
use crate::storage::{parent_directory, write_file};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const FORMAT_VERSION: u32 = 9;
pub const DEFAULT_NOTE_RELEASE_MS: u32 = 5;
pub const MAX_NOTE_RELEASE_MS: u32 = 10_000;
pub const MIN_TRACK_GAIN_DB: f32 = -60.0;
pub const MAX_TRACK_GAIN_DB: f32 = 6.0;
pub const MAX_NOTES_PER_TRACK: usize = 1024;
const MAX_PROJECT_NOTES: usize = 4096;
pub const MAX_NAMED_PATTERNS: usize = 256;
pub const MAX_PATTERN_NAME_BYTES: usize = 128;
pub const MAX_AUDIO_CLIPS: usize = 256;
pub const MAX_AUDIO_LANES: usize = 64;
pub const MIN_CLIP_STRETCH: f64 = 0.125;
pub const MAX_CLIP_STRETCH: f64 = 8.0;
pub const MIN_CLIP_GAIN_DB: f32 = -60.0;
pub const MAX_CLIP_GAIN_DB: f32 = 12.0;
pub const MAX_PLAYLIST_BARS: usize = 4096;
pub const MAX_CLIP_START_STEP: usize = MAX_PLAYLIST_BARS * STEPS - 1;
const MAX_PROJECT_BYTES: usize = 16 * 1024 * 1024;
const PROJECT_TOO_LARGE: &str = "Project JSON exceeds the 16 MiB size limit";
pub type ProjectResult<T> = Result<T, Box<dyn Error>>;

#[derive(Default)]
struct ProjectJson(Vec<u8>);

impl Write for ProjectJson {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_PROJECT_BYTES - self.0.len() {
            return Err(std::io::Error::other(PROJECT_TOO_LARGE));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    /// Stable identity, independent of the display name. Zero is reserved.
    pub id: u64,
    pub name: String,
    /// Relative to the project file's directory, or an absolute external path.
    /// None permits editing and saving a project before choosing a sample.
    pub sample: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "TrackMix::is_default")]
    pub mix: TrackMix,
    #[serde(
        default = "default_note_release",
        skip_serializing_if = "is_default_note_release"
    )]
    pub note_release_ms: u32,
}

fn default_note_release() -> u32 {
    DEFAULT_NOTE_RELEASE_MS
}

fn is_default_note_release(release_ms: &u32) -> bool {
    *release_ms == DEFAULT_NOTE_RELEASE_MS
}

pub fn validate_note_release(release_ms: u32) -> Result<(), &'static str> {
    if release_ms > MAX_NOTE_RELEASE_MS {
        return Err("Note release must be between 0 and 10000 ms");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrackMix {
    pub gain_db: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
}

impl TrackMix {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !(MIN_TRACK_GAIN_DB..=MAX_TRACK_GAIN_DB).contains(&self.gain_db) {
            return Err("Track gain must be between -60 and +6 dB");
        }
        if !(-1.0..=1.0).contains(&self.pan) {
            return Err("Track pan must be between -1 and 1");
        }
        Ok(())
    }

    pub fn audible(&self, any_solo: bool) -> bool {
        !self.muted && (!any_solo || self.solo)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedPattern {
    pub id: u64,
    pub name: String,
    pub pattern: Pattern,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_tracks: Vec<NoteTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteTrack {
    pub track_id: u64,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternClip {
    pub id: u64,
    pub lane: usize,
    pub start_step: usize,
    pub source: ArrangementBar,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternTimeline {
    /// Preserve the sequence length, including any trailing rests after conversion.
    pub min_bars: usize,
    pub clips: Vec<PatternClip>,
}

impl PatternTimeline {
    pub fn bar_count(&self) -> usize {
        self.clips
            .iter()
            .map(|clip| clip.start_step.saturating_add(STEPS).div_ceil(STEPS))
            .max()
            .unwrap_or(0)
            .max(self.min_bars)
    }

    pub fn can_place(&self, lane: usize, start_step: usize, moving: Option<u64>) -> bool {
        lane < PATTERN_LANES
            && start_step <= MAX_PLAYLIST_BARS * STEPS - STEPS
            && self.clips.iter().all(|clip| {
                clip.lane != lane
                    || Some(clip.id) == moving
                    || clip.start_step.abs_diff(start_step) >= STEPS
            })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioClip {
    pub id: u64,
    pub sample: PathBuf,
    pub lane: usize,
    pub start_step: usize,
    /// Source duration at import, used to show the clip even if its media is missing.
    pub duration_seconds: f64,
    #[serde(default = "default_stretch")]
    pub stretch: f64,
    #[serde(default, skip_serializing_if = "ClipRegion::is_default")]
    pub region: ClipRegion,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipRegion {
    pub source_in: f64,
    pub source_out: Option<f64>,
    pub fade_in: f64,
    pub fade_out: f64,
    pub gain_db: f32,
}

impl ClipRegion {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl AudioClip {
    pub fn source_end(&self) -> f64 {
        self.region.source_out.unwrap_or(self.duration_seconds)
    }

    pub fn playback_seconds(&self) -> f64 {
        (self.source_end() - self.region.source_in) * self.stretch
    }
}

fn default_stretch() -> f64 {
    1.0
}

fn default_audio_lanes() -> usize {
    8
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub format_version: u32,
    pub name: String,
    pub bpm: f64,
    /// Target offline rate; live playback follows the selected audio device.
    pub sample_rate: u32,
    pub master_volume: f32,
    /// Track slots correspond to rows in the pattern grid.
    pub tracks: [Track; TRACKS],
    pub pattern: Pattern,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_tracks: Vec<NoteTrack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<NamedPattern>,
    /// Empty uses the main pattern by itself.
    #[serde(default)]
    pub arrangement: Vec<ArrangementBar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_timeline: Option<PatternTimeline>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_clips: Vec<AudioClip>,
    #[serde(default = "default_audio_lanes")]
    pub audio_lanes: usize,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            name: "Untitled Project".into(),
            bpm: 140.0,
            sample_rate: 44100,
            master_volume: 0.5,
            tracks: std::array::from_fn(|index| Track {
                id: index as u64 + 1,
                name: format!("Track {}", index + 1),
                sample: None,
                mix: TrackMix::default(),
                note_release_ms: DEFAULT_NOTE_RELEASE_MS,
            }),
            pattern: Pattern::default(),
            note_tracks: Vec::new(),
            patterns: Vec::new(),
            arrangement: Vec::new(),
            pattern_timeline: None,
            audio_clips: Vec::new(),
            audio_lanes: default_audio_lanes(),
        }
    }
}

impl Project {
    pub fn track_mix(&self) -> [TrackMix; TRACKS] {
        std::array::from_fn(|index| self.tracks[index].mix)
    }

    pub fn note_releases_ms(&self) -> [u32; TRACKS] {
        self.tracks.each_ref().map(|track| track.note_release_ms)
    }

    pub fn pattern_bar_count(&self) -> usize {
        self.pattern_timeline
            .as_ref()
            .map_or_else(|| self.arrangement.len().max(1), PatternTimeline::bar_count)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.format_version != FORMAT_VERSION {
            return Err("Unsupported project format version");
        }
        if self.name.trim().is_empty() {
            return Err("Project name must not be empty");
        }
        Transport::new(self.sample_rate, self.bpm)?;
        if !self.master_volume.is_finite() || !(0.0..=1.0).contains(&self.master_volume) {
            return Err("Master volume must be between 0 and 1");
        }
        for (index, track) in self.tracks.iter().enumerate() {
            if track.id == 0
                || self.tracks[..index]
                    .iter()
                    .any(|other| other.id == track.id)
            {
                return Err("Track IDs must be nonzero and unique");
            }
            if track.name.trim().is_empty() {
                return Err("Track name must not be empty");
            }
            track.mix.validate()?;
            validate_note_release(track.note_release_ms)?;
            if let Some(path) = &track.sample {
                if path.as_os_str().is_empty() || path.to_str().is_none() {
                    return Err("Sample paths must be nonempty UTF-8 paths");
                }
            }
        }
        if self.patterns.len() > MAX_NAMED_PATTERNS {
            return Err("Project may contain at most 256 named patterns");
        }
        let mut ids = HashSet::with_capacity(self.patterns.len());
        let mut remaining_notes = MAX_PROJECT_NOTES;
        self.validate_note_tracks(&self.note_tracks, &mut remaining_notes)?;
        for pattern in &self.patterns {
            if pattern.id == 0 || !ids.insert(pattern.id) {
                return Err("Pattern IDs must be nonzero and unique");
            }
            if pattern.name.trim().is_empty() || pattern.name.len() > MAX_PATTERN_NAME_BYTES {
                return Err("Pattern names must be nonempty and at most 128 UTF-8 bytes");
            }
            self.validate_note_tracks(&pattern.note_tracks, &mut remaining_notes)?;
        }
        for bar in &self.arrangement {
            if let ArrangementBar::Pattern { pattern_id } = bar {
                if !ids.contains(pattern_id) {
                    return Err("Arrangement references an unknown pattern ID");
                }
            }
        }
        if let Some(timeline) = &self.pattern_timeline {
            if !self.arrangement.is_empty() {
                return Err("Pattern clips and pattern bars cannot coexist");
            }
            if !(1..=MAX_PLAYLIST_BARS).contains(&timeline.min_bars)
                || timeline.clips.len() > PATTERN_LANES * MAX_PLAYLIST_BARS
            {
                return Err("Pattern timeline exceeds the 4096 bar limit");
            }
            let mut clip_ids = HashSet::with_capacity(timeline.clips.len());
            let mut positions = Vec::with_capacity(timeline.clips.len());
            for clip in &timeline.clips {
                if clip.id == 0 || !clip_ids.insert(clip.id) {
                    return Err("Pattern clip IDs must be nonzero and unique");
                }
                if clip.lane >= PATTERN_LANES || clip.start_step > MAX_PLAYLIST_BARS * STEPS - STEPS
                {
                    return Err("Pattern clip position is outside the Playlist");
                }
                match &clip.source {
                    ArrangementBar::Rest {} => {
                        return Err("Pattern clips require a pattern source")
                    }
                    ArrangementBar::Pattern { pattern_id } if !ids.contains(pattern_id) => {
                        return Err("Pattern clip references an unknown pattern ID")
                    }
                    _ => {}
                }
                positions.push((clip.lane, clip.start_step));
            }
            positions.sort_unstable();
            if positions
                .windows(2)
                .any(|pair| pair[0].0 == pair[1].0 && pair[1].1 - pair[0].1 < STEPS)
            {
                return Err("Pattern clips cannot overlap in the same lane");
            }
        }
        if self.audio_clips.len() > MAX_AUDIO_CLIPS {
            return Err("Project may contain at most 256 audio clips");
        }
        if !(1..=MAX_AUDIO_LANES).contains(&self.audio_lanes) {
            return Err("Playlist must have between 1 and 64 audio lanes");
        }
        ids.clear();
        for clip in &self.audio_clips {
            if clip.id == 0 || !ids.insert(clip.id) {
                return Err("Audio clip IDs must be nonzero and unique");
            }
            if clip.lane >= self.audio_lanes || clip.start_step > MAX_CLIP_START_STEP {
                return Err("Audio clip position is outside the Playlist");
            }
            if clip.sample.as_os_str().is_empty() || clip.sample.to_str().is_none() {
                return Err("Audio clip paths must be nonempty UTF-8 paths");
            }
            if !clip.duration_seconds.is_finite() || clip.duration_seconds <= 0.0 {
                return Err("Audio clip duration must be positive and finite");
            }
            if !(MIN_CLIP_STRETCH..=MAX_CLIP_STRETCH).contains(&clip.stretch) {
                return Err("Audio clip stretch must be between 0.125 and 8");
            }
            let start = clip.region.source_in;
            let end = clip.source_end();
            if !start.is_finite()
                || !(0.0..end).contains(&start)
                || !end.is_finite()
                || end > clip.duration_seconds
            {
                return Err("Audio clip trim must lie inside the source");
            }
            if [clip.region.fade_in, clip.region.fade_out]
                .into_iter()
                .any(|fade| !fade.is_finite() || fade < 0.0)
            {
                return Err("Audio clip fades must be nonnegative and finite");
            }
            if !(MIN_CLIP_GAIN_DB..=MAX_CLIP_GAIN_DB).contains(&clip.region.gain_db) {
                return Err("Audio clip gain must be between -60 and +12 dB");
            }
        }
        Ok(())
    }

    /// Prepare self-contained bars for the shared live and offline renderer.
    pub fn playback_bars(&self) -> ProjectResult<Vec<PlaybackBar>> {
        let patterns: HashMap<_, _> = self.patterns.iter().map(|p| (p.id, &p.pattern)).collect();
        if let Some(timeline) = &self.pattern_timeline {
            self.validate()?;
            let mut bars = vec![PlaybackBar::Rest {}; timeline.bar_count()];
            for clip in &timeline.clips {
                let source = match &clip.source {
                    ArrangementBar::Main {} => &self.pattern,
                    ArrangementBar::Variation { pattern } => pattern,
                    ArrangementBar::Pattern { pattern_id } => patterns
                        .get(pattern_id)
                        .ok_or("Pattern clip references an unknown pattern ID")?,
                    ArrangementBar::Rest {} => continue,
                };
                for source_step in 0..STEPS {
                    let step = clip.start_step + source_step;
                    let bar = &mut bars[step / STEPS];
                    if matches!(bar, PlaybackBar::Rest {}) {
                        *bar = PlaybackBar::Layers {
                            patterns: Box::new(std::array::from_fn(|_| Pattern::default())),
                        };
                    }
                    if let PlaybackBar::Layers { patterns } = bar {
                        for track in 0..TRACKS {
                            let velocity = source.get(track, source_step).unwrap_or(0);
                            patterns[clip.lane].set(track, step % STEPS, velocity)?;
                        }
                    }
                }
            }
            return Ok(bars);
        }
        self.arrangement
            .iter()
            .map(|bar| {
                Ok(match bar {
                    ArrangementBar::Main {} => PlaybackBar::Main {},
                    ArrangementBar::Rest {} => PlaybackBar::Rest {},
                    ArrangementBar::Variation { pattern } => PlaybackBar::Variation {
                        pattern: pattern.clone(),
                    },
                    ArrangementBar::Pattern { pattern_id } => {
                        let pattern = patterns.get(pattern_id).ok_or_else(|| {
                            format!("Arrangement references unknown pattern ID {pattern_id}")
                        })?;
                        PlaybackBar::Variation {
                            pattern: (*pattern).clone(),
                        }
                    }
                })
            })
            .collect()
    }

    fn validate_note_tracks(
        &self,
        note_tracks: &[NoteTrack],
        remaining_notes: &mut usize,
    ) -> Result<(), &'static str> {
        if note_tracks.len() > TRACKS {
            return Err("A pattern may have at most one note list per track");
        }
        let mut seen = [false; TRACKS];
        for note_track in note_tracks {
            let index = self
                .tracks
                .iter()
                .position(|track| track.id == note_track.track_id)
                .ok_or("Notes reference an unknown track ID")?;
            if std::mem::replace(&mut seen[index], true) {
                return Err("A pattern may have at most one note list per track");
            }
            let notes = &note_track.notes;
            if !(1..=MAX_NOTES_PER_TRACK).contains(&notes.len()) {
                return Err("A pattern track must contain between 1 and 1024 notes");
            }
            *remaining_notes = remaining_notes
                .checked_sub(notes.len())
                .ok_or("Project may contain at most 4096 notes")?;
            for note in notes {
                if note.pitch > 127 || !(1..=127).contains(&note.velocity) {
                    return Err("Note pitch must be 0–127 and velocity 1–127");
                }
                if note.duration_ticks == 0
                    || note.start_tick >= TICKS_PER_BAR
                    || note.duration_ticks > TICKS_PER_BAR - note.start_tick
                {
                    return Err(
                        "A note must have positive duration and fit within its pattern bar",
                    );
                }
            }
        }
        Ok(())
    }

    pub fn from_json(json: &str) -> ProjectResult<Self> {
        if json.len() > MAX_PROJECT_BYTES {
            return Err(PROJECT_TOO_LARGE.into());
        }
        let mut project: Self = serde_json::from_str(json)?;
        if matches!(project.format_version, 1 | 2)
            && ((project.format_version == 1 && !project.arrangement.is_empty())
                || !project.patterns.is_empty()
                || project
                    .arrangement
                    .iter()
                    .any(|bar| matches!(bar, ArrangementBar::Pattern { .. })))
        {
            return Err("Project contains features unavailable in its format version".into());
        }
        if matches!(project.format_version, 1..=3)
            && (!project.audio_clips.is_empty() || project.audio_lanes != default_audio_lanes())
        {
            return Err("Audio clips and custom lanes require project format v4".into());
        }
        if matches!(project.format_version, 1..=4)
            && project
                .audio_clips
                .iter()
                .any(|clip| !clip.region.is_default())
        {
            return Err("Audio clip regions require project format v5".into());
        }
        if matches!(project.format_version, 1..=5) && project.pattern_timeline.is_some() {
            return Err("Pattern clips require project format v6".into());
        }
        if matches!(project.format_version, 1..=6)
            && (!project.note_tracks.is_empty()
                || project
                    .patterns
                    .iter()
                    .any(|pattern| !pattern.note_tracks.is_empty()))
        {
            return Err("Pattern notes require project format v7".into());
        }
        if matches!(project.format_version, 1..=7)
            && project.tracks.iter().any(|track| !track.mix.is_default())
        {
            return Err("Track mixer settings require project format v8".into());
        }
        if matches!(project.format_version, 1..=8) {
            if project
                .tracks
                .iter()
                .any(|track| !is_default_note_release(&track.note_release_ms))
            {
                return Err("Track note release requires project format v9".into());
            }
            project.format_version = FORMAT_VERSION;
        }
        project.validate()?;
        Ok(project)
    }

    pub fn to_json(&self) -> ProjectResult<String> {
        self.validate()?;
        let mut json = ProjectJson::default();
        serde_json::to_writer_pretty(&mut json, self)?;
        json.write_all(b"\n")?;
        Ok(String::from_utf8(json.0)?)
    }

    /// Missing media does not prevent loading the musical document.
    pub fn load(path: &Path) -> ProjectResult<Self> {
        let file = fs::File::open(path)?;
        if file.metadata()?.len() > MAX_PROJECT_BYTES as u64 {
            return Err(PROJECT_TOO_LARGE.into());
        }
        // Bound the read even if the file grows after checking metadata.
        let mut bytes = Vec::new();
        file.take(MAX_PROJECT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err(PROJECT_TOO_LARGE.into());
        }
        Self::from_json(std::str::from_utf8(&bytes)?)
    }

    /// Resolve media without using the process working directory as its base.
    pub fn sample_path(&self, project_file: &Path, track: usize) -> ProjectResult<PathBuf> {
        let track = self.tracks.get(track).ok_or("Invalid track index")?;
        let sample = track
            .sample
            .as_ref()
            .ok_or_else(|| format!("Track {} ({}) has no sample assigned", track.id, track.name))?;
        if sample.is_absolute() {
            return Ok(sample.clone());
        }
        Ok(parent_directory(project_file).join(sample))
    }

    /// Store a portable reference for media inside the project directory.
    /// External media stays absolute; copying media into the project is explicit.
    pub fn set_sample_path(
        &mut self,
        project_file: &Path,
        track: usize,
        sample: &Path,
    ) -> ProjectResult<()> {
        let base = fs::canonicalize(parent_directory(project_file))?;
        let sample = fs::canonicalize(sample)?;
        if !sample.is_file() {
            return Err("Expected an audio file".into());
        }
        let stored = sample.strip_prefix(&base).unwrap_or(&sample).to_path_buf();
        if stored.to_str().is_none() {
            return Err("Sample paths must be UTF-8".into());
        }
        self.tracks
            .get_mut(track)
            .ok_or("Invalid track index")?
            .sample = Some(stored);
        Ok(())
    }

    /// Write and sync a sibling temporary file, then atomically replace the target.
    /// Existing data is untouched if validation, writing or renaming fails.
    /// Relative media references keep their spelling: moving to a new directory
    /// requires moving the media as well, or explicitly rebasing those references.
    pub fn save(&self, path: &Path) -> ProjectResult<()> {
        self.write_document(path, true)
    }

    /// Atomically create a document, refusing to replace any existing entry.
    /// Uses a sibling hard link so another writer cannot race the existence check.
    pub fn save_new(&self, path: &Path) -> ProjectResult<()> {
        self.write_document(path, false)
    }

    fn write_document(&self, path: &Path, replace: bool) -> ProjectResult<()> {
        let json = self.to_json()?;
        if path.file_name().is_none() {
            return Err("Expected a project file path".into());
        }
        write_file(path, replace, |file| file.write_all(json.as_bytes()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "oxidedaw-project-test-{}-{}",
                std::process::id(),
                TEMP_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn project_size_limit_preserves_existing_document() {
        let dir = TestDirectory::new();
        let path = dir.0.join("project.oxide.json");
        let project = Project::default();
        let mut json = project.to_json().unwrap().into_bytes();
        json.resize(MAX_PROJECT_BYTES, b' ');
        fs::write(&path, &json).unwrap();
        assert_eq!(Project::load(&path).unwrap(), project);

        let oversized = Project {
            name: "x".repeat(MAX_PROJECT_BYTES),
            ..project
        };
        assert_eq!(
            oversized.save(&path).unwrap_err().to_string(),
            PROJECT_TOO_LARGE
        );
        assert_eq!(fs::read(&path).unwrap(), json);

        json.push(b' ');
        fs::write(&path, &json).unwrap();
        assert_eq!(
            Project::load(&path).unwrap_err().to_string(),
            PROJECT_TOO_LARGE
        );
    }

    #[test]
    fn round_trip_preserves_ids_media_and_all_velocities() {
        let mut project = Project {
            name: "Ритм".into(),
            bpm: 137.25,
            master_volume: 0.3,
            ..Project::default()
        };
        for (index, track) in project.tracks.iter_mut().enumerate() {
            track.id = 100 + index as u64;
            track.sample = Some(PathBuf::from(format!("samples/удар {index}.wav")));
            for step in 0..16 {
                project
                    .pattern
                    .set(index, step, (index * 16 + step) as u8)
                    .unwrap();
            }
        }
        let loaded = Project::from_json(&project.to_json().unwrap()).unwrap();
        assert_eq!(loaded, project);
        assert_eq!(
            loaded
                .sample_path(Path::new("session/beat.oxide.json"), 0)
                .unwrap(),
            Path::new("session/samples/удар 0.wav")
        );
    }

    #[test]
    fn upgrades_v3_and_validates_audio_clip_positions_and_ids() {
        let mut json = serde_json::to_value(Project::default()).unwrap();
        json["format_version"] = serde_json::json!(3);
        assert_eq!(
            Project::from_json(&json.to_string()).unwrap(),
            Project::default()
        );
        let clip = AudioClip {
            id: 7,
            sample: "audio.wav".into(),
            lane: default_audio_lanes() - 1,
            start_step: MAX_CLIP_START_STEP,
            duration_seconds: 2.5,
            stretch: 1.0,
            region: ClipRegion::default(),
        };
        json["audio_clips"] = serde_json::json!([clip]);
        assert!(Project::from_json(&json.to_string()).is_err());
        json["format_version"] = serde_json::json!(4);
        assert_eq!(
            Project::from_json(&json.to_string())
                .unwrap()
                .audio_clips
                .as_slice(),
            std::slice::from_ref(&clip)
        );
        json["audio_clips"][0]["region"] = serde_json::json!({"source_in":0.25});
        assert!(Project::from_json(&json.to_string()).is_err());
        json["format_version"] = serde_json::json!(FORMAT_VERSION);
        assert_eq!(
            Project::from_json(&json.to_string()).unwrap().audio_clips[0]
                .region
                .source_in,
            0.25
        );

        let mut project = Project {
            audio_clips: vec![clip.clone(), clip],
            ..Project::default()
        };
        assert!(project.validate().is_err());
        project.audio_clips.pop();
        project.audio_clips[0].lane = default_audio_lanes();
        assert!(project.validate().is_err());
        project.audio_clips[0].lane = 0;
        project.audio_clips[0].start_step = MAX_CLIP_START_STEP + 1;
        assert!(project.validate().is_err());
    }

    #[test]
    fn rejects_bad_version_tempo_ids_velocity_grid_and_unknown_fields() {
        let base = serde_json::to_value(Project::default()).unwrap();
        for (key, value) in [
            ("format_version", serde_json::json!(FORMAT_VERSION + 1)),
            ("bpm", serde_json::json!(0)),
            ("master_volume", serde_json::json!(1.1)),
            ("sample_rate", serde_json::json!(0)),
            ("name", serde_json::json!(" ")),
            ("typo", serde_json::json!(true)),
        ] {
            let mut json = base.clone();
            json[key] = value;
            assert!(Project::from_json(&json.to_string()).is_err(), "{key}");
        }
        let mut json = base.clone();
        json["tracks"][1]["id"] = serde_json::json!(1);
        assert!(Project::from_json(&json.to_string()).is_err());
        let mut json = base.clone();
        json["pattern"]["steps"][0][0] = serde_json::json!(128);
        assert!(Project::from_json(&json.to_string()).is_err());
        let mut json = base.clone();
        json["pattern"]["steps"][0] = serde_json::json!([127]);
        assert!(Project::from_json(&json.to_string()).is_err());
        let invalid = Project {
            bpm: f64::NAN,
            ..Project::default()
        };
        assert!(invalid.to_json().is_err());
        assert!(Project::from_json("{truncated").is_err());
    }

    #[test]
    fn atomic_save_replaces_complete_document_and_preserves_it_on_failure() {
        let dir = TestDirectory::new();
        let path = dir.0.join("beat.oxide.json");
        let mut project = Project::default();
        project.save(&path).unwrap();
        project.pattern = Pattern::drum_demo();
        project.save(&path).unwrap();
        assert_eq!(Project::load(&path).unwrap(), project);
        project.master_volume = f32::NAN;
        assert!(project.save(&path).is_err());
        assert_eq!(Project::load(&path).unwrap().pattern, Pattern::drum_demo());
        // A rename failure cleans its temporary file and preserves the target.
        let occupied = dir.0.join("directory");
        fs::create_dir(&occupied).unwrap();
        assert!(Project::default().save(&occupied).is_err());
        assert!(occupied.is_dir());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn media_references_survive_moving_a_project_directory() {
        let dir = TestDirectory::new();
        let original = dir.0.join("original");
        fs::create_dir(&original).unwrap();
        let sample = original.join("kick.wav");
        fs::write(&sample, b"placeholder").unwrap();
        let path = original.join("beat.oxide.json");
        let mut project = Project::default();
        project.set_sample_path(&path, 0, &sample).unwrap();
        assert_eq!(project.tracks[0].sample, Some(PathBuf::from("kick.wav")));
        project.save(&path).unwrap();
        let moved = dir.0.join("moved");
        fs::rename(&original, &moved).unwrap();
        let moved_file = moved.join("beat.oxide.json");
        let loaded = Project::load(&moved_file).unwrap();
        assert!(loaded.sample_path(&moved_file, 0).unwrap().is_file());
        fs::remove_file(moved.join("kick.wav")).unwrap();
        assert!(Project::load(&moved_file).is_ok());
        assert!(!loaded.sample_path(&moved_file, 0).unwrap().exists());
        assert!(loaded.sample_path(&moved_file, 1).is_err());
    }

    #[test]
    fn creating_a_project_never_replaces_an_existing_document() {
        let dir = TestDirectory::new();
        let path = dir.0.join("beat.oxide.json");
        let original = Project::default();
        original.save_new(&path).unwrap();
        let changed = Project {
            name: "New beat".into(),
            ..Project::default()
        };
        assert!(changed.save_new(&path).is_err());
        assert_eq!(Project::load(&path).unwrap(), original);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }
}
