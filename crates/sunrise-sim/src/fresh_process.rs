//! Fixtures that need a process of their own (process-wide registries, a fresh worldgen table)
//! run one child per case through this helper, which also checks that the child ran its test.
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const FRESH_PROCESS_LIMIT: Duration = Duration::from_secs(900);

/// True in the child selected for the exact libtest name `name`. In the parent,
/// run that child to completion and return false so the caller skips its body.
pub(crate) fn in_fresh_test_process(name: &str) -> bool {
    const CHILD: &str = "SUNRISE_FRESH_TEST_CHILD";
    if std::env::var(CHILD).is_ok_and(|child| child == name) {
        return true;
    }
    run_in_fresh_process(name, CHILD, name);
    false
}

/// Run the ignored-or-not test `name` alone in a new process with `flag` set to `case`, and fail
/// unless that child exited cleanly and ran exactly one test (`--exact` with a name no test has
/// runs nothing and still exits 0).
pub(crate) fn run_in_fresh_process(name: &str, flag: &str, case: &str) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            name,
            "--exact",
            "--include-ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(flag, case)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Drain both pipes in background threads so the child cannot deadlock on full pipes.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + FRESH_PROCESS_LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{name} ({case}) did not finish within {FRESH_PROCESS_LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let out = Output {
        status,
        stdout: out_reader.join().unwrap(),
        stderr: err_reader.join().unwrap(),
    };
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success()
            && report
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "{name} ({case}) failed in its own process:\n{report}"
    );
}
