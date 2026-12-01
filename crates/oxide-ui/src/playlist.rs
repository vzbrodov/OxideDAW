//! The Playlist displays audio at its source length on the project's step grid.
use super::{
    clip_preview::{Preview, Waveforms},
    *,
};
use oxide_audio::playlist::MAX_PLAYLIST_SAMPLES;
use oxide_core::project::{
    AudioClip, PatternClip, PatternTimeline, MAX_AUDIO_CLIPS, MAX_AUDIO_LANES, MAX_CLIP_GAIN_DB,
    MAX_CLIP_START_STEP, MAX_CLIP_STRETCH, MIN_CLIP_GAIN_DB, MIN_CLIP_STRETCH,
};
use oxide_core::sequencer::{LoopRange, PATTERN_LANES};

const LANE_HEIGHT: f32 = 49.0;
const RULER_HEIGHT: f32 = 25.0;
const PATTERN_HEIGHT: f32 = 31.0;

mod pattern_clips;

pub(super) struct PlaylistView {
    pixels_per_step: f32,
    pub source: Option<PathBuf>,
    pub cursor_step: usize,
    pub loop_range: Option<LoopRange>,
    ruler_start: Option<egui::Pos2>,
    trim_edges: bool,
    split_mode: bool,
    waveforms: Waveforms,
    selected: Option<u64>,
    drag: Option<ClipDrag>,
    stretch_draft: Option<(u64, f64)>,
    gain_draft: Option<(u64, f32)>,
    selected_pattern_clip: Option<u64>,
    pattern_drag: Option<(u64, f32)>,
    placing_pattern: bool,
}

impl Default for PlaylistView {
    fn default() -> Self {
        Self {
            pixels_per_step: 8.0,
            source: None,
            cursor_step: 0,
            loop_range: None,
            ruler_start: None,
            trim_edges: false,
            split_mode: false,
            waveforms: Waveforms::default(),
            selected: None,
            drag: None,
            stretch_draft: None,
            gain_draft: None,
            selected_pattern_clip: None,
            pattern_drag: None,
            placing_pattern: false,
        }
    }
}

struct ClipDrag {
    id: u64,
    grab_x: f32,
    kind: DragKind,
}

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Move,
    Stretch,
    TrimStart,
    TrimEnd,
}

#[derive(Clone, Copy)]
struct Grid {
    rect: Rect,
    lanes: usize,
    pattern_lanes: usize,
    pixels_per_step: f32,
}

impl Grid {
    fn x(self, step: f32) -> f32 {
        self.rect.left() + step * self.pixels_per_step
    }

    fn lane_y(self, lane: usize) -> f32 {
        self.pattern_y(self.pattern_lanes) + lane as f32 * LANE_HEIGHT
    }

    fn pattern_y(self, lane: usize) -> f32 {
        self.rect.top() + RULER_HEIGHT + lane as f32 * PATTERN_HEIGHT
    }

    fn position(self, pointer: egui::Pos2, grab_x: f32) -> (usize, usize) {
        let step =
            ((pointer.x - grab_x - self.rect.left()) / self.pixels_per_step).round() as usize;
        let lane = ((pointer.y - self.lane_y(0)) / LANE_HEIGHT) as usize;
        (lane.min(self.lanes - 1), step.min(MAX_CLIP_START_STEP))
    }

    fn tile(self, lane: usize, step: usize, length: f32) -> Rect {
        let x = self.x(step as f32);
        Rect::from_min_size(
            pos2(x, self.lane_y(lane) + 3.0),
            vec2((length * self.pixels_per_step).max(10.0), LANE_HEIGHT - 6.0),
        )
    }
}

impl Workspace {
    fn import_clip(&mut self, path: &Path, lane: usize, start_step: usize) {
        let clips = &self.session.editor.project().audio_clips;
        if clips.len() >= MAX_AUDIO_CLIPS {
            self.notice("This project has reached the audio clip limit.", true);
            return;
        }
        let Some(id) = free_clip_id(clips) else {
            return;
        };
        let result = std::fs::canonicalize(path)
            .map_err(|error| error.to_string())
            .and_then(|path| {
                let sample = AudioSample::load_with_limit(&path, MAX_PLAYLIST_SAMPLES)
                    .map_err(|error| error.to_string())?;
                Ok(AudioClip {
                    id,
                    sample: path,
                    lane,
                    start_step,
                    duration_seconds: (sample.samples.len() / sample.channels) as f64
                        / f64::from(sample.sample_rate),
                    stretch: 1.0,
                    region: Default::default(),
                })
            });
        match result {
            Ok(clip) => {
                if self.edit(&[EditCommand::AddAudioClip { clip }]) {
                    self.playlist.selected = Some(id);
                    self.playlist.selected_pattern_clip = None;
                    self.playlist.source = None;
                }
            }
            Err(error) => self.notice(format!("Cannot import {}: {error}", path.display()), true),
        }
    }

