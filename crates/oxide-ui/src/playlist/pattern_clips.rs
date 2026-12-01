use super::*;
use egui::Color32;
use oxide_core::Project;

impl PlaylistView {
    pub(super) fn pattern_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        timeline: &PatternTimeline,
        rack_name: &str,
    ) -> Option<EditCommand> {
        if (self.placing_pattern || self.pattern_drag.is_some())
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.placing_pattern = false;
            self.pattern_drag = None;
        }
        let selected = timeline
            .clips
            .iter()
            .find(|clip| Some(clip.id) == self.selected_pattern_clip);
        let mut edit = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Pattern clips").strong());
            let name = widgets::fit_label(ui, rack_name, FontId::proportional(13.0), 140.0);
            if ui
                .selectable_label(self.placing_pattern, format!("Place {name}"))
                .on_hover_text(
                    "Choose a pattern in the Rack, then click a free spot on a pattern lane.",
                )
                .clicked()
            {
                self.placing_pattern = !self.placing_pattern;
            }
            let duplicate = selected
                .filter(|clip| timeline.can_place(clip.lane, clip.start_step + STEPS, None));
            if ui
                .add_enabled(duplicate.is_some(), egui::Button::new("Duplicate"))
                .on_hover_text("Place a copy immediately after the selection.")
                .clicked()
            {
                if let Some(clip) = duplicate {
                    edit = Some(EditCommand::AddPatternClip {
                        clip: PatternClip {
                            id: next_clip_id(timeline),
                            start_step: clip.start_step + STEPS,
                            ..clip.clone()
                        },
                    });
                }
            }
            if ui
                .add_enabled(selected.is_some(), egui::Button::new("Remove clip"))
                .clicked()
            {
                if let Some(clip) = selected {
                    edit = Some(EditCommand::RemovePatternClip { clip_id: clip.id });
                }
            }
        });
        edit
    }

    pub(super) fn draw_pattern_clips(
        &mut self,
        ui: &mut egui::Ui,
        grid: Grid,
        visible: Rect,
        project: &Project,
        timeline: &PatternTimeline,
        rack_source: &ArrangementBar,
    ) -> Option<EditCommand> {
        let area = visible.intersect(Rect::from_min_max(
            pos2(grid.rect.left(), grid.pattern_y(0)),
            pos2(grid.rect.right(), grid.lane_y(0)),
        ));
        let placement = ui.interact(area, ui.id().with("place-pattern"), Sense::click());
        let mut stopped = false;
        for clip in &timeline.clips {
            let tile = pattern_tile(grid, clip.lane, clip.start_step);
            let dragging = self.pattern_drag.is_some_and(|(id, _)| id == clip.id);
            if !tile.intersects(area) && !dragging {
                continue;
            }
            let name = source_name(project, &clip.source);
            let response = ui
                .interact(
                    tile,
                    ui.id().with(("pattern-clip", clip.id)),
                    Sense::click_and_drag(),
                )
                .on_hover_text(name)
                .on_hover_cursor(egui::CursorIcon::Grab);
            if response.clicked() || response.drag_started() {
                self.selected_pattern_clip = Some(clip.id);
                self.selected = None;
                self.placing_pattern = false;
            }
            if let Some(origin) = ui
                .input(|input| input.pointer.press_origin())
                .filter(|_| response.drag_started())
            {
                self.pattern_drag = Some((clip.id, origin.x - grid.x(clip.start_step as f32)));
            }
            if self.pattern_drag.is_some_and(|(id, _)| id == clip.id) {
                stopped = response.drag_stopped();
            }
            paint_tile(
                ui,
                tile,
                name,
                if self.selected_pattern_clip == Some(clip.id) {
                    ACCENT
                } else {
                    MUTED
                },
                false,
            );
        }
        if let Some((id, grab_x)) = self.pattern_drag {
            let pointer = ui.input(|input| input.pointer.interact_pos());
            if stopped || !ui.input(|input| input.pointer.primary_down()) {
                self.pattern_drag = None;
            }
            if let Some((lane, step)) = pointer
                .filter(|p| area.contains(*p))
                .map(|p| position(grid, p, grab_x))
            {
                let valid = timeline.can_place(lane, step, Some(id));
                if let Some(clip) = timeline.clips.iter().find(|clip| clip.id == id) {
                    if (lane, step) != (clip.lane, clip.start_step) {
                        paint_tile(
                            ui,
                            pattern_tile(grid, lane, step),
                            source_name(project, &clip.source),
                            if valid { ACCENT } else { COPPER },
                            true,
                        );
                    }
                }
                if stopped && valid {
                    return Some(EditCommand::MovePatternClip {
                        clip_id: id,
                        lane,
                        start_step: step,
                    });
                }
            }
        } else if self.placing_pattern {
            let pointer = placement
                .hover_pos()
                .or_else(|| placement.interact_pointer_pos());
            if let Some(pointer) = pointer.filter(|p| area.contains(*p)) {
                let (lane, step) = position(grid, pointer, 0.0);
                let valid = timeline.can_place(lane, step, None);
                ui.ctx().set_cursor_icon(if valid {
                    egui::CursorIcon::Crosshair
                } else {
                    egui::CursorIcon::NotAllowed
                });
                paint_tile(
                    ui,
                    pattern_tile(grid, lane, step),
                    source_name(project, rack_source),
                    if valid { ACCENT } else { COPPER },
                    true,
                );
                if placement.clicked() && valid {
                    return Some(EditCommand::AddPatternClip {
                        clip: PatternClip {
                            id: next_clip_id(timeline),
                            lane,
                            start_step: step,
                            source: rack_source.clone(),
                        },
                    });
                }
            }
        }
        None
    }
}

