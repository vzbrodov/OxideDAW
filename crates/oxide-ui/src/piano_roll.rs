use super::*;
use oxide_core::notes::{Note, TICKS_PER_BAR, TICKS_PER_QUARTER};

pub(super) const WINDOW_ID: &str = "piano-roll-window";
pub(super) const GRID_ID: &str = "piano-roll-grid";
const ROWS: u8 = 25;
const ROW_HEIGHT: f32 = 15.0;
const KEYS_WIDTH: f32 = 49.0;
const RULER_HEIGHT: f32 = 24.0;
const MIN_NOTE_WIDTH: f32 = 8.0;
const SNAP: [(u64, &str); 5] = [
    (TICKS_PER_QUARTER, "1/4"),
    (TICKS_PER_QUARTER / 2, "1/8"),
    (TICKS_PER_QUARTER / 4, "1/16"),
    (TICKS_PER_QUARTER / 8, "1/32"),
    (1, "Tick"),
];

type SelectedNote = (usize, Note);

pub(super) struct PianoRoll {
    pub open: bool,
    target: Option<(Option<u64>, u64)>,
    lowest: u8,
    snap: usize,
    velocity: u8,
    selected: Option<SelectedNote>,
    gesture: Option<Gesture>,
}

impl Default for PianoRoll {
    fn default() -> Self {
        Self {
            open: false,
            target: None,
            lowest: 48,
            snap: 2,
            velocity: 100,
            selected: None,
            gesture: None,
        }
    }
}

#[derive(Clone, Copy)]
enum Gesture {
    Draw(Note),
    Move(SelectedNote, egui::Pos2),
    Resize(SelectedNote, f32),
}

impl Gesture {
    fn note(self) -> Option<SelectedNote> {
        match self {
            Self::Draw(_) => None,
            Self::Move(note, _) | Self::Resize(note, _) => Some(note),
        }
    }