    pub(super) fn playlist_view(&mut self, ui: &mut egui::Ui, allow_drop: bool) {
        let project = self.session.editor.project();
        self.playlist
            .waveforms
            .update(ui.ctx(), &self.session.media_base, &project.audio_clips);
        let lanes = project.audio_lanes;
        let selected = project
            .audio_clips
            .iter()
            .find(|clip| Some(clip.id) == self.playlist.selected);
        let mut command = None;
        let timeline = project.pattern_timeline.as_ref();
        let pattern_lanes = if timeline.is_some() { PATTERN_LANES } else { 1 };
        let header = RULER_HEIGHT + pattern_lanes as f32 * PATTERN_HEIGHT;
        let rack_source = self
            .selected_pattern
            .map_or(ArrangementBar::Main {}, |pattern_id| {
                ArrangementBar::Pattern { pattern_id }
            });
        if let Some(timeline) = timeline {
            let rack_name = pattern_clips::source_name(project, &rack_source);
            command = self.playlist.pattern_toolbar(ui, timeline, rack_name);
        } else {
            self.playlist.placing_pattern = false;
            self.playlist.pattern_drag = None;
        }
        let mut clear_loop = false;
        let new_clip_id = (project.audio_clips.len() < MAX_AUDIO_CLIPS)
            .then(|| free_clip_id(&project.audio_clips))
            .flatten();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Audio clips").strong());
            if ui
                .add_enabled(lanes < MAX_AUDIO_LANES, egui::Button::new("+ Lane"))
                .clicked()
            {
                command = Some(EditCommand::SetAudioLaneCount { lanes: lanes + 1 });
            }
            let remove = ui
                .add_enabled(selected.is_some(), egui::Button::new("Remove clip"))
                .clicked();
            if let Some(clip) = selected.filter(|_| remove) {
                command = Some(EditCommand::RemoveAudioClip { clip_id: clip.id });
            }
            let duplicate = ui
                .add_enabled(
                    selected.is_some() && project.audio_clips.len() < MAX_AUDIO_CLIPS,
                    egui::Button::new("Duplicate"),
                )
                .clicked();
            if let Some(clip) = selected.filter(|_| duplicate) {
                let next_step = clip
                    .start_step
                    .saturating_add((clip.playback_seconds() * project.bpm / 15.0).ceil() as usize);
                if let Some(id) =
                    free_clip_id(&project.audio_clips).filter(|_| next_step <= MAX_CLIP_START_STEP)
                {
                    command = Some(EditCommand::AddAudioClip {
                        clip: AudioClip {
                            id,
                            start_step: next_step,
                            ..clip.clone()
                        },
                    });
                }
            }
            if let Some(clip) = selected {
                let mut percent = self
                    .playlist
                    .stretch_draft
                    .filter(|(id, _)| *id == clip.id)
                    .map_or(clip.stretch * 100.0, |(_, percent)| percent);
                let stretch = ui
                    .add(
                        egui::DragValue::new(&mut percent)
                            .range(MIN_CLIP_STRETCH * 100.0..=MAX_CLIP_STRETCH * 100.0)
                            .speed(1.0)
                            .suffix("%"),
                    )
                    .on_hover_text("Clip duration relative to its source. Changes pitch.");
                if stretch.dragged() {
                    self.playlist.stretch_draft = Some((clip.id, percent));
                } else if stretch.drag_stopped() || stretch.changed() {
                    self.playlist.stretch_draft = None;
                    command = Some(EditCommand::SetAudioClipStretch {
                        clip_id: clip.id,
                        stretch: percent / 100.0,
                    });
                }
                let mut gain_db = self
                    .playlist
                    .gain_draft
                    .filter(|(id, _)| *id == clip.id)
                    .map_or(clip.region.gain_db, |(_, gain_db)| gain_db);
                let gain = ui
                    .push_id(("clip-gain", clip.id), |ui| {
                        ui.add(
                            egui::DragValue::new(&mut gain_db)
                                .range(MIN_CLIP_GAIN_DB..=MAX_CLIP_GAIN_DB)
                                .speed(0.25)
                                .max_decimals(2)
                                .update_while_editing(false)
                                .prefix("Gain ")
                                .suffix(" dB"),
                        )
                    })
                    .inner
                    .on_hover_text("Volume of the selected clip. 0 dB leaves it unchanged.");
                if gain.dragged() {
                    self.playlist.gain_draft = Some((clip.id, gain_db));
                } else {
                    self.playlist.gain_draft = None;
                    if gain_db != clip.region.gain_db {
                        command = Some(EditCommand::SetAudioClipGain {
                            clip_id: clip.id,
                            gain_db,
                        });
                    }
                }
            } else {
                self.playlist.gain_draft = None;
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.playlist.trim_edges, "Trim edges")
                .on_hover_text(
                    "Drag either edge to trim the source. Turn off to stretch the right edge.",
                )
                .clicked()
            {
                self.playlist.trim_edges = !self.playlist.trim_edges;
                self.playlist.split_mode = false;
            }
            if ui
                .add_enabled(
                    new_clip_id.is_some(),
                    egui::Button::new("Split").selected(self.playlist.split_mode),
                )
                .on_hover_text("Click a clip to split it on the step grid.")
                .clicked()
            {
                self.playlist.split_mode = !self.playlist.split_mode;
            }
            ui.add_enabled_ui(selected.is_some(), |ui| {
                ui.menu_button("Fades", |ui| {
                    if let Some(clip) = selected {
                        if let Some(edit) = fade_menu(ui, clip) {
                            command = Some(edit);
                        }
                    }
                });
            });
            if self.playlist.loop_range.is_some() {
                clear_loop = ui.button("Clear loop").clicked();
            } else {
                ui.add(
                    egui::Label::new(RichText::new("Drag ruler to loop").color(MUTED))
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            }
            ui.separator();
            ui.add(
                egui::Slider::new(&mut self.playlist.pixels_per_step, 3.0..=24.0)
                    .text("Zoom")
                    .show_value(false),
            );
            if let Some(path) = &self.playlist.source {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let name = widgets::fit_label(ui, &name, FontId::proportional(12.0), 155.0);
                ui.label(format!("Place {name}"));
                if ui.button("Cancel").clicked() {
                    self.playlist.source = None;
                }
            } else if project.audio_clips.is_empty() {
                ui.label(RichText::new("Drop audio on a lane").color(MUTED));
            }
        });

