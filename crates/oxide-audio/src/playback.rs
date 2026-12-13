//! Minimal playback with predecoded audio; callback performs no allocation or I/O.
use crate::pattern::{MixerGains, PatternRenderer};
use crate::playlist::PlaylistAudio;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use oxide_core::notes::NoteSequence;
use oxide_core::project::DEFAULT_NOTE_RELEASE_MS;
use oxide_core::sequencer::{sequence_step_count, LoopRange, Pattern, PlaybackBar, TRACKS};
use oxide_dsp::sample::AudioSample;
use ringbuf::{
    traits::{Consumer, Producer, Split},
    HeapCons, HeapProd, HeapRb,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};

const COMMAND_CAPACITY: usize = 64;

pub struct PlaylistStart {
    pub audio: PlaylistAudio,
    pub notes: NoteSequence,
    pub step: usize,
    pub loop_range: Option<LoopRange>,
    pub mixer: MixerGains,
    pub note_releases_ms: [u32; TRACKS],
}

impl Default for PlaylistStart {
    fn default() -> Self {
        Self {
            audio: PlaylistAudio::default(),
            notes: NoteSequence::default(),
            step: 0,
            loop_range: None,
            mixer: MixerGains::default(),
            note_releases_ms: [DEFAULT_NOTE_RELEASE_MS; TRACKS],
        }
    }
}

/// Small, allocation-free messages applied in FIFO order at audio callback boundaries.
#[derive(Clone, Debug, PartialEq)]
pub enum PlaybackCommand {
    Play,
    Pause,
    Stop,
    SeekStep(usize),
    SetLoop {
        range: Option<LoopRange>,
        step: usize,
    },
    SetBpm(f64),
    SetMixer(MixerGains),
    SetState {
        pattern: Pattern,
        bpm: f64,
        volume: f32,
    },
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn output_devices() -> Result<Vec<String>> {
    cpal::default_host()
        .output_devices()?
        .map(|device| Ok(device.name()?))
        .collect()
}

pub struct Playback {
    _stream: cpal::Stream,
    pub failed: Arc<AtomicBool>,
    commands: HeapProd<PlaybackCommand>,
    sample_rate: u32,
    step_count: usize,
    fixed_tempo: bool,
    bpm: f64,
    loop_range: Option<LoopRange>,
    position_steps: Arc<AtomicU32>,
    peaks: Arc<[AtomicU32; TRACKS + 2]>,
}

impl Playback {
    /// Queue a sequencer control without blocking. A full queue rejects the new command;
    /// callers can retry later. Successful enqueue does not mean it was rendered yet.
    pub fn command(&mut self, command: PlaybackCommand) -> Result<()> {
        if self.step_count == 0 {
            return Err("Transport commands require sequencer playback".into());
        }
        match &command {
            PlaybackCommand::SetState { bpm, volume, .. } => {
                self.validate_bpm(*bpm)?;
                if !volume.is_finite() || !(0.0..=1.0).contains(volume) {
                    return Err("Volume must be between 0 and 1".into());
                }
            }
            PlaybackCommand::SetBpm(bpm) => {
                self.validate_bpm(*bpm)?;
            }
            PlaybackCommand::SeekStep(step) if *step >= self.step_count => {
                return Err(format!("Expected step between 0 and {}", self.step_count - 1).into());
            }
            PlaybackCommand::SeekStep(step)
                if self.loop_range.is_some_and(|range| !range.contains(*step)) =>
            {
                return Err("Step is outside the loop range".into());
            }
            _ => {}
        }
        let (next_bpm, next_range) = match &command {
            PlaybackCommand::SetBpm(bpm) | PlaybackCommand::SetState { bpm, .. } => {
                (*bpm, self.loop_range)
            }
            PlaybackCommand::SetLoop { range, step } => {
                if *step >= self.step_count
                    || range
                        .is_some_and(|range| range.end > self.step_count || !range.contains(*step))
                {
                    return Err("Invalid Playlist loop range or start position".into());
                }
                (self.bpm, *range)
            }
            _ => (self.bpm, self.loop_range),
        };
        self.commands
            .try_push(command)
            .map_err(|_| "Playback command queue is full; retry later")?;
        self.bpm = next_bpm;
        self.loop_range = next_range;
        Ok(())
    }

