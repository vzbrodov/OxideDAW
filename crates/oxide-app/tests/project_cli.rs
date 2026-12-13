//! End-to-end document workflow; no audio device is needed.
use oxide_core::{
    project::{NamedPattern, FORMAT_VERSION},
    sequencer::{ArrangementBar, Pattern},
    Project,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "oxidedaw-cli-test-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_oxide-app"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap()
    }
    fn wave(&self) {
        self.wave_samples(1, &[1000]);
    }
    fn wave_samples(&self, channels: u16, samples: &[i16]) {
        let data_size = samples.len() as u32 * 2;
        let mut wav = Vec::from(&b"RIFF"[..]);
        wav.extend((36 + data_size).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(channels.to_le_bytes());
        wav.extend(8000_u32.to_le_bytes());
        wav.extend((16000 * u32::from(channels)).to_le_bytes());
        wav.extend((channels * 2).to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_size.to_le_bytes());
        wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        fs::write(self.0.join("sample.wav"), wav).unwrap();
    }
    fn edit(&self, input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_oxide-app"))
            .args(["project-edit", "beat.oxide.json"])
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

#[test]
fn note_release_migrates_and_changes_the_exported_tail() {
    use oxide_core::{notes::Note, project::NoteTrack};

    let fixture = Fixture::new();
    fixture.wave_samples(1, &[16384; 4096]);
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        sample_rate: 8000,
        bpm: 120.0,
        master_volume: 1.0,
        note_tracks: vec![NoteTrack {
            track_id: 17,
            notes: vec![Note {
                pitch: 60,
                velocity: 127,
                start_tick: 3600,
                duration_ticks: 240,
            }],
        }],
        ..Project::default()
    };
    project.tracks[0].id = 17;
    project.tracks[0].sample = Some(PathBuf::from("sample.wav"));
    let mut legacy = serde_json::to_value(&project).unwrap();
    legacy["format_version"] = 8.into();
    fs::write(&path, legacy.to_string()).unwrap();
    assert_eq!(Project::load(&path).unwrap().tracks[0].note_release_ms, 5);

    for (release_ms, expected_frames) in [(12, 96), (0, 0)] {
        let edit = fixture.edit(&format!(
            "{{\"command\":\"set_note_release\",\"track_id\":17,\"release_ms\":{release_ms}}}\nundo\nredo\nsave\nquit\n"
        ));
        assert!(edit.status.success(), "{edit:?}");
        let reopened = Project::load(&path).unwrap();
        assert_eq!(reopened.format_version, 9);
        assert_eq!(reopened.tracks[0].note_release_ms, release_ms);
        assert_eq!(reopened.tracks[1].note_release_ms, 5);

        let destination = format!("release-{release_ms}.wav");
        let export = fixture.run(&["project-export", "beat.oxide.json", &destination]);
        assert!(export.status.success(), "{export:?}");
        let wav = fs::read(fixture.0.join(destination)).unwrap();
        let frame = |index: usize| {
            i16::from_le_bytes(wav[44 + index * 4..46 + index * 4].try_into().unwrap())
        };
        assert_eq!(wav.len(), 44 + (16_000 + expected_frames) * 4);
        assert_eq!(frame(15_999), 16_384);
        if expected_frames > 0 {
            assert_eq!(frame(16_000), 16_384);
            assert_eq!(frame(16_048), 8_192);
        }
    }

    let invalid = fixture.edit(
        "[{\"command\":\"set_bpm\",\"bpm\":90},{\"command\":\"set_note_release\",\"track_id\":17,\"release_ms\":10001}]\nsave\nquit\n",
    );
    assert_eq!(invalid.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("Note release"));
    let saved = Project::load(&path).unwrap();
    assert_eq!(saved.bpm, 120.0);
    assert_eq!(saved.tracks[0].note_release_ms, 0);
}

#[test]
fn rack_mixer_migrates_edits_and_reaches_wav_export() {
    let fixture = Fixture::new();
    fixture.wave_samples(2, &[16384, 8192]);
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    };
    project.tracks[0].id = 17;
    project.tracks[0].sample = Some(PathBuf::from("sample.wav"));
    project.tracks[1].sample = Some(PathBuf::from("sample.wav"));
    project.pattern.set(0, 0, 127).unwrap();
    project.pattern.set(1, 0, 127).unwrap();
    let mut legacy = serde_json::to_value(&project).unwrap();
    legacy["format_version"] = 7.into();
    fs::write(&path, legacy.to_string()).unwrap();
    assert_eq!(Project::load(&path).unwrap(), project);
    let batch = r#"[{"command":"set_track_mix","track_id":17,"mix":{"gain_db":-6.0,"pan":1.0,"solo":true}},{"command":"set_track_mix","track_id":2,"mix":{"muted":true}}]"#;
    let undone = fixture.edit(&format!("{batch}\nundo\nsave\nquit\n"));
    assert!(undone.status.success(), "{undone:?}");
    assert_eq!(Project::load(&path).unwrap(), project);
    let saved = fixture.edit(&format!("{batch}\nundo\nredo\nsave\nquit\n"));
    assert!(saved.status.success(), "{saved:?}");
    let mixed = Project::load(&path).unwrap();
    assert_eq!(mixed.tracks[0].mix.pan, 1.0);
    assert_eq!(mixed.tracks[0].mix.gain_db, -6.0);
    assert!(mixed.tracks[0].mix.solo && mixed.tracks[1].mix.muted);
    let mut mislabeled = serde_json::to_value(&mixed).unwrap();
    mislabeled["format_version"] = 7.into();
    assert!(Project::from_json(&mislabeled.to_string()).is_err());
    let invalid = fixture.edit(concat!(
        "[{\"command\":\"set_bpm\",\"bpm\":120},",
        "{\"command\":\"set_track_mix\",\"track_id\":17,\"mix\":{\"pan\":1.5}}]\n",
        "save\nquit\n"
    ));
    assert_eq!(invalid.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("Track pan"));
    assert_eq!(Project::load(&path).unwrap(), mixed);

    let wav = fixture.run(&[
        "project-export",
        "beat.oxide.json",
        "mix.wav",
        "--format",
        "float32",
    ]);
    assert!(wav.status.success(), "{wav:?}");
    let wav = fs::read(fixture.0.join("mix.wav")).unwrap();
    let data = wav.windows(4).position(|chunk| chunk == b"data").unwrap() + 8;
    let left = f32::from_le_bytes(wav[data..data + 4].try_into().unwrap());
    let right = f32::from_le_bytes(wav[data + 4..data + 8].try_into().unwrap());
    assert_eq!(left, 0.0);
    assert!((right - 0.25 * 10.0_f32.powf(-6.0 / 20.0)).abs() < 1e-6);
}

