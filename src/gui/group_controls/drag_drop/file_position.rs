/// Stable insertion anchors survive reordering while files are validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::gui) enum GroupFilePosition {
    Start,
    End,
    Before(String),
    After(String),
}

impl GroupFilePosition {
    pub(super) fn slot<'a>(
        &self,
        mut ids: impl ExactSizeIterator<Item = &'a str>,
    ) -> Option<usize> {
        match self {
            Self::Start => Some(0),
            Self::End => Some(ids.len()),
            Self::Before(id) => ids.position(|member| member == id.as_str()),
            Self::After(id) => ids.position(|member| member == id.as_str()).map(|i| i + 1),
        }
    }
}

#[cfg(test)]
mod group_file_position_tests {
    use super::GroupFilePosition;

    #[test]
    fn inserts_between_members_and_at_boundaries() {
        let ids = ["a", "b", "c"];
        assert_eq!(GroupFilePosition::Start.slot(ids.into_iter()), Some(0));
        assert_eq!(GroupFilePosition::End.slot(ids.into_iter()), Some(3));
        assert_eq!(
            GroupFilePosition::Before("b".into()).slot(ids.into_iter()),
            Some(1)
        );
        assert_eq!(
            GroupFilePosition::After("b".into()).slot(ids.into_iter()),
            Some(2)
        );
    }

    #[test]
    fn follows_anchor_after_reordering() {
        let ids = ["c", "a", "b"];
        assert_eq!(
            GroupFilePosition::Before("b".into()).slot(ids.into_iter()),
            Some(2)
        );
        assert_eq!(
            GroupFilePosition::After("b".into()).slot(ids.into_iter()),
            Some(3)
        );
    }

    #[test]
    fn missing_anchor_cancels_instead_of_inserting_elsewhere() {
        let ids = ["a", "c"];
        assert_eq!(
            GroupFilePosition::Before("b".into()).slot(ids.into_iter()),
            None
        );
        assert_eq!(
            GroupFilePosition::After("b".into()).slot(ids.into_iter()),
            None
        );
        assert_eq!(GroupFilePosition::End.slot(std::iter::empty()), Some(0));
    }
}