    fn validate_bpm(&self, bpm: f64) -> Result<()> {
        if (self.fixed_tempo || self.loop_range.is_some()) && self.bpm != bpm {
            return Err("Restart Playlist playback to change tempo".into());
        }
        oxide_core::sequencer::Transport::new(self.sample_rate, bpm)?;
        Ok(())
    }

    pub fn step_count(&self) -> usize {
        self.step_count
    }

    pub fn loop_range(&self) -> Option<LoopRange> {
        self.loop_range
    }

    /// Musical position reported by the audio callback, in continuous steps.
    pub fn position_steps(&self) -> f32 {
        f32::from_bits(self.position_steps.load(Ordering::Relaxed))
    }

    /// Highest per-channel and output peaks since the previous UI read.
    pub fn take_peaks(&self) -> [f32; TRACKS + 2] {
        std::array::from_fn(|i| f32::from_bits(self.peaks[i].swap(0, Ordering::Relaxed)))
    }

    pub fn start(sample: AudioSample, device_name: Option<&str>, volume: f32) -> Result<Self> {
        sample.validate()?;
        Self::start_source(
            device_name,
            move |rate| {
                Ok(Source::Sample(Renderer {
                    sample,
                    position: 0.0,
                    rate,
                    volume,
                }))
            },
            volume,
            false,
            0.0,
        )
    }

    pub fn start_pattern(
        samples: [AudioSample; TRACKS],
        pattern: Pattern,
        bpm: f64,
        device_name: Option<&str>,
        volume: f32,
    ) -> Result<Self> {
        Self::start_arrangement(samples, pattern, Vec::new(), bpm, device_name, volume)
    }

    /// Loop a fixed prepared arrangement. An empty list loops the main pattern.
    pub fn start_arrangement(
        samples: [AudioSample; TRACKS],
        pattern: Pattern,
        arrangement: Vec<PlaybackBar>,
        bpm: f64,
        device_name: Option<&str>,
        volume: f32,
    ) -> Result<Self> {
        Self::start_playlist(
            samples,
            pattern,
            arrangement,
            PlaylistStart::default(),
            bpm,
            device_name,
            volume,
        )
    }

    pub fn start_playlist(
        samples: [AudioSample; TRACKS],
        pattern: Pattern,
        mut arrangement: Vec<PlaybackBar>,
        playlist: PlaylistStart,
        bpm: f64,
        device_name: Option<&str>,
        volume: f32,
    ) -> Result<Self> {
        for sample in &samples {
            sample.validate()?;
        }
        // Validate tempo before device enumeration.
        oxide_core::sequencer::Transport::new(48000, bpm)?;
        let mut loop_range = playlist.loop_range;
        if loop_range.is_some_and(|range| range.start >= range.end) {
            return Err("Playlist loop end must follow its start".into());
        }
        let fixed_tempo = !playlist.audio.is_empty();
        let mut playback = Self::start_source(
            device_name,
            |rate| {
                playlist
                    .audio
                    .extend_arrangement(&mut arrangement, rate, bpm)?;
                let mut renderer = PatternRenderer::new(samples, pattern, rate, bpm, volume)?;
                renderer.set_playlist(playlist.audio);
                renderer.set_notes(playlist.notes);
                renderer.set_note_releases(playlist.note_releases_ms)?;
                renderer.set_mixer(playlist.mixer, false);
                let (step, range) = fit_playlist_position(
                    playlist.step,
                    loop_range,
                    sequence_step_count(&arrangement),
                );
                loop_range = range;
                if let Some(range) = range {
                    renderer.set_loop_range(range, &arrangement)?;
                }
                renderer.seek_sequence_step(step, &arrangement)?;
                renderer.play();
                Ok(Source::Pattern {
                    renderer: Box::new(renderer),
                    arrangement,
                })
            },
            volume,
            fixed_tempo,
            bpm,
        )?;
        playback.loop_range = loop_range;
        Ok(playback)
    }

