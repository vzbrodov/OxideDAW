//! Waveform previews are derived from media on a worker, independently of playback.
use eframe::egui::Context;
use oxide_audio::playlist::MAX_PLAYLIST_SAMPLES;
use oxide_core::project::AudioClip;
use oxide_dsp::sample::AudioSample;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
};

type Peaks = Vec<(f32, f32)>;

pub(super) enum Preview {
    Pending,
    Ready(Peaks),
    Unavailable,
}

type Request = (PathBuf, PathBuf);
type Decoded = (PathBuf, Preview);

struct Worker {
    requests: mpsc::SyncSender<Request>,
    decoded: mpsc::Receiver<Decoded>,
}

#[derive(Default)]
pub(super) struct Waveforms {
    previews: HashMap<PathBuf, Preview>,
    worker: Option<Worker>,
}

impl Waveforms {
    pub fn get(&self, path: &Path) -> Option<&Preview> {
        self.previews.get(path)
    }

    pub fn update(&mut self, ctx: &Context, media_base: &Path, clips: &[AudioClip]) {
        if clips.is_empty() {
            self.previews.clear();
            return;
        }
        let worker = match &self.worker {
            Some(worker) => worker,
            None => {
                let Some(worker) = start_worker(ctx.clone()) else {
                    return;
                };
                self.worker.insert(worker)
            }
        };
        for (path, preview) in worker.decoded.try_iter() {
            if self.previews.contains_key(&path) {
                self.previews.insert(path, preview);
            }
        }
        self.previews
            .retain(|path, _| clips.iter().any(|clip| &clip.sample == path));
        for clip in clips {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.previews.entry(clip.sample.clone())
            {
                let request = (clip.sample.clone(), media_base.join(&clip.sample));
                if worker.requests.try_send(request).is_ok() {
                    entry.insert(Preview::Pending);
                }
            }
        }
    }
}

fn start_worker(ctx: Context) -> Option<Worker> {
    let (requests, incoming) = mpsc::sync_channel::<Request>(16);
    let (completed, decoded) = mpsc::channel();
    std::thread::Builder::new()
        .name("clip-waveforms".into())
        .spawn(move || {
            while let Ok((key, path)) = incoming.recv() {
                let preview = match AudioSample::load_with_limit(&path, MAX_PLAYLIST_SAMPLES) {
                    Ok(sample) => Preview::Ready(envelope(&sample)),
                    Err(_) => Preview::Unavailable,
                };
                if completed.send((key, preview)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        })
        .ok()?;
    Some(Worker { requests, decoded })
}

fn envelope(sample: &AudioSample) -> Peaks {
    let frames = sample.samples.len() / sample.channels;
    let frames_per_peak = frames.div_ceil(128);
    sample
        .samples
        .chunks(frames_per_peak * sample.channels)
        .map(|chunk| {
            chunk
                .iter()
                .fold((0.0_f32, 0.0_f32), |(low, high), &value| {
                    (low.min(value).max(-1.0), high.max(value).min(1.0))
                })
        })
        .collect()
}