        let bpm = project.bpm;
        let steps_per_second = bpm / 15.0;
        let max_steps = MAX_CLIP_START_STEP + 1;
        let clip_end = project
            .audio_clips
            .iter()
            .map(|clip| {
                clip.start_step
                    .saturating_add((clip.playback_seconds() * steps_per_second).ceil() as usize)
            })
            .max()
            .unwrap_or(0);
        let pattern_end = project.pattern_bar_count().saturating_mul(STEPS);
        let step_count = pattern_end
            .saturating_add(STEPS)
            .max(clip_end.saturating_add(STEPS))
            .max(16 * STEPS)
            .min(max_steps);
        let pixels_per_step = self.playlist.pixels_per_step;
        let mut import = None;
        let mut seek = None;
        let mut loop_selection = None;
        let width = ui.available_width();
        let spacing = ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                vec2(72.0, header + lanes as f32 * LANE_HEIGHT),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let (label, _) = ui.allocate_exact_size(
                        vec2(72.0, header + lanes as f32 * LANE_HEIGHT),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(label, 0, PANEL);
                    let names = (1..=pattern_lanes).map(|lane| {
                        if timeline.is_some() {
                            format!("Pattern {lane}")
                        } else {
                            "Patterns".to_owned()
                        }
                    });
                    for (row, name) in names
                        .chain((1..=lanes).map(|lane| format!("Audio {lane}")))
                        .enumerate()
                    {
                        let y = if row < pattern_lanes {
                            RULER_HEIGHT + (row as f32 + 0.5) * PATTERN_HEIGHT
                        } else {
                            header + ((row - pattern_lanes) as f32 + 0.5) * LANE_HEIGHT
                        };
                        ui.painter().text(
                            label.left_top() + vec2(8.0, y),
                            Align2::LEFT_CENTER,
                            name,
                            FontId::monospace(11.0),
                            MUTED,
                        );
                    }
                },
            );
            ui.allocate_ui(vec2((width - 72.0 - spacing).max(0.0), 0.0), |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("playlist-timeline")
                    .max_width(ui.available_width())
                    .show(ui, |ui| {
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(
                                step_count as f32 * pixels_per_step,
                                header + lanes as f32 * LANE_HEIGHT,
                            ),
                            Sense::click(),
                        );
                        let grid = Grid {
                            rect,
                            lanes,
                            pattern_lanes,
                            pixels_per_step,
                        };
                        let visible = ui.clip_rect().intersect(rect);
                        draw_grid(ui, grid, visible, project);
                        let pointer = ui.input(|input| input.pointer.interact_pos());
                        if let Some(timeline) = timeline {
                            if let Some(edit) = self.playlist.draw_pattern_clips(
                                ui,
                                grid,
                                visible,
                                project,
                                timeline,
                                &rack_source,
                            ) {
                                command = Some(edit);
                            }
                        }
                        let audio_area = visible.intersect(Rect::from_min_max(
                            pos2(rect.left(), grid.lane_y(0)),
                            rect.max,
                        ));
                        for clip in &project.audio_clips {
                            if let Some(edit) = self.playlist.clip_widget(
                                ui,
                                grid,
                                audio_area,
                                clip,
                                steps_per_second,
                                new_clip_id,
                            ) {
                                command = Some(edit);
                            }
                        }
                        let playback = self.playback.as_ref().filter(|_| self.arrangement_mode);
                        let last_step = playback.map_or_else(
                            || clip_end.min(max_steps).max(pattern_end).div_ceil(STEPS) * STEPS - 1,
                            |playback| playback.step_count() - 1,
                        );
                        let ruler = Rect::from_min_max(
                            rect.min,
                            pos2(rect.right(), rect.top() + RULER_HEIGHT),
                        );
                        let ruler_response =
                            ui.interact(ruler, ui.id().with("loop-ruler"), Sense::click_and_drag());
                        if let Some(p) = pointer.filter(|p| {
                            ruler_response.clicked()
                                || (timeline.is_none()
                                    && response.clicked()
                                    && p.y < grid.lane_y(0))
                        }) {
                            seek = Some(grid.position(p, 0.0).1.min(last_step));
                        }
                        if ruler_response.drag_started() {
                            self.playlist.ruler_start =
                                ui.input(|input| input.pointer.press_origin());
                        }
                        let drag_range = pointer
                            .zip(self.playlist.ruler_start)
                            .filter(|_| ruler_response.dragged() || ruler_response.drag_stopped())
                            .and_then(|(p, origin)| {
                                loop_selection_at(grid, origin, p, last_step + 1)
                            });
                        if ruler_response.drag_stopped() {
                            self.playlist.ruler_start = None;
                            loop_selection = drag_range;
                        }
                        if let Some(range) = drag_range.or(self.playlist.loop_range) {
                            let strip = Rect::from_min_max(
                                pos2(grid.x(range.start as f32), ruler.top()),
                                pos2(grid.x(range.end as f32), rect.bottom()),
                            );
                            ui.painter()
                                .rect_filled(strip, 0, ACCENT.gamma_multiply(0.17));
                            ui.painter().hline(
                                strip.x_range(),
                                ruler.bottom() - 1.0,
                                Stroke::new(2.0_f32, ACCENT),
                            );
                        }
                        let step = playback.map_or_else(
                            || self.playlist.cursor_step.min(last_step) as f32,
                            |p| p.position_steps().rem_euclid(p.step_count() as f32),
                        );
                        let x = grid.x(step);
                        ui.painter().line_segment(
                            [pos2(x, rect.top()), pos2(x, rect.bottom())],
                            Stroke::new(1.0_f32, ACCENT),
                        );
                        if let Some(p) = pointer.filter(|p| {
                            allow_drop
                                && audio_area.contains(*p)
                                && ui.ctx().layer_id_at(*p) == Some(ui.layer_id())
                        }) {
                            let dropped = ui.input(|input| {
                                input.raw.dropped_files.first().and_then(|f| f.path.clone())
                            });
                            let path = dropped
                                .or_else(|| {
                                    response
                                        .dnd_release_payload::<PathBuf>()
                                        .map(|path| (*path).clone())
                                })
                                .or_else(|| {
                                    response
                                        .clicked()
                                        .then(|| self.playlist.source.clone())
                                        .flatten()
                                });
                            if let Some(path) = path {
                                let (lane, step) = grid.position(p, 0.0);
                                import = Some((path, lane, step));
                            }
                        }
                    });
            });
        });
        if let Some(command) = command {
            let new_clip = match &command {
                EditCommand::AddAudioClip { clip } => Some(clip.id),
                _ => None,
            };
            let new_pattern_clip = match &command {
                EditCommand::AddPatternClip { clip } => Some(clip.id),
                _ => None,
            };
            let edited_patterns = matches!(
                command,
                EditCommand::AddPatternClip { .. }
                    | EditCommand::MovePatternClip { .. }
                    | EditCommand::RemovePatternClip { .. }
            );
            if self.edit(&[command]) {
                if edited_patterns {
                    self.select_play_target(true);
                }
                if let Some(id) = new_clip {
                    self.playlist.selected = Some(id);
                    self.playlist.selected_pattern_clip = None;
                }
                if let Some(id) = new_pattern_clip {
                    self.playlist.selected_pattern_clip = Some(id);
                    self.playlist.selected = None;
                    self.playlist.placing_pattern = false;
                }
            }
        }
        if let Some((path, lane, step)) = import {
            self.import_clip(&path, lane, step);
        }
        if clear_loop || loop_selection.is_some() {
            self.set_playlist_loop(loop_selection);
        } else if let Some(step) = seek {
            self.seek_playlist(step);
        }
    }

    pub(super) fn seek_playlist(&mut self, step: usize) {
        self.select_play_target(true);
        self.playlist.cursor_step = step;
        if self
            .playlist
            .loop_range
            .is_some_and(|range| !range.contains(step))
        {
            self.set_playlist_loop(None);
        } else {
            self.send(PlaybackCommand::SeekStep(step));
        }
    }

    fn set_playlist_loop(&mut self, range: Option<LoopRange>) {
        self.select_play_target(true);
        if self.playlist.loop_range == range {
            return;
        }
        self.playlist.loop_range = range;
        if let Some(range) = range {
            self.playlist.cursor_step = range.start;
        }
        if let Some(playback) = &self.playback {
            let step = self.playlist.cursor_step.min(playback.step_count() - 1);
            self.send(PlaybackCommand::SetLoop { range, step });
        }
    }
}

