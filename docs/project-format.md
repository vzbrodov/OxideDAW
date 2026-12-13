# Project format v9

OxideDAW stores projects as UTF-8 JSON. The suggested
extension is `.oxide.json`. Media is referenced separately and never embedded.

| Field | Meaning |
| --- | --- |
| `format_version` | Required integer `9` for new documents. Loading v1–v8 upgrades the project in memory. An explicit save writes v9. |
| `name` | Nonempty project name. |
| `bpm` | Finite tempo between 1 and 999. |
| `sample_rate` | Positive target offline sample rate; must allow at least one frame per step. Live output follows the device's sample rate. |
| `master_volume` | Finite gain from 0 to 1. |
| `tracks` | Exactly four entries, in the same order as the pattern rows. |
| `tracks[].id` | Nonzero unique integer identity, retained across saves. |
| `tracks[].name` | Nonempty display name. |
| `tracks[].sample` | UTF-8 path, or `null` when unassigned. |
| `tracks[].mix` | Optional Rack settings. `gain_db` ranges from −60 to +6 (default 0). `pan` ranges from −1 (left) to +1 (right), with 0 centered. `muted` and `solo` both default to false. |
| `tracks[].note_release_ms` | Optional integer from 0 to 10,000. Defaults to 5, including in older projects. |
| `pattern.steps` | Exactly four arrays of sixteen integer velocities. `0` disables the step; `1..127` triggers a sample. |
| `patterns` | Optional list of up to 256 named patterns. Each contains a unique nonzero integer `id`, a nonblank `name` of up to 128 UTF-8 bytes, and a `pattern` with the same grid as the main pattern. |
| `note_tracks`, `patterns[].note_tracks` | Optional note lists for the main or named pattern. Each entry contains a unique `track_id` from `tracks` and a `notes` array of 1–1024 notes. The whole project supports up to 4096 notes. |
| `arrangement` | Optional list of pattern bars, in playback order. An omitted or empty list uses the main pattern in the first bar when `pattern_timeline` is absent. |
| `pattern_timeline` | Optional v6 pattern clip arrangement. When present, `arrangement` must be empty. `min_bars` is a minimum song length from 1 to 4096. `clips` contains one-bar pattern instances. |
| `pattern_timeline.clips[]` | A unique nonzero integer `id`, a zero-based `lane` (0–3), a zero-based `start_step` (0–65520), and a `source` of type `main`, `pattern` or `variation` with the same fields as the corresponding bar type. |
| `audio_lanes` | Number of Playlist audio lanes, between 1 and 64. Omitted values default to 8. |
| `audio_clips` | Optional list of up to 256 audio clips. Each has a unique nonzero integer `id`, a UTF-8 `sample` path, a zero-based `lane` and `start_step` (0–65535), and a finite positive source `duration_seconds` captured at import. Optional `stretch` multiplies the duration (0.125–8, default 1). |
| `audio_clips[].region` | Optional v5 settings. `source_in` and `source_out` select a region in source seconds, with defaults of 0 and the end of the source. `fade_in` and `fade_out` are nonnegative durations in playback seconds, both defaulting to 0. `gain_db` sets clip level from −60 to +12 dB and defaults to 0 dB. |

Project JSON is limited to 16 MiB, including whitespace.
Unknown fields, invalid array sizes, malformed JSON and out-of-range values are
rejected. The earlier three-field `Project` Rust scaffold did not define an
on-disk format; no migration from that scaffold is provided.

Each note has integer `pitch` (0–127), `velocity` (1–127), `start_tick` and
`duration_ticks`. Positions are zero-based with 960 ticks per quarter note.
Notes may overlap and must have positive duration. The last note may end at
tick 3840, the end of a 4/4 bar. Playback and WAV export use the assigned track
sample for notes and steps. Pitch 60 plays the sample at its original pitch.
Each note starts the sample from the beginning at the pitch and velocity
specified. At the note end, the voice fades linearly over 5 ms, rounded up
to a whole output frame. The voice ends sooner if the sample runs out.
Steps and notes share the eight voices on each track. A new trigger replaces
the next voice in rotation. Pattern bars and Playlist clips play the notes of
their source pattern at the instance's position.

At note-off, the sampler fades the pitched voice linearly over the channel's
`note_release_ms`, rounded up to output frames. A value of 0 cuts the voice at
note-off. The sample can finish earlier. Step hits still play to the end of
their sample. The `set_note_release` edit takes a stable `track_id` and
`release_ms` and participates in the normal undo and save workflow.

The Rack mixer applies gain and stereo balance to a channel's steps and notes
before the master. Balance attenuates one side and leaves the other at the
chosen gain. When any channel is soloed, only soloed Rack channels contribute.
Mute takes priority over solo. Playlist audio clips use their own gain and
feed the master directly. Older documents load with unity gain, centered
balance and both switches off.

