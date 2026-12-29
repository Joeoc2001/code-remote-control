use crc_protocol::time::{Instant, parse_iso};

fn parsed(timestamp: &str) -> Instant {
    parse_iso(timestamp).expect("the server sends ISO 8601 timestamps")
}

pub fn format_duration(started_at: &str, finished_at: &str) -> String {
    let elapsed_ms = (parsed(finished_at) - parsed(started_at)).num_milliseconds().max(0);
    let total_seconds = (elapsed_ms + 500) / 1000;
    match (total_seconds / 60, total_seconds % 60) {
        (0, seconds) => format!("{seconds}s"),
        (minutes, seconds) => format!("{minutes}m {seconds}s"),
    }
}

pub fn format_time_ago(timestamp: &str, now: Instant) -> String {
    match (now - parsed(timestamp)).num_minutes().max(0) {
        0 => "just now".to_owned(),
        minutes @ 1..60 => format!("{minutes} min ago"),
        minutes => format!("{}h {}m ago", minutes / 60, minutes % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "2026-01-01T00:00:00.000Z";

    #[test]
    fn rounds_a_duration_to_whole_seconds() {
        for (finished_at, expected) in [
            ("2026-01-01T00:00:00.499Z", "0s"),
            ("2026-01-01T00:00:59.500Z", "1m 0s"),
            ("2026-01-01T01:02:03.000Z", "62m 3s"),
            ("2025-12-31T23:59:00.000Z", "0s"),
        ] {
            assert_eq!(format_duration(START, finished_at), expected);
        }
    }

    #[test]
    fn says_how_long_ago_a_moment_was() {
        for (now, expected) in [
            ("2026-01-01T00:00:59.999Z", "just now"),
            ("2025-12-31T23:00:00.000Z", "just now"),
            ("2026-01-01T00:59:59.000Z", "59 min ago"),
            ("2026-01-01T02:05:00.000Z", "2h 5m ago"),
        ] {
            assert_eq!(format_time_ago(START, parsed(now)), expected);
        }
    }
}