impl PlaylistView {
    fn clip_widget(
        &mut self,
        ui: &egui::Ui,
        grid: Grid,
        audio_area: Rect,
        clip: &AudioClip,
        steps_per_second: f64,
        new_clip_id: Option<u64>,
    ) -> Option<EditCommand> {
        let source_in = clip.region.source_in;
        let source_end = clip.source_end();
        let source_steps = (source_end - source_in) * steps_per_second;
        let length = |start: usize, play_steps: f64| {
            play_steps.min((MAX_CLIP_START_STEP + 1 - start) as f64) as f32
        };
        let tile = grid.tile(
            clip.lane,
            clip.start_step,
            length(clip.start_step, source_steps * clip.stretch),
        );
        if !tile.intersects(audio_area) && !self.drag.as_ref().is_some_and(|d| d.id == clip.id) {
            return None;
        }
        let response = ui.interact(
            tile,
            ui.id().with(("audio-clip", clip.id)),
            Sense::click_and_drag(),
        );
        let drag_kind = |x| {
            if tile.width() < 24.0 || self.split_mode {
                DragKind::Move
            } else if self.trim_edges && x <= tile.left() + 9.0 {
                DragKind::TrimStart
            } else if x >= tile.right() - 9.0 {
                if self.trim_edges {
                    DragKind::TrimEnd
                } else {
                    DragKind::Stretch
                }
            } else {
                DragKind::Move
            }
        };
        if response.clicked() || response.drag_started() {
            self.selected = Some(clip.id);
            self.selected_pattern_clip = None;
        }
        let split_step = self
            .split_mode
            .then(|| {
                let p = response.interact_pointer_pos()?;
                let step = grid.position(p, 0.0).1;
                let offset = step.checked_sub(clip.start_step)?;
                (offset > 0 && (offset as f64) < source_steps * clip.stretch).then_some(step)
            })
            .flatten();
        if response.clicked() {
            if let Some((step, new_clip_id)) = split_step.zip(new_clip_id) {
                self.split_mode = false;
                return Some(EditCommand::SplitAudioClip {
                    clip_id: clip.id,
                    new_clip_id,
                    step,
                });
            }
        }
        if let Some(origin) = ui
            .input(|input| input.pointer.press_origin())
            .filter(|_| response.drag_started() && !self.split_mode)
        {
            let kind = drag_kind(origin.x);
            let edge = match kind {
                DragKind::Stretch | DragKind::TrimEnd => tile.right(),
                _ => tile.left(),
            };
            self.drag = Some(ClipDrag {
                id: clip.id,
                kind,
                grab_x: origin.x - edge,
            });
        }
        if self.split_mode && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        } else if response
            .hover_pos()
            .is_some_and(|pos| drag_kind(pos.x) != DragKind::Move)
            || self
                .drag
                .as_ref()
                .is_some_and(|d| d.id == clip.id && d.kind != DragKind::Move)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let candidate = self
            .drag
            .as_ref()
            .filter(|d| d.id == clip.id)
            .and_then(|drag| {
                let pointer = response
                    .interact_pointer_pos()
                    .filter(|p| audio_area.contains(*p))?;
                let length_steps =
                    f64::from((pointer.x - drag.grab_x - tile.left()) / grid.pixels_per_step);
                let seconds_per_step = 1.0 / (steps_per_second * clip.stretch);
                let min_length = (source_end - source_in).min(0.001);
                match drag.kind {
                    DragKind::Move => {
                        let (lane, start_step) = grid.position(pointer, drag.grab_x);
                        Some(EditCommand::MoveAudioClip {
                            clip_id: clip.id,
                            lane,
                            start_step,
                        })
                    }
                    DragKind::Stretch => Some(EditCommand::SetAudioClipStretch {
                        clip_id: clip.id,
                        stretch: (length_steps / source_steps)
                            .clamp(MIN_CLIP_STRETCH, MAX_CLIP_STRETCH),
                    }),
                    DragKind::TrimEnd => {
                        let end = (source_in + length_steps * seconds_per_step).clamp(
                            (source_in + min_length).min(clip.duration_seconds),
                            clip.duration_seconds,
                        );
                        Some(EditCommand::TrimAudioClip {
                            clip_id: clip.id,
                            start_step: clip.start_step,
                            source_in,
                            source_out: (end < clip.duration_seconds).then_some(end),
                        })
                    }
                    DragKind::TrimStart => {
                        let (min_step, max_step) = (
                            clip.start_step
                                .saturating_sub((source_in / seconds_per_step).floor() as usize),
                            clip.start_step
                                .saturating_add(
                                    ((source_end - source_in - min_length) / seconds_per_step)
                                        .floor() as usize,
                                )
                                .min(MAX_CLIP_START_STEP),
                        );
                        let (_, start_step) = grid.position(pointer, drag.grab_x);
                        let start_step = start_step.clamp(min_step, max_step);
                        let offset = start_step as f64 - clip.start_step as f64;
                        Some(EditCommand::TrimAudioClip {
                            clip_id: clip.id,
                            start_step,
                            source_in: (source_in + offset * seconds_per_step).max(0.0),
                            source_out: clip.region.source_out,
                        })
                    }
                }
            });
        let (lane, start_step, stretch, first, last) = match candidate.as_ref() {
            Some(EditCommand::MoveAudioClip {
                lane, start_step, ..
            }) => (*lane, *start_step, clip.stretch, source_in, source_end),
            Some(EditCommand::SetAudioClipStretch { stretch, .. }) => {
                (clip.lane, clip.start_step, *stretch, source_in, source_end)
            }
            Some(EditCommand::TrimAudioClip {
                start_step,
                source_in,
                source_out,
                ..
            }) => (
                clip.lane,
                *start_step,
                clip.stretch,
                *source_in,
                source_out.unwrap_or(clip.duration_seconds),
            ),
            _ => (
                clip.lane,
                clip.start_step,
                clip.stretch,
                source_in,
                source_end,
            ),
        };
        let playback_seconds = (last - first) * stretch;
        let destination = grid.tile(
            lane,
            start_step,
            length(start_step, playback_seconds * steps_per_second),
        );
        let name = clip
            .sample
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let preview = self.waveforms.get(&clip.sample);
        draw_clip(
            ui,
            destination,
            &name,
            lane,
            self.selected == Some(clip.id),
            preview,
            (first / clip.duration_seconds, last / clip.duration_seconds),
        );
        if self.trim_edges && destination.width() >= 24.0 {
            let edge = destination.left_center() + vec2(4.0, 0.0);
            ui.painter().line_segment(
                [edge - vec2(0.0, 7.0), edge + vec2(0.0, 7.0)],
                Stroke::new(1.0_f32, MUTED),
            );
        }
        if let Some(step) = split_step.filter(|_| response.hovered()) {
            ui.painter().vline(
                grid.x(step as f32),
                tile.y_range(),
                Stroke::new(1.0_f32, ACCENT),
            );
        }
        let stopped = response.drag_stopped();
        let help = if matches!(preview, Some(Preview::Unavailable)) {
            " · Media unavailable"
        } else {
            ""
        };
        response.on_hover_text(format!("{} · {:.2} s{help}", name, playback_seconds));
        if stopped {
            self.drag = None;
            return candidate;
        }
        None
    }
}

