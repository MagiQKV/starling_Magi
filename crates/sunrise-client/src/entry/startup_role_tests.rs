//! A client-enabled binary started as a dedicated server, through `start` and `run_with`, reads its settings once.
use std::io::{BufRead, Write};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use super::{Startup, TICKET_ACTIVATION, start};
use mod_api::__private::game::TicketActivation;
use sunrise_hooks::settings::Store;
use sunrise_mod_package::selection::LaunchArguments;

const CHILD: &str = "SUNRISE_TEST_STARTUP_ROLE_CHILD";
const TEST: &str = "entry::startup_role_tests::a_dedicated_launch_reads_its_settings_once";
const GRAPHICS: &str = "hdr:true\nworkers:3\n";
const MARKER: &str = "sunrise-hdr-pending";
const LIMIT: Duration = Duration::from_secs(600);

/// A store with a file of its own: every settings load of the launch passes its one line here.
struct Probe;

static LOADS: AtomicUsize = AtomicUsize::new(0);

impl Store for Probe {
    fn file(&self) -> &'static str {
        "sunrise-startup-probe.txt"
    }
    fn owns(&self, key: &str) -> bool {
        key == "probe"
    }
    fn load(&self, _: &str, _: &str) {
        LOADS.fetch_add(1, Ordering::SeqCst);
    }
    fn save(&self, line: &mut dyn FnMut(&str, &str)) {
        line("probe", "1");
    }
    fn is_default(&self) -> bool {
        false
    }
}

static PROBE: Probe = Probe;

#[test]
#[ignore = "daily"]
fn a_dedicated_launch_reads_its_settings_once() {
    if std::env::var_os(CHILD).is_some() {
        return child();
    }
    // Any missing input fails here, by name, before a child starts; the child gets this absolute root.
    let resources = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
    ])
    .canonicalize()
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let game = scratch.path().join("server");
    std::fs::create_dir_all(&game).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    std::fs::write(
        game.join("server.properties"),
        format!(
            "server-ip=127.0.0.1\nserver-port={port}\nonline-mode=false\nlevel-seed=12345\nview-distance=3\nsimulation-distance=3\n"
        ),
    )
    .unwrap();
    std::fs::write(game.join("eula.txt"), "eula=true\n").unwrap();
    std::fs::write(game.join("sunrise-graphics.txt"), GRAPHICS).unwrap();
    std::fs::write(game.join(MARKER), "driver\n").unwrap();
    std::fs::write(game.join("sunrise-startup-probe.txt"), "probe:1\n").unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--ignored",
            "--exact",
            TEST,
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(&game)
        .env(CHILD, &resources)
        .env("SUNRISE_NO_AUDIO", "1")
        .env("SUNRISE_LAUNCHER_NO_SELF_UPDATE", "1")
        .env_remove("SUNRISE_JOB_THREADS")
        .env_remove("SUNRISE_WORKER_THREADS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, folder) in [
        ("SUNRISE_HOME", "home"),
        ("SUNRISE_LAUNCHER_HOME", "launcher"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CONFIG_HOME", "config"),
    ] {
        command.env(key, scratch.path().join(folder));
    }
    let mut server = Reaped(command.spawn().unwrap());
    let (lines, read) = std::sync::mpsc::channel::<String>();
    for stream in [
        Box::new(server.0.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>,
        Box::new(server.0.stderr.take().unwrap()),
    ] {
        let lines = lines.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stream)
                .lines()
                .map_while(Result::ok)
            {
                let _ = lines.send(line);
            }
        });
    }
    drop(lines);
    let mut console = server.0.stdin.take().unwrap();
    let mut log = Vec::new();
    let started = Instant::now();
    let mut stopped = false;
    loop {
        assert!(
            started.elapsed() < LIMIT,
            "the launch did not end in time:\n{}",
            log.join("\n")
        );
        match read.recv_timeout(LIMIT.saturating_sub(started.elapsed())) {
            Ok(line) => {
                // The console's `stop` ends the server as vanilla's does, so `run_with` returns.
                if !stopped && line.contains("Done (") {
                    console.write_all(b"stop\n").unwrap();
                    stopped = true;
                }
                log.push(line);
            }
            Err(RecvTimeoutError::Timeout) => {
                panic!("the launch did not end in time:\n{}", log.join("\n"))
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < LIMIT,
            "the launch did not exit in time:\n{}",
            log.join("\n")
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let log = log.join("\n");
    assert!(stopped, "the server never finished starting:\n{log}");
    assert!(status.success(), "the dedicated launch failed:\n{log}");
    assert!(
        log.contains("1 passed"),
        "the child must run the one test:\n{log}"
    );
    assert!(
        game.join(MARKER).is_file(),
        "a server launch consumed the desktop's HDR startup marker"
    );
    assert_eq!(
        std::fs::read_to_string(game.join("sunrise-graphics.txt")).unwrap(),
        GRAPHICS,
        "a server launch wrote sunrise-graphics.txt"
    );
}

/// The child server, killed and reaped however the test ends, so no wait outlives it.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The launch itself, in the server's folder: `--dedicated` through the real entry and `run_with`.
fn child() {
    sunrise_hooks::settings::register(&PROBE).unwrap();
    let cwd = std::env::current_dir().unwrap();
    let resources = std::env::var(CHILD).unwrap();
    let home = std::env::var_os("SUNRISE_HOME");
    let args = ["--resources", &resources, "--dedicated", "--nogui"].map(str::to_owned);
    let launch = LaunchArguments::parse(args.into_iter(), &cwd, &cwd, home.as_deref()).unwrap();
    let options = crate::game::Options::validate(launch.clone())
        .unwrap()
        .unwrap();
    TICKET_ACTIVATION.get_or_init(|| TicketActivation::take_for_startup().unwrap());
    let startup = Startup {
        launch,
        options,
        _capture: None,
    };
    start(Default::default(), |_, _| {}, startup);
    assert_eq!(
        LOADS.load(Ordering::SeqCst),
        1,
        "the launch loaded its settings more than once"
    );
    assert_eq!(
        sunrise_threads::jobs::pool().threads(),
        3,
        "the server did not take sunrise-graphics.txt's workers"
    );
}
