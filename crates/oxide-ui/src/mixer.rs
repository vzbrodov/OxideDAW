use super::{widgets, *};
use oxide_core::project::{TrackMix, MAX_TRACK_GAIN_DB, MIN_TRACK_GAIN_DB};

pub(super) const WINDOW_ID: &str = "mixer-window";

#[derive(Default)]
pub(super) struct MixerView {
    pub(super) open: bool,
    draft: Option<(u64, TrackMix)>,
}

impl Workspace {
    pub(super) fn send_mixer(&mut self) {
        let project = self.session.editor.project();
        let settings = project.tracks.each_ref().map(|track| {
            self.mixer
                .draft
                .filter(|(id, _)| *id == track.id)
                .map_or(track.mix, |(_, mix)| mix)
        });
        match MixerGains::new(settings) {
            Ok(mixer) => self.send(PlaybackCommand::SetMixer(mixer)),
            Err(error) => self.notice(error, true),
        }
    }

    pub(super) fn show_mixer(&mut self, ctx: &egui::Context, bounds: Rect) {
        let mut open = self.mixer.open;
        if !open {
            return;
        }
        egui::Window::new("Mixer")
            .id(egui::Id::new(WINDOW_ID))
            .open(&mut open)
            .default_pos(bounds.min + vec2(20.0, 76.0))
            .constrain_to(bounds)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| self.mixer_channels(ui));
        self.mixer.open = open;
        if !open {
            if self.mixer.draft.take().is_some() {
                self.send_mixer();
            }
        } else if !ctx.input(|input| input.pointer.primary_down()) {
            if let Some((track_id, mix)) = self.mixer.draft.take() {
                self.edit(&[EditCommand::SetTrackMix { track_id, mix }]);
            }
        }
    }

    fn mixer_channels(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().slider_width = 84.0;
        ui.spacing_mut().interact_size.x = 64.0;
        let project = self.session.editor.project();
        let any_solo = project.tracks.iter().any(|track| track.mix.solo);
        egui::Grid::new("rack-mixer")
            .spacing(vec2(12.0, 8.0))
            .min_row_height(28.0)
            .striped(true)
            .show(ui, |ui| {
                for title in ["Rack channel", "Peak", "Gain", "Pan", "", ""] {
                    ui.label(RichText::new(title).small().color(MUTED));
                }
                ui.end_row();
                for channel in 0..TRACKS {
                    let track = &self.session.editor.project().tracks[channel];
                    let track_id = track.id;
                    let mut mix = self
                        .mixer
                        .draft
                        .filter(|(id, _)| *id == track_id)
                        .map_or(track.mix, |(_, mix)| mix);
                    let name =
                        widgets::fit_label(ui, &track.name, FontId::proportional(13.0), 112.0);
                    ui.horizontal(|ui| {
                        let (stripe, _) = ui.allocate_exact_size(vec2(4.0, 16.0), Sense::hover());
                        ui.painter().rect_filled(stripe, 1, TRACK[channel]);
                        let label = RichText::new(name).color(if mix.audible(any_solo) {
                            TEXT
                        } else {
                            MUTED
                        });
                        ui.label(label).on_hover_text(&track.name);
                    });
                    let (meter, response) =
                        ui.allocate_exact_size(vec2(116.0, 12.0), Sense::hover());
                    widgets::meter(ui.painter(), meter, self.levels[channel], true);
                    response.on_hover_text("Peak after gain, pan, mute and solo");
                    let gain = ui
                        .add(
                            egui::Slider::new(
                                &mut mix.gain_db,
                                MIN_TRACK_GAIN_DB..=MAX_TRACK_GAIN_DB,
                            )
                            .step_by(0.1)
                            .fixed_decimals(1)
                            .suffix(" dB"),
                        )
                        .on_hover_text("Channel gain · 0 dB is unity");
                    let pan = ui
                        .add(
                            egui::Slider::new(&mut mix.pan, -1.0..=1.0)
                                .step_by(0.01)
                                .fixed_decimals(2),
                        )
                        .on_hover_text("Stereo balance · −1 left · 0 center · +1 right");
                    if gain.changed() || pan.changed() {
                        if gain.is_pointer_button_down_on()
                            || pan.is_pointer_button_down_on()
                            || self.mixer.draft.is_some_and(|(id, _)| id == track_id)
                        {
                            self.mixer.draft = Some((track_id, mix));
                            self.send_mixer();
                        } else {
                            self.edit(&[EditCommand::SetTrackMix { track_id, mix }]);
                        }
                    }
                    let mute = ui.selectable_label(mix.muted, "Mute").clicked();
                    let solo = ui
                        .selectable_label(mix.solo, "Solo")
                        .on_hover_text("Play only soloed Rack channels")
                        .clicked();
                    if mute || solo {
                        mix.muted ^= mute;
                        mix.solo ^= solo;
                        self.edit(&[EditCommand::SetTrackMix { track_id, mix }]);
                    }
                    ui.end_row();
                }
            });
    }
}
