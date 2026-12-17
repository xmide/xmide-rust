//! Finding what can be run in each workspace: cargo is asked, and what it prints is collected
//! until it ends. Nothing here calls the IDE: `lib.rs` does what these answers say.

use std::collections::{HashMap, HashSet};

use crate::cargo::{self, Entry};

/// A cargo that is running.
struct Question {
    root: String,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// What came of a cargo that ended.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub root: String,
    /// What can be run there now: nothing if cargo cannot read it.
    pub entries: Vec<Entry>,
    /// What is wrong, if the user was not told yet.
    pub problem: Option<String>,
    /// Whether it has to be asked again: something changed after it had started.
    pub again: bool,
}

/// The questions to cargo. The IDE asks again with every file written, so there is one
/// cargo at a time for each root, and at most one more after it.
#[derive(Default)]
pub struct Discovery {
    /// By the id of the process.
    running: HashMap<u64, Question>,
    /// The roots asked about again while their cargo was running.
    again: HashSet<String>,
    /// What the user was last told is wrong with each root, until it is right again.
    problems: HashMap<String, String>,
}

impl Discovery {
    /// The IDE asks about `root`. Whether a cargo has to be started for it now.
    pub fn ask(&mut self, root: &str) -> bool {
        let is_running = self.running.values().any(|it| it.root == root);
        if is_running {
            self.again.insert(root.to_owned());
        }
        !is_running
    }