fn loop_selection_at(
    grid: Grid,
    origin: egui::Pos2,
    pointer: egui::Pos2,
    end: usize,
) -> Option<LoopRange> {
    let step = |x: f32| (((x - grid.rect.left()) / grid.pixels_per_step).round() as usize).min(end);
    let a = step(origin.x);
    let b = step(pointer.x);
    (a != b).then_some(LoopRange {
        start: a.min(b),
        end: a.max(b),
    })
}

fn fade_menu(ui: &mut egui::Ui, clip: &AudioClip) -> Option<EditCommand> {
    let mut fade_in = clip.region.fade_in;
    let mut fade_out = clip.region.fade_out;
    for (label, value) in [("Fade in", &mut fade_in), ("Fade out", &mut fade_out)] {
        ui.menu_button(label, |ui| {
            for ms in [0, 5, 10, 25, 50, 100, 250] {
                let seconds = f64::from(ms) / 1000.0;
                if ui
                    .selectable_label(*value == seconds, format!("{ms} ms"))
                    .clicked()
                {
                    *value = seconds;
                    ui.close();
                }
            }
        });
    }
    (fade_in != clip.region.fade_in || fade_out != clip.region.fade_out).then_some(
        EditCommand::SetAudioClipFades {
            clip_id: clip.id,
            fade_in,
            fade_out,
        },
    )
}

