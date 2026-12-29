use anyhow::anyhow;
use crc_protocol::time::parse_ms;

pub fn latest_timestamp(timestamps: Vec<String>) -> anyhow::Result<Option<String>> {
    let mut latest: Option<String> = None;
    for timestamp in timestamps {
        let is_later = match &latest {
            None => true,
            Some(latest) => {
                parse_ms(&timestamp).map_err(|err| anyhow!(err))? > parse_ms(latest).map_err(|err| anyhow!(err))?
            }
        };
        if is_later {
            latest = Some(timestamp);
        }
    }
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_instants_and_rejects_what_it_cannot_parse() {
        let latest = |timestamps: &[&str]| latest_timestamp(timestamps.iter().map(|at| at.to_string()).collect());
        assert_eq!(latest(&[]).unwrap(), None);
        assert_eq!(
            latest(&["2026-03-01T12:00:00+02:00", "2026-03-01T11:00:00Z"]).unwrap().as_deref(),
            Some("2026-03-01T11:00:00Z")
        );
        assert_eq!(
            latest(&["soon", "2026-03-01T11:00:00Z"]).unwrap_err().to_string(),
            "Unparseable timestamp \"soon\""
        );
    }
}
