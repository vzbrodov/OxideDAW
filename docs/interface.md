# Pattern studio

The native workspace combines a four-channel rhythm panel and step
sequencer, a sample library, an instrument-style sampler panel and stereo output.

![OxideDAW pattern studio](images/workspace.png)

## Visual language

The workspace follows the material vocabulary of studio instruments: a dark
anodised rhythm panel, an aluminium sampler faceplate, moulded silicone pads,
turned metal rotary caps and recessed waveform glass. The original control
renders share a fixed camera and area-light rig. Their reproducible Blender
source is in `crates/oxide-ui/assets/hardware/`; labels, scales, state indicators
and all interactions are native egui drawing rather than a screenshot overlay.

The hardware construction takes reference from
[GarageBand](https://support.apple.com/guide/garageband/welcome/mac) and
[Reason Rack](https://www.reasonstudios.com/rack).
The grouped step rows follow the workflow of
[FL Studio's Channel Rack](https://www.image-line.com/fl-studio-learning-content/fl-studio-online-manual/html/channelrack.htm).
The operational hierarchy separates browser, pattern, instrument and output,
as in [Ableton Live](https://www.ableton.com/en/manual/live-concepts/).
No product artwork is bundled.

| Role | Color |
| --- | --- |
| Workspace | `#1B1D1F` |
| Shell panels | `#2A2C2F` |
| Rhythm faceplate | `#444849` → `#2D3133` |
| Sampler aluminium | `#C9C8C0` → `#B6B5AC` |
| Instrument ink | `#2B2D2C` |
| Text | `#E2E3E4` |
| Secondary text | `#A4A7AB` |
| Brass accent | `#D8AB56` |

Track colors are blue, mauve, green and amber. Meter segments use green,
yellow and red for measured signal levels. Typography uses Liberation Sans for
control labels and Liberation Mono for musical position and technical values.
Both are bundled under SIL OFL 1.1, with attribution in
`crates/oxide-ui/assets/fonts/LICENSE`.

## Working areas

**Transport.** Open/save, undo/redo, rewind, stop, play/pause, tempo,
bar/beat/tick position and stereo output meters. File and Edit menus provide
project actions; Library toggles the browser. Below the time signature, the
transport shows the pattern or arrangement selected for playback.

**Rhythm panel.** Four channels and sixteen steps, grouped into four beats.
Use the searchable selector in the panel header to choose the main pattern
or a named pattern. Open **Pattern…** to create a blank pattern or duplicate the
selected pattern. A duplicate starts with the same steps and velocities and is
selected for editing. The menu also lets you rename or delete named patterns.
Deleting a pattern converts its linked arrangement bars and clips into independent
variations with the same steps and velocities. Undo restores the pattern and its
links together.
Click a pad to toggle velocity 0/100; right-click to select without changing it.
The **Pattern** tab loops the selected pattern. Switching patterns in this tab
stops playback. The ruler above the pads seeks within the current bar.
Double-click a channel name to audition its sample.

**Velocity bank.** The sixteen bars show the selected channel's step velocities.
Click or drag a bar to edit; arrow keys make fine changes when it has focus.
The numeric slider also edits the selected step. Clear channel applies all
sixteen edits as one undo action. A velocity drag commits once on release.

**Sampler.** The strip above the rhythm panel shows the selected channel's
sample and waveform. Use **Audition** to preview it, **Load…** for an unassigned
channel, or **Relink…** to replace an unavailable file. **Details** opens the
full sampler with the source path, duration, channel count, sample rate and
time scale. Waveform zoom changes the visible beginning of the source.
Audition level changes the level used on the next preview;
it is a session-only preview setting, multiplied by master output gain.
Drag either knob vertically or use arrow keys when focused. Preview stops
pattern playback; Stop ends preview too. Source path, Load, Unassign and
Audition operate on the selected channel.

**Mixer.** Open **Mixer** above the workspace to balance the four Rack
channels while a pattern or Playlist plays. Each row shows the channel's
peak after its gain, pan, mute and solo controls. Drag Gain or Pan to hear
the change, or click its value to enter a number. A drag commits once on
release. **Solo** isolates one or more Rack channels. **Mute** also works
on a soloed channel. Playlist audio clips feed the master using their own
clip gains. Mixer edits support undo, save with the project and apply to WAV
export.

**Master.** A logarithmic fader with a
−60..0 dB scale and separate left/right meters. Peak values come from the audio
callback, accumulate across callback chunks and decay visually. The 0 dB
button sets unity gain.

## Files and editing

In **Pattern**, select a channel, then click a WAV, FLAC or MP3 in the library
to assign it. Dropping audio on the window assigns it to that channel. The library
supports folder navigation, filtering and the selected channel assignment.

Pattern, tempo and gain edits reach playback through a single validated,
bounded state message. Project slider drags commit on release, preserving
one undo action per gesture. Tempo text commits on Enter or loss of focus.
Assigning a new sample stops pattern playback while the file is decoded.
Unassigned channels are silent; unavailable assigned samples can be replaced
through the library or source-path control.

Open and Save use explicit file paths. New files refuse to overwrite existing
files. Saving elsewhere rebases relative media references while preserving the
meaning of undo snapshots. When closing a changed project, **Save and close**
closes the window after a successful save. A new project prompts for a file path.
Opening another project shows an unsaved-changes warning.

On Linux, the desktop checks for unsaved changes every 10 seconds and writes
changed projects to its recovery directory. It uses
`$XDG_STATE_HOME/oxidedaw/recovery` or `~/.local/state/oxidedaw/recovery`.
After an interruption, the next launch offers the most recent available
snapshot. **Recover project** opens an unsaved copy with its media links intact.
Use Save to give the copy a new file path. **Later** keeps the snapshot for
another launch. A successful save or a deliberate discard clears the snapshot
for the open project.

Keyboard: Space plays/pauses when no text control is editing; Ctrl+S saves,
Ctrl+Z undoes, Ctrl+Shift+Z redoes, and Ctrl+Q closes. These use Command on macOS.
Smaller windows scroll the workspace; the minimum size is 1040×740.

## Piano Roll

Select a pattern in the Rack and open **Piano Roll** above the workspace.
Pick a channel from the menu in the Piano Roll. Its grid covers one bar and
shows 25 pitches at a time. Use the octave buttons to reach other pitches.
MIDI pitch 60 is C4 and plays the assigned sample at its original pitch.

Click an empty cell to add a note or drag across cells to draw a longer note.
Drag a note body to change its time and pitch. Drag its right edge to resize
it. **Snap** sets the time increment for these gestures. Right-click a note
to remove it, or select it and press Delete. The **Velocity** slider sets the
selected note's velocity and the velocity for new notes.

Each completed edit is one undo action. Escape cancels a drag. Notes are
shared by every instance of their pattern and included in playback and WAV
export. If a note edit stops playback, press Play to hear the update.

## Playlist

**Pattern** and **Playlist** are separate windows on the same screen. Drag
their title bars to move them and their borders to resize. The windows may
overlap. The buttons above the workspace bring either window forward and
select it for transport playback.

Drop audio from the library or the file manager onto an audio lane. The Playlist
starts with eight lanes. Use **+ Lane** to add lanes, up to 64.
You can also select a file in the library and click where you want it to start.
Tile width shows the clip's duration at the current BPM. Drag the body to move
it between lanes or steps. Drag the right edge or edit the percentage to change
its duration. This resamples the clip and changes its pitch. Select the clip
and click **Duplicate** to place a copy after it, or **Remove clip** to delete it.
The waveform shows the shape of the recording inside its tile.
Enable **Trim edges** and drag either edge to choose how much of the source
plays. Click **Split**, then click inside the clip to cut it on the step grid.
Use **Fades** to soften either edge. Drag **Gain** or click it to enter a value
between −60 and +12 dB. Gain applies to the selected clip during playback and
WAV export. Use 0 dB for the original level.

Use the horizontal scrollbar and **Zoom** to navigate. Click the ruler to set
the start position or seek during playback. Drag the ruler to loop a range of
steps. **Clear loop** or a seek outside the range removes it. The loop is a
session setting. Stop resets the playhead to the loop start or the first step.
Clip edits save with the project and undo in one step.

Expand **Edit pattern bars** and click **Convert bars to clips** to arrange
patterns directly on the grid. Conversion keeps the existing positions,
sources and song length. Undo brings back the bar arrangement.

Choose a pattern in the Rack, click **Place** with its name, then click a
free spot on a pattern lane. Drag a tile to move it by sixteenth-note steps
or to a different lane. Clips in different lanes play together where they
overlap. Press Escape to cancel placement or a drag. Select a tile to
duplicate it into a free spot immediately after its end or remove it.
Editing a linked pattern in the Rack updates every instance of that pattern.
Each clip edit is a single undo action.

Pattern notes use the assigned samples in both the Pattern transport and the
Playlist. Seeking starts from notes at or after the
destination, and a selected loop range cuts active notes at its boundary.
Notes fade over 5 ms at their scheduled end if the sample is still playing.

The bar editor is available before conversion. The
add button shows the selected pattern's name, for example
**+ Verse**. It inserts a bar that follows edits to that pattern.
**+ Variation** captures the current pattern as an independent bar.
**+ Rest** adds a bar with no new hits.

Select a bar to move, replace or remove it. Double-click a bar to seek while
the transport is active. The highlighted bar follows playback. Switching
tabs, editing clips, changing the bar order or editing a linked pattern
in the clip arrangement stops playback. Press Play to hear the updated sequence.
When the Playlist contains audio clips, changing tempo also restarts playback
on the next press of Play. Each bar edit is one undo action.

## Export a WAV

Choose **File → Export WAV**, enter a new destination path, and select
**16-bit PCM** (default), **24-bit PCM**, or **32-bit float**. Export captures
the current edits, including unsaved ones. It mixes audio clips, pattern
steps and notes, including any step sample tails and note releases.
The stereo WAV uses the project sample rate.

Export runs in the background and reports completion in the status bar.
Unassigned tracks are silent. Assigned files that cannot be read are reported,
and an existing destination is preserved.

## Run and verification

```sh
cargo run -p oxide-app --features gui -- gui
cargo run -p oxide-app --features gui -- gui /path/to/beat.oxide.json
cargo test --workspace --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings
```

The UI uses eframe/egui with OpenGL and Linux X11/Wayland support. Building audio
requires ALSA development files. A minimal Debian/Ubuntu X11 environment needs
`libegl1`, `libgl1`, `libxcursor1`, `libxi6`, `libxrandr2`, `libx11-xcb1`, and
`libxkbcommon-x11-0`; regular desktop installations normally provide these.

Native rendering and input are checked under Xvfb with software OpenGL; playback
and meters are checked through ALSA null. Playback on real audio hardware remains
unverified. Piano roll, per-channel mixing, effects and native OS
file-picker dialogs remain future work.