## Media paths

Paths inside the project directory are stored relative to that directory by
`project-new`. External media uses canonical absolute paths. Media is not copied.
For a portable session, put the WAVs next to the JSON or in a subdirectory, then
move that directory as a unit. Manually written relative paths may also use `..`.

`project-pack SOURCE.oxide.json NEW_DIRECTORY` creates `project.oxide.json`
and copies assigned samples and Playlist audio into `media/`, with filenames
based on stable track and clip IDs. The packed document uses relative references. Unassigned tracks stay
unassigned. The command preserves source files and refuses an existing output
directory. A missing or unreadable sample is reported by track or clip ID and path.
Use `set_sample` in `project-edit`, or assign a replacement in the desktop sample
browser and save before retrying. Packing copies sample bytes. Playback and
export still perform audio decoding.

The packed document is published after the samples are written and synced.
If an interruption leaves a directory without `project.oxide.json`, use a new
destination for the next attempt.

A missing or unassigned sample does not stop `Project::load` or `project-info`.
Pattern mode requires all four samples. Arrangement playback and export treat
unassigned tracks as silent. Assigned files must decode successfully, with
errors identifying the track and path. Decoding finishes before playback.

## Arrangement and export

Every bar covers 16 steps and uses the project BPM, tracks and master volume.
Each entry has one of these shapes.

| Entry | Meaning |
| --- | --- |
| `{"type":"main"}` | Use the main pattern stored in the project. Edits to the main pattern apply to every such bar. |
| `{"type":"variation","pattern":{...}}` | Use an independent pattern with the same `steps` shape and velocity range as the main pattern. |
| `{"type":"pattern","pattern_id":42}` | Use the named pattern with ID 42. All bars referencing that ID use its latest saved edits. |
| `{"type":"rest"}` | Advance one bar without starting new hits. Already sounding samples can ring through it. |

Existing main bars, independent variations, rests, and media references keep
their original meaning after migration. Named patterns share the project's
four track slots. Playback and export resolve pattern references before rendering.

Convert the bar list to clips to place a pattern at any sixteenth-note step.
Each clip occupies 16 steps on one lane. The end is exclusive, so two clips
can touch on the same lane. Clips on different lanes can overlap, with
simultaneous hits applied in ascending lane order to the shared track voices.
Playback rounds the absolute musical position of each step to the nearest
sample frame. The sequence runs through the last whole bar occupied by a clip
and covers at least `min_bars`, even if there are no clips. Conversion copies
the old bar count to `min_bars` and leaves rests empty.

Each Playlist clip starts on the shared step grid. The selected source duration
times `stretch` determines its playback length. Stretch resamples the source and
changes pitch. The saved source duration draws the tile when media is missing.
Playback and export apply clip gain and linear fades before mixing overlapping
clips, pattern hits and master gain. Fades are limited to the playback length.
Playback and export extend the sequence to the end of the last bar
that contains audio. Clips can extend through bar 4096 and share a 128 MiB decoded
audio budget. Clip lanes organize the timeline and feed the same master output.

`project-export` mixes the pattern arrangement and audio clips, then drains remaining
sample tails and note releases. The CLI accepts `--format pcm16` (default), `--format pcm24`,
and `--format float32` after the output path. All three write stereo RIFF WAVE.
Float WAV uses the IEEE float format tag and a `fact` chunk whose sample
count is the number of frames per channel.
[IBM and Microsoft RIFF update](https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/Docs/RIFFNEW.pdf)

`project-play` loops the main pattern by default.
`project-play PROJECT --arrangement [DEVICE]` loops the complete Playlist
at the audio device's sample rate. Voice tails can overlap the wrap into
the first bar. In this mode, `seek` counts steps across bars starting at zero.
Seeking cuts existing pattern tails, resumes any audio clip spanning the target,
and preserves play/pause. Notes whose starts precede the destination stay silent
until their next trigger. Pausing freezes active voices, including releases.
Tempo changes retime pending note ends. A release in progress keeps its
remaining length in output frames. Restart Playlist playback to change
tempo when audio clips or a selected loop range are active.

## Editing

Close playback, edit with `project-edit`, save, and reopen with `project-play`.
The editor accepts a JSON command or array per line; arrays are atomic batches.
`undo`/`redo` restore a whole batch; `show` prints the current document, `save`
atomically saves it, and `quit` or EOF discards unsaved changes. History is
session-local and capped at 128 actions.

