//! Fixtures that need a process of their own (process-wide registries, a fresh worldgen table)
//! run one child per case through this helper, which also checks that the child ran its test.
use std::process::Command;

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
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            name,
            "--exact",
            "--include-ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(flag, case)
        .output()
        .unwrap();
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
