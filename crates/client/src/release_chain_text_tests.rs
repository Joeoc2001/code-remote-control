use crc_protocol::time::{from_ms, parse_iso};
use crc_protocol::{ReleaseCandidateReleasing, ReleaseState, TaskPhase};

use super::*;
use crate::fixtures::{approval_at, awaiting, candidate, in_state};

const APPROVED_AT: &str = "2026-03-01T12:00:00.000Z";

fn clock(ms: i64) -> String {
    from_ms(ms).format("%H:%M").to_string()
}

fn at(minutes: i64) -> Instant {
    from_ms(parse_ms(APPROVED_AT).unwrap() + minutes * 60_000)
}

fn member() -> Task {
    Task { approval: Some(approval_at(APPROVED_AT)), ..candidate("1", "2026-02-01T00:00:00.000Z") }
}

#[test]
fn words_each_status_for_the_repository_view() {
    let positions = HashMap::from([("1", 1), ("2", 2), ("3", 3)].map(|(id, position)| (id.to_owned(), position)));
    let text = |status| release_chain_text(&status, &positions, clock);
    let waiting = |slice_size, ids: &[&str]| ReleaseChainStatus::WaitingForTerminal {
        slice_size,
        task_ids: ids.iter().map(|id| id.to_string()).collect(),
    };
    let cooling =
        |slice_size| ReleaseChainStatus::CoolingDown { slice_size, ready_at: "2026-03-01T12:25:00.000Z".to_owned() };

    assert_eq!(text(ReleaseChainStatus::Releasing { slice_size: 2 }), "Releasing…");
    assert_eq!(text(ReleaseChainStatus::NothingReleasable), "Nothing to release: #1 is not approved and ready");
    assert_eq!(text(ReleaseChainStatus::Ready { slice_size: 1 }), "#1 releases on the next check");
    assert_eq!(text(ReleaseChainStatus::Ready { slice_size: 3 }), "#1–#3 release together on the next check");
    assert_eq!(text(waiting(1, &["2"])), "#1 held: waiting for #2 to settle");
    assert_eq!(text(waiting(2, &["1", "2", "3"])), "#1–#2 held: waiting for #1, #2 and #3 to settle");
    assert_eq!(text(cooling(2)), "#1–#2 release together at 12:25 (15 minute cooldown after the latest approval)");
    assert_eq!(text(cooling(1)), "#1 releases at 12:25 (15 minute cooldown after the latest approval)");
}

#[test]
fn labels_the_threshold_line_with_the_slice_above_it() {
    let cases = [
        (0, 3, false, "Nothing is releasable yet: a release starts from #1"),
        (1, 3, false, "Released together: #1 above this line · held below"),
        (2, 3, false, "Released together: #1–#2 above this line · held below"),
        (3, 3, false, "Released together: #1–#3 above this line"),
        (2, 3, true, "Releasing now: #1–#2 above this line · held below"),
    ];
    for (slice_size, stack_size, releasing, expected) in cases {
        assert_eq!(release_threshold_text(slice_size, stack_size, releasing), expected);
    }
}

#[test]
fn names_how_many_tasks_an_immediate_release_merges_and_how_many_it_leaves() {
    let settle = "into the main branch now, without waiting for the cooldown or for the other tasks to settle?";
    assert_eq!(release_now_confirmation(1, 1), format!("Merge release candidate #1 {settle}"));
    assert_eq!(
        release_now_confirmation(2, 3),
        format!("Merge release candidates #1–#2 {settle} The task below the line stays in the pool.")
    );
    assert_eq!(
        release_now_confirmation(1, 4),
        format!("Merge release candidate #1 {settle} The 3 tasks below the line stay in the pool.")
    );
}

#[test]
fn says_in_the_task_view_whether_a_task_is_part_of_the_next_release_and_why_not() {
    let text = |task: Task, minutes| task_cooldown_text(&task, at(minutes), clock);
    let ready =
        "It is ready: it releases once every task below it in the chain is ready too. Its own 15 minute cooldown";
    assert_eq!(text(member(), 14), format!("{ready} ends at 12:15."));
    assert_eq!(text(member(), 15), format!("{ready} ended at 12:15."));
    assert_eq!(
        text(awaiting(member()), 0),
        "It needs approval again, so it and everything stacked on it stay out of the next release."
    );
    assert_eq!(
        text(Task { phase: TaskPhase::Failed, ..member() }, 0),
        "It has failed, so it and everything stacked on it stay out of the next release until it is retried or removed."
    );
    assert_eq!(
        text(Task { phase: TaskPhase::Paused, ..member() }, 0),
        "It is paused, so it and everything stacked on it stay out of the next release until it is resumed or removed."
    );
    assert_eq!(
        text(in_state(member(), ReleaseState::Blocked), 0),
        "It is blocked behind a failed or paused task earlier in the chain, so it is not part of the next release."
    );
    assert_eq!(
        text(Task { phase: TaskPhase::WaitingCi, ..member() }, 0),
        "It is still being worked on, so it is not part of the next release and holds the automatic release until it settles."
    );
    let mut releasing = in_state(member(), ReleaseState::Pending);
    releasing.release_candidate.as_mut().unwrap().releasing =
        Some(ReleaseCandidateReleasing { started_at: parse_iso(APPROVED_AT).unwrap().to_rfc3339() });
    assert_eq!(text(releasing, 0), "It is releasing now.");
}
