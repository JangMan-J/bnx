use crate::accept::Candidate;
use jiff::Timestamp;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const HOURS: [u64; 4] = [1, 6, 24, 72];
pub type Retry = BTreeMap<String, BTreeMap<Version, Pending>>;

#[derive(Serialize, Deserialize)]
pub struct Pending {
    pub candidate: Candidate,
    pub due: Timestamp,
    pub attempts: usize,
}

pub fn schedule(queue: &mut Retry, candidate: Candidate, now: Timestamp, attempted: usize) {
    if let Some((i, due)) = HOURS.iter().enumerate().skip(attempted).find_map(|(i, h)| {
        let due = candidate
            .published
            .checked_add(std::time::Duration::from_secs(*h * 3600))
            .ok()?;
        (due > now).then_some((i, due))
    }) {
        queue.entry(candidate.name.clone()).or_default().insert(
            candidate.version.clone(),
            Pending {
                candidate,
                due,
                attempts: i,
            },
        );
    }
}

pub fn remove(queue: &mut Retry, name: &str, version: &Version) -> Option<Pending> {
    let versions = queue.get_mut(name)?;
    let item = versions.remove(version);
    if versions.is_empty() {
        queue.remove(name);
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_binary_retries_at_one_then_six_hours() {
        let start = Timestamp::UNIX_EPOCH;
        let relative = |hours: u64| {
            start
                .checked_add(std::time::Duration::from_secs(hours * 3600))
                .unwrap()
        };
        let candidate = Candidate {
            name: "tool".into(),
            version: Version::new(1, 0, 0),
            repository: String::new(),
            bins: vec![],
            yanked: false,
            published: start,
            registry_checksum: None,
        };
        let mut queue = Retry::new();
        schedule(&mut queue, candidate.clone(), start, 0);
        let pending = remove(&mut queue, "tool", &candidate.version).unwrap();
        assert_eq!(pending.due, relative(1));
        schedule(
            &mut queue,
            candidate.clone(),
            relative(1),
            pending.attempts + 1,
        );
        assert_eq!(queue["tool"][&candidate.version].due, relative(6));
    }
}