    /// The process started for `root`.
    pub fn started(&mut self, process: u64, root: String) {
        let question = Question {
            root,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        self.running.insert(process, question);
    }

    /// No process could be started for `root`.
    pub fn not_started(&mut self, root: String, error: String) -> Answer {
        self.answer(root, Err(error))
    }

    pub fn printed(&mut self, process: u64, is_stderr: bool, bytes: &[u8]) {
        if let Some(question) = self.running.get_mut(&process) {
            match is_stderr {
                true => question.stderr.extend_from_slice(bytes),
                false => question.stdout.extend_from_slice(bytes),
            }
        }
    }

    /// A process ended. `None` if it is none of these.
    pub fn ended(&mut self, process: u64, exit_code: Option<i32>) -> Option<Answer> {
        let question = self.running.remove(&process)?;
        let entries = match exit_code {
            Some(0) => cargo::programs(&String::from_utf8_lossy(&question.stdout))
                .map(|programs| cargo::entries(&programs)),
            _ => {
                let stderr = String::from_utf8_lossy(&question.stderr);
                Err(reason(&stderr, &question.root))
            }
        };
        Some(self.answer(question.root, entries))
    }

    fn answer(&mut self, root: String, entries: Result<Vec<Entry>, String>) -> Answer {
        let again = self.again.remove(&root);
        let (entries, problem) = match entries {
            Ok(entries) => {
                self.problems.remove(&root);
                (entries, None)
            }
            Err(error) => {
                let told = self.problems.insert(root.clone(), error.clone());
                (Vec::new(), (told.as_ref() != Some(&error)).then_some(error))
            }
        };
        Answer {
            root,
            entries,
            problem,
            again,
        }
    }
}

/// Why cargo failed, from what it printed, short enough for a notification: its first error
/// without the warnings before it. Cargo first says what it was doing, which is always to
/// read the workspace, and then one cause after another: those are enough. The paths in the
/// workspace, at `root`, are from there.
fn reason(stderr: &str, root: &str) -> String {
    let errors = stderr.split("error: ");
    let error = errors.skip(1).find(|error| !error.trim().is_empty());
    let mut parts: Vec<&str> = error
        .unwrap_or(stderr)
        .split("\n\nCaused by:\n")
        .map(str::trim)
        .collect();
    if parts.len() > 1 {
        parts.remove(0);
    }
    match parts.join(": ").replace(&format!("{root}/"), "") {
        reason if reason.is_empty() => "cargo metadata failed and did not say why".to_owned(),
        reason => reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOP: &[u8] = br#"{"packages": [{"name": "shop", "targets":
        [{"name": "shop", "kind": ["bin"], "crate_types": ["bin"]}]}]}"#;

    #[test]
    fn what_cargo_prints_in_pieces_is_read_when_it_ends() {
        let mut discovery = Discovery::default();
        assert!(discovery.ask("/shop"));
        discovery.started(7, "/shop".into());
        let (start, end) = SHOP.split_at(40);
        discovery.printed(7, false, start);
        discovery.printed(7, true, b"warning: something");
        discovery.printed(7, false, end);
        // Of another process of the plugin.
        discovery.printed(8, false, b"?");
        assert_eq!(discovery.ended(8, Some(0)), None);

        let answer = discovery.ended(7, Some(0)).unwrap();
        let ids: Vec<_> = answer.entries.iter().map(|it| &*it.id).take(2).collect();
        assert_eq!(
            (&*answer.root, &*ids),
            ("/shop", &["bin:shop/shop", "cargo:check"][..])
        );
        assert_eq!((answer.problem, answer.again), (None, false));
        assert_eq!(discovery.ended(7, Some(0)), None);
    }

    #[test]
    fn there_is_one_cargo_at_a_time_for_each_root() {
        let mut discovery = Discovery::default();
        assert!(discovery.ask("/a"));
        discovery.started(1, "/a".into());
        // However many times it is asked meanwhile, it is once more.
        assert!(!discovery.ask("/a"));
        assert!(!discovery.ask("/a"));
        assert!(discovery.ask("/b"));
        discovery.started(2, "/b".into());

        assert!(!discovery.ended(2, Some(0)).unwrap().again);
        assert!(discovery.ended(1, Some(0)).unwrap().again);
        assert!(discovery.ask("/a"));
        discovery.started(3, "/a".into());
        assert!(!discovery.ended(3, Some(0)).unwrap().again);
    }

    #[test]
    fn the_reason_is_what_cargo_says_last() {
        // As cargo 1.99 prints them.
        let chain = "error: failed to load manifest for workspace member `/ws/shop`\n\
            referenced by workspace at `/ws/Cargo.toml`\n\n\
            Caused by:\n  failed to parse manifest at `/ws/shop/Cargo.toml`\n\n\
            Caused by:\n  failed to parse the `edition` key\n\n\
            Caused by:\n  supported edition values are `2021`, or `2024`, but `20x4` is unknown\n";
        assert_eq!(
            reason(chain, "/ws"),
            "failed to parse manifest at `shop/Cargo.toml`: failed to parse the `edition` key: \
             supported edition values are `2021`, or `2024`, but `20x4` is unknown"
        );
        let syntax = "error: string values must be quoted, expected literal string\n \
            --> shop/Cargo.toml:4:11\n  |\n4 | edition = \n  |           ^\n\
            error: failed to load manifest for workspace member `/ws/shop`\n";
        assert_eq!(
            reason(syntax, "/ws"),
            "string values must be quoted, expected literal string\n \
             --> shop/Cargo.toml:4:11\n  |\n4 | edition = \n  |           ^"
        );
        // Not cargo's: what rustup says has another form.
        assert_eq!(reason("no toolchain\n", "/ws"), "no toolchain");
    }

    #[test]
    fn the_user_is_told_once_of_a_workspace_cargo_cannot_read() {
        let mut discovery = Discovery::default();
        let mut process = 0;
        let mut fail = |discovery: &mut Discovery, stderr: &str| {
            process += 1;
            discovery.started(process, "/shop".into());
            discovery.printed(process, true, stderr.as_bytes());
            let answer = discovery.ended(process, Some(101)).unwrap();
            assert_eq!(answer.entries, []);
            answer.problem
        };
        let stderr = "warning: unused key\nerror: invalid manifest\n\nCaused by:\n  a typo\n";
        let problem = Some("a typo".to_owned());
        assert_eq!(fail(&mut discovery, stderr), problem);
        assert_eq!(fail(&mut discovery, stderr), None);
        // Something else is wrong.
        assert!(fail(&mut discovery, "error: another").is_some());
        assert!(fail(&mut discovery, "").is_some());

        // Right, and then wrong in the same way: that is news again.
        discovery.started(100, "/shop".into());
        discovery.printed(100, false, SHOP);
        assert_eq!(discovery.ended(100, Some(0)).unwrap().problem, None);
        assert!(fail(&mut discovery, "").is_some());

        // Cargo is not there.
        let missing = |discovery: &mut Discovery| {
            let answer = discovery.not_started("/other".into(), "not found".into());
            answer.problem
        };
        assert_eq!(missing(&mut discovery), Some("not found".to_owned()));
        assert_eq!(missing(&mut discovery), None);
    }
}
