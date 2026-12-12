//! The desktop arrangement editor uses the same project commands as the CLI.
use super::*;

const BARS_PER_PAGE: usize = 8;

enum BarEdit {
    Add(ArrangementBar),
    Move(usize),
    Replace(ArrangementBar),
    Remove,
}

impl Workspace {
    pub(super) fn show_editors(&mut self, ctx: &egui::Context, bounds: Rect, allow_drop: bool) {
        let playlist_id = egui::Id::new("playlist-window");
        let pattern_id = egui::Id::new("pattern-window");
        let width = (bounds.width() * 0.88)
            .max(625.0)
            .min(bounds.width() - 12.0);
        let pattern_size = vec2(width, (bounds.height() * 0.39).max(170.0));
        let playlist_size = vec2(width, (bounds.height() * 0.48).max(170.0));
        let mut pattern_open = self.pattern_open;
        let mut playlist_open = self.playlist_open;
        egui::Window::new("Pattern")
            .id(pattern_id)
            .open(&mut pattern_open)
            .default_pos(bounds.min + vec2(4.0, bounds.height() * 0.54))
            .default_size(pattern_size)
            .min_width(565.0)
            .min_height(120.0)
            .constrain_to(bounds)
            .vscroll(true)
            .show(ctx, |ui| {
                self.sampler(ui);
                self.rack(ui);
            });
        egui::Window::new("Playlist")
            .id(playlist_id)
            .open(&mut playlist_open)
            .default_pos(bounds.min + vec2((bounds.width() - width - 16.0).max(4.0), 4.0))
            .default_size(playlist_size)
            .min_width(550.0)
            .min_height(160.0)
            .constrain_to(bounds)
            .vscroll(true)
            .show(ctx, |ui| {
                if self.session.editor.project().pattern_timeline.is_none() {
                    egui::CollapsingHeader::new("Edit pattern bars").show(ui, |ui| {
                        if ui
                            .button("Convert bars to clips")
                            .on_hover_text("Move the existing bars onto the Playlist grid. Undo restores the bar editor.")
                            .clicked()
                        {
                            if self.edit(&[EditCommand::ConvertArrangementToPatternClips {}]) {
                                self.select_play_target(true);
                            }
                        } else {
                            self.pattern_controls(ui);
                            self.arranger(ui);
                        }
                    });
                }
                self.playlist_view(ui, allow_drop);
            });
        self.pattern_open = pattern_open;
        self.playlist_open = playlist_open;
        self.show_piano_roll(ctx, bounds);
        self.show_mixer(ctx, bounds);
        let pattern_layer = egui::LayerId::new(egui::Order::Middle, pattern_id);
        if let Some(path) = ctx
            .input(|i| {
                let pointer = i.pointer.interact_pos()?;
                let path = i.raw.dropped_files.first()?.path.clone()?;
                Some((path, pointer))
            })
            .filter(|(_, pointer)| allow_drop && ctx.layer_id_at(*pointer) == Some(pattern_layer))
            .map(|(path, _)| path)
        {
            self.assign(&path);
        }
    }