    fn start_source(
        device_name: Option<&str>,
        create: impl FnOnce(u32) -> Result<Source>,
        volume: f32,
        fixed_tempo: bool,
        bpm: f64,
    ) -> Result<Self> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err("Volume must be between 0 and 1".into());
        }
        let host = cpal::default_host();
        let device = if let Some(name) = device_name {
            host.output_devices()?
                .find(|d| d.name().ok().as_deref() == Some(name))
        } else {
            host.default_output_device()
        }
        .ok_or("Output device not found")?;
        let supported = device.default_output_config()?;
        let config = supported.config();
        if config.channels == 0 || config.sample_rate.0 == 0 {
            return Err("Invalid device configuration".into());
        }
        let source = create(config.sample_rate.0)?;
        let step_count = match &source {
            Source::Pattern { arrangement, .. } => sequence_step_count(arrangement),
            Source::Sample(_) => 0,
        };
        let (commands, consumer) = HeapRb::new(COMMAND_CAPACITY).split();
        let failed = Arc::new(AtomicBool::new(false));
        let position_steps = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let peaks = Arc::new(std::array::from_fn(|_| AtomicU32::new(0)));
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(
                &device,
                &config,
                source,
                consumer,
                failed.clone(),
                position_steps.clone(),
                peaks.clone(),
            )?,
            cpal::SampleFormat::I16 => build::<i16>(
                &device,
                &config,
                source,
                consumer,
                failed.clone(),
                position_steps.clone(),
                peaks.clone(),
            )?,
            cpal::SampleFormat::U16 => build::<u16>(
                &device,
                &config,
                source,
                consumer,
                failed.clone(),
                position_steps.clone(),
                peaks.clone(),
            )?,
            format => return Err(format!("Unsupported device sample format: {format}").into()),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            failed,
            commands,
            sample_rate: config.sample_rate.0,
            step_count,
            fixed_tempo,
            bpm,
            loop_range: None,
            position_steps,
            peaks,
        })
    }
}

fn fit_playlist_position(
    requested_step: usize,
    range: Option<LoopRange>,
    step_count: usize,
) -> (usize, Option<LoopRange>) {
    let range = range
        .filter(|range| range.start < step_count)
        .map(|range| LoopRange {
            start: range.start,
            end: range.end.min(step_count),
        });
    let step = range.map_or(requested_step.min(step_count - 1), |range| {
        requested_step.clamp(range.start, range.end - 1)
    });
    (step, range)
}

fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut source: Source,
    mut commands: HeapCons<PlaybackCommand>,
    failed: Arc<AtomicBool>,
    position_steps: Arc<AtomicU32>,
    peaks: Arc<[AtomicU32; TRACKS + 2]>,
) -> Result<cpal::Stream> {
    let channels = config.channels as usize;
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            apply_commands(&mut source, &mut commands);
            // Bounded stack scratch, independent of backend callback size.
            let mut scratch = [[0.0; 2]; 256];
            let mut callback_peaks = [0.0; TRACKS + 2];
            for block in data.chunks_mut(channels * scratch.len()) {
                let frames = block.len() / channels;
                source.render(&mut scratch[..frames]);
                collect_peaks(&source, &scratch[..frames], &mut callback_peaks);
                for (frame, &[left, right]) in
                    block.chunks_exact_mut(channels).zip(&scratch[..frames])
                {
                    for (channel, output) in frame.iter_mut().enumerate() {
                        let value = if channels == 1 {
                            (left + right) * 0.5
                        } else {
                            match channel {
                                0 => left,
                                1 => right,
                                _ => 0.0,
                            }
                        };
                        *output = T::from_sample(value);
                    }
                }
            }
            if let Source::Pattern { renderer, .. } = &source {
                position_steps.store(
                    (renderer.position_steps() as f32).to_bits(),
                    Ordering::Relaxed,
                );
            }
            for (meter, value) in peaks.iter().zip(callback_peaks) {
                meter.fetch_max(value.to_bits(), Ordering::Relaxed);
            }
        },
        move |_| {
            failed.store(true, Ordering::Relaxed);
        },
        None,
    )?)
}

fn collect_peaks(source: &Source, frames: &[[f32; 2]], peaks: &mut [f32; TRACKS + 2]) {
    match source {
        Source::Pattern { renderer, .. } => {
            for (peak, value) in peaks.iter_mut().zip(renderer.peaks()) {
                *peak = peak.max(value);
            }
        }
        Source::Sample(_) => {
            for frame in frames {
                peaks[TRACKS] = peaks[TRACKS].max(frame[0].abs());
                peaks[TRACKS + 1] = peaks[TRACKS + 1].max(frame[1].abs());
            }
        }
    }
}