fn position(grid: Grid, pointer: egui::Pos2, grab_x: f32) -> (usize, usize) {
    let lane = ((pointer.y - grid.pattern_y(0)) / PATTERN_HEIGHT) as usize;
    let step = ((pointer.x - grab_x - grid.rect.left()) / grid.pixels_per_step).round() as usize;
    (lane, step)
}

fn pattern_tile(grid: Grid, lane: usize, step: usize) -> Rect {
    Rect::from_min_size(
        pos2(grid.x(step as f32) + 1.0, grid.pattern_y(lane) + 2.0),
        vec2(
            grid.pixels_per_step * STEPS as f32 - 2.0,
            PATTERN_HEIGHT - 4.0,
        ),
    )
}

fn paint_tile(ui: &egui::Ui, tile: Rect, name: &str, ink: Color32, preview: bool) {
    let painter = ui.painter().with_clip_rect(tile);
    painter.rect_filled(
        tile,
        3,
        if preview {
            ink.gamma_multiply(0.24)
        } else {
            PANEL
        },
    );
    painter.rect_stroke(tile, 3, Stroke::new(1.0_f32, ink), StrokeKind::Inside);
    let font = FontId::proportional(11.0);
    let label = widgets::fit_label(ui, name, font.clone(), (tile.width() - 12.0).max(0.0));
    painter.text(
        tile.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        font,
        TEXT,
    );
}

pub(super) fn source_name<'a>(project: &'a Project, source: &ArrangementBar) -> &'a str {
    match source {
        ArrangementBar::Main {} => "Main",
        ArrangementBar::Pattern { pattern_id } => project
            .patterns
            .iter()
            .find(|pattern| pattern.id == *pattern_id)
            .map_or("Pattern", |pattern| pattern.name.as_str()),
        ArrangementBar::Variation { .. } => "Variation",
        ArrangementBar::Rest {} => "Rest",
    }
}

fn next_clip_id(timeline: &PatternTimeline) -> u64 {
    let ids: std::collections::HashSet<_> = timeline.clips.iter().map(|clip| clip.id).collect();
    (1..).find(|id| !ids.contains(id)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placing_and_dragging_pattern_clips_commit_on_release() {
        let ctx = egui::Context::default();
        let grid = Grid {
            rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0)),
            lanes: 1,
            pattern_lanes: PATTERN_LANES,
            pixels_per_step: 10.0,
        };
        let main = ArrangementBar::Main {};
        let timeline = PatternTimeline {
            min_bars: 1,
            clips: vec![PatternClip {
                id: 1,
                lane: 0,
                start_step: 0,
                source: main.clone(),
            }],
        };
        let project = Project::default();
        let mut view = PlaylistView {
            placing_pattern: true,
            ..Default::default()
        };
        let mut frame = |events| {
            let mut edit = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(grid.rect),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edit = view
                            .draw_pattern_clips(ui, grid, grid.rect, &project, &timeline, &main);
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
        let free = pos2(grid.x(3.0), grid.pattern_y(1) + 12.0);
        assert!(frame(vec![egui::Event::PointerMoved(free)]).is_none());
        assert!(frame(vec![button(free, true)]).is_none());
        assert!(matches!(
            frame(vec![button(free, false)]),
            Some(EditCommand::AddPatternClip {
                clip: PatternClip {
                    id: 2,
                    lane: 1,
                    start_step: 3,
                    ..
                }
            })
        ));

        let origin = pos2(grid.x(3.0), grid.pattern_y(0) + 12.0);
        let moved = origin + vec2(40.0, PATTERN_HEIGHT * 2.0);
        assert!(frame(vec![egui::Event::PointerMoved(origin)]).is_none());
        assert!(frame(vec![button(origin, true)]).is_none());
        assert!(frame(vec![egui::Event::PointerMoved(moved)]).is_none());
        assert!(matches!(
            frame(vec![button(moved, false)]),
            Some(EditCommand::MovePatternClip {
                clip_id: 1,
                lane: 2,
                start_step: 4
            })
        ));
    }
}
