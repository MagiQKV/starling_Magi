//! The slow-step notes' `LanHost` side: who a burst or an event came from.

use super::LanHost;
use std::time::{Duration, Instant};
use sunrise_gameplay::lan::event_timings::{Burst, EventKind};
pub use sunrise_gameplay::lan::event_timings::{EventTimings, UseDetail, event_kind};

/// Notes how long the event that started at `started` took (`spans::note`), with what it
/// was about when `Game::event_detail` said.
pub(in crate::game) fn note_event(
    host: &LanHost,
    started: Option<(Instant, EventKind, Option<UseDetail>)>,
    timings: &mut EventTimings<(Option<u32>, Option<String>), UseDetail>,
) -> Option<Duration> {
    let (started, kind, detail) = started?;
    let elapsed = started.elapsed();
    let ms = elapsed.as_secs_f32() * 1000.0;
    sunrise_level::spans::note(ms, || describe_event(host, &kind, detail.as_ref()));
    let (name, conn, player) = kind;
    timings.add(name, (conn, player), detail, ms);
    Some(elapsed)
}

/// The player an event came from: its name, else its connection.
fn who(host: &LanHost, conn: Option<u32>, name: Option<String>) -> Option<String> {
    name.or_else(|| conn.and_then(|c| host.hub.guest(c)).map(|g| g.name.clone()))
        .or_else(|| conn.map(|c| format!("connection {c}")))
}

/// A burst's note: `213 x UseItemOn under 10 ms each (…); most from Steve: 140 of them, 710.0 ms`.
pub(in crate::game) fn describe_burst(
    host: &LanHost,
    burst: &Burst<(Option<u32>, Option<String>), UseDetail>,
) -> String {
    let mut line = format!(
        "{} x {} under {} ms each",
        burst.count,
        burst.kind,
        sunrise_level::spans::NOTE_MS
    );
    if let Some(d) = &burst.detail {
        line.push_str(&format!(" ({d})"));
    }
    if let Some(((conn, name), count, ms)) = &burst.top
        && let Some(who) = who(host, *conn, name.clone())
    {
        line.push_str(&format!("; most from {who}: {count} of them, {ms:.1} ms")); // java-string: slow-step log note
    }
    line
}

pub(in crate::game::server_side) fn describe_event(
    host: &LanHost,
    (kind, conn, name): &EventKind,
    detail: Option<&UseDetail>,
) -> String {
    let line = match who(host, *conn, name.clone()) {
        Some(who) => format!("{kind} of {who}"),
        None => (*kind).to_owned(),
    };
    match detail {
        Some(d) => format!("{line} ({d})"),
        None => line,
    }
}
