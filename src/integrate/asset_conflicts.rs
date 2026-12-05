//! Diagnostic grouping only: never changes which PAK entries are selected.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ConflictRule {
    FirstWins,
    LastWins,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum AssetKey {
    Package(String),
    File(String),
}

impl AssetKey {
    fn from_path(path: &str) -> Self {
        let path = path.to_ascii_lowercase();
        for extension in [".uasset", ".umap", ".uexp", ".ubulk", ".uptnl"] {
            if let Some(stem) = path.strip_suffix(extension) {
                return Self::Package(stem.to_owned());
            }
        }
        Self::File(path)
    }
}

// Keep the actual conflicting paths and their rules, even if a package has
// different sources for different sidecars. Group identities use mod indices,
// not display names (different mods may have the same display name).
pub(super) type ConflictGroup = BTreeMap<AssetKey, BTreeSet<(String, ConflictRule)>>;

#[derive(Default)]
pub(super) struct AssetConflicts {
    groups: BTreeMap<(usize, usize), ConflictGroup>,
}

impl AssetConflicts {
    pub(super) fn record(&mut self, winner: usize, loser: usize, path: &str, rule: ConflictRule) {
        if winner == loser {
            return;
        }
        self.groups
            .entry((winner, loser))
            .or_default()
            .entry(AssetKey::from_path(path))
            .or_default()
            .insert((path.to_owned(), rule));
    }

    pub(super) fn groups(&self) -> impl Iterator<Item = (&(usize, usize), &ConflictGroup)> {
        self.groups.iter()
    }

    pub(super) fn count(&self) -> usize {
        self.groups.values().map(BTreeMap::len).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_conflicts_group_case_insensitive_package_sidecars() {
        let mut conflicts = AssetConflicts::default();
        for path in ["FSD/A.uasset", "fsd/a.UEXP", "FSD/A.ubulk", "FSD/A.uptnl"] {
            conflicts.record(0, 1, path, ConflictRule::FirstWins);
        }
        conflicts.record(0, 1, "FSD/A.uasset", ConflictRule::FirstWins);
        assert_eq!(conflicts.count(), 1);
        let (_, group) = conflicts.groups().next().unwrap();
        assert_eq!(group[&AssetKey::Package("fsd/a".into())].len(), 4);
        conflicts.record(0, 1, "FSD/B.umap", ConflictRule::FirstWins);
        conflicts.record(0, 1, "FSD/B.uexp", ConflictRule::FirstWins);
        assert_eq!(conflicts.count(), 2);
    }

    #[test]
    fn asset_conflicts_keep_distinct_pairs_and_standalone_files() {
        let mut conflicts = AssetConflicts::default();
        conflicts.record(0, 1, "FSD/A.uasset", ConflictRule::FirstWins);
        conflicts.record(0, 2, "FSD/A.uexp", ConflictRule::FirstWins);
        conflicts.record(2, 1, "FSD/A.uexp", ConflictRule::FirstWins);
        conflicts.record(0, 1, "FSD/A", ConflictRule::FirstWins);
        conflicts.record(0, 1, "FSD/A.json", ConflictRule::FirstWins);
        conflicts.record(0, 0, "FSD/B.uasset", ConflictRule::FirstWins);
        assert_eq!(conflicts.groups().count(), 3);
        assert_eq!(conflicts.count(), 5);
    }

    #[test]
    fn asset_conflicts_preserve_both_rules_in_one_pair() {
        let mut conflicts = AssetConflicts::default();
        conflicts.record(2, 1, "FSD/A.uasset", ConflictRule::LastWins);
        conflicts.record(2, 1, "FSD/A.uexp", ConflictRule::LastWins);
        conflicts.record(2, 1, "FSD/B.uasset", ConflictRule::FirstWins);
        assert_eq!(conflicts.groups().count(), 1);
        assert_eq!(conflicts.count(), 2);
        let (_, group) = conflicts.groups().next().unwrap();
        assert!(
            group[&AssetKey::Package("fsd/a".into())]
                .iter()
                .all(|(_, rule)| *rule == ConflictRule::LastWins)
        );
        assert!(
            group[&AssetKey::Package("fsd/b".into())]
                .iter()
                .all(|(_, rule)| *rule == ConflictRule::FirstWins)
        );
    }
}
