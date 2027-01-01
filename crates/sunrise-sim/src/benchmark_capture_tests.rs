use std::fs;

use sunrise_bench::{Hardware, ProfileGpu, ProfileThreads, Profiling};
use sunrise_perf_format::{CaptureWriter, Field, v1};

use super::*;
use crate::perf_types::ProfileSide;

struct FakeControl {
    commands: Vec<String>,
    reply: Result<Value, String>,
}

impl FakeControl {
    fn ok_stopped(stopped: Stopped) -> Self {
        Self {
            commands: Vec::new(),
            reply: Ok(serde_json::to_value(stopped).unwrap()),
        }
    }

    fn reply(reply: Result<Value, String>) -> Self {
        Self {
            commands: Vec::new(),
            reply,
        }
    }
}

impl ControlCall for FakeControl {
    fn call(&mut self, line: &str) -> Result<Value, String> {
        self.commands.push(line.to_owned());
        self.reply.clone()
    }
}

fn sample_report(scenario: &str) -> Report {
    let mut report = Report::with_hardware(Kind::Game, App::default(), Hardware::default());
    report.conditions.scenario = Some(scenario.to_owned());
    report
}

fn write_staging_capture(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = fs::File::create(path).unwrap();
    let mut writer = CaptureWriter::new(file).unwrap();
    writer
        .write(Field::Start(v1::Start {
            side: v1::Side::Client as i32,
            ..Default::default()
        }))
        .unwrap();
    writer
        .write(Field::Stop(v1::Stop {
            side: v1::Side::Client as i32,
            t: 1.0,
            ..Default::default()
        }))
        .unwrap();
    writer.finish().unwrap();
}

fn read_disk_report(path: &Path) -> Report {
    Report::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

fn read_capture_file(path: &Path) -> v1::Capture {
    sunrise_perf::read_capture(&fs::read(path).unwrap()).unwrap()
}

fn stopped_reply(path: &str, gpu: GpuSwitch, complete: bool) -> Stopped {
    Stopped {
        ok: true,
        sides: vec![ProfileSide::Client],
        path: path.to_owned(),
        open_at: None,
        removed: Vec::new(),
        samples_missing: false,
        dropped_required: false,
        gpu,
        complete,
    }
}

#[test]
fn complete_capture_places_sibling_with_matching_disk_and_embedded_reports() {
    let dir = tempfile::tempdir().unwrap();
    let game_dir = dir.path().join("game");
    let home = dir.path().join("home");
    let rel = "reports/profile-complete.hzperf";
    let staging = home.join(rel);
    write_staging_capture(&staging);

    let profile = Profile {
        startup: true,
        threads: Threads::All,
    };
    let started = StartedCapture {
        path: rel.to_owned(),
        gpu: Some(GpuSwitch::Off),
    };
    let mut control = FakeControl::ok_stopped(stopped_reply(rel, GpuSwitch::Off, true));
    let mut report = sample_report("travel");
    let mut kept: Option<Report> = None;

    let written = finish_benchmark(
        &mut control,
        &game_dir,
        &home,
        Some(profile),
        Some(&started),
        &mut report,
        |h, r| {
            assert_eq!(h, home.as_path());
            kept = Some(r.clone());
        },
    )
    .unwrap();

    assert_eq!(control.commands, [STOP_CAPTURE]);
    assert_eq!(written, report.file_path(&game_dir.join("benchmarks")));
    let sibling = written.with_extension("hzperf");
    let sibling_name = sibling.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(sibling.exists());
    assert!(!staging.exists(), "staging capture should be removed");

    let expected = Some(Profiling {
        recording: true,
        threads: Some(ProfileThreads::All),
        gpu: Some(ProfileGpu::Off),
        startup: true,
        complete: true,
    });
    let disk = read_disk_report(&written);
    let capture = read_capture_file(&sibling);
    assert_eq!(capture.bench.len(), 1);
    let embedded = Report::parse(&capture.bench[0].report_json).unwrap();
    let outbox = kept.unwrap();

    assert_eq!(disk.conditions.profiling, expected);
    assert_eq!(embedded.conditions.profiling, expected);
    assert_eq!(outbox.conditions.profiling, expected);
    assert_eq!(disk.captures, std::slice::from_ref(&sibling_name));
    assert!(embedded.captures.is_empty());
    assert_eq!(outbox.captures, [sibling_name]);
}

#[test]
fn stop_failure_or_early_ended_capture_marks_report_incomplete_without_sibling() {
    let cases = [
        Ok(serde_json::json!({ "error": "no client capture is running" })),
        Err("profile client stop: broken pipe".to_owned()),
    ];
    for (i, reply) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join(format!("game-{i}"));
        let home = dir.path().join(format!("home-{i}"));
        let rel = "reports/profile-early.hzperf";
        let staging = home.join(rel);
        write_staging_capture(&staging);

        let profile = Profile {
            startup: false,
            threads: Threads::Main,
        };
        let started = StartedCapture {
            path: rel.to_owned(),
            gpu: Some(GpuSwitch::Off),
        };
        let mut control = FakeControl::reply(reply);
        let mut report = sample_report("village");
        let mut kept: Option<Report> = None;

        let written = finish_benchmark(
            &mut control,
            &game_dir,
            &home,
            Some(profile),
            Some(&started),
            &mut report,
            |_, r| kept = Some(r.clone()),
        )
        .unwrap();

        let expected = Some(Profiling {
            recording: true,
            threads: Some(ProfileThreads::Main),
            gpu: Some(ProfileGpu::Off),
            startup: false,
            complete: false,
        });
        let disk = read_disk_report(&written);
        let outbox = kept.unwrap();
        assert_eq!(disk.conditions.profiling, expected);
        assert_eq!(outbox.conditions.profiling, expected);
        assert!(disk.captures.is_empty());
        assert!(outbox.captures.is_empty());
        assert!(!written.with_extension("hzperf").exists());
        assert!(read_capture_file(&staging).bench.is_empty());
    }
}

