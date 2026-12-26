#![cfg(target_os = "linux")]

use std::sync::Arc;
use sunrise_client_render::audio::test_output_callbacks;

#[global_allocator]
static ALLOC: sunrise_threads::heap_sample::SamplingAllocator =
    sunrise_threads::heap_sample::SamplingAllocator;

#[test]
fn both_output_callbacks_keep_their_workers_out_of_heap_samples() {
    use std::sync::Barrier;
    use sunrise_threads::heap_sample::{self, Config};

    let ready = Arc::new(Barrier::new(4));
    let run = Arc::new(Barrier::new(4));
    let mut workers = Vec::new();
    for (name, error_first) in [("audio-data-test", false), ("audio-err-test", true)] {
        let (ready, run) = (ready.clone(), run.clone());
        workers.push(
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    let (mut data, mut error) = test_output_callbacks();
                    let mut buffer = [0.0; 2048];
                    let (_, warnings) = sunrise_level::test_log::capture(|| {
                        ready.wait();
                        run.wait();
                        if error_first {
                            error();
                        }
                        data(&mut buffer);
                        if !error_first {
                            error();
                        }
                    });
                    assert!(
                        warnings
                            .iter()
                            .any(|warning| warning.contains("Sunrise: audio stream error:"))
                    );
                })
                .unwrap(),
        );
    }
    let (control_ready, control_run) = (ready.clone(), run.clone());
    workers.push(
        std::thread::Builder::new()
            .name("heap-control".into())
            .spawn(move || {
                control_ready.wait();
                control_run.wait();
                std::hint::black_box(vec![0u8; 8192]);
            })
            .unwrap(),
    );

    ready.wait();
    let session = heap_sample::start(Config {
        interval: 1,
        block_s: 1.0,
    })
    .unwrap();
    run.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    let profile = session.stop().unwrap();
    assert!(
        profile
            .agg
            .threads
            .iter()
            .any(|name| name == "heap-control")
    );
    assert!(
        !profile
            .agg
            .threads
            .iter()
            .any(|name| name.starts_with("audio-"))
    );
}
