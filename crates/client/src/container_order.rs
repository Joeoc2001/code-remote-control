use crc_protocol::{InstanceState, InstanceStatus, ManagedContainer};

use crate::collation::locale_compare;

fn priority(status: Option<&InstanceStatus>) -> u8 {
    match status.map(|status| status.state) {
        Some(InstanceState::Waiting) => 0,
        Some(InstanceState::Finished) => 1,
        Some(InstanceState::Working | InstanceState::AwaitingBackground) => 2,
        None => 3,
    }
}

pub fn sort_containers<'a>(
    containers: &[ManagedContainer],
    instance_status: impl Fn(&str) -> Option<&'a InstanceStatus>,
) -> Vec<ManagedContainer> {
    let mut sorted = containers.to_vec();
    sorted.sort_by(|a, b| {
        priority(instance_status(&a.id))
            .cmp(&priority(instance_status(&b.id)))
            .then_with(|| locale_compare(&b.created_at, &a.created_at))
    });
    sorted
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::fixtures::make_container;

    fn sorted_ids(containers: &[ManagedContainer], states: &[(&str, InstanceState)]) -> Vec<String> {
        let statuses: HashMap<&str, InstanceStatus> = states
            .iter()
            .map(|(id, state)| {
                (*id, InstanceStatus { state: *state, pending_tasks: None, updated_at: None, last_activity_at: None })
            })
            .collect();
        sort_containers(containers, |id| statuses.get(id)).into_iter().map(|container| container.id).collect()
    }

    #[test]
    fn puts_waiting_containers_first_then_finished_then_busy_then_those_without_a_status() {
        let containers = ["none", "working", "finished", "awaiting-background", "waiting"]
            .map(|id| make_container(id, "2026-01-01T00:00:00.000Z"));
        let sorted = sorted_ids(
            &containers,
            &[
                ("working", InstanceState::Working),
                ("finished", InstanceState::Finished),
                ("awaiting-background", InstanceState::AwaitingBackground),
                ("waiting", InstanceState::Waiting),
            ],
        );
        assert_eq!(sorted, ["waiting", "finished", "working", "awaiting-background", "none"]);
    }

    #[test]
    fn orders_containers_within_each_group_newest_first() {
        let containers = [
            make_container("old-working", "2026-01-01T00:00:00.000Z"),
            make_container("old-none", "2026-01-01T00:00:00.000Z"),
            make_container("new-waiting", "2026-01-03T00:00:00.000Z"),
            make_container("old-waiting", "2026-01-01T00:00:00.000Z"),
            make_container("new-none", "2026-01-03T00:00:00.000Z"),
            make_container("mid-background", "2026-01-02T00:00:00.000Z"),
            make_container("old-finished", "2026-01-01T00:00:00.000Z"),
            make_container("new-finished", "2026-01-03T00:00:00.000Z"),
        ];
        let states = [
            ("old-working", InstanceState::Working),
            ("new-waiting", InstanceState::Waiting),
            ("old-waiting", InstanceState::Waiting),
            ("mid-background", InstanceState::AwaitingBackground),
            ("old-finished", InstanceState::Finished),
            ("new-finished", InstanceState::Finished),
        ];
        assert_eq!(
            sorted_ids(&containers, &states),
            [
                "new-waiting",
                "old-waiting",
                "new-finished",
                "old-finished",
                "mid-background",
                "old-working",
                "new-none",
                "old-none",
            ]
        );
    }

    #[test]
    fn sorts_containers_with_no_status_last_even_when_they_are_newest() {
        let containers = [
            make_container("stopped", "2026-01-09T00:00:00.000Z"),
            make_container("working", "2026-01-01T00:00:00.000Z"),
        ];
        assert_eq!(sorted_ids(&containers, &[("working", InstanceState::Working)]), ["working", "stopped"]);
    }
}