#[test]
fn different_capture_path_at_stop_is_rejected_as_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let game_dir = dir.path().join("game");
    let home = dir.path().join("home");
    let started_rel = "reports/profile-started.hzperf";
    let stopped_rel = "reports/profile-other.hzperf";
    write_staging_capture(&home.join(started_rel));
    write_staging_capture(&home.join(stopped_rel));

    let profile = Profile {
        startup: false,
        threads: Threads::Main,
    };
    let started = StartedCapture {
        path: started_rel.to_owned(),
        gpu: Some(GpuSwitch::Off),
    };
    let mut control = FakeControl::ok_stopped(stopped_reply(stopped_rel, GpuSwitch::Passes, true));
    let mut report = sample_report("forest");
    let mut kept: Option<Report> = None;

    let written = finish_benchmark(
        &mut control,
        &game_dir,
        &home,
        Some(profile),
        Some(&started),
        &mut report,
        |_, r| kept = Some(r.clone()),
    )
    .unwrap();

    let disk = read_disk_report(&written);
    let outbox = kept.unwrap();
    assert!(!disk.conditions.profiling.unwrap().complete);
    assert!(!outbox.conditions.profiling.unwrap().complete);
    assert_eq!(
        disk.conditions.profiling.unwrap().gpu,
        Some(ProfileGpu::Off)
    );
    assert!(disk.captures.is_empty());
    assert!(!written.with_extension("hzperf").exists());
    assert!(home.join(started_rel).exists());
    assert!(home.join(stopped_rel).exists());
    assert!(read_capture_file(&home.join(stopped_rel)).bench.is_empty());
}

