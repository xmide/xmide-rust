//! The crates browser: looking for crates with `cargo search` and adding one to a package
//! with `cargo add`. Nothing here calls the IDE: `lib.rs` starts the cargo this asks for and
//! shows the tree this gives.
//!
//! `cargo search` prints a line for each crate, `name = "version"    # description`, and
//! at the end how many more there are. It knows nothing else of a crate: no features, no
//! older versions.

use std::collections::BTreeMap;

use xm_plugin_api::guest::view::{Event, Node, NodeId, NodeKind, TextInput, Tree};

/// The id of the view in the manifest.
pub const VIEW: &str = "crates";

/// How many crates are asked for.
const LIMIT: &str = "20";

const ROOT: NodeId = 1;
const TOP: NodeId = 2;
const QUERY: NodeId = 3;
const SEARCH: NodeId = 4;
const TARGET: NodeId = 5;
const STATUS: NodeId = 6;
const LIST: NodeId = 7;
const NEXT: NodeId = 8;
/// The nodes of the crate at `index` start at `FIRST + index * EACH`: the item, its name,
/// its description, the row of its buttons and those, in the order of [`KINDS`].
const FIRST: NodeId = 100;
const EACH: NodeId = 10;

/// Where in `Cargo.toml` a crate is added, with the label of its button and what cargo is
/// told.
const KINDS: [(&str, Option<&str>); 3] = [
    ("Add", None),
    ("Dev", Some("--dev")),
    ("Build", Some("--build")),
];

/// A crate that was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub version: String,
    pub description: String,
}

/// A cargo to start, in a folder or anywhere.
#[derive(Debug, PartialEq, Eq)]
pub struct Cargo {
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

/// What a cargo that is running is for.
enum Work {
    Search {
        query: String,
    },
    /// `to`: the package, as the user is told of it.
    Add {
        name: String,
        to: String,
    },
}

/// The cargo that is running, and what it printed.
struct Running {
    process: u64,
    work: Work,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// What the view shows and does.
#[derive(Default)]
pub struct Browser {
    query: String,
    /// What is said under the field: what was found, what was done, what went wrong.
    status: String,
    crates: Vec<Found>,
    /// The packages of each workspace, by its root.
    packages: BTreeMap<String, Vec<String>>,
    /// The root and the package crates are added to.
    target: Option<(String, String)>,
    /// One at a time: the buttons do nothing meanwhile.
    running: Option<Running>,
    /// Asked for, and not started yet.
    waiting: Option<Work>,
}

/// The crates in what `cargo search` printed, and what it says of the rest.
pub fn parse_search(stdout: &str) -> (Vec<Found>, Option<String>) {
    let mut crates = Vec::new();
    let mut more = None;
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("... ") {
            // `... and 1234 crates more (use --limit N to see more)`
            let rest = rest.split(" (").next().unwrap_or(rest);
            more = Some(rest.trim().to_owned());
            continue;
        }
        let Some((name, rest)) = line.split_once(" = \"") else {
            continue;
        };
        let Some((version, rest)) = rest.split_once('"') else {
            continue;
        };
        let description = rest.trim_start().strip_prefix('#').unwrap_or("");
        crates.push(Found {
            name: name.trim().to_owned(),
            version: version.to_owned(),
            description: description.trim().to_owned(),
        });
    }
    (crates, more)
}

/// Why a cargo failed, from what it printed for people: its first error, or else its last
/// line.
fn failure(stderr: &str, exit_code: Option<i32>) -> String {
    let lines = || {
        stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    let error = lines().find_map(|line| line.strip_prefix("error: "));
    match error.or_else(|| lines().next_back()) {
        Some(line) => line.to_owned(),
        None => match exit_code {
            Some(code) => format!("cargo ended with code {code}"),
            None => "cargo was stopped".to_owned(),
        },
    }
}

/// A project as the user is told of it: the end of the path of its `root`, as short as tells
/// it from the `others`, with `/` between folders.
fn short_name<'a>(root: &str, others: impl Iterator<Item = &'a str> + Clone) -> String {
    let folders = |path: &'a str| path.rsplit(['/', '\\']).filter(|it| !it.is_empty());
    let mut name: Vec<&str> = Vec::new();
    for folder in root.rsplit(['/', '\\']).filter(|it| !it.is_empty()) {
        name.push(folder);
        let is_same = |other| folders(other).take(name.len()).eq(name.iter().copied());
        if !others.clone().any(is_same) {
            name.reverse();
            return name.join("/");
        }
    }
    // Another path ends as this whole one.
    root.to_owned()
}

impl Browser {
    /// The packages of the workspace at `root`, as cargo last said: crates are added to
    /// one of them.
    pub fn set_packages(&mut self, root: &str, packages: Vec<String>) {
        self.packages.insert(root.to_owned(), packages);
        self.keep_a_target();
    }