| Command | Fields |
| --- | --- |
| `set_step` | `track_id`, zero-based `step` (0..15), `velocity` (0..127) |
| `set_bpm` | `bpm` (1..999) |
| `set_master_volume` | `volume` (0..1) |
| `set_sample` | `track_id`, `sample` (stored path or `null` to unassign) |
| `set_arrangement` | `bars` (the complete ordered list, or `[]` for single-pattern export) |
| `insert_bar` | `index` (zero-based), `bar` (any arrangement bar). Inserts before the given index and shifts later bars right. The bar count is the append index. |
| `convert_arrangement_to_pattern_clips` | Takes no fields. Converts the bar arrangement in one undo action. Use the clip commands for further arrangement edits. |
| `add_pattern_clip` | `clip`, a new entry with the fields listed under `pattern_timeline.clips[]`. |
| `move_pattern_clip` | `clip_id`, `lane` and `start_step`. |
| `remove_pattern_clip` | `clip_id`. Removes one instance and preserves its source. |
| `add_pattern` | Unused nonzero `pattern_id`, `name`, and optional `pattern` (a blank grid by default). Supply a grid to copy an existing pattern. |
| `duplicate_pattern` | `source_pattern_id` (omit or use `null` for the main pattern), unused nonzero `pattern_id`, and `name`. Copies the source grid and notes. |
| `set_pattern_step` | `pattern_id`, `track_id`, zero-based `step` (0..15), `velocity` (0..127) |
| `set_pattern_notes` | `pattern_id` (omit or use `null` for the main pattern), `track_id`, and `notes`. Replaces that track's note list in the chosen pattern. Use `[]` to clear it. |
| `rename_pattern` | `pattern_id`, `name` |
| `remove_pattern` | `pattern_id`. Replace or remove its arrangement bars or clips before deleting it. |
| `remove_pattern_and_keep_bars` | `pattern_id`. Replaces each linked bar or clip source with an independent step-grid variation at the same position. For a pattern with notes, remove or replace its links before deleting it. Undo restores the pattern and its links in one action. |
| `add_audio_clip` | `clip`, an entry with the fields listed under `audio_clips`. |
| `move_audio_clip` | `clip_id`, `lane`, and `start_step`. |
| `remove_audio_clip` | `clip_id`. Removes the clip from the Playlist. |
| `set_audio_clip_stretch` | `clip_id` and `stretch`. |
| `trim_audio_clip` | `clip_id`, `start_step`, `source_in`, and optional `source_out` (omit or use `null` for the end of the source). |
| `split_audio_clip` | `clip_id`, unused nonzero `new_clip_id`, and `step` strictly inside the clip. Both parts keep the original gain. The fades at the outside edges are kept. |
| `set_audio_clip_fades` | `clip_id`, `fade_in`, and `fade_out` in playback seconds. |
| `set_audio_clip_gain` | `clip_id` and `gain_db` (−60 to +12). |
| `set_audio_lane_count` | `lanes`. Existing clips must fit within the new count. |

For example: `{"command":"set_step","track_id":1,"step":0,"velocity":100}`.

To create a named pattern and reuse it in two bars, enter these lines in
`project-edit`.

```text
{"command":"add_pattern","pattern_id":42,"name":"Verse"}
{"command":"set_pattern_step","pattern_id":42,"track_id":1,"step":0,"velocity":100}
{"command":"set_arrangement","bars":[{"type":"pattern","pattern_id":42},{"type":"rest"},{"type":"pattern","pattern_id":42}]}
save
```

Sample references use the same rules as the document; editing does not copy,
decode or require media. Unknown command fields and IDs are rejected.
Each command must be valid, including intermediate states within a batch.
Failed and no-op batches preserve undo/redo history. A new successful edit clears
redo. The shared Rust API is `oxide_core::edit::{EditCommand, ProjectEditor}`;
it owns the document and exposes read-only state, keeping changes in history.
All editing, snapshot allocation and storage happen outside the audio callback.

Direct JSON editing is also supported: change `pattern.steps[track][step]` to set
a velocity; rows and steps are zero-indexed.
Track IDs identify the existing slots and should remain stable when renaming.
A pattern row belongs to its track slot, so moving a track requires moving its
row as well. The main pattern and arrangement variations share those slots.

## Storage guarantees

`Project::save` validates and serializes before writing. It creates a sibling
temporary file exclusively, writes and syncs it, then atomically renames it over
the target. Validation, write or rename failures preserve the previous document.
The temporary file is removed on ordinary error paths. On Unix, the directory is
also synced after publication. A process or machine crash may leave a temporary
file, which is not loaded as the project automatically.

`Project::save_new`, used by `project-new`, publishes through a sibling hard link
and fails if the destination exists, including when another process creates it
concurrently. The project directory's filesystem must support hard links.

Calling `Project::save` or `Project::save_new` under a different directory
retains relative path spellings. Desktop Save As rebases media references.
Media files are stored separately from the project JSON. Directory-sync failures occur
after publication and can report an error even though the new document exists.
