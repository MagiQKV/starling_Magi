use super::*;
use std::process::Command;
#[cfg(target_os = "linux")]
use std::sync::PoisonError;

const CHILD_ENV: &str = "SUNRISE_TEST_STARTUP_GPU_ENV_CHILD";
const TEST_NAME: &str =
    "client_perf::tests::gpu_env::startup_capture_ignores_inherited_gpu_pass_and_detail_env_vars";

#[test]
#[ignore = "daily"]
fn startup_capture_ignores_inherited_gpu_pass_and_detail_env_vars() {
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .env(CHILD_ENV, "1")
            .env(ENV_PASS_TIMING, "1")
            .env(ENV_PASS_DETAIL, "1")
            .args(["--exact", TEST_NAME, "--include-ignored", "--nocapture"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success()
                && stdout
                    .lines()
                    .any(|line| line.starts_with("test result: ok. 1 passed;")),
            "child test failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
        return;
    }

    #[cfg(target_os = "linux")]
    let _sampled_lock = crate::perf_types::SAMPLED_TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        env_gpu(
            std::env::var_os(ENV_PASS_TIMING).as_deref(),
            std::env::var_os(ENV_PASS_DETAIL).as_deref(),
        ),
        GpuSwitch::Detail
    );

    let scratch = Scratch::new("startup-gpu-env");
    for (requested, expected_mode) in [
        (GpuSwitch::Off, GpuMode::Off),
        (GpuSwitch::Passes, GpuMode::Passes),
        (GpuSwitch::Detail, GpuMode::Detail),
    ] {
        let capture =
            StartupCapture::start(&scratch.0, SLOW_FRAME_MS, Threads::Main, requested).unwrap();
        let (mut perf, handed_off, spans_were_on) = capture.handoff();
        spans::restore_here(spans_were_on);
        assert!(perf.stop(perf.now(), R::Normal));
        let saved = perf.take_saved(true).pop().unwrap().unwrap();
        let decoded = read(&saved.path);

        assert_eq!(handed_off, requested);
        assert_eq!(
            decoded.start[0].options.as_ref().unwrap().gpu(),
            expected_mode
        );
        assert_eq!(saved.gpu, expected_mode);
    }
}