    fn preview(self, grid: Grid, cursor: egui::Pos2, snap: u64) -> Note {
        match self {
            Self::Draw(mut note) => {
                let cursor_tick = grid.snapped_start(cursor.x, snap);
                note.duration_ticks = note.start_tick.abs_diff(cursor_tick) + snap;
                note.start_tick = note.start_tick.min(cursor_tick);
                note
            }
            Self::Move((_, mut note), origin) => {
                let start = note.start_tick as i64 + grid.snapped_delta(cursor.x - origin.x, snap);
                note.start_tick =
                    start.clamp(0, (TICKS_PER_BAR - note.duration_ticks) as i64) as u64;
                let rows = ((cursor.y - origin.y) / ROW_HEIGHT)
                    .round()
                    .clamp(-127.0, 127.0);
                let pitch = i64::from(note.pitch) - rows as i64;
                note.pitch = pitch.clamp(0, 127) as u8;
                note
            }
            Self::Resize((_, mut note), origin) => {
                let duration =
                    note.duration_ticks as i64 + grid.snapped_delta(cursor.x - origin, snap);
                let min = snap.min(note.duration_ticks) as i64;
                let max = (TICKS_PER_BAR - note.start_tick) as i64;
                note.duration_ticks = duration.clamp(min, max) as u64;
                note
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Grid {
    rect: Rect,
    header: Rect,
    lowest: u8,
}

impl Grid {
    fn x(self, tick: u64) -> f32 {
        self.rect.left() + self.rect.width() * tick as f32 / TICKS_PER_BAR as f32
    }

    fn snapped_start(self, x: f32, snap: u64) -> u64 {
        let tick = ((x - self.rect.left()) / self.rect.width() * TICKS_PER_BAR as f32) as u64;
        (tick.min(TICKS_PER_BAR - 1) / snap) * snap
    }

    fn snapped_delta(self, dx: f32, snap: u64) -> i64 {
        let fraction = (dx / self.rect.width()).clamp(-1.0, 1.0);
        (fraction * (TICKS_PER_BAR / snap) as f32).round() as i64 * snap as i64
    }

    fn pitch(self, y: f32) -> u8 {
        let row = ((y - self.rect.top()) / ROW_HEIGHT) as u8;
        self.lowest + ROWS - 1 - row.min(ROWS - 1)
    }

    fn row(self, pitch: u8) -> Rect {
        let top = self.rect.top() + f32::from(self.lowest + ROWS - 1 - pitch) * ROW_HEIGHT;
        Rect::from_min_max(
            pos2(self.rect.left(), top),
            pos2(self.rect.right(), top + ROW_HEIGHT),
        )
    }

    fn tile(self, note: Note) -> Option<Rect> {
        if !(self.lowest..self.lowest + ROWS).contains(&note.pitch) {
            return None;
        }
        let row = self.row(note.pitch);
        let left = self.x(note.start_tick);
        let right = self
            .x(note.start_tick + note.duration_ticks)
            .max(left + MIN_NOTE_WIDTH)
            .min(self.rect.right());
        Some(Rect::from_min_max(
            pos2(left.min(right - MIN_NOTE_WIDTH), row.top() + 1.0),
            pos2(right, row.bottom() - 1.0),
        ))
    }

    fn hit(self, notes: &[Note], cursor: egui::Pos2) -> Option<(SelectedNote, Rect)> {
        notes
            .iter()
            .copied()
            .enumerate()
            .rev()
            .find_map(|(index, note)| {
                let tile = self.tile(note)?;
                tile.contains(cursor).then_some(((index, note), tile))
            })
    }
}

impl Workspace {
    pub(super) fn show_piano_roll(&mut self, ctx: &egui::Context, bounds: Rect) {
        let mut open = self.piano_roll.open;
        if !open {
            self.piano_roll.gesture = None;
            return;
        }
        egui::Window::new("Piano Roll")
            .id(egui::Id::new(WINDOW_ID))
            .open(&mut open)
            .default_pos(bounds.min + vec2(24.0, 30.0))
            .default_size(vec2((bounds.width() - 52.0).min(780.0), 490.0))
            .min_width(465.0)
            .constrain_to(bounds)
            .vscroll(true)
            .show(ctx, |ui| self.piano_roll_content(ui));
        self.piano_roll.open = open;
    }

    fn piano_roll_content(&mut self, ui: &mut egui::Ui) {
        let project = self.session.editor.project();
        let mut channel = self.selected;
        ui.horizontal(|ui| {
            let name = self.rack_pattern_name();
            ui.strong(widgets::fit_label(
                ui,
                name,
                FontId::proportional(13.0),
                190.0,
            ))
            .on_hover_text(name);
            ui.separator();
            egui::ComboBox::from_id_salt("note-track")
                .selected_text(&project.tracks[channel].name)
                .truncate()
                .width(125.0)
                .show_ui(ui, |ui| {
                    for (index, track) in project.tracks.iter().enumerate() {
                        ui.selectable_value(&mut channel, index, &track.name);
                    }
                });
        });
        if channel != self.selected {
            self.select_channel(channel, None);
        }
        let project = self.session.editor.project();
        let track_id = project.tracks[channel].id;
        let parts = project
            .patterns
            .iter()
            .find(|pattern| Some(pattern.id) == self.selected_pattern)
            .map_or(&project.note_tracks, |p| &p.note_tracks);
        let notes = parts
            .iter()
            .find(|part| part.track_id == track_id)
            .map_or(&[][..], |part| part.notes.as_slice());
        let track_color = TRACK[channel];
        let playhead = self.rack_play_step();
        let target = (self.selected_pattern, track_id);
        if let Some(next) = self
            .piano_roll
            .edit_notes(ui, target, notes, track_color, playhead)
        {
            self.edit(&[EditCommand::SetPatternNotes {
                pattern_id: target.0,
                track_id: target.1,
                notes: next,
            }]);
        }
    }
}

impl PianoRoll {
    fn edit_notes(
        &mut self,
        ui: &mut egui::Ui,
        target: (Option<u64>, u64),
        notes: &[Note],
        color: egui::Color32,
        playhead: Option<usize>,
    ) -> Option<Vec<Note>> {
        if self.target != Some(target) {
            self.target = Some(target);
            self.selected = None;
            self.gesture = None;
            self.lowest = notes.first().map_or(48, |note| {
                (note.pitch.saturating_sub(12) / 12 * 12).min(128 - ROWS)
            });
        }
        let current = |(index, note): SelectedNote| notes.get(index) == Some(&note);
        self.selected = self.selected.filter(|note| current(*note));
        self.gesture = self.gesture.filter(|g| g.note().is_none_or(current));
        let mut edit = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Snap");
            egui::ComboBox::from_id_salt("snap")
                .selected_text(SNAP[self.snap].1)
                .width(55.0)
                .show_ui(ui, |ui| {
                    for (index, (_, label)) in SNAP.iter().enumerate() {
                        ui.selectable_value(&mut self.snap, index, *label);
                    }
                });
            ui.separator();
            if ui
                .add_enabled(self.lowest > 0, egui::Button::new("− Octave"))
                .clicked()
            {
                self.lowest = self.lowest.saturating_sub(12);
            }
            if ui
                .add_enabled(self.lowest < 128 - ROWS, egui::Button::new("+ Octave"))
                .clicked()
            {
                self.lowest = (self.lowest + 12).min(128 - ROWS);
            }
            ui.separator();
            let velocity = ui.add(
                egui::Slider::new(&mut self.velocity, 1..=127)
                    .text("Velocity")
                    .update_while_editing(false),
            );
            if velocity.drag_stopped()
                || (velocity.changed() && !velocity.is_pointer_button_down_on())
            {
                if let Some((index, note)) = self.selected {
                    let updated = Note {
                        velocity: self.velocity,
                        ..note
                    };
                    edit = Some(self.write_note(notes, Some(index), updated));
                }
            }
            if ui
                .add_enabled(self.selected.is_some(), egui::Button::new("Remove note"))
                .clicked()
            {
                edit = self
                    .selected
                    .map(|(index, _)| self.remove_note(notes, index));
            }
        });
        let (_, header) = ui.allocate_space(vec2(ui.available_width(), RULER_HEIGHT));
        let (_, rows) = ui.allocate_space(vec2(ui.available_width(), f32::from(ROWS) * ROW_HEIGHT));
        let grid = Grid {
            rect: Rect::from_min_max(rows.left_top() + vec2(KEYS_WIDTH, 0.0), rows.right_bottom()),
            header,
            lowest: self.lowest,
        };
        let response = ui.interact(grid.rect, egui::Id::new(GRID_ID), Sense::click_and_drag());
        let snap = SNAP[self.snap].0;
        let pointer = response.interact_pointer_pos();
        let primary = egui::PointerButton::Primary;
        if response.drag_started_by(primary) {
            if let Some(origin) = ui.input(|i| i.pointer.press_origin()) {
                self.gesture = Some(self.begin(grid, notes, origin, snap));
                response.request_focus();
            }
        }
        if self.gesture.is_some()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.gesture = None;
        }
        let preview = self.gesture.zip(pointer).map(|(gesture, cursor)| {
            (
                gesture.note().map(|(index, _)| index),
                gesture.preview(grid, cursor, snap),
            )
        });
        if response.drag_stopped_by(primary) {
            if let Some((index, note)) = preview {
                edit = Some(self.write_note(notes, index, note));
            }
            self.gesture = None;
        } else if let Some(cursor) = pointer.filter(|_| response.clicked()) {
            response.request_focus();
            match self.begin(grid, notes, cursor, snap) {
                Gesture::Draw(note) => edit = Some(self.write_note(notes, None, note)),
                Gesture::Move(..) | Gesture::Resize(..) => {}
            }
        } else if let Some(cursor) = pointer.filter(|_| response.secondary_clicked()) {
            if let Some(((index, _), _)) = grid.hit(notes, cursor) {
                edit = Some(self.remove_note(notes, index));
            }
        } else if response.has_focus()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
        {
            edit = self
                .selected
                .map(|(index, _)| self.remove_note(notes, index));
        }
        if let Some(cursor) = response.hover_pos() {
            let icon = match grid.hit(notes, cursor) {
                Some((_, tile)) if on_edge(tile, cursor.x) => egui::CursorIcon::ResizeHorizontal,
                Some(_) => egui::CursorIcon::Grab,
                None => egui::CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(icon);
        }
        let shown = edit.as_deref().unwrap_or(notes);
        let preview = if edit.is_none() { preview } else { None };
        self.paint(ui, grid, shown, preview, color, playhead);
        ui.small("Click or drag to draw · Drag a note or its right edge · Right-click to remove");
        edit
    }

    fn begin(&mut self, grid: Grid, notes: &[Note], cursor: egui::Pos2, snap: u64) -> Gesture {
        if let Some((selected, tile)) = grid.hit(notes, cursor) {
            self.selected = Some(selected);
            self.velocity = selected.1.velocity;
            if on_edge(tile, cursor.x) {
                return Gesture::Resize(selected, cursor.x);
            }
            Gesture::Move(selected, cursor)
        } else {
            Gesture::Draw(Note {
                pitch: grid.pitch(cursor.y),
                velocity: self.velocity,
                start_tick: grid.snapped_start(cursor.x, snap),
                duration_ticks: snap,
            })
        }
    }

    fn write_note(&mut self, notes: &[Note], index: Option<usize>, note: Note) -> Vec<Note> {
        let mut notes = notes.to_vec();
        let index = if let Some(index) = index {
            notes[index] = note;
            index
        } else {
            notes.push(note);
            notes.len() - 1
        };
        self.selected = Some((index, note));
        notes
    }

    fn remove_note(&mut self, notes: &[Note], index: usize) -> Vec<Note> {
        let mut notes = notes.to_vec();
        notes.remove(index);
        self.selected = None;
        notes
    }

    fn paint(
        &self,
        ui: &egui::Ui,
        grid: Grid,
        notes: &[Note],
        preview: Option<(Option<usize>, Note)>,
        color: egui::Color32,
        playhead: Option<usize>,
    ) {
        let p = ui.painter();
        let header = grid.header;
        p.rect_filled(header, 2, RAISED);
        p.text(
            header.left_center() + vec2(8.0, 0.0),
            Align2::LEFT_CENTER,
            "Pitch",
            FontId::proportional(11.0),
            TEXT,
        );
        for pitch in grid.lowest..grid.lowest + ROWS {
            let row = grid.row(pitch);
            let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
            let key = Rect::from_min_max(pos2(header.left(), row.top()), row.left_bottom());
            p.rect_filled(key, 0, if black { BACK } else { RAISED });
            p.rect_filled(row, 0, if black { SHADOW } else { WELL });
            p.hline(
                row.x_range(),
                row.bottom(),
                Stroke::new(1.0_f32, if pitch % 12 == 0 { EDGE } else { PANEL }),
            );
            p.hline(key.x_range(), key.bottom(), Stroke::new(1.0_f32, BACK));
            p.text(
                key.left_center() + vec2(8.0, 0.0),
                Align2::LEFT_CENTER,
                pitch_name(pitch),
                FontId::monospace(11.0),
                if pitch % 12 == 0 { TEXT } else { MUTED },
            );
        }
        let subdivision = SNAP[self.snap].0.max(TICKS_PER_QUARTER / 8);
        for tick in (0..=TICKS_PER_BAR).step_by(subdivision as usize) {
            let x = grid.x(tick);
            let beat = tick % TICKS_PER_QUARTER == 0;
            p.vline(
                x,
                grid.rect.y_range(),
                Stroke::new(1.0_f32, if beat { EDGE } else { PANEL }),
            );
            if beat && tick < TICKS_PER_BAR {
                p.text(
                    pos2(x + 6.0, header.center().y),
                    Align2::LEFT_CENTER,
                    (tick / TICKS_PER_QUARTER + 1).to_string(),
                    FontId::monospace(11.0),
                    TEXT,
                );
            }
        }
        let paint_note = |note: Note, selected: bool| {
            if let Some(tile) = grid.tile(note) {
                let fill = color.gamma_multiply(0.58 + 0.42 * f32::from(note.velocity) / 127.0);
                p.rect_filled(tile, 2, fill);
                if selected {
                    p.rect_stroke(tile, 2, Stroke::new(1.0_f32, TEXT), StrokeKind::Inside);
                }
                if tile.width() >= 18.0 {
                    p.vline(
                        tile.right() - 5.0,
                        tile.shrink(3.0).y_range(),
                        Stroke::new(1.0_f32, BACK),
                    );
                }
            }
        };
        for (index, note) in notes.iter().copied().enumerate() {
            if preview.is_none_or(|(moving, _)| moving != Some(index)) {
                paint_note(note, self.selected == Some((index, note)));
            }
        }
        if let Some((_, note)) = preview {
            paint_note(note, true);
        }
        if let Some(step) = playhead {
            let x = grid.x(step as u64 * TICKS_PER_QUARTER / 4);
            p.vline(
                x,
                header.top()..=grid.rect.bottom(),
                Stroke::new(1.0_f32, ACCENT),
            );
        }
    }
}

fn on_edge(tile: Rect, x: f32) -> bool {
    x >= tile.right() - (tile.width() * 0.45).min(7.0)
}

fn pitch_name(pitch: u8) -> String {
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        names[usize::from(pitch % 12)],
        i16::from(pitch / 12) - 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &egui::Context, app: &mut Workspace, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 580.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.piano_roll_content(ui));
            },
        );
    }

    fn button(pos: egui::Pos2, pressed: bool, button: egui::PointerButton) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn mouse_edits_named_pattern_notes_once_per_gesture() {
        let ctx = egui::Context::default();
        let mut app = Workspace::new(Session::open(None).unwrap(), &ctx).unwrap();
        assert!(app.edit(&[EditCommand::AddPattern {
            pattern_id: 42,
            name: "Bass".into(),
            pattern: Pattern::default(),
        }]));
        app.select_pattern(Some(42));
        app.select_channel(1, None);
        let track_id = app.session.editor.project().tracks[1].id;

        frame(&ctx, &mut app, vec![]);
        let rect = ctx.read_response(egui::Id::new(GRID_ID)).unwrap().rect;
        let step = rect.width() / STEPS as f32;
        let start = rect.left_top() + vec2(step * 2.4, ROW_HEIGHT * 12.5);
        let finish = start + vec2(step * 2.0, 0.0);
        let primary = egui::PointerButton::Primary;
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(start)]);
        frame(&ctx, &mut app, vec![button(start, true, primary)]);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(finish)]);
        assert!(app.named_pattern().unwrap().note_tracks.is_empty());
        frame(&ctx, &mut app, vec![button(finish, false, primary)]);
        let first = app.named_pattern().unwrap().note_tracks[0].clone();
        assert_eq!(first.track_id, track_id);
        assert_eq!(
            first.notes,
            [Note {
                pitch: 60,
                velocity: 100,
                start_tick: 480,
                duration_ticks: 720
            }]
        );
        assert!(app.session.editor.project().note_tracks.is_empty());

        let body = start + vec2(step, 0.0);
        let moved = body + vec2(step, -ROW_HEIGHT * 2.0);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(body)]);
        frame(&ctx, &mut app, vec![button(body, true, primary)]);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(moved)]);
        assert_eq!(app.named_pattern().unwrap().note_tracks[0], first);
        frame(&ctx, &mut app, vec![button(moved, false, primary)]);
        assert_eq!(
            app.named_pattern().unwrap().note_tracks[0].notes[0],
            Note {
                pitch: 62,
                start_tick: 720,
                ..first.notes[0]
            }
        );

        let edge = pos2(rect.left() + step * 6.0 - 3.0, moved.y);
        let stretched = edge + vec2(step * 2.0, 0.0);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(edge)]);
        frame(&ctx, &mut app, vec![button(edge, true, primary)]);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(stretched)]);
        frame(&ctx, &mut app, vec![button(stretched, false, primary)]);
        assert_eq!(
            app.named_pattern().unwrap().note_tracks[0].notes[0].duration_ticks,
            1200
        );
        assert!(app.session.editor.undo());
        assert_eq!(
            app.named_pattern().unwrap().note_tracks[0].notes[0].duration_ticks,
            720
        );
        assert!(app.session.editor.undo());
        assert_eq!(app.named_pattern().unwrap().note_tracks[0], first);
        assert!(app.session.editor.undo());
        assert!(app.named_pattern().unwrap().note_tracks.is_empty());
        assert!(app.session.editor.redo());

        let secondary = egui::PointerButton::Secondary;
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(body)]);
        frame(&ctx, &mut app, vec![button(body, true, secondary)]);
        frame(&ctx, &mut app, vec![button(body, false, secondary)]);
        assert!(app.named_pattern().unwrap().note_tracks.is_empty());
    }
}