    /// The workspace at `root` is not open any more: nothing is added to its packages. A
    /// cargo that is adding a crate there goes on, and how it went is said.
    pub fn forget(&mut self, root: &str) {
        self.packages.remove(root);
        self.keep_a_target();
    }

    /// If the chosen package is gone, or there is none, the first one is.
    fn keep_a_target(&mut self) {
        let targets = self.targets();
        if !self.target.as_ref().is_some_and(|it| targets.contains(it)) {
            self.target = targets.into_iter().next();
        }
    }

    /// Every package there is, with its root.
    fn targets(&self) -> Vec<(String, String)> {
        let mut targets = Vec::new();
        for (root, packages) in &self.packages {
            targets.extend(packages.iter().map(|it| (root.clone(), it.clone())));
        }
        targets
    }

    /// A package as the user is told of it: with its project, if there are packages of
    /// several.
    fn name_of(&self, (root, package): &(String, String)) -> String {
        match self.has_several_projects() {
            true => {
                let others = self.projects().filter(|other| other != root);
                format!("{package} in {}", short_name(root, others))
            }
            false => package.clone(),
        }
    }

    /// The roots that have packages.
    fn projects(&self) -> impl Iterator<Item = &str> + Clone {
        let with_packages = self.packages.iter().filter(|(_, names)| !names.is_empty());
        with_packages.map(|(root, _)| root.as_str())
    }

    fn has_several_projects(&self) -> bool {
        self.projects().count() > 1
    }

    /// Something happened in the view. `Some` if a cargo has to be started for it:
    /// [`started`](Self::started) or [`not_started`](Self::not_started) says how that went.
    /// The view has to be shown again either way.
    pub fn handle(&mut self, event: &Event) -> Option<Cargo> {
        match event {
            Event::InputChanged(change) if change.node == QUERY => {
                self.query.clone_from(&change.value);
                None
            }
            Event::Click(SEARCH) => self.search(),
            Event::Click(TARGET | NEXT) => {
                let targets = self.targets();
                let now = targets
                    .iter()
                    .position(|it| Some(it) == self.target.as_ref());
                let next = now.map_or(0, |at| (at + 1) % targets.len().max(1));
                self.target = targets.into_iter().nth(next);
                None
            }
            Event::Click(node) if *node >= FIRST => {
                let (index, part) = ((node - FIRST) / EACH, (node - FIRST) % EACH);
                let kind = KINDS.get(part.checked_sub(4)? as usize)?;
                let found = self.crates.get(index as usize)?.clone();
                self.add(&found.name, kind.1)
            }
            _ => None,
        }
    }

    fn search(&mut self) -> Option<Cargo> {
        let query = self.query.trim().to_owned();
        if query.is_empty() || self.is_busy() {
            return None;
        }
        self.status = format!("Searching for \u{201c}{query}\u{201d}\u{2026}");
        // After `--`, so that a query is never an option of cargo.
        let args = ["search", "--limit", LIMIT, "--color", "never", "--", &query];
        self.waiting = Some(Work::Search {
            query: query.clone(),
        });
        Some(Cargo {
            args: args.map(str::to_owned).to_vec(),
            cwd: None,
        })
    }

    fn add(&mut self, name: &str, kind: Option<&str>) -> Option<Cargo> {
        if self.is_busy() {
            return None;
        }
        let target = self.target.clone()?;
        let to = self.name_of(&target);
        let (root, package) = target;
        self.status = format!("Adding {name} to {to}\u{2026}");
        let mut args = vec!["add", "--color", "never", "--package", &package];
        args.extend(kind);
        args.push(name);
        let args = args.into_iter().map(str::to_owned).collect();
        self.waiting = Some(Work::Add {
            name: name.to_owned(),
            to,
        });
        Some(Cargo {
            args,
            cwd: Some(root),
        })
    }

