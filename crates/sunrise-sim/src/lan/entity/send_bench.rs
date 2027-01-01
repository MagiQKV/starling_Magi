//! Opt-in K9 tracker tick benchmark; normal tests and `--ignored` alone do not measure.

use super::*;
use std::time::{Duration, Instant};

#[cfg(feature = "tracker-send-bench")]
#[global_allocator]
static ALLOCATOR: sunrise_threads::GameAllocator = sunrise_threads::GAME_ALLOCATOR;

struct Scene {
    level: Entities,
    fixture: TrackFixture,
    trackers: Vec<Tracker>,
    out: Vec<Vec<super::super::Body>>,
    chunks: crate::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
}

impl Scene {
    fn new(viewers: usize, entities: usize) -> Self {
        Self {
            level: Entities::default(),
            fixture: TrackFixture {
                rows: (0..entities)
                    .map(|i| {
                        let kind = if i < viewers {
                            entity_types::PLAYER
                        } else {
                            entity_types::ZOMBIE
                        };
                        let mut row = FixtureRow::new(i as i32 + 1, i as u128 + 1, kind).at([
                            (i % 8) as f64,
                            64.0,
                            ((i / 8) % 8) as f64,
                        ]);
                        row.on_ground = true;
                        row
                    })
                    .collect(),
                riding: Riding::default(),
            },
            trackers: (0..viewers).map(|_| Tracker::default()).collect(),
            out: vec![Vec::new(); viewers],
            chunks: (-2..=2)
                .flat_map(|x| (-2..=2).map(move |z| (x, z)))
                .collect(),
        }
    }

    fn step(&mut self, tick: usize) -> Duration {
        for (i, row) in self.fixture.rows.iter_mut().enumerate() {
            row.position[0] = (i % 8) as f64 + (tick % 64) as f64 / 32.0;
            row.yaw = (tick % 120) as f32 * 3.0;
            row.head_yaw = row.yaw;
        }
        // Full-tick samples include a receiver pairing again, as on a respawn.
        if tick.is_multiple_of(8) {
            let index = tick % self.trackers.len();
            self.trackers[index] = Tracker::default();
        }
        for out in &mut self.out {
            out.clear();
        }
        let mut viewers: Vec<_> = self
            .trackers
            .iter_mut()
            .zip(&mut self.out)
            .enumerate()
            .map(|(i, (tracker, out))| Viewer {
                entity_id: i as i32 + 1,
                sunrise: true,
                general_entity: true,
                attachment_sender: None,
                sources: None,
                far: &[],
                spectator: false,
                permission: 0,
                moved: true,
                position: self.fixture.rows[i].position,
                view_distance: 10,
                chunks: &self.chunks,
                tracker,
                out,
            })
            .collect();
        let keys = self.fixture.keys();
        let codec_context = sunrise_mod_runtime::attachments::SharedCodecContext::empty();
        let started = Instant::now();
        self.level.tick_with_context(
            &keys,
            &mut self.fixture,
            &codec_context,
            &mut viewers,
            None,
            |_, _| Some(5),
        );
        started.elapsed()
    }

    fn events(&mut self) -> Vec<Vec<(bool, i32)>> {
        self.trackers
            .iter_mut()
            .map(|t| {
                t.take_events()
                    .into_iter()
                    .map(|e| (e.start, e.entity))
                    .collect()
            })
            .collect()
    }
}

#[test]
#[ignore = "performance measurement; requires SUNRISE_SEND_BENCH=1 on an idle machine"]
fn tracker_send_benchmark() {
    if std::env::var("SUNRISE_SEND_BENCH").as_deref() != Ok("1") {
        eprintln!("Not measuring: explicitly set SUNRISE_SEND_BENCH=1 on an idle machine.");
        return;
    }
    assert!(
        !std::hint::black_box(cfg!(debug_assertions)),
        "build with --profile fast"
    );
    assert!(
        std::hint::black_box(cfg!(feature = "tracker-send-bench")),
        "build with --features tracker-send-bench for the game's allocator"
    );
    let cases = [
        (15, 63),
        (15, 64),
        (16, 63),
        (16, 64),
        (17, 65),
        (32, 128),
        (120, 120),
        (400, 400),
        (600, 600),
    ];
    println!(
        "SEND_BENCH {}",
        serde_json::json!({
            "workers": sunrise_threads::worker_count(),
            "allocator": "sunrise_threads::GameAllocator",
        })
    );
    for (viewers, entities) in cases {
        for round in 0..7 {
            let mut scene = Scene::new(viewers, entities);
            for tick in 1..=10 {
                scene.step(tick);
                let _ = scene.events();
            }
            let mut samples = Vec::with_capacity(20);
            let mut packets = 0;
            for tick in 11..=30 {
                samples.push(scene.step(tick).as_nanos());
                packets += scene.out.iter().map(Vec::len).sum::<usize>();
                let _ = scene.events();
            }
            assert!(packets > 0, "the scene must send packets");
            println!(
                "SEND_BENCH {}",
                serde_json::json!({
                    "viewers": viewers, "entities": entities, "round": round,
                    "phase": "tick_with_pairing",
                    "tick_ns": samples, "packets": packets,
                })
            );
        }
    }
}
