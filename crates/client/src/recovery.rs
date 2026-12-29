const SILENCE_LIMIT_MS: i64 = 12_000;
const STALE_AFTER_MS: i64 = 6000;
const HUNG_HANDSHAKES_BEFORE_GIVING_UP: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Handshaking,
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replacement {
    HungHandshake,
    Silent,
    Stale,
}

pub struct Recovery {
    last_activity: i64,
    hung_in_a_row: u32,
}

impl Recovery {
    pub fn new(now: i64) -> Self {
        Recovery { last_activity: now, hung_in_a_row: 0 }
    }

    pub fn opening(&mut self, now: i64) {
        self.last_activity = now;
    }

    pub fn heard(&mut self, now: i64) {
        self.last_activity = now;
        self.hung_in_a_row = 0;
    }

    fn quiet_for(&mut self, now: i64) -> i64 {
        self.last_activity = self.last_activity.min(now);
        now - self.last_activity
    }

    pub fn while_visible(&mut self, now: i64, phase: Phase) -> Option<Replacement> {
        if self.quiet_for(now) <= SILENCE_LIMIT_MS {
            return None;
        }
        if phase == Phase::Handshaking {
            self.hung_in_a_row += 1;
            return Some(Replacement::HungHandshake);
        }
        Some(Replacement::Silent)
    }

    pub fn on_return(&mut self, now: i64) -> Option<Replacement> {
        (self.quiet_for(now) > STALE_AFTER_MS).then_some(Replacement::Stale)
    }

    pub fn handshakes_keep_hanging(&self) -> bool {
        self.hung_in_a_row >= HUNG_HANDSHAKES_BEFORE_GIVING_UP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_a_connection_only_once_it_has_been_silent_for_the_limit() {
        let mut recovery = Recovery::new(0);
        recovery.heard(5000);
        assert_eq!(recovery.while_visible(5000 + SILENCE_LIMIT_MS, Phase::Open), None);
        assert_eq!(recovery.while_visible(5001 + SILENCE_LIMIT_MS, Phase::Open), Some(Replacement::Silent));
        assert!(!recovery.handshakes_keep_hanging());
    }

    #[test]
    fn gives_up_after_two_handshakes_in_a_row_hang() {
        let mut recovery = Recovery::new(0);
        assert_eq!(recovery.while_visible(12_001, Phase::Handshaking), Some(Replacement::HungHandshake));
        recovery.opening(12_001);
        assert!(!recovery.handshakes_keep_hanging());
        assert_eq!(recovery.while_visible(24_000, Phase::Handshaking), None);
        assert_eq!(recovery.while_visible(24_002, Phase::Handshaking), Some(Replacement::HungHandshake));
        assert!(recovery.handshakes_keep_hanging());
    }

    #[test]
    fn a_handshake_that_ends_breaks_the_row() {
        let mut recovery = Recovery::new(0);
        recovery.while_visible(12_001, Phase::Handshaking);
        recovery.heard(13_000);
        recovery.while_visible(25_001, Phase::Handshaking);
        assert!(!recovery.handshakes_keep_hanging());
    }

    #[test]
    fn a_retry_whose_timer_was_suspended_is_not_a_hung_handshake() {
        let mut recovery = Recovery::new(0);
        assert_eq!(recovery.while_visible(60_000, Phase::Closed), Some(Replacement::Silent));
    }

    #[test]
    fn returning_to_the_page_keeps_a_fresh_connection_and_replaces_a_stale_one() {
        let mut recovery = Recovery::new(0);
        assert_eq!(recovery.on_return(STALE_AFTER_MS), None);
        assert_eq!(recovery.on_return(STALE_AFTER_MS + 1), Some(Replacement::Stale));
    }

    #[test]
    fn a_clock_set_back_does_not_suspend_the_checks() {
        let mut recovery = Recovery::new(3_600_000);
        assert_eq!(recovery.while_visible(0, Phase::Open), None);
        assert_eq!(recovery.while_visible(12_001, Phase::Open), Some(Replacement::Silent));
    }
}