#[test]
fn pattern_notes_migrate_edit_and_reopen_through_cli() {
    let fixture = Fixture::new();
    let path = fixture.0.join("beat.oxide.json");
    let mut legacy = serde_json::to_value(Project::default()).unwrap();
    legacy["format_version"] = 6.into();
    legacy["tracks"][0]["id"] = 17.into();
    let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
    fs::write(&path, &legacy_bytes).unwrap();
    let original = Project::load(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), legacy_bytes);

    let batch = r#"[{"command":"set_pattern_notes","track_id":17,"notes":[{"pitch":60,"velocity":96,"start_tick":3839,"duration_ticks":1}]},{"command":"duplicate_pattern","pattern_id":42,"name":"Lead"},{"command":"set_arrangement","bars":[{"type":"pattern","pattern_id":42}]}]"#;
    let undone = fixture.edit(&format!("{batch}\nundo\nsave\nquit\n"));
    assert!(undone.status.success(), "{undone:?}");
    assert_eq!(Project::load(&path).unwrap(), original);

    let saved = fixture.edit(&format!("{batch}\nundo\nredo\nsave\nquit\n"));
    assert!(saved.status.success(), "{saved:?}");
    let project = Project::load(&path).unwrap();
    assert_eq!(project.note_tracks[0].track_id, 17);
    assert_eq!(project.note_tracks[0].notes[0].pitch, 60);
    assert_eq!(project.patterns[0].note_tracks, project.note_tracks);
    assert_eq!(
        project.arrangement,
        [ArrangementBar::Pattern { pattern_id: 42 }]
    );
    let mut mislabeled = serde_json::to_value(&project).unwrap();
    assert_eq!(mislabeled["format_version"], FORMAT_VERSION);
    mislabeled["format_version"] = 6.into();
    assert!(Project::from_json(&mislabeled.to_string()).is_err());

    let invalid = fixture.edit(concat!(
        "[{\"command\":\"set_bpm\",\"bpm\":120},",
        "{\"command\":\"set_pattern_notes\",\"pattern_id\":42,\"track_id\":17,\"notes\":[",
        "{\"pitch\":60,\"velocity\":96,\"start_tick\":3839,\"duration_ticks\":2}]}]\n",
        "{\"command\":\"remove_pattern_and_keep_bars\",\"pattern_id\":42}\n",
        "save\nquit\n"
    ));
    assert_eq!(invalid.status.code(), Some(1));
    let errors = String::from_utf8_lossy(&invalid.stderr);
    assert!(errors.contains("fit within its pattern bar"), "{errors}");
    assert!(
        errors.contains("before deleting a pattern with notes"),
        "{errors}"
    );
    assert_eq!(Project::load(&path).unwrap(), project);

    let cleared = fixture.edit("{\"command\":\"set_pattern_notes\",\"pattern_id\":42,\"track_id\":17,\"notes\":[]}\nsave\nquit\n");
    assert!(cleared.status.success(), "{cleared:?}");
    let reopened = Project::load(&path).unwrap();
    assert!(reopened.patterns[0].note_tracks.is_empty());
    assert_eq!(reopened.note_tracks, project.note_tracks);
}

#[test]
fn export_mixes_pitched_notes_at_fractional_steps_in_playlist_clips() {
    let fixture = Fixture::new();
    fixture.wave_samples(1, &[1024, 2048, 3072, 4096, 5120, 6144, 7168]);
    let mut project = Project {
        bpm: 120.0,
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    };
    project.tracks[0].sample = Some("sample.wav".into());
    project
        .save_new(&fixture.0.join("beat.oxide.json"))
        .unwrap();
    let change = fixture.edit(concat!(
        r#"{"command":"set_pattern_notes","track_id":1,"notes":[{"pitch":60,"velocity":127,"start_tick":6,"duration_ticks":1}]}"#,
        "\n",
        r#"{"command":"add_pattern","pattern_id":42,"name":"Octave"}"#,
        "\n",
        r#"{"command":"set_pattern_notes","pattern_id":42,"track_id":1,"notes":[{"pitch":72,"velocity":127,"start_tick":6,"duration_ticks":1}]}"#,
        "\nsave\nquit\n"
    ));
    assert!(change.status.success(), "{change:?}");
    let export = |file: &str| {
        let result = fixture.run(&[
            "project-export",
            "beat.oxide.json",
            file,
            "--format",
            "float32",
        ]);
        assert!(result.status.success(), "{result:?}");
        oxide_dsp::sample::AudioSample::load(&fixture.0.join(file))
            .unwrap()
            .samples
    };
    let mut expected = vec![[0.0; 2]; 16_000];
    for (frame, value) in expected[25..].iter_mut().zip([1, 2, 3, 4]) {
        frame.fill(value as f32 / 32.0);
    }
    for (frame, (value, remaining)) in expected[29..].iter_mut().zip([(5, 40), (6, 39), (7, 38)]) {
        frame.fill((value as f32 / 32.0) * (remaining as f32 / 40.0));
    }
    assert_eq!(export("main.wav"), expected.as_flattened());

    let arranged = fixture.edit(concat!(
        "[", r#"{"command":"convert_arrangement_to_pattern_clips"}"#, ",",
        r#"{"command":"add_pattern_clip","clip":{"id":2,"lane":2,"start_step":0,"source":{"type":"pattern","pattern_id":42}}}"#, ",",
        r#"{"command":"add_pattern_clip","clip":{"id":3,"lane":1,"start_step":1,"source":{"type":"pattern","pattern_id":42}}}"#,
        "]\nsave\nquit\n"
    ));
    assert!(arranged.status.success(), "{arranged:?}");
    expected.resize(32_000, [0.0; 2]);
    for start in [25, 1025] {
        for (frame, value) in expected[start..].iter_mut().zip([1, 3, 5, 7]) {
            *frame = frame.map(|channel| channel + value as f32 / 32.0);
        }
    }
    assert_eq!(export("playlist.wav"), expected.as_flattened());
}

