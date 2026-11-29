//! The Playlist displays audio at its source length on the project's step grid.
use super::{
    clip_preview::{Preview, Waveforms},
    *,
};
use oxide_audio::playlist::MAX_PLAYLIST_SAMPLES;
use oxide_core::project::{
    AudioClip, MAX_AUDIO_CLIPS, MAX_AUDIO_LANES, MAX_CLIP_START_STEP, MAX_CLIP_STRETCH,
    MIN_CLIP_STRETCH,
};

const LANE_HEIGHT: f32 = 49.0;
const RULER_HEIGHT: f32 = 25.0;
const PATTERN_HEIGHT: f32 = 31.0;
const HEADER: f32 = RULER_HEIGHT + PATTERN_HEIGHT;

pub(super) struct PlaylistView {
    pixels_per_step: f32,
    pub source: Option<PathBuf>,
    pub cursor_step: usize,
    waveforms: Waveforms,
    selected: Option<u64>,
    drag: Option<ClipDrag>,
    stretch_draft: Option<(u64, f64)>,
}

impl Default for PlaylistView {
    fn default() -> Self {
        Self {
            pixels_per_step: 8.0,
            source: None,
            cursor_step: 0,
            waveforms: Waveforms::default(),
            selected: None,
            drag: None,
            stretch_draft: None,
        }
    }
}

struct ClipDrag {
    id: u64,
    grab_x: f32,
    stretch: bool,
}

#[derive(Clone, Copy)]
struct Grid {
    rect: Rect,
    lanes: usize,
    pixels_per_step: f32,
}

impl Grid {
    fn x(self, step: f32) -> f32 {
        self.rect.left() + step * self.pixels_per_step
    }