fn free_clip_id(clips: &[AudioClip]) -> Option<u64> {
    (1..=clips.len() as u64 + 1).find(|id| clips.iter().all(|clip| clip.id != *id))
}

fn draw_grid(ui: &egui::Ui, grid: Grid, visible: Rect, project: &oxide_core::Project) {
    let painter = ui.painter();
    let rect = grid.rect;
    painter.rect_filled(rect, 0, BACK);
    for lane in 0..grid.pattern_lanes {
        let y = grid.pattern_y(lane);
        let row = Rect::from_min_max(pos2(rect.left(), y), pos2(rect.right(), y + PATTERN_HEIGHT));
        painter.rect_filled(row, 0, if lane % 2 == 0 { WELL } else { BACK });
        painter.hline(row.x_range(), y, Stroke::new(1.0_f32, EDGE));
    }
    for lane in 0..grid.lanes {
        let y = grid.lane_y(lane);
        let row = Rect::from_min_max(pos2(rect.left(), y), pos2(rect.right(), y + LANE_HEIGHT));
        painter.rect_filled(row, 0, if lane % 2 == 0 { WELL } else { BACK });
        painter.hline(row.x_range(), y, Stroke::new(1.0_f32, EDGE));
    }
    let first_beat = (((visible.left() - rect.left()) / grid.pixels_per_step) as usize) / 4;
    let end_beat = (((visible.right() - rect.left()) / grid.pixels_per_step) as usize) / 4;
    for beat in first_beat..=end_beat {
        let x = grid.x((beat * 4) as f32);
        let bar_line = beat % 4 == 0;
        painter.vline(
            x,
            rect.y_range(),
            Stroke::new(1.0_f32, if bar_line { EDGE } else { PANEL }),
        );
        if !bar_line {
            continue;
        }
        let bar = beat / 4;
        painter.text(
            pos2(x + 5.0, rect.top() + RULER_HEIGHT * 0.5),
            Align2::LEFT_CENTER,
            bar + 1,
            FontId::monospace(11.0),
            MUTED,
        );
        if project.pattern_timeline.is_some() {
            continue;
        }
        let empty = project.arrangement.is_empty() && bar == 0;
        let name = match project.arrangement.get(bar) {
            Some(ArrangementBar::Pattern { pattern_id }) => project
                .patterns
                .iter()
                .find(|pattern| pattern.id == *pattern_id)
                .map(|p| p.name.as_str()),
            Some(ArrangementBar::Main {}) => Some("Main"),
            Some(ArrangementBar::Variation { .. }) => Some("Variation"),
            None if empty => Some("Main"),
            _ => None,
        };
        if let Some(name) = name {
            let tile = Rect::from_min_size(
                pos2(x + 1.0, rect.top() + RULER_HEIGHT + 2.0),
                vec2(
                    grid.pixels_per_step * STEPS as f32 - 2.0,
                    PATTERN_HEIGHT - 4.0,
                ),
            );
            painter.rect_filled(tile, 3, PANEL);
            let font = FontId::proportional(11.0);
            let label = widgets::fit_label(ui, name, font.clone(), (tile.width() - 10.0).max(0.0));
            painter.text(
                tile.left_center() + vec2(5.0, 0.0),
                Align2::LEFT_CENTER,
                label,
                font,
                MUTED,
            );
        }
    }
}

