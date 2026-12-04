#[cfg(test)]
mod lint_workflow_tests {
    use super::super::{LintRun, LintScope, choose_mods, focus_only, save_txt};
    use crate::mod_lints::LintReport;
    use crate::providers::ModSpecification;
    use std::collections::BTreeSet;
    use std::fs;
    fn spec(name: &str) -> ModSpecification {
        ModSpecification::new(name.to_owned())
    }

    #[test]
    fn scope_selection_and_focus() {
        let a = spec("a");
        let b = spec("b");
        let c = spec("c");
        let available = vec![a.clone(), b.clone(), c.clone(), a.clone()];
        let selected = BTreeSet::from([b.clone()]);
        let (mods, focus) = choose_mods(&available, LintScope::All, &selected, None).unwrap();
        assert_eq!(mods.len(), 3);
        assert!(focus.is_none());
        let (mods, _) = choose_mods(&available, LintScope::Selected, &selected, None).unwrap();
        assert_eq!(mods, vec![b.clone()]);
        assert!(choose_mods(&available, LintScope::Selected, &BTreeSet::new(), None).is_err());
        let (mods, focus) = choose_mods(&available, LintScope::Focus, &selected, Some(&a)).unwrap();
        assert_eq!(mods.len(), 3);
        assert_eq!(focus, Some(a.clone()));
        assert!(
            choose_mods(
                &available,
                LintScope::Focus,
                &selected,
                Some(&spec("missing"))
            )
            .is_err()
        );
    }

    #[test]
    fn bitfix_scripts_do_not_count_toward_lint_scopes() {
        let a = spec("A.pak");
        let b = spec("B.zip");
        let lua = spec("https://example.invalid/missing.LUA?x=1#fragment");
        let available = vec![lua.clone(), a.clone(), b.clone(), a.clone()];
        let selected = BTreeSet::from([lua.clone(), b.clone()]);
        let (mods, focus) = choose_mods(&available, LintScope::All, &selected, None).unwrap();
        assert_eq!(mods, vec![a.clone(), b.clone()]);
        assert!(focus.is_none());
        let (mods, _) = choose_mods(&available, LintScope::Selected, &selected, None).unwrap();
        assert_eq!(mods, vec![b.clone()]);
        let (mods, focus) = choose_mods(&available, LintScope::Focus, &selected, Some(&a)).unwrap();
        assert_eq!(mods, vec![a.clone(), b]);
        assert_eq!(focus, Some(a.clone()));
        assert!(choose_mods(&available, LintScope::Focus, &selected, Some(&lua)).is_err());
        assert!(
            choose_mods(
                &[a.clone(), lua.clone()],
                LintScope::Focus,
                &selected,
                Some(&a),
            )
            .is_err()
        );
        let lua_only = [lua.clone()];
        assert!(choose_mods(&lua_only, LintScope::All, &selected, None).is_err());
        assert!(choose_mods(&lua_only, LintScope::Selected, &selected, None).is_err());
        assert!(choose_mods(&lua_only, LintScope::Focus, &selected, Some(&lua)).is_err());
        assert!(
            choose_mods(
                &available,
                LintScope::Selected,
                &BTreeSet::from([lua]),
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn bitfix_scripts_are_not_reported_as_scanned_mods() {
        let dir = tempfile::tempdir().unwrap();
        let available = [spec("A.pak"), spec("missing.lua"), spec("B.zip")];
        let (mods, focus) =
            choose_mods(&available, LintScope::All, &BTreeSet::new(), None).unwrap();
        let run = LintRun {
            profile: "mixed profile".into(),
            scope: LintScope::All,
            mods,
            focus,
            checks: vec!["conflicting".into()],
        };
        let path = save_txt(dir.path(), &LintReport::default(), &run).unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains("Scanned mods: 2\n"));
        assert!(text.contains("  - A.pak\n"));
        assert!(text.contains("  - B.zip\n"));
        assert!(!text.contains("missing.lua"));
    }

    #[test]
    fn focus_retains_only_related_conflicts_and_mod_issues() {
        use indexmap::IndexSet;
        let a = spec("a");
        let b = spec("b");
        let c = spec("c");
        let mut report = LintReport {
            conflicting_mods: Some(
                [
                    (
                        "a.uasset".to_owned(),
                        IndexSet::from_iter([a.clone(), b.clone()]),
                    ),
                    (
                        "c.uasset".to_owned(),
                        IndexSet::from_iter([b.clone(), c.clone()]),
                    ),
                ]
                .into(),
            ),
            empty_archive_mods: Some(BTreeSet::from([a.clone(), c.clone()])),
            ..Default::default()
        };
        focus_only(&mut report, &a);
        assert_eq!(report.conflicting_mods.unwrap().len(), 1);
        assert_eq!(report.empty_archive_mods.unwrap(), BTreeSet::from([a]));
    }

    #[test]
    fn text_report_is_written_even_without_findings() {
        let dir = tempfile::tempdir().unwrap();
        let run = LintRun {
            profile: "test profile".into(),
            scope: LintScope::All,
            mods: vec![spec("a")],
            focus: None,
            checks: vec!["conflicting".into()],
        };
        let report = LintReport::default();
        let path1 = save_txt(dir.path(), &report, &run).unwrap();
        let path2 = save_txt(dir.path(), &report, &run).unwrap();
        assert_ne!(path1, path2);
        let text = fs::read_to_string(path1).unwrap();
        assert!(text.contains("Profile: test profile"));
        assert!(text.contains("SUMMARY: 0 entries"));
    }
}