#[test]
fn packed_project_renders_identically_after_move() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let relative = root.join("relative");
    let external = root.join("external");
    fs::create_dir(&relative).unwrap();
    fs::create_dir(&external).unwrap();
    fixture.wave_samples(1, &[4096; 256]);
    fs::rename(root.join("sample.wav"), relative.join("sample.wav")).unwrap();
    fixture.wave_samples(1, &[-8192; 512]);
    let absolute_sample = external.join("sample.wav");
    fs::rename(root.join("sample.wav"), &absolute_sample).unwrap();

    let mut project = Project {
        pattern: Pattern::drum_demo(),
        arrangement: vec![ArrangementBar::Main {}, ArrangementBar::Rest {}],
        sample_rate: 8000,
        ..Project::default()
    };
    project.tracks[0].sample = Some("relative/sample.wav".into());
    project.tracks[1].sample = Some(absolute_sample.clone());
    let source = root.join("beat.oxide.json");
    project.save_new(&source).unwrap();
    let original = fs::read(&source).unwrap();
    assert!(fixture
        .run(&["project-export", "beat.oxide.json", "before.wav"])
        .status
        .success());

    let args = ["project-pack", "beat.oxide.json", "packed"];
    let result = fixture.run(&args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    assert!(!fixture.run(&args).status.success());
    fs::rename(root.join("packed"), root.join("moved")).unwrap();
    fs::remove_file(relative.join("sample.wav")).unwrap();
    fs::remove_file(absolute_sample).unwrap();

    let packed = Project::load(&root.join("moved/project.oxide.json")).unwrap();
    project.tracks[0].sample = Some("media/track-1.wav".into());
    project.tracks[1].sample = Some("media/track-2.wav".into());
    assert_eq!(packed, project);
    assert!(fixture
        .run(&["project-export", "moved/project.oxide.json", "after.wav"])
        .status
        .success());
    assert_eq!(
        fs::read(root.join("before.wav")).unwrap(),
        fs::read(root.join("after.wav")).unwrap()
    );
}

#[test]
fn pack_reports_missing_media_without_creating_the_destination() {
    let fixture = Fixture::new();
    fixture.wave();
    let mut project = Project::default();
    project.tracks[0].sample = Some("sample.wav".into());
    project.tracks[1].sample = Some("missing.wav".into());
    project
        .save_new(&fixture.0.join("beat.oxide.json"))
        .unwrap();

    let result = fixture.run(&["project-pack", "beat.oxide.json", "packed"]);
    assert_eq!(result.status.code(), Some(1));
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("Track 2") && message.contains("missing.wav"),
        "{message}"
    );
    assert!(!fixture.0.join("packed").exists());
}

#[test]
fn export_resamples_and_drains_the_last_hit_at_fractional_tempo() {
    let fixture = Fixture::new();
    fixture.wave_samples(2, &[8192, -16384].repeat(1550));
    let mut project = Project {
        bpm: 137.25,
        sample_rate: 16000,
        master_volume: 0.5,
        ..Project::default()
    };
    project.tracks[0].sample = Some("sample.wav".into());
    project.pattern.set(0, 15, 64).unwrap();
    project.pattern.set(1, 0, 127).unwrap(); // Unassigned channel.
    project
        .save_new(&fixture.0.join("beat.oxide.json"))
        .unwrap();

    let args = ["project-export", "beat.oxide.json", "beat.wav"];
    let result = fixture.run(&args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let path = fixture.0.join("beat.wav");
    let exported = oxide_dsp::sample::AudioSample::load(&path).unwrap();
    assert_eq!(exported.channels, 2);
    assert_eq!(exported.sample_rate, 16000);
    let hit_start = 26230;
    let end = hit_start + 3100;
    assert_eq!(exported.samples.len(), end * 2);
    assert!(exported.samples[..hit_start * 2].iter().all(|&s| s == 0.0));
    let (tail, remainder) = exported.samples[hit_start * 2..].as_chunks::<2>();
    assert!(remainder.is_empty());
    assert!(tail
        .iter()
        .all(|&frame| frame == [2064.0 / 32768.0, -4128.0 / 32768.0]));

    let original = fs::read(&path).unwrap();
    assert!(!fixture.run(&args).status.success());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn export_writes_selected_wav_encoding() {
    let fixture = Fixture::new();
    fixture.wave_samples(2, &[i16::MAX, i16::MIN, 1, -1]);
    let mut project = Project {
        bpm: 120.0,
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    };
    for track in 0..2 {
        project.tracks[track].sample = Some("sample.wav".into());
        project.pattern.set(track, 0, 64).unwrap();
    }
    project
        .save_new(&fixture.0.join("beat.oxide.json"))
        .unwrap();

    for (format, tag, bits, data_offset) in [
        ("pcm16", 1, 16, 44),
        ("pcm24", 1, 24, 44),
        ("float32", 3, 32, 58),
    ] {
        let name = format!("{format}.wav");
        let args = [
            "project-export",
            "beat.oxide.json",
            &name,
            "--format",
            format,
        ];
        let result = fixture.run(&args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );

        let path = fixture.0.join(&name);
        let bytes = fs::read(&path).unwrap();
        let u32_at = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(u32_at(4) as usize, bytes.len() - 8);
        assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), tag);
        assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), bits);
        assert_eq!(&bytes[data_offset - 8..data_offset - 4], b"data");
        assert_eq!(u32_at(data_offset - 4) as usize, bytes.len() - data_offset);

        let decoded = oxide_dsp::sample::AudioSample::load(&path).unwrap();
        assert_eq!((decoded.channels, decoded.sample_rate), (2, 8000));
        assert_eq!(decoded.samples.len(), 32000);
        assert_eq!(decoded.samples[1], -1.0);
        match format {
            "pcm16" => {
                assert_eq!(decoded.samples[0], 32767.0 / 32768.0);
                assert_eq!(decoded.samples[2], 1.0 / 32768.0);
            }
            "pcm24" => {
                assert_eq!(decoded.samples[0], 8388607.0 / 8388608.0);
                assert_eq!(decoded.samples[2], 258.0 / 8388608.0);
            }
            "float32" => {
                assert_eq!(decoded.samples[0], 1.0);
                assert_eq!(decoded.samples[2], (128.0 / 127.0) / 32768.0);
                assert_eq!(&bytes[38..42], b"fact");
                assert_eq!(u32_at(46) as usize, decoded.samples.len() / 2);
            }
            _ => unreachable!(),
        }
        assert!(!fixture.run(&args).status.success());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    let bad = fixture.run(&[
        "project-export",
        "beat.oxide.json",
        "bad.wav",
        "--format",
        "opus",
    ]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("WAV format must be"));
    assert!(!fixture.0.join("bad.wav").exists());
}

