//! Bounded lifecycle event queue for `WATCH` subscribers (`runixctl watch`).
//!
//! Single-threaded PID 1 emits one event per unit state transition. The queue
//! is strictly bounded ([`MAX_EVENTS`]): when full, the oldest event is
//! dropped and counted so slow or absent subscribers never grow memory or
//! block supervision.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

const MAX_EVENTS: usize = 128;

#[derive(Debug, Clone)]
pub struct StateEvent {
    pub seq: u64,
    pub ts_ms: u64,
    pub unit: String,
    pub from: &'static str,
    pub to: &'static str,
    pub reason: Option<String>,
}

struct EventQueue {
    started_at: Instant,
    next_seq: u64,
    dropped: u64,
    pending: VecDeque<StateEvent>,
}

impl EventQueue {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            next_seq: 1,
            dropped: 0,
            pending: VecDeque::new(),
        }
    }
}

static QUEUE: LazyLock<Mutex<EventQueue>> = LazyLock::new(|| Mutex::new(EventQueue::new()));

/// Record one unit state transition. Never blocks or fails.
pub fn record(unit: &str, from: &'static str, to: &'static str, reason: Option<&str>) {
    let Ok(mut q) = QUEUE.lock() else {
        return;
    };
    if q.pending.len() >= MAX_EVENTS {
        let _ = q.pending.pop_front();
        q.dropped = q.dropped.saturating_add(1);
    }
    let seq = q.next_seq;
    q.next_seq = q.next_seq.saturating_add(1);
    let ts_ms = q.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
    q.pending.push_back(StateEvent {
        seq,
        ts_ms,
        unit: unit.to_string(),
        from,
        to,
        reason: reason.map(str::to_string),
    });
}

/// Drain pending transitions and the count of events dropped since last drain.
pub fn drain() -> (Vec<StateEvent>, u64) {
    let Ok(mut q) = QUEUE.lock() else {
        return (Vec::new(), 0);
    };
    let dropped = std::mem::take(&mut q.dropped);
    let items = q.pending.drain(..).collect();
    (items, dropped)
}

/// Encode one state transition as an NDJSON line (including trailing `\n`).
pub fn encode_ndjson(ev: &StateEvent) -> String {
    let mut out = String::with_capacity(128);
    out.push_str("{\"v\":1,\"seq\":");
    out.push_str(&ev.seq.to_string());
    out.push_str(",\"ts_ms\":");
    out.push_str(&ev.ts_ms.to_string());
    out.push_str(",\"unit\":");
    push_json_string(&mut out, &ev.unit);
    out.push_str(",\"from\":");
    push_json_string(&mut out, ev.from);
    out.push_str(",\"to\":");
    push_json_string(&mut out, ev.to);
    if let Some(reason) = &ev.reason {
        out.push_str(",\"reason\":");
        push_json_string(&mut out, reason);
    }
    out.push_str("}\n");
    out
}

pub fn encode_dropped_ndjson(count: u64) -> String {
    format!("{{\"v\":1,\"event\":\"dropped\",\"count\":{count}}}\n")
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_ndjson_with_escaping() {
        let ev = StateEvent {
            seq: 7,
            ts_ms: 420,
            unit: "demo.service".into(),
            from: "starting",
            to: "failed",
            reason: Some("bad \"line\"\nnext".into()),
        };
        let line = encode_ndjson(&ev);
        assert!(line.ends_with('\n'));
        assert!(line.contains("\"seq\":7"));
        assert!(line.contains("\"ts_ms\":420"));
        assert!(line.contains("\"unit\":\"demo.service\""));
        assert!(line.contains("\"from\":\"starting\""));
        assert!(line.contains("\"to\":\"failed\""));
        assert!(line.contains("\"reason\":\"bad \\\"line\\\"\\nnext\""));
    }
}
