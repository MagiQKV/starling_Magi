use crate::common;

use common::{CLIENT, start, stop, write_capture};
use sunrise_perf::{SummaryOptions, read_capture, summarize};
use sunrise_perf_format::Field;
use sunrise_perf_format::v1::*;

fn string(id: u32, text: &str) -> Field {
    Field::String(StringEntry {
        side: CLIENT,
        id,
        text: text.into(),
    })
}

#[test]
fn a_client_summary_counts_frames_not_ticks() {
    let fields = vec![
        start(CLIENT, Kind::Client),
        string(1, "render"),
        string(2, "draw"),
        Field::Spans(SpanSummary {
            side: CLIENT,
            thread: 1,
            unit: Unit::Frame as i32,
            count: 100,
            spans: vec![SpanTotal {
                cpu_unmeasured: false,
                name: 2,
                parent: 0,
                depth: 0,
                wall_ms: 500.0,
                cpu_ms: 400.0,
                seen: 100,
            }],
            wall_ms_total: 1000.0,
            ..Default::default()
        }),
        stop(CLIENT, 5.0),
    ];
    let capture = read_capture(&write_capture(&fields).bytes).unwrap();
    let out = summarize(&capture, "run.hzperf", &SummaryOptions::default()).unwrap();
    assert!(out.contains("frame phases"), "{out}");
    assert!(out.contains("ms/frame") && out.contains("%frame"), "{out}");
    // 500 ms over 100 frames of a 10 ms mean frame: 5.0 ms, 50% of it, 4.0 ms cpu, 1.0 ms waited.
    let row = out
        .lines()
        .find(|l| l.trim_start().starts_with("draw"))
        .unwrap();
    assert_eq!(
        row.split_whitespace().collect::<Vec<_>>(),
        ["draw", "5.0", "50.0", "4.0", "1.0", "[s:draw]"]
    );
    assert!(out.lines().last().unwrap().contains("h:frame_ms_p95"));
}

#[test]
fn a_hidden_span_does_not_widen_the_cpu_columns() {
    let summarize_with_hidden_cpu = |cpu_unmeasured| {
        let mut fields = vec![start(CLIENT, Kind::Client), string(1, "render")];
        let mut spans = Vec::new();
        for index in 0..21 {
            let id = index + 2;
            let hidden = index == 20;
            let name = if hidden {
                "hidden".to_owned()
            } else {
                format!("phase_{index}")
            };
            fields.push(string(id, &name));
            spans.push(SpanTotal {
                name: id,
                wall_ms: if hidden { 1.0 } else { 2.0 },
                cpu_ms: if hidden && cpu_unmeasured { 0.0 } else { 1.0 },
                seen: 1,
                cpu_unmeasured: hidden && cpu_unmeasured,
                ..Default::default()
            });
        }
        fields.push(Field::Spans(SpanSummary {
            side: CLIENT,
            thread: 1,
            unit: Unit::Frame as i32,
            count: 1,
            spans,
            wall_ms_total: 41.0,
            ..Default::default()
        }));
        fields.push(stop(CLIENT, 1.0));
        let capture = read_capture(&write_capture(&fields).bytes).unwrap();
        summarize(&capture, "run.hzperf", &SummaryOptions::default()).unwrap()
    };
    let measured = summarize_with_hidden_cpu(false);
    let unmeasured = summarize_with_hidden_cpu(true);
    assert!(!measured.contains("[s:hidden]"));
    assert_eq!(measured, unmeasured);
}