fn apply_commands(source: &mut Source, commands: &mut HeapCons<PlaybackCommand>) {
    // Bound work even if the producer keeps adding commands during this callback.
    for _ in 0..COMMAND_CAPACITY {
        let Some(command) = commands.try_pop() else {
            break;
        };
        if let Source::Pattern {
            renderer,
            arrangement,
        } = source
        {
            match command {
                PlaybackCommand::Play => renderer.play(),
                PlaybackCommand::Pause => renderer.pause(),
                PlaybackCommand::Stop => renderer.stop(),
                PlaybackCommand::SeekStep(step) => {
                    let _ = renderer.seek_sequence_step(step, arrangement);
                }
                PlaybackCommand::SetLoop { range, step } => {
                    if let Some(range) = range {
                        let _ = renderer.set_loop_range(range, arrangement);
                    } else {
                        renderer.clear_loop_range();
                    }
                    let _ = renderer.seek_sequence_step(step, arrangement);
                }
                PlaybackCommand::SetBpm(bpm) => {
                    let _ = renderer.set_bpm(bpm);
                }
                PlaybackCommand::SetMixer(mixer) => renderer.set_mixer(mixer, true),
                PlaybackCommand::SetState {
                    pattern,
                    bpm,
                    volume,
                } => {
                    let _ = renderer.set_state(pattern, bpm, volume);
                }
            }
        }
    }
}

enum Source {
    Sample(Renderer),
    Pattern {
        renderer: Box<PatternRenderer>,
        arrangement: Vec<PlaybackBar>,
    },
}

impl Source {
    fn render(&mut self, output: &mut [[f32; 2]]) {
        match self {
            Self::Sample(renderer) => {
                for frame in output {
                    let (left, right) = renderer.next_frame();
                    *frame = [left, right];
                }
            }
            Self::Pattern {
                renderer,
                arrangement,
            } => renderer.render_sequence(output, arrangement),
        }
    }
}