    fn is_busy(&self) -> bool {
        self.running.is_some() || self.waiting.is_some()
    }

    /// The cargo asked for is running, as `process`.
    pub fn started(&mut self, process: u64) {
        let work = self.waiting.take();
        self.running = work.map(|work| Running {
            process,
            work,
            stdout: Vec::new(),
            stderr: Vec::new(),
        });
    }

    /// The cargo asked for could not be started.
    pub fn not_started(&mut self, error: &str) {
        self.waiting = None;
        self.status = format!("Cargo could not be started: {error}");
    }

    /// A process printed something: kept, if it is the browser's.
    pub fn printed(&mut self, process: u64, is_stderr: bool, bytes: &[u8]) {
        if let Some(running) = self.running.as_mut().filter(|it| it.process == process) {
            let output = match is_stderr {
                true => &mut running.stderr,
                false => &mut running.stdout,
            };
            output.extend_from_slice(bytes);
        }
    }

    /// A process ended. Whether it was the browser's: the view has to be shown again.
    pub fn ended(&mut self, process: u64, exit_code: Option<i32>) -> bool {
        let Some(running) = self.running.take_if(|it| it.process == process) else {
            return false;
        };
        let stderr = String::from_utf8_lossy(&running.stderr);
        let failed = (exit_code != Some(0)).then(|| failure(&stderr, exit_code));
        self.status = match (running.work, failed) {
            (Work::Search { query }, Some(why)) => {
                format!("The search for \u{201c}{query}\u{201d} failed: {why}")
            }
            (Work::Search { query }, None) => {
                let (crates, more) = parse_search(&String::from_utf8_lossy(&running.stdout));
                self.crates = crates;
                let more = more.map(|more| format!(", {more}")).unwrap_or_default();
                match self.crates.len() {
                    0 => format!("No crates found for \u{201c}{query}\u{201d}"),
                    1 => format!("1 crate for \u{201c}{query}\u{201d}{more}"),
                    count => format!("{count} crates for \u{201c}{query}\u{201d}{more}"),
                }
            }
            (Work::Add { name, to }, Some(why)) => {
                format!("{name} was not added to {to}: {why}")
            }
            (Work::Add { name, to }, None) => format!("Added {name} to {to}"),
        };
        true
    }

