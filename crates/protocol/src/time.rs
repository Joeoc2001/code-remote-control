use chrono::{DateTime, SecondsFormat, Utc};

pub type Instant = DateTime<Utc>;

pub fn iso(at: Instant) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn parse_iso(timestamp: &str) -> Result<Instant, String> {
    DateTime::parse_from_rfc3339(timestamp)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|_| format!("Unparseable timestamp {timestamp:?}"))
}

pub fn parse_ms(timestamp: &str) -> Result<i64, String> {
    parse_iso(timestamp).map(|at| at.timestamp_millis())
}

pub fn from_ms(ms: i64) -> Instant {
    DateTime::from_timestamp_millis(ms).expect("millisecond timestamp in range")
}