struct Renderer {
    sample: AudioSample,
    position: f64,
    rate: u32,
    volume: f32,
}
impl Renderer {
    fn next_frame(&mut self) -> (f32, f32) {
        let frames = self.sample.samples.len() / self.sample.channels;
        let index = self.position as usize;
        if index >= frames {
            return (0.0, 0.0);
        }
        let next = (index + 1).min(frames - 1);
        let fraction = (self.position - index as f64) as f32;
        let at = |channel: usize| {
            let channel = channel.min(self.sample.channels - 1);
            let a = self.sample.samples[index * self.sample.channels + channel];
            let b = self.sample.samples[next * self.sample.channels + channel];
            let value = (a + (b - a) * fraction) * self.volume;
            if value.is_finite() {
                value.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        };
        let output = (at(0), at(1));
        self.position += self.sample.sample_rate as f64 / self.rate as f64;
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_meters_keep_early_chunk_peaks_and_measure_audition_stereo() {
        let samples = std::array::from_fn(|_| AudioSample {
            samples: vec![0.5],
            channels: 1,
            sample_rate: 8,
        });
        let mut pattern = Pattern::default();
        pattern.set(0, 0, 127).unwrap();
        let mut renderer = PatternRenderer::new(samples, pattern, 8, 120.0, 0.5).unwrap();
        renderer.set_looping(false);
        renderer.play();
        let mut source = Source::Pattern {
            renderer: Box::new(renderer),
            arrangement: Vec::new(),
        };
        let mut scratch = [[0.0; 2]; 256];
        let mut peaks = [0.0; TRACKS + 2];
        source.render(&mut scratch);
        collect_peaks(&source, &scratch, &mut peaks);
        source.render(&mut scratch);
        collect_peaks(&source, &scratch, &mut peaks);
        assert_eq!(peaks, [0.5, 0.0, 0.0, 0.0, 0.25, 0.25]);
        let mut source = Source::Sample(Renderer {
            sample: AudioSample {
                samples: vec![0.5, -1.0],
                channels: 2,
                sample_rate: 8,
            },
            position: 0.0,
            rate: 8,
            volume: 0.5,
        });
        let mut peaks = [0.0; TRACKS + 2];
        source.render(&mut scratch);
        collect_peaks(&source, &scratch, &mut peaks);
        assert_eq!(peaks, [0.0, 0.0, 0.0, 0.0, 0.25, 0.5]);
    }

    #[test]
    fn queued_controls_are_fifo_and_overflow_preserves_existing_commands() {
        let samples = std::array::from_fn(|_| AudioSample {
            samples: vec![0.25; 64],
            channels: 1,
            sample_rate: 8,
        });
        let mut pattern = Pattern::default();
        pattern.set(0, 4, 127).unwrap();
        let renderer = PatternRenderer::new(samples, pattern, 8, 120.0, 1.0).unwrap();
        let mut source = Source::Pattern {
            renderer: Box::new(renderer),
            arrangement: Vec::new(),
        };
        let (mut producer, mut consumer) = HeapRb::new(COMMAND_CAPACITY).split();
        for command in [
            PlaybackCommand::Stop,
            PlaybackCommand::SetBpm(60.0),
            PlaybackCommand::SeekStep(4),
            PlaybackCommand::Play,
        ] {
            producer.try_push(command).unwrap();
        }
        apply_commands(&mut source, &mut consumer);
        let mut output = [[0.0; 2]; 1];
        source.render(&mut output);
        assert_eq!(output[0], [0.25; 2]);
        for _ in 0..COMMAND_CAPACITY {
            producer.try_push(PlaybackCommand::Pause).unwrap();
        }
        assert_eq!(
            producer.try_push(PlaybackCommand::Play),
            Err(PlaybackCommand::Play)
        );
        apply_commands(&mut source, &mut consumer);
        source.render(&mut output);
        assert_eq!(output[0], [0.0; 2]);
        producer.try_push(PlaybackCommand::Play).unwrap();
        apply_commands(&mut source, &mut consumer);
        source.render(&mut output);
        assert_eq!(output[0], [0.25; 2]);
    }

    #[test]
    fn arrangement_controls_seek_across_bars_and_loop_without_resetting_voices() {
        // At 8 Hz and 120 BPM, each step occupies one frame.
        let samples = std::array::from_fn(|track| AudioSample {
            samples: vec![if track == 0 { 0.25 } else { 0.5 }; 4],
            channels: 1,
            sample_rate: 8,
        });
        let mut main = Pattern::default();
        main.set(0, 0, 127).unwrap();
        main.set(0, 15, 127).unwrap();
        let mut variation = Pattern::default();
        variation.set(1, 0, 127).unwrap();
        variation.set(1, 15, 127).unwrap();
        let arrangement = vec![
            PlaybackBar::Main {},
            PlaybackBar::Rest {},
            PlaybackBar::Variation { pattern: variation },
        ];
        let mut renderer = PatternRenderer::new(samples, main, 8, 120.0, 1.0).unwrap();
        renderer.play();
        let mut source = Source::Pattern {
            renderer: Box::new(renderer),
            arrangement,
        };
        let (mut producer, mut consumer) = HeapRb::new(COMMAND_CAPACITY).split();
        let mut command = |source: &mut Source, command| {
            producer.try_push(command).unwrap();
            apply_commands(source, &mut consumer);
        };
        let mut bar = [[0.0; 2]; 16];
        source.render(&mut bar);
        assert_eq!(bar[15], [0.25; 2]);

        let mut frame = [[0.0; 2]; 1];
        command(&mut source, PlaybackCommand::Pause);
        source.render(&mut frame);
        assert_eq!(frame[0], [0.0; 2]);
        command(&mut source, PlaybackCommand::Play);
        source.render(&mut frame);
        assert_eq!(frame[0], [0.25; 2]); // The preceding hit carries into the rest.

        command(&mut source, PlaybackCommand::SeekStep(32));
        source.render(&mut frame);
        assert_eq!(frame[0], [0.5; 2]); // The seek cuts the old voice.
        source.render(&mut bar);
        assert_eq!(bar[15], [0.75; 2]); // The variation tail overlaps the first hit.

        command(&mut source, PlaybackCommand::Stop);
        source.render(&mut frame);
        assert_eq!(frame[0], [0.0; 2]);
        command(&mut source, PlaybackCommand::Play);
        source.render(&mut frame);
        assert_eq!(frame[0], [0.25; 2]);
    }

    #[test]
    fn looped_playback_matches_unrolled_export_at_fractional_tempo() {
        use crate::export::{export_project_as, WavEncoding};
        use oxide_core::{notes::Note, project::NoteTrack, sequencer::ArrangementBar, Project};

        let mut project = Project {
            sample_rate: 8000,
            bpm: 937.25,
            master_volume: 1.0,
            arrangement: vec![ArrangementBar::Main {}, ArrangementBar::Rest {}],
            note_tracks: vec![NoteTrack {
                track_id: 2,
                notes: vec![Note {
                    pitch: 60,
                    velocity: 127,
                    start_tick: 3838,
                    duration_ticks: 2,
                }],
            }],
            ..Project::default()
        };
        // A fractional number of frames per step forces rounding across loops.
        project.pattern.set(0, 0, 127).unwrap();
        project.pattern.set(0, 15, 127).unwrap();
        project.tracks[0].mix.gain_db = -3.0;
        project.tracks[0].mix.pan = 0.5;
        project.tracks[1].note_release_ms = 2;
        let samples = std::array::from_fn(|track| AudioSample {
            sample_rate: project.sample_rate,
            channels: 1,
            samples: vec![0.5; if track == 1 { 32 } else { 1 }],
        });
        let mut renderer = PatternRenderer::new(
            samples.clone(),
            project.pattern.clone(),
            project.sample_rate,
            project.bpm,
            project.master_volume,
        )
        .unwrap();
        renderer.set_notes(project.arrangement_notes().unwrap());
        renderer
            .set_note_releases(project.note_releases_ms())
            .unwrap();
        renderer.set_mixer(MixerGains::new(project.track_mix()).unwrap(), false);
        renderer.play();
        let mut source = Source::Pattern {
            renderer: Box::new(renderer),
            arrangement: project.playback_bars().unwrap(),
        };
        let frame_at = |step: f64| (step * 8000.0 * 15.0 / project.bpm).round() as usize;
        const LOOPS: usize = 128;
        let mut live = vec![[0.0; 2]; frame_at((32 * LOOPS) as f64)];
        // Start the second callback exactly on the last trigger of the first bar.
        let (first, rest) = live.split_at_mut(frame_at(15.0));
        source.render(first);
        for block in rest.chunks_mut(127) {
            source.render(block);
        }
        let expected: Vec<_> = (0..LOOPS)
            .flat_map(|i| {
                let begin = (i * 32) as f64;
                [frame_at(begin), frame_at(begin + 15.0)]
                    .into_iter()
                    .chain(frame_at(begin + 3838.0 / 240.0)..frame_at(begin + 16.0) + 16)
            })
            .collect();
        let hits: Vec<_> = live
            .iter()
            .enumerate()
            .filter(|(_, frame)| **frame != [0.0; 2])
            .map(|(index, _)| index)
            .collect();
        assert_eq!(hits, expected);

        project.arrangement = project
            .arrangement
            .iter()
            .cycle()
            .take(2 * LOOPS)
            .cloned()
            .collect();
        let path =
            std::env::temp_dir().join(format!("oxide-loop-export-{}.wav", std::process::id()));
        export_project_as(&project, samples, &path, WavEncoding::Float32).unwrap();
        let wav = AudioSample::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(wav.channels, 2);
        assert_eq!(wav.sample_rate, project.sample_rate);
        assert!(wav.samples.iter().eq(live.as_flattened()));
    }

    #[test]
    fn resamples_mono_and_silences_after_end() {
        let mut renderer = Renderer {
            sample: AudioSample {
                samples: vec![0.0, 1.0],
                channels: 1,
                sample_rate: 2,
            },
            position: 0.0,
            rate: 4,
            volume: 0.5,
        };
        assert_eq!(renderer.next_frame(), (0.0, 0.0));
        assert_eq!(renderer.next_frame(), (0.25, 0.25));
        assert_eq!(renderer.next_frame(), (0.5, 0.5));
        assert_eq!(renderer.next_frame(), (0.5, 0.5));
        assert_eq!(renderer.next_frame(), (0.0, 0.0));
    }

    #[test]
    fn starting_a_shortened_playlist_fits_the_cursor_and_loop_to_its_length() {
        let range = Some(LoopRange { start: 12, end: 24 });
        assert_eq!(
            fit_playlist_position(20, range, 16),
            (15, Some(LoopRange { start: 12, end: 16 }))
        );
        assert_eq!(
            fit_playlist_position(3, range, 16),
            (12, Some(LoopRange { start: 12, end: 16 }))
        );
        assert_eq!(
            fit_playlist_position(48, Some(LoopRange { start: 32, end: 64 }), 16),
            (15, None)
        );
    }
}