fn draw_clip(
    ui: &egui::Ui,
    rect: Rect,
    name: &str,
    lane: usize,
    selected: bool,
    preview: Option<&Preview>,
    source_fraction: (f64, f64),
) {
    let color = if matches!(preview, Some(Preview::Unavailable)) {
        COPPER
    } else {
        TRACK[lane % TRACK.len()]
    };
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(
        rect,
        3,
        if selected {
            color.gamma_multiply(0.5)
        } else {
            color.gamma_multiply(0.3)
        },
    );
    painter.rect_stroke(
        rect,
        3,
        Stroke::new(1.0_f32, if selected { TEXT } else { color }),
        StrokeKind::Inside,
    );
    if rect.width() >= 24.0 {
        let edge = rect.right_center() - vec2(4.0, 0.0);
        painter.line_segment(
            [edge - vec2(0.0, 7.0), edge + vec2(0.0, 7.0)],
            Stroke::new(1.0_f32, color),
        );
    }
    if let Some(Preview::Ready(peaks)) = preview.filter(|_| rect.width() >= 20.0) {
        let first = (source_fraction.0 * peaks.len() as f64) as usize;
        let last = (source_fraction.1 * peaks.len() as f64).ceil() as usize;
        let peaks = &peaks[first.min(peaks.len())..last.min(peaks.len())];
        let area = rect.shrink2(vec2(4.0, 1.0));
        let mid = area.bottom() - 12.0;
        let spacing = area.width() / peaks.len() as f32;
        for (index, &(low, high)) in peaks.iter().enumerate() {
            let x = area.left() + (index as f32 + 0.5) * spacing;
            if x >= ui.clip_rect().left() && x <= ui.clip_rect().right() {
                painter.vline(
                    x,
                    (mid - high * 10.0 - 0.5)..=(mid - low * 10.0 + 0.5),
                    Stroke::new(1.0_f32, color.gamma_multiply(0.8)),
                );
            }
        }
    }
    if rect.width() >= 18.0 {
        let font = FontId::proportional(12.0);
        let name = widgets::fit_label(ui, name, font.clone(), rect.width() - 16.0);
        painter.text(
            rect.left_top() + vec2(6.0, 11.0),
            Align2::LEFT_CENTER,
            name,
            font,
            TEXT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_body_and_edge_issues_one_edit_each() {
        let ctx = egui::Context::default();
        let mut view = PlaylistView::default();
        let grid = Grid {
            rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 300.0)),
            lanes: 4,
            pattern_lanes: 1,
            pixels_per_step: 10.0,
        };
        let clip = AudioClip {
            id: 5,
            sample: "test.wav".into(),
            lane: 0,
            start_step: 2,
            duration_seconds: 1.0,
            stretch: 1.0,
            region: Default::default(),
        };
        let mut frame = |events: Vec<egui::Event>| {
            let mut edit = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(grid.rect),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edit = view.clip_widget(ui, grid, grid.rect, &clip, 8.0, Some(6));
                    });
                },
            );
            edit
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let body = pos2(40.0, grid.lane_y(0) + 18.0);
        let destination = body + vec2(30.0, LANE_HEIGHT * 2.0);
        assert!(frame(vec![egui::Event::PointerMoved(body)]).is_none());
        assert!(frame(vec![button(body, true)]).is_none());
        assert!(frame(vec![egui::Event::PointerMoved(destination)]).is_none());
        assert!(matches!(
            frame(vec![button(destination, false)]),
            Some(EditCommand::MoveAudioClip {
                clip_id: 5,
                lane: 2,
                start_step: 5
            })
        ));

        let edge = pos2(98.0, grid.lane_y(0) + 18.0);
        let extended = edge + vec2(80.0, 0.0);
        assert!(frame(vec![egui::Event::PointerMoved(edge)]).is_none());
        assert!(frame(vec![button(edge, true)]).is_none());
        assert!(frame(vec![egui::Event::PointerMoved(extended)]).is_none());
        match frame(vec![button(extended, false)]) {
            Some(EditCommand::SetAudioClipStretch {
                clip_id: 5,
                stretch,
            }) => {
                assert_eq!(stretch, 2.0);
            }
            other => panic!("Unexpected edge drag result: {other:?}"),
        }
    }
}
