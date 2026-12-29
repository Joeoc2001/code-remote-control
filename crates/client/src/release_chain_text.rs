use std::collections::HashMap;

use crc_protocol::time::{Instant, parse_ms};
use crc_protocol::{
    MemberReleaseState, RELEASE_COOLDOWN_MS, ReleaseChainStatus, Task, release_cooldown_ends_at, release_state_of,
};

pub const RELEASE_COOLDOWN_MINUTES: i64 = RELEASE_COOLDOWN_MS / 60_000;

fn slice_name(slice_size: usize) -> String {
    if slice_size == 1 { "#1".to_owned() } else { format!("#1–#{slice_size}") }
}

fn release_verb(slice_size: usize) -> &'static str {
    if slice_size == 1 { "releases" } else { "release together" }
}

fn listed(members: &[String]) -> String {
    match members {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn status_kind(status: &ReleaseChainStatus) -> &'static str {
    match status {
        ReleaseChainStatus::Releasing { .. } => "releasing",
        ReleaseChainStatus::NothingReleasable => "nothing_releasable",
        ReleaseChainStatus::WaitingForTerminal { .. } => "waiting_for_terminal",
        ReleaseChainStatus::CoolingDown { .. } => "cooling_down",
        ReleaseChainStatus::Ready { .. } => "ready",
    }
}

pub fn release_chain_text(
    status: &ReleaseChainStatus,
    positions: &HashMap<String, usize>,
    clock_time: impl Fn(i64) -> String,
) -> String {
    match status {
        ReleaseChainStatus::Releasing { .. } => "Releasing…".to_owned(),
        ReleaseChainStatus::NothingReleasable => "Nothing to release: #1 is not approved and ready".to_owned(),
        ReleaseChainStatus::WaitingForTerminal { slice_size, task_ids } => {
            let members: Vec<String> = task_ids.iter().map(|id| format!("#{}", positions[id])).collect();
            format!("{} held: waiting for {} to settle", slice_name(*slice_size), listed(&members))
        }
        ReleaseChainStatus::CoolingDown { slice_size, ready_at } => format!(
            "{} {} at {} ({RELEASE_COOLDOWN_MINUTES} minute cooldown after the latest approval)",
            slice_name(*slice_size),
            release_verb(*slice_size),
            clock_time(parse_ms(ready_at).expect("the chain status formats its own timestamp"))
        ),
        ReleaseChainStatus::Ready { slice_size } => {
            format!("{} {} on the next check", slice_name(*slice_size), release_verb(*slice_size))
        }
    }
}

pub fn release_threshold_text(slice_size: usize, stack_size: usize, releasing: bool) -> String {
    if slice_size == 0 {
        return "Nothing is releasable yet: a release starts from #1".to_owned();
    }
    let verb = if releasing { "Releasing now" } else { "Released together" };
    let held = if slice_size < stack_size { " · held below" } else { "" };
    format!("{verb}: {} above this line{held}", slice_name(slice_size))
}

pub fn release_now_confirmation(slice_size: usize, stack_size: usize) -> String {
    let merged = if slice_size == 1 {
        "release candidate #1".to_owned()
    } else {
        format!("release candidates {}", slice_name(slice_size))
    };
    let rest = match stack_size - slice_size {
        0 => String::new(),
        1 => " The task below the line stays in the pool.".to_owned(),
        left => format!(" The {left} tasks below the line stay in the pool."),
    };
    format!(
        "Merge {merged} into the main branch now, without waiting for the cooldown or for the other tasks to settle?{rest}"
    )
}

pub fn task_cooldown_text(task: &Task, now: Instant, clock_time: impl Fn(i64) -> String) -> String {
    if task.is_releasing() {
        return "It is releasing now.".to_owned();
    }
    match release_state_of(task) {
        MemberReleaseState::Failed => "It has failed, so it and everything stacked on it stay out of the next release until it is retried or removed.".to_owned(),
        MemberReleaseState::Paused => "It is paused, so it and everything stacked on it stay out of the next release until it is resumed or removed.".to_owned(),
        MemberReleaseState::AwaitingApproval => "It needs approval again, so it and everything stacked on it stay out of the next release.".to_owned(),
        MemberReleaseState::Blocked => "It is blocked behind a failed or paused task earlier in the chain, so it is not part of the next release.".to_owned(),
        MemberReleaseState::Pending => "It is still being worked on, so it is not part of the next release and holds the automatic release until it settles.".to_owned(),
        MemberReleaseState::Releasable => {
            let ends_at = release_cooldown_ends_at(task.approval.as_ref().expect("a releasable task is approved"));
            let ends = if now.timestamp_millis() < ends_at { "ends" } else { "ended" };
            format!(
                "It is ready: it releases once every task below it in the chain is ready too. Its own {RELEASE_COOLDOWN_MINUTES} minute cooldown {ends} at {}.",
                clock_time(ends_at)
            )
        }
    }
}

#[cfg(test)]
#[path = "release_chain_text_tests.rs"]
mod tests;