    pub(super) fn editor_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (playlist, name, id) in [
                (false, "Pattern", "pattern-window"),
                (true, "Playlist", "playlist-window"),
            ] {
                if ui
                    .selectable_label(self.arrangement_mode == playlist, name)
                    .on_hover_text(format!("Show {name} and select it for playback"))
                    .clicked()
                {
                    if playlist {
                        self.playlist_open = true;
                    } else {
                        self.pattern_open = true;
                    }
                    ui.ctx()
                        .move_to_top(egui::LayerId::new(egui::Order::Middle, egui::Id::new(id)));
                    self.select_play_target(playlist);
                }
            }
            if ui.button("Piano Roll").clicked() {
                self.piano_roll.open = true;
                self.select_play_target(false);
                ui.ctx().move_to_top(egui::LayerId::new(
                    egui::Order::Middle,
                    egui::Id::new(piano_roll::WINDOW_ID),
                ));
            }
            if ui
                .button("Mixer")
                .on_hover_text("Mix the Rack channels")
                .clicked()
            {
                self.mixer.open = true;
                ui.ctx().move_to_top(egui::LayerId::new(
                    egui::Order::Middle,
                    egui::Id::new(mixer::WINDOW_ID),
                ));
            }
        });
    }

    pub(super) fn select_play_target(&mut self, playlist: bool) {
        if self.arrangement_mode != playlist {
            self.arrangement_mode = playlist;
            self.playback = None;
            self.playback_bars.clear();
            self.playing = false;
        }
    }

    fn arranger(&mut self, ui: &mut egui::Ui) {
        let rack_pattern = self.rack_pattern().clone();
        let selected_pattern_name = self.rack_pattern_name().to_owned();
        let project = self.session.editor.project();
        let selected_pattern_bar = self
            .selected_pattern
            .map_or(ArrangementBar::Main {}, |pattern_id| {
                ArrangementBar::Pattern { pattern_id }
            });
        let bars = &project.arrangement;
        let count = bars.len();
        self.selected_bar = self.selected_bar.min(count.saturating_sub(1));
        let selected = self.selected_bar;
        let current = self
            .playback
            .as_ref()
            .filter(|_| self.arrangement_mode)
            .map(|playback| (playback.position_steps() as usize % playback.step_count()) / STEPS);
        let first = (selected / BARS_PER_PAGE) * BARS_PER_PAGE;
        let end = (first + BARS_PER_PAGE).min(count);
        let mut edit = None;
        let mut seek = None;

        let margin = 10;
        let content_width = ui.available_width() - f32::from(margin) * 2.0;
        egui::Frame::new()
            .fill(PANEL)
            .inner_margin(margin)
            .show(ui, |ui| {
                ui.set_min_width(content_width);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Pattern bars").strong());
                    ui.separator();
                    ui.label(
                        RichText::new(format!("{count} bars"))
                            .monospace()
                            .color(MUTED),
                    );
                    ui.separator();
                    let add = format!("+ {}", super::widgets::fit_label(
                        ui, &selected_pattern_name, FontId::proportional(13.0), 140.0
                    ));
                    if ui
                        .button(add)
                        .on_hover_text(format!("Add {selected_pattern_name}"))
                        .clicked()
                    {
                        edit = Some(BarEdit::Add(selected_pattern_bar.clone()));
                    }
                    if ui.button("+ Rest").clicked() {
                        edit = Some(BarEdit::Add(ArrangementBar::Rest {}));
                    }
                    if ui
                        .button("+ Variation")
                        .on_hover_text("Copy the current pattern into a new bar.")
                        .clicked()
                    {
                        edit = Some(BarEdit::Add(ArrangementBar::Variation {
                            pattern: rack_pattern.clone(),
                        }));
                    }
                });
                ui.add_space(4.0);
                if bars.is_empty() {
                    ui.label(
                        RichText::new(
                            "Add a bar to build an arrangement. With no bars, Arrangement plays the main pattern.",
                        )
                        .color(MUTED),
                    );
                    return;
                }
                ui.horizontal(|ui| {
                    let gap = ui.spacing().item_spacing.x;
                    let width = (ui.available_width() - gap * (BARS_PER_PAGE - 1) as f32)
                        / BARS_PER_PAGE as f32;
                    for (index, bar) in bars.iter().enumerate().take(end).skip(first) {
                        let name = match bar {
                            ArrangementBar::Pattern { pattern_id } => project
                                .patterns
                                .iter()
                                .find(|pattern| pattern.id == *pattern_id)
                                .map_or("Named pattern", |pattern| &pattern.name),
                            _ => bar_label(bar),
                        };
                        let color = if index == selected {
                            TEXT
                        } else {
                            match bar {
                                ArrangementBar::Main {} => TEXT,
                                ArrangementBar::Variation { .. }
                                | ArrangementBar::Pattern { .. } => TRACK[1],
                                ArrangementBar::Rest {} => MUTED,
                            }
                        };
                        let label_width = (width - 2.0 * ui.spacing().button_padding.x).max(0.0);
                        let font = FontId::monospace(11.0);
                        let fitted = super::widgets::fit_label(ui, name, font.clone(), label_width);
                        let mut label = egui::text::LayoutJob::simple(
                            format!("{}\n{fitted}", index + 1),
                            font,
                            color,
                            label_width,
                        );
                        label.wrap.max_rows = 2;
                        label.wrap.break_anywhere = true;
                        let label = ui.fonts_mut(|fonts| fonts.layout_job(label));
                        let response = ui.add_sized(
                            [width, 44.0],
                            egui::Button::new(label).selected(index == selected),
                        );
                        if current == Some(index) {
                            let edge = response.rect.shrink(2.0);
                            ui.painter().line_segment(
                                [edge.left_bottom(), edge.right_bottom()],
                                Stroke::new(2.0_f32, ACCENT),
                            );
                        }
                        if response.clicked() {
                            self.selected_bar = index;
                        }
                        if response.double_clicked() {
                            seek = Some(index * STEPS);
                        }
                        response.on_hover_text(format!("{name}\nDouble-click to seek during playback."));
                    }
                });
                ui.horizontal(|ui| {
                    let selected = self.selected_bar;
                    if count > BARS_PER_PAGE {
                        if ui
                            .add_enabled(first > 0, egui::Button::new("‹ Page"))
                            .clicked()
                        {
                            self.selected_bar = first.saturating_sub(BARS_PER_PAGE);
                        }
                        if ui
                            .add_enabled(end < count, egui::Button::new("Page ›"))
                            .clicked()
                        {
                            self.selected_bar = end;
                        }
                        ui.separator();
                    }
                    if ui
                        .add_enabled(selected > 0, egui::Button::new("Move left"))
                        .clicked()
                    {
                        edit = Some(BarEdit::Move(selected.saturating_sub(1)));
                    }
                    if ui
                        .add_enabled(selected + 1 < count, egui::Button::new("Move right"))
                        .clicked()
                    {
                        edit = Some(BarEdit::Move(selected + 1));
                    }
                    ui.menu_button("Replace with", |ui| {
                        if self.selected_pattern.is_some()
                            && ui
                                .button("Selected pattern")
                                .on_hover_text(&selected_pattern_name)
                                .clicked()
                        {
                            edit = Some(BarEdit::Replace(selected_pattern_bar.clone()));
                            ui.close();
                        }
                        for (label, bar) in [
                            ("Main pattern", ArrangementBar::Main {}),
                            ("Rest", ArrangementBar::Rest {}),
                            (
                                "Current pattern as variation",
                                ArrangementBar::Variation {
                                    pattern: rack_pattern.clone(),
                                },
                            ),
                        ] {
                            if ui.button(label).clicked() {
                                edit = Some(BarEdit::Replace(bar));
                                ui.close();
                            }
                        }
                    });
                    if ui.button("Remove").clicked() {
                        edit = Some(BarEdit::Remove);
                    }
                });
            });
        if let Some(edit) = edit {
            self.edit_bar(edit);
        }
        if let Some(step) = seek.filter(|_| self.arrangement_mode) {
            self.seek_playlist(step);
        }
    }

    fn edit_bar(&mut self, edit: BarEdit) {
        let mut bars = self.session.editor.project().arrangement.clone();
        let selected = self.selected_bar;
        match edit {
            BarEdit::Add(bar) => {
                self.selected_bar = bars.len();
                bars.push(bar);
            }
            BarEdit::Move(to) if selected < bars.len() && to < bars.len() => {
                bars.swap(selected, to);
                self.selected_bar = to;
            }
            BarEdit::Replace(bar) => {
                let Some(current) = bars.get_mut(selected) else {
                    return;
                };
                *current = bar;
            }
            BarEdit::Remove if selected < bars.len() => {
                bars.remove(selected);
                self.selected_bar = selected.min(bars.len().saturating_sub(1));
            }
            _ => return,
        }
        self.edit(&[EditCommand::SetArrangement { bars }]);
    }

    pub(super) fn rack_play_step(&self) -> Option<usize> {
        let playback = self.playback.as_ref()?;
        let step = playback.position_steps() as usize % playback.step_count();
        let bars = &self.session.editor.project().arrangement;
        let matches = if !self.arrangement_mode {
            true
        } else if bars.is_empty() {
            self.selected_pattern.is_none() && step < STEPS
        } else {
            match bars.get(step / STEPS) {
                Some(ArrangementBar::Main {}) => self.selected_pattern.is_none(),
                Some(ArrangementBar::Pattern { pattern_id }) => {
                    self.selected_pattern == Some(*pattern_id)
                }
                _ => false,
            }
        };
        matches.then_some(step % STEPS)
    }
}

