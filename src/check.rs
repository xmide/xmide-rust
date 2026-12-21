//! What rust-analyzer checks each project with when a file is saved: `cargo check`, or clippy
//! if the user chose it and the toolchain of the project has it. Nothing here calls the IDE:
//! `lib.rs` does what these answers say.

use std::collections::{BTreeMap, HashMap};

/// Asks whether clippy is there, in the folder of a project: each may have its own toolchain.
pub const PROBE_ARGS: [&str; 2] = ["clippy", "--version"];

/// What to do for a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Run cargo with [`PROBE_ARGS`] in it, and say with [`Checks::started`] which process.
    Probe,
    /// Tell its rust-analyzer to check with this command of cargo.
    Give(&'static str),
    /// Tell the user that clippy is not there, and how to get it.
    TellMissing,
}

#[derive(Default)]
struct Project {
    wants_clippy: bool,
    /// Whether its rust-analyzer was told to check with clippy.
    has_clippy: bool,
}

#[derive(Default)]
pub struct Checks {
    /// The open projects, by root.
    projects: BTreeMap<String, Project>,
    /// The root each running probe is for, by the id of the process.
    probes: HashMap<u64, String>,
    /// Whether the user was told that clippy is missing, since they last chose.
    told: bool,
}

impl Checks {
    /// The project at `root` is open, and is to be checked with clippy or not. Said again each
    /// time its files change, so a clippy that was missing is looked for again.
    pub fn choose(&mut self, root: &str, clippy: bool) -> Option<Step> {
        let project = self.projects.entry(root.to_owned()).or_default();
        project.wants_clippy = clippy;
        if clippy {
            let is_asked = self.probes.values().any(|it| it == root);
            return (!project.has_clippy && !is_asked).then_some(Step::Probe);
        }
        // It checks with this by itself: only one that was told otherwise has to be told.
        let had_clippy = std::mem::take(&mut project.has_clippy);
        had_clippy.then_some(Step::Give("check"))
    }

    /// The user changed the setting: they are told again if clippy is missing. The roots of
    /// the open projects, each to be [chosen](Self::choose) for again.
    pub fn setting_changed(&mut self) -> Vec<String> {
        self.told = false;
        self.projects.keys().cloned().collect()
    }

    pub fn started(&mut self, process: u64, root: String) {
        self.probes.insert(process, root);
    }

    /// A process ended: the root it was a probe for, and what to do there.
    pub fn ended(&mut self, process: u64, exit_code: Option<i32>) -> Option<(String, Step)> {
        let root = self.probes.remove(&process)?;
        let step = self.probed(&root, exit_code == Some(0))?;
        Some((root, step))
    }

    /// Whether clippy was found for `root`. Without it, rust-analyzer would find nothing at
    /// all: it stays with `cargo check`.
    pub fn probed(&mut self, root: &str, found: bool) -> Option<Step> {
        // It may have been closed, or the setting changed, since cargo was asked.
        let project = self.projects.get_mut(root)?;
        if !project.wants_clippy {
            return None;
        }
        if found {
            project.has_clippy = true;
            return Some(Step::Give("clippy"));
        }
        let was_told = std::mem::replace(&mut self.told, true);
        (!was_told).then_some(Step::TellMissing)
    }

    /// The project at `root` is not open any more.
    pub fn forget(&mut self, root: &str) {
        self.projects.remove(root);
        self.probes.retain(|_, it| it != root);
    }
}

/// The settings that tell rust-analyzer to check with `command`.
pub fn settings(command: &str) -> String {
    serde_json::json!({"rust-analyzer": {"check": {"command": command}}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clippy_is_given_once_it_is_known_to_be_there_and_taken_back() {
        let mut checks = Checks::default();
        // As it is by default, rust-analyzer has to be told nothing.
        assert_eq!(checks.choose("/a", false), None);
        assert_eq!(checks.setting_changed(), ["/a"]);
        assert_eq!(checks.choose("/a", true), Some(Step::Probe));
        checks.started(1, "/a".into());
        // One probe at a time, and none once it is there.
        assert_eq!(checks.choose("/a", true), None);
        assert_eq!(checks.ended(9, Some(0)), None);
        let given = Some(("/a".to_owned(), Step::Give("clippy")));
        assert_eq!(checks.ended(1, Some(0)), given);
        assert_eq!(checks.choose("/a", true), None);
        // Back to check: told once.
        assert_eq!(checks.choose("/a", false), Some(Step::Give("check")));
        assert_eq!(checks.choose("/a", false), None);
    }

    #[test]
    fn a_missing_clippy_is_told_once_and_looked_for_again() {
        let mut checks = Checks::default();
        for (process, root) in [(1, "/a"), (2, "/b")] {
            assert_eq!(checks.choose(root, true), Some(Step::Probe));
            checks.started(process, root.into());
        }
        let missing = Some(("/a".to_owned(), Step::TellMissing));
        assert_eq!(checks.ended(1, Some(1)), missing);
        assert_eq!(checks.ended(2, Some(1)), None);
        // A file is saved: still missing, and the user knows.
        assert_eq!(checks.choose("/a", true), Some(Step::Probe));
        assert_eq!(checks.probed("/a", false), None);
        // They installed it.
        assert_eq!(checks.choose("/a", true), Some(Step::Probe));
        assert_eq!(checks.probed("/a", true), Some(Step::Give("clippy")));
        // They choose again, without one in the other: told again.
        assert_eq!(checks.setting_changed(), ["/a", "/b"]);
        assert_eq!(checks.choose("/b", true), Some(Step::Probe));
        assert_eq!(checks.probed("/b", false), Some(Step::TellMissing));
    }

    #[test]
    fn an_answer_that_nobody_waits_for_does_nothing() {
        let mut checks = Checks::default();
        checks.choose("/a", true);
        checks.started(1, "/a".into());
        checks.choose("/a", false);
        assert_eq!(checks.ended(1, Some(0)), None);
        checks.choose("/a", true);
        checks.started(2, "/a".into());
        checks.forget("/a");
        assert_eq!(checks.ended(2, Some(0)), None);
        assert!(checks.setting_changed().is_empty());
    }

    #[test]
    fn rust_analyzer_is_told_in_its_own_terms() {
        let expected = r#"{"rust-analyzer":{"check":{"command":"clippy"}}}"#;
        assert_eq!(settings("clippy"), expected);
    }
}
