//! The shared set of political conditions that `exclude_political` lanes check before copying
//! a buy. A condition in the set is one a leader's activity shows as political, and it is
//! refreshed on a timer from each such leader's most recent activity.
//!
//! The set fails safe in one direction only. Dropping a condition makes a market the operator
//! excluded copyable again, so the set may only shrink from evidence that the whole picture
//! was read: every leader's walk succeeded and reached the end of the feed. Anything less
//! (a failed read, a first page with more pending) merges into the previous set instead.

use serde_json::Value;
use std::collections::HashSet;

pub type ConditionSet = HashSet<[u8; 32]>;

/// What one leader's activity read gave this refresh.
#[derive(Debug, Clone)]
pub enum LeaderRead {
    /// The read failed. It says nothing about this leader's conditions.
    Failed,
    /// The political conditions in the rows that arrived, and whether the feed was read to its
    /// end. A page that is not `exhausted` covers only the newest activity, so older political
    /// conditions are simply not visible in it.
    Walked { conditions: ConditionSet, exhausted: bool },
}

/// The conditions in activity rows that are political: a SPLIT or MERGE (the pair-trading
/// signature this filter exists for), or a market whose title `is_political_title` accepts.
pub fn conditions_in(rows: &[Value], is_political_title: impl Fn(&str) -> bool) -> ConditionSet {
    let mut set = ConditionSet::new();
    for row in rows {
        let ty = row["type"].as_str().unwrap_or("");
        let political = ty == "SPLIT"
            || ty == "MERGE"
            || is_political_title(row["title"].as_str().unwrap_or(""));
        if !political {
            continue;
        }
        if let Some(cid) = row["conditionId"].as_str().and_then(crate::merge::condition_id_bytes) {
            set.insert(cid);
        }
    }
    set
}

/// The outcome of one refresh.
#[derive(Debug, Clone, PartialEq)]
pub struct Refresh {
    pub set: ConditionSet,
    /// True when the new set replaced the old one (removals allowed); false when it was merged
    /// into it.
    pub replaced: bool,
}

/// The set after a refresh. It replaces `previous` only when there is at least one leader and
/// every leader's walk succeeded and was exhausted; otherwise it is `previous` plus whatever
/// the successful reads found, so a condition is never forgotten on the strength of a failed or
/// partial read.
///
/// Note that the activity walk reads one page of the newest rows, which an active leader fills,
/// so in practice the set accumulates and only a quiet leader's refresh can replace it.
pub fn next_set(previous: &ConditionSet, reads: &[LeaderRead]) -> Refresh {
    let complete = !reads.is_empty()
        && reads.iter().all(|r| matches!(r, LeaderRead::Walked { exhausted: true, .. }));
    let found = reads.iter().filter_map(|r| match r {
        LeaderRead::Walked { conditions, .. } => Some(conditions),
        LeaderRead::Failed => None,
    });
    if complete {
        Refresh { set: found.flatten().copied().collect(), replaced: true }
    } else {
        let mut set = previous.clone();
        set.extend(found.flatten().copied());
        Refresh { set, replaced: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cid(n: u8) -> [u8; 32] {
        [n; 32]
    }
    fn hex_of(n: u8) -> String {
        format!("0x{}", hex::encode(cid(n)))
    }
    fn set(ns: &[u8]) -> ConditionSet {
        ns.iter().map(|n| cid(*n)).collect()
    }
    fn walked(ns: &[u8], exhausted: bool) -> LeaderRead {
        LeaderRead::Walked { conditions: set(ns), exhausted }
    }

    #[test]
    fn rows_are_political_by_type_or_by_title_and_need_a_valid_condition() {
        let rows = vec![
            json!({ "type": "TRADE", "title": "Will the senate pass it?", "conditionId": hex_of(1) }),
            json!({ "type": "TRADE", "title": "Lakers vs Celtics", "conditionId": hex_of(2) }),
            json!({ "type": "MERGE", "title": "Lakers vs Celtics", "conditionId": hex_of(3) }),
            json!({ "type": "SPLIT", "title": "Lakers vs Celtics", "conditionId": hex_of(4) }),
            json!({ "type": "TRADE", "title": "senate", "conditionId": "0xnothex" }),
            json!({ "type": "TRADE", "title": "senate" }),
        ];
        let got = conditions_in(&rows, |t| t.to_ascii_lowercase().contains("senate"));
        assert_eq!(got, set(&[1, 3, 4]));
    }

    #[test]
    fn a_failed_refresh_never_forgets_a_condition() {
        let previous = set(&[1, 2, 3]);
        for reads in [
            vec![LeaderRead::Failed],
            vec![LeaderRead::Failed, LeaderRead::Failed],
        ] {
            let next = next_set(&previous, &reads);
            assert_eq!(next.set, previous, "all leaders failed: the set must not become empty");
            assert!(!next.replaced);
        }
    }

    #[test]
    fn one_failed_leader_makes_the_whole_refresh_a_merge() {
        let previous = set(&[1, 2]);
        let reads = [walked(&[2, 9], true), LeaderRead::Failed];
        let next = next_set(&previous, &reads);
        assert_eq!(next.set, set(&[1, 2, 9]), "old conditions kept, new ones added");
        assert!(!next.replaced);
    }

    #[test]
    fn a_page_with_more_pending_cannot_remove_anything() {
        let previous = set(&[1, 2]);
        let next = next_set(&previous, &[walked(&[2], false)]);
        assert_eq!(next.set, set(&[1, 2]), "condition 1 may just be older than the first page");
        assert!(!next.replaced);
        // Even when every other leader is complete.
        let next = next_set(&previous, &[walked(&[5], true), walked(&[6], false)]);
        assert_eq!(next.set, set(&[1, 2, 5, 6]));
        assert!(!next.replaced);
    }

    #[test]
    fn only_every_leader_exhausted_may_replace_and_so_remove() {
        let previous = set(&[1, 2, 3]);
        let next = next_set(&previous, &[walked(&[2], true), walked(&[4], true)]);
        assert_eq!(next.set, set(&[2, 4]), "conditions 1 and 3 aged out of a fully read feed");
        assert!(next.replaced);
    }

    #[test]
    fn no_leaders_is_not_evidence_that_the_set_is_empty() {
        let previous = set(&[1]);
        let next = next_set(&previous, &[]);
        assert_eq!(next.set, previous);
        assert!(!next.replaced);
    }
}