    /// What the view shows now.
    pub fn tree(&self) -> Tree {
        let leaf = |id, kind| Node {
            id,
            kind,
            children: Vec::new(),
        };
        let query = TextInput {
            value: self.query.clone(),
            placeholder: Some("Search crates.io".into()),
        };
        let several = self.targets().len() > 1;
        // With its project a name can be wider than the panel: a text has then several lines,
        // and a button would be cut.
        let is_long = self.has_several_projects();
        let target = match self.target.as_ref().map(|target| self.name_of(target)) {
            // A click takes the next one.
            Some(name) if several && !is_long => {
                NodeKind::Button(format!("Add to: {name} (click to change)"))
            }
            Some(name) => NodeKind::Text(format!("Add to: {name}")),
            None => NodeKind::Text("Open a Cargo project to add crates to it.".into()),
        };
        let mut nodes = vec![
            Node {
                id: ROOT,
                kind: NodeKind::Column,
                children: match is_long {
                    true => vec![TOP, TARGET, NEXT, STATUS, LIST],
                    false => vec![TOP, TARGET, STATUS, LIST],
                },
            },
            Node {
                id: TOP,
                kind: NodeKind::Row,
                children: vec![QUERY, SEARCH],
            },
            leaf(QUERY, NodeKind::TextInput(query)),
            leaf(SEARCH, NodeKind::Button("Search".into())),
            leaf(TARGET, target),
        ];
        if is_long {
            nodes.push(leaf(NEXT, NodeKind::Button("Next package".into())));
        }
        nodes.push(leaf(STATUS, NodeKind::Text(self.status.clone())));
        let mut items = Vec::new();
        for (index, found) in (0..).zip(&self.crates) {
            let item = FIRST + index * EACH;
            // Without a package there is nothing to add to.
            let kinds = KINDS.iter().take(if self.target.is_some() { 3 } else { 0 });
            let buttons: Vec<_> = (item + 4..).zip(kinds.map(|kind| kind.0)).collect();
            items.push(item);
            nodes.push(Node {
                id: item,
                kind: NodeKind::Column,
                children: vec![item + 1, item + 2, item + 3],
            });
            let title = format!("{} {}", found.name, found.version);
            nodes.push(leaf(item + 1, NodeKind::Text(title)));
            nodes.push(leaf(item + 2, NodeKind::Text(found.description.clone())));
            nodes.push(Node {
                id: item + 3,
                kind: NodeKind::Row,
                children: buttons.iter().map(|(id, _)| *id).collect(),
            });
            let button = |(id, label): (NodeId, &str)| leaf(id, NodeKind::Button(label.into()));
            nodes.extend(buttons.into_iter().map(button));
        }
        nodes.push(Node {
            id: LIST,
            kind: NodeKind::List,
            children: items,
        });
        Tree { root: ROOT, nodes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xm_plugin_api::guest::view::InputChange;

    const PRINTED: &str = "\
serde = \"1.0.219\"              # A generic serialization/deserialization framework
serde_json = \"1.0.140\"         # A JSON serialization file format
bare = \"0.1.0\"
odd-one = \"2.0.0-rc.1\"    # says \"hi\" # twice
... and 5861 crates more (use --limit N to see more)
";

    fn found(name: &str, version: &str, description: &str) -> Found {
        Found {
            name: name.into(),
            version: version.into(),
            description: description.into(),
        }
    }

    /// The texts and the labels of the buttons of a tree, in the order of its nodes.
    fn shown(browser: &Browser) -> Vec<String> {
        let label = |node: Node| match node.kind {
            NodeKind::Text(text) => Some(text),
            NodeKind::Button(label) => Some(format!("[{label}]")),
            NodeKind::TextInput(input) => Some(format!("<{}>", input.value)),
            _ => None,
        };
        browser.tree().nodes.into_iter().filter_map(label).collect()
    }

    fn typed(browser: &mut Browser, value: &str) {
        let change = InputChange {
            node: QUERY,
            value: value.into(),
        };
        assert_eq!(browser.handle(&Event::InputChanged(change)), None);
    }

    #[test]
    fn what_cargo_search_prints_is_read_by_lines() {
        let (crates, more) = parse_search(PRINTED);
        let expected = [
            found(
                "serde",
                "1.0.219",
                "A generic serialization/deserialization framework",
            ),
            found("serde_json", "1.0.140", "A JSON serialization file format"),
            found("bare", "0.1.0", ""),
            found("odd-one", "2.0.0-rc.1", "says \"hi\" # twice"),
        ];
        assert_eq!(crates, expected);
        assert_eq!(more.as_deref(), Some("and 5861 crates more"));
        // Nothing found, and what is not a crate.
        assert_eq!(parse_search(""), (Vec::new(), None));
        assert_eq!(parse_search("note: something\nx = 1\n"), (Vec::new(), None));
    }

    #[test]
    fn a_search_runs_cargo_and_lists_what_it_found() {
        let mut browser = Browser::default();
        // Nothing to look for, nothing to do.
        typed(&mut browser, "  ");
        assert_eq!(browser.handle(&Event::Click(SEARCH)), None);
        typed(&mut browser, " --serde ");
        let cargo = browser.handle(&Event::Click(SEARCH)).expect("a search");
        assert_eq!(
            cargo.args.join(" "),
            "search --limit 20 --color never -- --serde"
        );
        assert_eq!(cargo.cwd, None);
        // One at a time.
        assert_eq!(browser.handle(&Event::Click(SEARCH)), None);
        browser.started(7);
        assert_eq!(browser.handle(&Event::Click(SEARCH)), None);
        assert!(shown(&browser).contains(&"Searching for “--serde”…".to_owned()));

        // Another process is not its own.
        browser.printed(8, false, b"other = \"1.0.0\"\n");
        assert!(!browser.ended(8, Some(0)));
        let (first, rest) = PRINTED.as_bytes().split_at(30);
        browser.printed(7, false, first);
        browser.printed(
            7,
            true,
            b"note: to learn more about a package, run `cargo info`\n",
        );
        browser.printed(7, false, rest);
        assert!(browser.ended(7, Some(0)));
        let expected = [
            "< --serde >",
            "[Search]",
            "Open a Cargo project to add crates to it.",
            "4 crates for “--serde”, and 5861 crates more",
            "serde 1.0.219",
            "A generic serialization/deserialization framework",
            "serde_json 1.0.140",
            "A JSON serialization file format",
            "bare 0.1.0",
            "",
            "odd-one 2.0.0-rc.1",
            "says \"hi\" # twice",
        ];
        assert_eq!(shown(&browser), expected);

        // A search that fails says why, and what was found before stays.
        browser.handle(&Event::Click(SEARCH)).expect("a search");
        browser.started(9);
        browser.printed(
            9,
            true,
            b"    Updating crates.io index\nerror: no network\n\nCaused by: x\n",
        );
        assert!(browser.ended(9, Some(101)));
        let failed = "The search for “--serde” failed: no network".to_owned();
        assert_eq!(shown(&browser)[3], failed);
        assert_eq!(shown(&browser).len(), expected.len());
        // One that finds nothing, and one that cannot be started.
        browser.handle(&Event::Click(SEARCH)).expect("a search");
        browser.started(10);
        assert!(browser.ended(10, Some(0)));
        assert_eq!(shown(&browser)[3..], ["No crates found for “--serde”"]);
        browser.handle(&Event::Click(SEARCH)).expect("a search");
        browser.not_started("no cargo");
        assert_eq!(shown(&browser)[3], "Cargo could not be started: no cargo");
        assert!(browser.handle(&Event::Click(SEARCH)).is_some());
    }

    #[test]
    fn a_crate_is_added_to_the_chosen_package_and_a_failure_is_said() {
        let mut browser = Browser::default();
        typed(&mut browser, "serde");
        browser.handle(&Event::Click(SEARCH)).expect("a search");
        browser.started(1);
        browser.printed(1, false, PRINTED.as_bytes());
        assert!(browser.ended(1, Some(0)));
        // Without a package there is nothing to add to.
        let (add, dev, build) = (FIRST + EACH + 4, FIRST + EACH + 5, FIRST + EACH + 6);
        assert_eq!(browser.handle(&Event::Click(add)), None);

        // One package is said; of several, a click takes the next.
        browser.set_packages("/ws", vec!["shop".into()]);
        assert_eq!(shown(&browser)[2], "Add to: shop");
        browser.set_packages("/other", vec!["api".into(), "cli".into()]);
        assert_eq!(shown(&browser)[2], "Add to: shop in ws");
        assert_eq!(shown(&browser)[3], "[Next package]");
        assert_eq!(
            shown(&browser)[7..11],
            ["[Add]", "[Dev]", "[Build]", "serde_json 1.0.140"]
        );

        let cargo = browser.handle(&Event::Click(add)).expect("an add");
        assert_eq!(
            cargo.args.join(" "),
            "add --color never --package shop serde_json"
        );
        assert_eq!(cargo.cwd.as_deref(), Some("/ws"));
        browser.started(2);
        assert_eq!(shown(&browser)[4], "Adding serde_json to shop in ws…");
        assert_eq!(browser.handle(&Event::Click(dev)), None, "one at a time");
        browser.printed(
            2,
            true,
            b"      Adding serde_json v1.0.140 to dependencies\n",
        );
        assert!(browser.ended(2, Some(0)));
        assert_eq!(shown(&browser)[4], "Added serde_json to shop in ws");

        // The next package, in the order of the roots, and around.
        assert_eq!(browser.handle(&Event::Click(NEXT)), None);
        assert_eq!(shown(&browser)[2], "Add to: api in other");
        let cargo = browser.handle(&Event::Click(dev)).expect("an add");
        assert_eq!(
            cargo.args.join(" "),
            "add --color never --package api --dev serde_json"
        );
        assert_eq!(cargo.cwd.as_deref(), Some("/other"));
        browser.started(3);
        browser.printed(
            3,
            true,
            b"error: the crate `serde_json` could not be found\n",
        );
        assert!(browser.ended(3, Some(101)));
        let failed =
            "serde_json was not added to api in other: the crate `serde_json` could not be found";
        assert_eq!(shown(&browser)[4], failed);
        browser.handle(&Event::Click(NEXT));
        let cargo = browser.handle(&Event::Click(build)).expect("an add");
        assert!(
            cargo
                .args
                .join(" ")
                .ends_with("--package cli --build serde_json")
        );
        browser.started(4);
        // Stopped, with nothing said.
        assert!(browser.ended(4, None));
        assert_eq!(
            shown(&browser)[4],
            "serde_json was not added to cli in other: cargo was stopped"
        );
        browser.handle(&Event::Click(NEXT));
        browser.handle(&Event::Click(NEXT));
        assert_eq!(shown(&browser)[2], "Add to: api in other");

        // A package that is gone is not the chosen one any more.
        browser.set_packages("/other", Vec::new());
        assert_eq!(shown(&browser)[2], "Add to: shop");
        // As when its project is closed. One that is not the chosen one's changes nothing.
        browser.set_packages("/other", vec!["api".into()]);
        browser.forget("/other");
        assert_eq!(shown(&browser)[2], "Add to: shop");
        browser.set_packages("/other", vec!["api".into()]);
        browser.forget("/ws");
        assert_eq!(shown(&browser)[2], "Add to: api");
        // The last one, while a crate is added to it.
        browser.handle(&Event::Click(add)).expect("an add");
        browser.started(5);
        browser.forget("/other");
        let none = "Open a Cargo project to add crates to it.";
        assert_eq!(shown(&browser)[2], none);
        assert!(browser.ended(5, Some(0)));
        assert_eq!(shown(&browser)[3], "Added serde_json to api");
        assert_eq!(browser.handle(&Event::Click(add)), None);
        // What is not a button of a crate that is listed does nothing.
        assert_eq!(browser.handle(&Event::Click(FIRST + 1)), None);
        assert_eq!(browser.handle(&Event::Click(FIRST + 40 * EACH + 4)), None);
    }

    #[test]
    fn packages_of_several_projects_are_told_apart_by_their_project() {
        let names = |roots: &[&str]| -> Vec<String> {
            let name = |at: usize| {
                let others = roots.iter().enumerate().filter(move |(it, _)| *it != at);
                short_name(roots[at], others.map(|(_, root)| *root))
            };
            (0..roots.len()).map(name).collect()
        };
        assert_eq!(names(&["/w/backend", "/w/tools"]), ["backend", "tools"]);
        // As short as tells them apart, also one inside another.
        let same = ["/w/a/api", "/w/b/api", "/w/b", "/w/my-api"];
        assert_eq!(names(&same), ["a/api", "b/api", "b", "my-api"]);
        assert_eq!(names(&["/api", "/w/api"]), ["/api", "w/api"]);
        assert_eq!(
            names(&["C:\\w\\a\\api", "C:\\w\\b\\api"]),
            ["a/api", "b/api"]
        );

        // Several packages of one project: as their names, which are different.
        let mut browser = Browser::default();
        browser.set_packages("/w/a", vec!["api".into(), "cli".into()]);
        assert_eq!(shown(&browser)[2], "[Add to: api (click to change)]");
        browser.handle(&Event::Click(TARGET));
        assert_eq!(shown(&browser)[2], "[Add to: cli (click to change)]");
        browser.handle(&Event::Click(TARGET));
        // A project without packages is none to tell it from.
        browser.set_packages("/w/empty", Vec::new());
        assert_eq!(shown(&browser)[2], "[Add to: api (click to change)]");
        // The same name in two.
        browser.set_packages("/w/b", vec!["api".into()]);
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(shown(&browser)[2].clone());
            browser.handle(&Event::Click(NEXT));
        }
        let expected = ["api in a", "cli in a", "api in b", "api in a"];
        let expected = expected.map(|name| format!("Add to: {name}"));
        assert_eq!(seen, expected);
    }
}
