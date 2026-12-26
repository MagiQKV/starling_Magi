//! Run a daily in a fresh child process of its own test binary, and tell from libtest's own
//! summary that the child ran it: libtest exits 0 when `--exact` matches no test, so the exit
//! status alone would let a renamed test pass without running anything (#6462). The pack
//! dailies in `tests/` share the check through `test-support`.

/// True inside the fresh test process. The original test waits for that process, checks that it
/// ran `test` and that it passed, and returns.
#[cfg(test)]
pub(crate) fn isolated(test: &str) -> bool {
    const CHILD: &str = "SUNRISE_RENDER_ISOLATED_TEST";
    if std::env::var(CHILD).as_deref() == Ok(test) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", test])
        .env(CHILD, test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "isolated test {test}: {}",
        output.status
    );
    assert_ran_one(&stdout, test, "isolated test");
    false
}

/// libtest's own summary of a child that re-ran `test`: it ran one test, and that test passed.
pub fn assert_ran_one(stdout: &str, test: &str, label: &str) {
    assert!(
        stdout.lines().any(|line| line.trim() == "running 1 test"),
        "{label} {test}: the child ran no test of that name"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "{label} {test}: the child's test did not pass"
    );
}

#[cfg(test)]
mod tests {
    use super::assert_ran_one;

    /// A child that matched nothing, ran its test without passing it, or printed nothing fails
    /// its wrapper; one that ran its test and passed it doesn't.
    #[test]
    fn a_child_that_ran_no_test_or_did_not_pass_it_fails_its_wrapper() {
        let ran = "\nrunning 1 test\ntest pack ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 1.00s\n";
        assert_ran_one(ran, "pack", "fixture");
        let none = "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.00s\n";
        // One test ran but did not pass: the count check alone would let this through.
        let failed = "\nrunning 1 test\ntest pack ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 9 filtered out; finished in 1.00s\n";
        for stdout in [none, failed, ""] {
            let refused = std::panic::catch_unwind(|| assert_ran_one(stdout, "pack", "fixture"));
            assert!(refused.is_err(), "{stdout:?} passed");
        }
    }
}