fn bar_label(bar: &ArrangementBar) -> &'static str {
    match bar {
        ArrangementBar::Main {} => "Pattern",
        ArrangementBar::Variation { .. } => "Variation",
        ArrangementBar::Pattern { .. } => "Named pattern",
        ArrangementBar::Rest {} => "Rest",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_and_playlist_windows_can_move_and_overlap() {
        let ctx = egui::Context::default();
        let mut app = Workspace::new(Session::open(None).unwrap(), &ctx).unwrap();
        let bounds = Rect::from_min_size(pos2(0.0, 0.0), vec2(1050.0, 850.0));
        let pattern_id = egui::Id::new("pattern-window");
        let playlist_id = egui::Id::new("playlist-window");
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    events,
                    ..Default::default()
                },
                |ctx| app.show_editors(ctx, bounds, true),
            );
        };
        frame(vec![]);
        frame(vec![]);
        let area = |id| ctx.memory(|mem| mem.area_rect(id)).unwrap();
        let pattern = area(pattern_id);
        let playlist = area(playlist_id);
        assert!(pattern.top() > playlist.top());
        let handle = pattern.center_top() + vec2(70.0, 14.0);
        let moved = handle - vec2(0.0, 220.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(handle)]);
        frame(vec![button(handle, true)]);
        frame(vec![egui::Event::PointerMoved(moved)]);
        frame(vec![button(moved, false)]);
        let new_pattern = area(pattern_id);
        assert!(new_pattern.top() < pattern.top() - 100.0);
        let overlap = new_pattern.intersect(playlist);
        assert!(overlap.is_positive());
        assert_eq!(
            ctx.layer_id_at(overlap.center()).map(|layer| layer.id),
            Some(pattern_id)
        );
    }

    #[test]
    fn arrangement_edits_share_project_history_and_variations_are_snapshots() {
        let mut app =
            Workspace::new(Session::open(None).unwrap(), &egui::Context::default()).unwrap();
        let original_pattern = app.session.editor.project().pattern.clone();
        app.edit_bar(BarEdit::Add(ArrangementBar::Main {}));
        app.edit_bar(BarEdit::Add(ArrangementBar::Rest {}));
        app.edit_bar(BarEdit::Move(0));
        app.edit_bar(BarEdit::Replace(ArrangementBar::Variation {
            pattern: original_pattern.clone(),
        }));
        app.edit(&[EditCommand::SetStep {
            track_id: 1,
            step: 0,
            velocity: 0,
        }]);
        assert_eq!(
            app.session.editor.project().arrangement,
            [
                ArrangementBar::Variation {
                    pattern: original_pattern
                },
                ArrangementBar::Main {},
            ]
        );
        app.edit_bar(BarEdit::Remove);
        assert_eq!(
            app.session.editor.project().arrangement,
            [ArrangementBar::Main {}]
        );
        assert!(app.session.editor.undo());
        app.changed();
        assert!(matches!(
            app.session.editor.project().arrangement.first(),
            Some(ArrangementBar::Variation { .. })
        ));
        assert!(app.session.editor.redo());
        app.changed();
        assert_eq!(
            app.session.editor.project().arrangement,
            [ArrangementBar::Main {}]
        );
    }
}