#[test]
fn placement_failure_marks_disk_report_incomplete_with_no_conflicting_embedded_copy() {
    let dir = tempfile::tempdir().unwrap();
    let game_dir = dir.path().join("game");
    let home = dir.path().join("home");
    let rel = "reports/profile-place-fail.hzperf";
    let staging = home.join(rel);
    write_staging_capture(&staging);

    let profile = Profile {
        startup: false,
        threads: Threads::Main,
    };
    let started = StartedCapture {
        path: rel.to_owned(),
        gpu: Some(GpuSwitch::Off),
    };
    let mut control = FakeControl::ok_stopped(stopped_reply(rel, GpuSwitch::Off, true));
    let mut report = sample_report("ocean");
    let blocked_sibling = report
        .file_path(&game_dir.join("benchmarks"))
        .with_extension("hzperf");
    fs::create_dir_all(&blocked_sibling).unwrap();
    let mut kept: Option<Report> = None;

    let written = finish_benchmark(
        &mut control,
        &game_dir,
        &home,
        Some(profile),
        Some(&started),
        &mut report,
        |_, r| kept = Some(r.clone()),
    )
    .unwrap();

    let disk = read_disk_report(&written);
    let outbox = kept.unwrap();
    assert!(!disk.conditions.profiling.unwrap().complete);
    assert!(!outbox.conditions.profiling.unwrap().complete);
    assert!(disk.captures.is_empty());
    assert!(outbox.captures.is_empty());

    let stray_tmp: Vec<_> = fs::read_dir(game_dir.join("benchmarks"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(stray_tmp.is_empty(), "leftover tmp files: {stray_tmp:?}");
    assert!(staging.exists());
    assert!(read_capture_file(&staging).bench.is_empty());
}

#[test]
fn dropped_required_or_missing_samples_marks_both_disk_and_embedded_incomplete() {
    let cases = [(true, false), (false, true)];
    for (i, (dropped_required, samples_missing)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join(format!("game-{i}"));
        let home = dir.path().join(format!("home-{i}"));
        let rel = "reports/profile-degraded.hzperf";
        write_staging_capture(&home.join(rel));

        let profile = Profile {
            startup: false,
            threads: Threads::Main,
        };
        let started = StartedCapture {
            path: rel.to_owned(),
            gpu: Some(GpuSwitch::Off),
        };
        let mut stopped = stopped_reply(rel, GpuSwitch::Off, false);
        stopped.dropped_required = dropped_required;
        stopped.samples_missing = samples_missing;
        let mut control = FakeControl::ok_stopped(stopped);
        let mut report = sample_report("mountain");
        let mut kept: Option<Report> = None;

        let written = finish_benchmark(
            &mut control,
            &game_dir,
            &home,
            Some(profile),
            Some(&started),
            &mut report,
            |_, r| kept = Some(r.clone()),
        )
        .unwrap();

        let sibling = written.with_extension("hzperf");
        let sibling_name = sibling.file_name().unwrap().to_str().unwrap().to_owned();
        let disk = read_disk_report(&written);
        let capture = read_capture_file(&sibling);
        assert_eq!(capture.bench.len(), 1);
        let embedded = Report::parse(&capture.bench[0].report_json).unwrap();
        let outbox = kept.unwrap();

        assert!(!disk.conditions.profiling.unwrap().complete);
        assert!(!embedded.conditions.profiling.unwrap().complete);
        assert!(!outbox.conditions.profiling.unwrap().complete);
        assert_eq!(disk.conditions.profiling, embedded.conditions.profiling);
        assert_eq!(disk.captures, [sibling_name]);
        assert!(!home.join(rel).exists());
    }
}

#[test]
fn effective_gpu_mode_propagates_from_stop_to_disk_and_embedded_reports() {
    let cases = [
        (GpuSwitch::Passes, ProfileGpu::Passes),
        (GpuSwitch::Detail, ProfileGpu::Detail),
    ];
    for (i, (gpu_switch, expected_gpu)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join(format!("game-{i}"));
        let home = dir.path().join(format!("home-{i}"));
        let rel = "reports/profile-gpu.hzperf";
        write_staging_capture(&home.join(rel));

        let profile = Profile {
            startup: false,
            threads: Threads::Main,
        };
        let started = StartedCapture {
            path: rel.to_owned(),
            gpu: Some(GpuSwitch::Off),
        };
        let mut control = FakeControl::ok_stopped(stopped_reply(rel, gpu_switch, true));
        let mut report = sample_report("travel");
        let mut kept: Option<Report> = None;

        let written = finish_benchmark(
            &mut control,
            &game_dir,
            &home,
            Some(profile),
            Some(&started),
            &mut report,
            |_, r| kept = Some(r.clone()),
        )
        .unwrap();

        let sibling = written.with_extension("hzperf");
        let disk = read_disk_report(&written);
        let capture = read_capture_file(&sibling);
        assert_eq!(capture.bench.len(), 1);
        let embedded = Report::parse(&capture.bench[0].report_json).unwrap();
        let outbox = kept.unwrap();

        assert_eq!(disk.conditions.profiling.unwrap().gpu, Some(expected_gpu));
        assert_eq!(
            embedded.conditions.profiling.unwrap().gpu,
            Some(expected_gpu)
        );
        assert_eq!(outbox.conditions.profiling.unwrap().gpu, Some(expected_gpu));
        assert_eq!(disk.conditions.profiling, embedded.conditions.profiling);
    }
}