    fn lane_y(self, lane: usize) -> f32 {
        self.rect.top() + HEADER + lane as f32 * LANE_HEIGHT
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
                })
            });
        match result {
            Ok(clip) => {
                if self.edit(&[EditCommand::AddAudioClip { clip }]) {
                    self.playlist.selected = Some(id);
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
                let next_step = clip.start_step.saturating_add(
                    (clip.duration_seconds * clip.stretch * project.bpm / 15.0).ceil() as usize,
                );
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
                clip.start_step.saturating_add(
                    (clip.duration_seconds * clip.stretch * steps_per_second).ceil() as usize,
                )
            })
            .max()
            .unwrap_or(0);
        let step_count = project
            .arrangement
            .len()
            .saturating_mul(STEPS)
            .max(clip_end.saturating_add(STEPS))
            .max(16 * STEPS)
            .min(max_steps);
        let pixels_per_step = self.playlist.pixels_per_step;
        let mut import = None;
        let mut seek = None;
        let width = ui.available_width();
        let spacing = ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                vec2(72.0, HEADER + lanes as f32 * LANE_HEIGHT),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let (label, _) = ui.allocate_exact_size(
                        vec2(72.0, HEADER + lanes as f32 * LANE_HEIGHT),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(label, 0, PANEL);
                    for (row, name) in std::iter::once("Patterns".to_owned())
                        .chain((1..=lanes).map(|lane| format!("Audio {lane}")))
                        .enumerate()
                    {
                        let y = if row == 0 {
                            RULER_HEIGHT + PATTERN_HEIGHT / 2.0
                        } else {
                            HEADER + (row as f32 - 0.5) * LANE_HEIGHT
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
                                HEADER + lanes as f32 * LANE_HEIGHT,
                            ),
                            Sense::click(),
                        );
                        let grid = Grid {
                            rect,
                            lanes,
                            pixels_per_step,
                        };
                        let visible = ui.clip_rect().intersect(rect);
                        draw_grid(ui, grid, visible, project);
                        let pointer = ui.input(|input| input.pointer.interact_pos());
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
                            ) {
                                command = Some(edit);
                            }
                        }
                        let playback = self.playback.as_ref().filter(|_| self.arrangement_mode);
                        let last_step = playback.map_or_else(
                            || {
                                clip_end
                                    .min(max_steps)
                                    .max(project.arrangement.len() * STEPS)
                                    .max(STEPS)
                                    .div_ceil(STEPS)
                                    * STEPS
                                    - 1
                            },
                            |playback| playback.step_count() - 1,
                        );
                        if let Some(p) =
                            pointer.filter(|p| response.clicked() && p.y < grid.lane_y(0))
                        {
                            let (_, step) = grid.position(p, 0.0);
                            seek = Some(step.min(last_step));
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
            if self.edit(&[command]) && new_clip.is_some() {
                self.playlist.selected = new_clip;
            }
        }
        if let Some((path, lane, step)) = import {
            self.import_clip(&path, lane, step);
        }
        if let Some(step) = seek {
            self.select_play_target(true);
            self.playlist.cursor_step = step;
            self.send(PlaybackCommand::SeekStep(step));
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
    ) -> Option<EditCommand> {
        let source_steps = clip.duration_seconds * steps_per_second;
        let length = |start: usize, stretch: f64| {
            (source_steps * stretch).min((MAX_CLIP_START_STEP + 1 - start) as f64) as f32
        };
        let tile = grid.tile(
            clip.lane,
            clip.start_step,
            length(clip.start_step, clip.stretch),
        );
        if !tile.intersects(audio_area) && !self.drag.as_ref().is_some_and(|d| d.id == clip.id) {
            return None;
        }
        let response = ui.interact(
            tile,
            ui.id().with(("audio-clip", clip.id)),
            Sense::click_and_drag(),
        );
        let can_grab_edge = |x| tile.width() >= 24.0 && x >= tile.right() - 9.0;
        if response.clicked() || response.drag_started() {
            self.selected = Some(clip.id);
        }
        if let Some(origin) = ui
            .input(|input| input.pointer.press_origin())
            .filter(|_| response.drag_started())
        {
            let stretch = can_grab_edge(origin.x);
            self.drag = Some(ClipDrag {
                id: clip.id,
                stretch,
                grab_x: origin.x - if stretch { tile.right() } else { tile.left() },
            });
        }
        if response.hover_pos().is_some_and(|pos| can_grab_edge(pos.x))
            || self
                .drag
                .as_ref()
                .is_some_and(|d| d.id == clip.id && d.stretch)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let candidate = self
            .drag
            .as_ref()
            .filter(|d| d.id == clip.id)
            .and_then(|drag| {
                let pointer = response.interact_pointer_pos()?;
                if !audio_area.contains(pointer) {
                    return None;
                }
                if drag.stretch {
                    let end =
                        f64::from((pointer.x - drag.grab_x - tile.left()) / grid.pixels_per_step);
                    let stretch =
                        (end.max(0.0) / source_steps).clamp(MIN_CLIP_STRETCH, MAX_CLIP_STRETCH);
                    Some(EditCommand::SetAudioClipStretch {
                        clip_id: clip.id,
                        stretch,
                    })
                } else {
                    let (lane, start_step) = grid.position(pointer, drag.grab_x);
                    Some(EditCommand::MoveAudioClip {
                        clip_id: clip.id,
                        lane,
                        start_step,
                    })
                }
            });
        let (lane, start_step, stretch) = match candidate.as_ref() {
            Some(EditCommand::MoveAudioClip {
                lane, start_step, ..
            }) => (*lane, *start_step, clip.stretch),
            Some(EditCommand::SetAudioClipStretch { stretch, .. }) => {
                (clip.lane, clip.start_step, *stretch)
            }
            _ => (clip.lane, clip.start_step, clip.stretch),
        };
        let destination = grid.tile(lane, start_step, length(start_step, stretch));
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
        );
        let stopped = response.drag_stopped();
        let help = if matches!(preview, Some(Preview::Unavailable)) {
            " · Media unavailable"
        } else {
            ""
        };
        response.on_hover_text(format!(
            "{} · {:.2} s{help}",
            name,
            clip.duration_seconds * stretch
        ));
        if stopped {
            self.drag = None;
            return candidate;
        }
        None
    }
}

fn free_clip_id(clips: &[AudioClip]) -> Option<u64> {
    (1..=clips.len() as u64 + 1).find(|id| clips.iter().all(|clip| clip.id != *id))
}

fn draw_grid(ui: &egui::Ui, grid: Grid, visible: Rect, project: &oxide_core::Project) {
    let painter = ui.painter();
    let rect = grid.rect;
    painter.rect_filled(rect, 0, BACK);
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
            pixels_per_step: 10.0,
        };
        let clip = AudioClip {
            id: 5,
            sample: "test.wav".into(),
            lane: 0,
            start_step: 2,
            duration_seconds: 1.0,
            stretch: 1.0,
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
                        edit = view.clip_widget(ui, grid, grid.rect, &clip, 8.0);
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