#[test]
fn export_keeps_a_full_silent_bar_and_reports_missing_assigned_media() {
    let fixture = Fixture::new();
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        bpm: 120.0,
        sample_rate: 8000,
        ..Project::default()
    };
    project.save_new(&path).unwrap();
    assert!(fixture
        .run(&["project-export", "beat.oxide.json", "silent.wav"])
        .status
        .success());
    let exported = oxide_dsp::sample::AudioSample::load(&fixture.0.join("silent.wav")).unwrap();
    assert_eq!(exported.samples, vec![0.0; 16000 * 2]);

    project.tracks[0].sample = Some("missing.wav".into());
    project.save(&path).unwrap();
    let result = fixture.run(&["project-export", "beat.oxide.json", "missing.wav"]);
    assert_eq!(result.status.code(), Some(1));
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("Track 1") && message.contains("missing.wav"),
        "{message}"
    );
    assert!(!fixture.0.join("missing.wav").exists());
}

#[test]
fn legacy_project_can_save_undo_and_export_an_arrangement() {
    let fixture = Fixture::new();
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/legacy-beat");
    fs::copy(assets.join("sample.wav"), fixture.0.join("sample.wav")).unwrap();
    let path = fixture.0.join("beat.oxide.json");
    fs::copy(assets.join("v1.oxide.json"), &path).unwrap();
    let original = Project::load(&path).unwrap();
    assert_eq!(original.format_version, FORMAT_VERSION);

    let mut variation = Pattern::default();
    variation.set(0, 0, 64).unwrap();
    let arrangement = vec![
        ArrangementBar::Main {},
        ArrangementBar::Rest {},
        ArrangementBar::Variation { pattern: variation },
        ArrangementBar::Main {},
    ];
    let command = serde_json::json!({"command": "set_arrangement", "bars": arrangement});
    let result = fixture.edit(&format!("{command}\nundo\nsave\nquit\n"));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(Project::load(&path).unwrap(), original);
    let result = fixture.edit(&format!("{command}\nundo\nredo\nsave\nquit\n"));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let saved = Project::load(&path).unwrap();
    assert_eq!(saved.arrangement, arrangement);
    let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(stored["format_version"], FORMAT_VERSION);

    fs::copy(assets.join("v2.oxide.json"), &path).unwrap();
    assert_eq!(Project::load(&path).unwrap(), saved);

    let result = fixture.run(&["project-export", "beat.oxide.json", "song.wav"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let audio = oxide_dsp::sample::AudioSample::load(&fixture.0.join("song.wav")).unwrap();
    let (frames, remainder) = audio.samples.as_chunks::<2>();
    assert!(remainder.is_empty());
    // The last hit rings past frame 56058, the rounded end of bar four.
    assert_eq!(frames.len(), 55182 + 1024);
    let hits = [
        (0, 8192),
        (13139, 8192),
        (28029, 4128),
        (42044, 8192),
        (55182, 8192),
    ];
    for (index, frame) in frames.iter().enumerate() {
        let expected = hits
            .iter()
            .find(|&&(start, _)| (start..start + 1024).contains(&index))
            .map_or(0.0, |&(_, pcm)| pcm as f32 / 32768.0);
        assert_eq!(*frame, [expected; 2], "at frame {index}");
    }
}

#[test]
fn named_pattern_edits_update_every_linked_bar_after_reopening() {
    let fixture = Fixture::new();
    fixture.wave_samples(1, &[8192]);
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        bpm: 120.0,
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    };
    project.tracks[0].sample = Some("sample.wav".into());
    project.save_new(&path).unwrap();
    let result = fixture.edit(concat!(
        r#"[{"command":"add_pattern","pattern_id":42,"name":"Verse"},"#,
        r#"{"command":"insert_bar","index":0,"bar":{"type":"pattern","pattern_id":42}},"#,
        r#"{"command":"insert_bar","index":1,"bar":{"type":"pattern","pattern_id":42}},"#,
        r#"{"command":"insert_bar","index":1,"bar":{"type":"rest"}}]"#,
        "\nundo\nredo\nsave\nquit\n",
    ));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let initial = Project::load(&path).unwrap();
    let result = fixture.edit(concat!(
        r#"[{"command":"rename_pattern","pattern_id":42,"name":"Discarded"},"#,
        r#"{"command":"remove_pattern","pattern_id":42}]"#,
        "\nsave\nquit\n",
    ));
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unknown pattern ID"));
    assert_eq!(Project::load(&path).unwrap(), initial);

    let result = fixture.edit(concat!(
        r#"{"command":"set_pattern_step","pattern_id":42,"track_id":1,"step":0,"velocity":127}"#,
        "\nsave\nquit\n",
    ));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result = fixture.run(&["project-export", "beat.oxide.json", "song.wav"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let audio = oxide_dsp::sample::AudioSample::load(&fixture.0.join("song.wav")).unwrap();
    assert_eq!(audio.samples.len(), 48000 * 2);
    let left_hits: Vec<_> = audio
        .samples
        .iter()
        .step_by(2)
        .enumerate()
        .filter(|&(_, &sample)| sample != 0.0)
        .map(|(frame, &sample)| (frame, sample))
        .collect();
    assert_eq!(left_hits, [(0, 0.25), (32000, 0.25)]);
}

#[test]
fn pattern_management_preserves_linked_audio_and_saves_independent_copies() {
    let fixture = Fixture::new();
    fixture.wave();
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        bpm: 120.0,
        sample_rate: 8000,
        ..Project::default()
    };
    project.tracks[0].sample = Some("sample.wav".into());
    project.pattern.set(0, 0, 97).unwrap();
    project.save_new(&path).unwrap();

    let result = fixture.edit(concat!(
        r#"[{"command":"duplicate_pattern","pattern_id":42,"name":"Verse"},"#,
        r#"{"command":"insert_bar","index":0,"bar":{"type":"pattern","pattern_id":42}},"#,
        r#"{"command":"insert_bar","index":1,"bar":{"type":"rest"}},"#,
        r#"{"command":"insert_bar","index":2,"bar":{"type":"pattern","pattern_id":42}}]"#,
        "\nsave\nquit\n",
    ));
    assert!(result.status.success(), "{:?}", result);
    let linked = Project::load(&path).unwrap();
    let result = fixture.run(&["project-export", "beat.oxide.json", "linked.wav"]);
    assert!(result.status.success(), "{:?}", result);

    let result = fixture.edit(concat!(
        r#"[{"command":"duplicate_pattern","source_pattern_id":42,"pattern_id":43,"name":"Copy"},"#,
        r#"{"command":"rename_pattern","pattern_id":43,"name":"Chorus"},"#,
        r#"{"command":"set_pattern_step","pattern_id":43,"track_id":1,"step":0,"velocity":20},"#,
        r#"{"command":"remove_pattern_and_keep_bars","pattern_id":42}]"#,
        "\nundo\nsave\nquit\n",
    ));
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(Project::load(&path).unwrap(), linked);

    let result = fixture.edit(concat!(
        r#"[{"command":"duplicate_pattern","source_pattern_id":42,"pattern_id":43,"name":"Chorus"},"#,
        r#"{"command":"set_pattern_step","pattern_id":43,"track_id":1,"step":0,"velocity":20},"#,
        r#"{"command":"remove_pattern_and_keep_bars","pattern_id":42}]"#,
        "\nundo\nredo\nsave\nquit\n",
    ));
    assert!(result.status.success(), "{:?}", result);
    let saved = Project::load(&path).unwrap();
    assert_eq!(saved.patterns.len(), 1);
    assert_eq!(saved.patterns[0].id, 43);
    assert_eq!(saved.patterns[0].name, "Chorus");
    assert_eq!(saved.patterns[0].pattern.get(0, 0), Some(20));
    let variation = ArrangementBar::Variation {
        pattern: project.pattern,
    };
    assert_eq!(
        saved.arrangement,
        [variation.clone(), ArrangementBar::Rest {}, variation]
    );
    let result = fixture.run(&["project-export", "beat.oxide.json", "detached.wav"]);
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(
        fs::read(fixture.0.join("linked.wav")).unwrap(),
        fs::read(fixture.0.join("detached.wav")).unwrap()
    );
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn playlist_mixes_overlaps_and_packs_audio_without_changing_the_wav() {
    let fixture = Fixture::new();
    fixture.wave_samples(1, &vec![4096; 9000]);
    fs::rename(fixture.0.join("sample.wav"), fixture.0.join("long.wav")).unwrap();
    fixture.wave_samples(1, &[8192, 8192, 8192]);
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        bpm: 120.0,
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    };
    project.tracks[0].sample = Some("sample.wav".into());
    project.pattern.set(0, 14, 127).unwrap();
    project.save_new(&path).unwrap();
    let result = fixture.edit(concat!(
        r#"[{"command":"add_audio_clip","clip":{"id":11,"sample":"long.wav","lane":0,"start_step":12,"duration_seconds":1.125}},"#,
        r#"{"command":"add_audio_clip","clip":{"id":22,"sample":"sample.wav","lane":1,"start_step":13,"duration_seconds":0.000375}}]"#,
        "\n",
        r#"[{"command":"set_audio_lane_count","lanes":10},"#,
        r#"{"command":"move_audio_clip","clip_id":22,"lane":9,"start_step":14},"#,
        r#"{"command":"set_audio_clip_stretch","clip_id":22,"stretch":2.0}]"#,
        "\nundo\nredo\nsave\nquit\n",
    ));
    assert!(result.status.success(), "{result:?}");
    let saved = Project::load(&path).unwrap();
    assert_eq!(saved.audio_lanes, 10);
    assert_eq!(saved.audio_clips[1].lane, 9);
    assert_eq!(saved.audio_clips[1].start_step, 14);
    assert_eq!(saved.audio_clips[1].stretch, 2.0);

    let result = fixture.run(&["project-export", "beat.oxide.json", "playlist.wav"]);
    assert!(result.status.success(), "{result:?}");
    let audio = oxide_dsp::sample::AudioSample::load(&fixture.0.join("playlist.wav")).unwrap();
    assert_eq!(audio.samples.len(), 32_000 * 2);
    for (index, frame) in audio.samples.as_chunks::<2>().0.iter().enumerate() {
        let expected = match index {
            14_000..=14_002 => 0.625,
            14_003..=14_005 => 0.375,
            12_000..=20_999 => 0.125,
            _ => 0.0,
        };
        assert_eq!(*frame, [expected; 2], "frame {index}");
    }

    let result = fixture.run(&["project-pack", "beat.oxide.json", "album"]);
    assert!(result.status.success(), "{result:?}");
    fs::rename(fixture.0.join("album"), fixture.0.join("moved")).unwrap();
    fs::remove_file(fixture.0.join("long.wav")).unwrap();
    let result = fixture.run(&["project-export", "moved/project.oxide.json", "packed.wav"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::read(fixture.0.join("playlist.wav")).unwrap(),
        fs::read(fixture.0.join("packed.wav")).unwrap()
    );
    let missing = fixture.run(&["project-export", "beat.oxide.json", "missing.wav"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Audio clip 11"));
    assert!(!fixture.0.join("missing.wav").exists());
}

#[test]
fn pattern_clip_conversion_and_edits_preserve_links_timing_and_trailing_rest() {
    let fixture = Fixture::new();
    fixture.wave_samples(1, &[8192]);
    let path = fixture.0.join("beat.oxide.json");
    let mut project = Project {
        bpm: 137.25,
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    };
    project.tracks[0].sample = Some("sample.wav".into());
    project.pattern.set(0, 0, 127).unwrap();
    let mut named = Pattern::default();
    for step in [0, 7, 15] {
        named.set(0, step, 127).unwrap();
    }
    project.patterns.push(NamedPattern {
        id: 42,
        name: "Verse".into(),
        pattern: named,
        note_tracks: Vec::new(),
    });
    let mut variation = Pattern::default();
    variation.set(0, 2, 127).unwrap();
    project.arrangement = vec![
        ArrangementBar::Main {},
        ArrangementBar::Pattern { pattern_id: 42 },
        ArrangementBar::Variation { pattern: variation },
        ArrangementBar::Pattern { pattern_id: 42 },
        ArrangementBar::Rest {},
    ];
    let mut legacy = serde_json::to_value(&project).unwrap();
    legacy["format_version"] = 5.into();
    fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let export = |name: &str| {
        let out = fixture.run(&["project-export", "beat.oxide.json", name]);
        assert!(out.status.success(), "{out:?}");
        fixture.0.join(name)
    };
    let before = export("legacy.wav");
    let converted = fixture.edit(concat!(
        r#"{"command":"convert_arrangement_to_pattern_clips"}"#,
        "\nundo\nsave\nredo\nsave\nquit\n",
    ));
    assert!(converted.status.success(), "{converted:?}");
    let timeline = Project::load(&path).unwrap().pattern_timeline.unwrap();
    assert_eq!(timeline.min_bars, 5);
    assert_eq!(timeline.clips.len(), 4);
    assert_eq!(
        fs::read(before).unwrap(),
        fs::read(export("converted.wav")).unwrap()
    );

    let rejected = fixture.edit(concat!(
        r#"[{"command":"remove_pattern_clip","clip_id":1},"#,
        r#"{"command":"move_pattern_clip","clip_id":4,"lane":0,"start_step":27}]"#,
        "\nsave\nquit\n",
    ));
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("overlap"));
    assert_eq!(
        Project::load(&path).unwrap().pattern_timeline,
        Some(timeline)
    );

    let edited = fixture.edit(concat!(
        r#"{"command":"move_pattern_clip","clip_id":4,"lane":1,"start_step":27}"#,
        "\nundo\nredo\n",
        r#"{"command":"set_pattern_step","pattern_id":42,"track_id":1,"step":5,"velocity":127}"#,
        "\n",
        r#"{"command":"add_pattern_clip","clip":{"id":15,"lane":2,"start_step":51,"source":{"type":"main"}}}"#,
        "\nsave\nquit\n",
    ));
    assert!(edited.status.success(), "{edited:?}");
    let info = fixture.run(&["project-info", "beat.oxide.json"]);
    assert!(String::from_utf8_lossy(&info.stdout).contains("Pattern clip 4: lane 2, step 27"));
    let result = export("moved.wav");
    let audio = oxide_dsp::sample::AudioSample::load(&result).unwrap();
    let clock = oxide_core::sequencer::Transport::new(8000, 137.25).unwrap();
    let expected: Vec<_> = [
        (0, 0.25),
        (16, 0.25),
        (21, 0.25),
        (23, 0.25),
        (27, 0.25),
        (31, 0.25),
        (32, 0.25),
        (34, 0.5),
        (42, 0.25),
        (51, 0.25),
    ]
    .map(|(step, value)| (clock.step_frame(step) as usize, [value; 2]))
    .to_vec();
    let frames = audio.samples.as_chunks::<2>().0;
    assert_eq!(frames.len(), clock.step_frame(80) as usize);
    let audible: Vec<_> = frames
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, frame)| *frame != [0.0; 2])
        .collect();
    assert_eq!(audible, expected);

    let detached = fixture.edit(concat!(
        r#"{"command":"remove_pattern_and_keep_bars","pattern_id":42}"#,
        "\nsave\nquit\n",
    ));
    assert!(detached.status.success(), "{detached:?}");
    assert_eq!(
        fs::read(result).unwrap(),
        fs::read(export("detached.wav")).unwrap()
    );
}

#[test]
fn clip_trim_split_fades_and_gain_round_trip_into_wav() {
    let fixture = Fixture::new();
    let mut source = vec![8192; 8000];
    source[4000..].fill(16384);
    fixture.wave_samples(1, &source);
    let path = fixture.0.join("beat.oxide.json");
    Project {
        bpm: 120.0,
        sample_rate: 8000,
        master_volume: 1.0,
        ..Project::default()
    }
    .save_new(&path)
    .unwrap();
    let edits = fixture.edit(concat!(
        r#"[{"command":"add_audio_clip","clip":{"id":11,"sample":"sample.wav","lane":0,"start_step":2,"duration_seconds":1}},"#,
        r#"{"command":"trim_audio_clip","clip_id":11,"start_step":3,"source_in":0.125,"source_out":0.875},"#,
        r#"{"command":"split_audio_clip","clip_id":11,"new_clip_id":27,"step":6},"#,
        r#"{"command":"set_audio_clip_fades","clip_id":11,"fade_in":0.002,"fade_out":0},"#,
        r#"{"command":"set_audio_clip_fades","clip_id":27,"fade_in":0,"fade_out":0.002}]"#,
        "\nundo\nredo\n",
        r#"{"command":"set_audio_clip_gain","clip_id":11,"gain_db":-6.0206}"#,
        "\nundo\nsave\nquit\n",
    ));
    assert!(edits.status.success(), "{edits:?}");
    assert_eq!(
        Project::load(&path).unwrap().audio_clips[0].region.gain_db,
        0.0
    );
    let edits = fixture.edit(concat!(
        r#"{"command":"set_audio_clip_gain","clip_id":11,"gain_db":-6.0206}"#,
        "\nundo\nredo\nsave\nquit\n",
    ));
    assert!(edits.status.success(), "{edits:?}");
    let project = Project::load(&path).unwrap();
    let [left, right] = project.audio_clips.as_slice() else {
        panic!("Expected the two split regions");
    };
    assert_eq!(left.region.source_out, Some(0.5));
    assert_eq!(left.region.gain_db, -6.0206);
    assert_eq!(right.region.source_in, 0.5);
    assert_eq!(right.region.source_out, Some(0.875));
    assert_eq!(right.region.gain_db, 0.0);
    let rejected = fixture.edit(concat!(
        r#"{"command":"set_audio_clip_gain","clip_id":27,"gain_db":13}"#,
        "\nsave\nquit\n",
    ));
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("between -60 and +12 dB"));
    assert_eq!(Project::load(&path).unwrap(), project);
    let export = fixture.run(&[
        "project-export",
        "beat.oxide.json",
        "edits.wav",
        "--format",
        "float32",
    ]);
    assert!(export.status.success(), "{export:?}");
    let rendered = oxide_dsp::sample::AudioSample::load(&fixture.0.join("edits.wav")).unwrap();
    let frames = rendered.samples.as_chunks::<2>().0;
    assert_eq!(frames[2999], [0.0; 2]);
    assert_eq!(frames[3000], [0.0; 2]);
    assert!((frames[3001][0] - 0.125 / 15.0).abs() < 1e-6);
    assert_eq!(frames[3015], [0.125; 2]);
    assert_eq!(frames[5999], [0.125; 2]);
    assert_eq!(frames[6000], [0.5; 2]);
    assert_eq!(frames[8984], [0.5; 2]);
    assert_eq!(frames[8999], [0.0; 2]);
    assert_eq!(frames[9000], [0.0; 2]);
    let original = oxide_dsp::sample::AudioSample::load(&fixture.0.join("sample.wav")).unwrap();
    assert_eq!(original.samples.len(), 8000);
}

#[test]
fn creates_portable_project_and_reports_missing_media_after_move() {
    let fixture = Fixture::new();
    fixture.wave();
    let args = [
        "project-new",
        "beat.oxide.json",
        "sample.wav",
        "sample.wav",
        "sample.wav",
        "sample.wav",
        "137.25",
        "0.3",
    ];
    let created = fixture.run(&args);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let path = fixture.0.join("beat.oxide.json");
    let project = Project::load(&path).unwrap();
    assert_eq!(project.bpm, 137.25);
    assert_eq!(project.master_volume, 0.3);
    assert_eq!(project.pattern, Pattern::drum_demo());
    assert!(project
        .tracks
        .iter()
        .all(|track| track.sample.as_deref() == Some(Path::new("sample.wav"))));
    let before = fs::read(&path).unwrap();
    assert!(!fixture.run(&args).status.success());
    assert_eq!(fs::read(&path).unwrap(), before);

    let moved = fixture.0.join("moved");
    fs::create_dir(&moved).unwrap();
    fs::rename(&path, moved.join("beat.oxide.json")).unwrap();
    fs::rename(fixture.0.join("sample.wav"), moved.join("sample.wav")).unwrap();
    let info = fixture.run(&["project-info", "moved/beat.oxide.json"]);
    assert!(info.status.success());
    assert_eq!(
        String::from_utf8_lossy(&info.stdout)
            .matches("available")
            .count(),
        4
    );
    fs::remove_file(moved.join("sample.wav")).unwrap();
    let info = fixture.run(&["project-info", "moved/beat.oxide.json"]);
    assert!(info.status.success());
    assert_eq!(
        String::from_utf8_lossy(&info.stdout)
            .matches("missing")
            .count(),
        4
    );
    let play = fixture.run(&["project-play", "moved/beat.oxide.json"]);
    assert_eq!(play.status.code(), Some(1));
    let message = String::from_utf8_lossy(&play.stderr);
    assert!(message.contains("Track 1 (Kick)"), "{message}");
    assert!(message.contains("sample.wav"), "{message}");
}

#[test]
fn invalid_parameters_and_unreadable_samples_do_not_create_a_document() {
    let fixture = Fixture::new();
    fixture.wave();
    for args in [
        [
            "project-new",
            "bad.oxide.json",
            "sample.wav",
            "sample.wav",
            "sample.wav",
            "sample.wav",
            "NaN",
        ],
        [
            "project-new",
            "bad.oxide.json",
            "absent.wav",
            "sample.wav",
            "sample.wav",
            "sample.wav",
            "120",
        ],
    ] {
        assert_eq!(fixture.run(&args).status.code(), Some(1));
        assert!(!fixture.0.join("bad.oxide.json").exists());
    }
    fs::write(fixture.0.join("broken.oxide.json"), b"{truncated").unwrap();
    assert_eq!(
        fixture
            .run(&["project-info", "broken.oxide.json"])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn editor_batches_undo_redo_and_explicit_save_survive_reopening() {
    let fixture = Fixture::new();
    let path = fixture.0.join("beat.oxide.json");
    let original = Project::default();
    original.save_new(&path).unwrap();
    let batch = r#"[{"command":"set_bpm","bpm":137.25},{"command":"set_step","track_id":1,"step":15,"velocity":99},{"command":"set_master_volume","volume":0.3},{"command":"set_sample","track_id":1,"sample":"samples/kick.wav"}]"#;
    let edited = fixture.edit(&format!("{batch}\nundo\nsave\nquit\n"));
    assert!(
        edited.status.success(),
        "{}",
        String::from_utf8_lossy(&edited.stderr)
    );
    assert_eq!(Project::load(&path).unwrap(), original);
    let edited = fixture.edit(&format!("{batch}\nundo\nredo\nshow\nsave\nquit\n"));
    assert!(
        edited.status.success(),
        "{}",
        String::from_utf8_lossy(&edited.stderr)
    );
    let changed = Project::load(&path).unwrap();
    assert_eq!(changed.bpm, 137.25);
    assert_eq!(changed.pattern.get(0, 15), Some(99));
    assert_eq!(changed.master_volume, 0.3);
    assert_eq!(changed.tracks[0].sample, Some("samples/kick.wav".into()));
    // EOF and quit both discard unsaved edits, even after a previous save.
    for ending in ["", "quit\n"] {
        assert!(fixture
            .edit(&format!("{{\"command\":\"set_bpm\",\"bpm\":90}}\n{ending}"))
            .status
            .success());
        assert_eq!(Project::load(&path).unwrap(), changed);
    }
}

#[test]
fn editor_rejects_malformed_and_invalid_batches_without_partial_saves() {
    let fixture = Fixture::new();
    let path = fixture.0.join("beat.oxide.json");
    let original = Project::default();
    original.save_new(&path).unwrap();
    let result = fixture.edit(concat!(
        "{broken\n",
        "[{\"command\":\"set_bpm\",\"bpm\":90},{\"command\":\"set_step\",\"track_id\":1,\"step\":16,\"velocity\":99}]\n",
        "save\nquit\n"
    ));
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(Project::load(&path).unwrap(), original);
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .matches("Edit rejected:")
            .count(),
        2
    );
}

#[test]
fn stdio_mcp_reads_project_and_recovers_from_invalid_messages() {
    let fixture = Fixture::new();
    let path = fixture.0.join("beat.oxide.json");
    let project = Project {
        bpm: 121.5,
        ..Project::default()
    };
    project.save_new(&path).unwrap();
    let original = fs::read(&path).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oxide-app"))
        .arg("mcp")
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", "x".repeat(70_000)).unwrap();
    input.write_all(br#"invalid json
{"jsonrpc":"2.0","id":1,"method":"tools/list"}
{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"future","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_project_summary","arguments":{"path":"elsewhere"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_project_summary","arguments":{}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"save_project","arguments":{}}}
"#).unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 8);
    assert_eq!(replies[4]["result"]["tools"].as_array().unwrap().len(), 2);
    assert_eq!(replies[7]["error"]["code"], -32602);
    assert_eq!(replies[0]["error"]["code"], -32600);
    assert_eq!(replies[1]["error"]["code"], -32700);
    assert_eq!(replies[2]["error"]["code"], -32002);
    assert_eq!(replies[3]["id"], "init");
    assert_eq!(replies[3]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        replies[4]["result"]["tools"][0]["name"],
        "get_project_summary"
    );
    assert_eq!(replies[5]["error"]["code"], -32602);
    let summary = &replies[6]["result"]["structuredContent"];
    assert_eq!(summary["bpm"], 121.5);
    assert_eq!(summary["tracks"][0]["id"], project.tracks[0].id);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn editable_mcp_batches_undo_and_saves_only_on_request() {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader};

    let fixture = Fixture::new();
    let path = fixture.0.join("beat.oxide.json");
    let initial = Project::default();
    initial.save_new(&path).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oxide-app"))
        .arg("mcp")
        .arg(&path)
        .arg("--edit")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","clientInfo":{"name":"test","version":"1"},"capabilities":{}}})).unwrap();
    reader.read_line(&mut line).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    {
        let mut id = 0;
        let mut call = |name: &str, arguments: Value| {
            id += 1;
            writeln!(input,"{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})).unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        let step = |index, velocity| json!({"track_id":1,"step":index,"velocity":velocity});
        let batch = json!({"steps":[step(0,80),step(15,110)]});
        assert_eq!(
            call("set_main_steps", batch)["result"]["structuredContent"]["changed"],
            true
        );
        assert_eq!(
            call("undo", json!({}))["result"]["structuredContent"]["changed"],
            true
        );
        let grid = call("get_main_pattern", json!({}));
        assert_eq!(
            grid["result"]["structuredContent"]["pattern"],
            json!(initial.pattern)
        );
        let invalid = json!({"steps":[step(2,100),step(16,90)]});
        assert_eq!(
            call("set_main_steps", invalid)["result"]["structuredContent"]["code"],
            "edit_rejected"
        );
        let oversized = json!({"steps":vec![step(0,1);65]});
        assert_eq!(call("set_main_steps", oversized)["error"]["code"], -32602);
        assert_eq!(
            call("redo", json!({}))["result"]["structuredContent"]["changed"],
            true
        );
        assert_eq!(Project::load(&path).unwrap(), initial);
        assert_eq!(
            call("save_project", json!({}))["result"]["structuredContent"]["saved"],
            true
        );
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    let mut expected = initial;
    expected.pattern.set(0, 0, 80).unwrap();
    expected.pattern.set(0, 15, 110).unwrap();
    assert_eq!(Project::load(&path).unwrap(), expected);
}
