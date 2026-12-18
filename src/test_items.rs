//! The tests of a workspace, as the Tests panel shows them: by crate, target and module. They
//! are found as the compiler finds them, from the first file of each target and on through
//! its modules. Nothing here calls the IDE.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use xm_plugin_api::guest::tests::TestItem;

use crate::cargo::{TestTarget, Workspace};
use crate::source::{self, Item};

/// The size of a file and when it was modified: what tells that it is another.
pub type Stamp = (u64, Option<u64>);

/// What was found in each file of a workspace the last time it was read, by its path from the
/// root.
#[derive(Default)]
pub struct Sources(HashMap<String, (Stamp, Arc<Vec<Item>>)>);

/// The tests of `workspace`, at `root`, of which `files` are all the Rust files. A file that
/// changed is read with `read`. `None` if `is_late` said to stop before all of them were
/// read: the next call goes on from there.
pub fn find(
    root: &str,
    workspace: &Workspace,
    files: &HashMap<String, Stamp>,
    sources: &mut Sources,
    read: impl FnMut(&str) -> Option<String>,
    is_late: impl Fn() -> bool,
) -> Option<Vec<TestItem>> {
    sources.0.retain(|path, _| files.contains_key(path));
    let mut finder = Finder {
        root,
        files,
        sources,
        read,
        is_late,
        stopped: false,
        open: Vec::new(),
        ids: HashSet::new(),
        items: Vec::new(),
    };
    for package in workspace.packages() {
        let first = finder.items.len();
        let id = package.name.clone();
        finder.add(id.clone(), None, &package.name, None);
        let mut with_tests = Vec::new();
        for target in workspace.test_targets(package) {
            if finder.target(&target, &id) {
                with_tests.push(target);
            }
        }
        match &with_tests[..] {
            [] => finder.items.truncate(first),
            // Most crates have only the tests beside their code: one level less to open.
            [only] if only.is_unit() => {
                let target = only.id();
                let items = &mut finder.items[first..];
                for item in items {
                    if item.parent.as_ref() == Some(&target) {
                        item.parent = Some(id.clone());
                    }
                }
                finder.items.retain(|item| item.id != target);
            }
            _ => {}
        }
    }
    (!finder.stopped).then_some(finder.items)
}

struct Finder<'a, R, L> {
    root: &'a str,
    files: &'a HashMap<String, Stamp>,
    sources: &'a mut Sources,
    read: R,
    is_late: L,
    stopped: bool,
    /// The files being gone through, each a module of the one before.
    open: Vec<String>,
    ids: HashSet<String>,
    items: Vec<TestItem>,
}

/// Where the items of a module are.
#[derive(Clone, Copy)]
struct Place<'a> {
    /// The id of the target.
    target: &'a str,
    /// The path of the module in it, empty for the target itself.
    module: &'a str,
    file: &'a str,
    /// The folder where the files of its modules are.
    folder: &'a str,
    /// The folder a `#[path]` in it starts from.
    path_folder: &'a str,
}

impl<R: FnMut(&str) -> Option<String>, L: Fn() -> bool> Finder<'_, R, L> {
    /// Adds an item, if there is none with its id: a module can be written twice, for two
    /// systems. Whether it was added.
    fn add(
        &mut self,
        id: String,
        parent: Option<String>,
        label: &str,
        at: Option<(&str, Option<u32>)>,
    ) -> bool {
        let is_new = self.ids.insert(id.clone());
        if is_new {
            self.items.push(TestItem {
                id,
                parent,
                label: label.to_owned(),
                file: at.map(|(file, _)| format!("{}/{file}", self.root)),
                line: at.and_then(|(_, line)| line),
            });
        }
        is_new
    }

    /// Adds the tests of a target, under `package`. Whether it has any.
    fn target(&mut self, target: &TestTarget, package: &str) -> bool {
        let id = target.id();
        let file = &target.file;
        self.add(
            id.clone(),
            Some(package.to_owned()),
            &target.label(),
            Some((file, None)),
        );
        let place = Place {
            target: &id,
            module: "",
            file,
            folder: parent(file),
            path_folder: parent(file),
        };
        let found = self.file(place);
        if !found {
            self.remove(&id);
        }
        found
    }

    /// Takes away an item that turned out to have no tests, with which nothing was added.
    fn remove(&mut self, id: &str) {
        if self.items.last().is_some_and(|item| item.id == id) {
            self.items.pop();
            self.ids.remove(id);
        }
    }

    /// Adds the tests of the file of a place. Whether it has any.
    fn file(&mut self, place: Place) -> bool {
        // A file that has itself as a module does not compile, but it can be written.
        if self.open.iter().any(|open| open == place.file) {
            return false;
        }
        let Some(items) = self.source(place.file) else {
            return false;
        };
        self.open.push(place.file.to_owned());
        let found = self.module(&items, place);
        self.open.pop();
        found
    }

    /// Adds the tests among `items`, which are in `place`. Whether there is any.
    fn module(&mut self, items: &[Item], place: Place) -> bool {
        let parent_id = match place.module {
            "" => place.target.to_owned(),
            module => format!("{}/{module}", place.target),
        };
        let mut found = false;
        for item in items {
            let (Item::Test { name, line } | Item::Module { name, line, .. }) = item;
            let path = match place.module {
                "" => name.clone(),
                module => format!("{module}::{name}"),
            };
            let id = format!("{}/{path}", place.target);
            let here = (place.file, Some(*line));
            let Item::Module {
                path: at, items, ..
            } = item
            else {
                self.add(id, Some(parent_id.clone()), name, Some(here));
                found = true;
                continue;
            };
            // The folder of the modules of one that is written here.
            let folder = join(place.folder, name);
            let has_tests = match items {
                Some(items) => {
                    self.add(id.clone(), Some(parent_id.clone()), name, Some(here));
                    let inside = Place {
                        module: &path,
                        folder: &folder,
                        path_folder: &folder,
                        ..place
                    };
                    self.module(items, inside)
                }
                None => {
                    let Some((file, folder)) = self.file_of(name, at.as_deref(), place) else {
                        continue;
                    };
                    self.add(
                        id.clone(),
                        Some(parent_id.clone()),
                        name,
                        Some((&file, None)),
                    );
                    self.file(Place {
                        module: &path,
                        file: &file,
                        folder: &folder,
                        path_folder: parent(&file),
                        ..place
                    })
                }
            };
            if !has_tests {
                self.remove(&id);
            }
            found |= has_tests;
        }
        found
    }

    /// The file of the module `name` of a place, and the folder of its own modules.
    fn file_of(&self, name: &str, at: Option<&str>, place: Place) -> Option<(String, String)> {
        if let Some(at) = at {
            let file = join(place.path_folder, at);
            let folder = parent(&file).to_owned();
            return self.files.contains_key(&file).then_some((file, folder));
        }
        let name = name.trim_start_matches("r#");
        let folder = join(place.folder, name);
        let files = [format!("{folder}.rs"), format!("{folder}/mod.rs")];
        let file = files.into_iter().find(|it| self.files.contains_key(it))?;
        Some((file, folder))
    }

    /// What is in a file, as it was found before if it did not change.
    fn source(&mut self, file: &str) -> Option<Arc<Vec<Item>>> {
        let stamp = *self.files.get(file)?;
        let known = self.sources.0.get(file);
        let (same, before) = match known {
            Some((known, items)) => (*known == stamp, Some(items.clone())),
            None => (false, None),
        };
        if same {
            return before;
        }
        // At least one is read in each call, so that they end.
        if self.stopped {
            return None;
        }
        let items = (self.read)(file).and_then(|text| source::items(&text));
        // One that cannot be read now has the tests it had.
        let items = items.map(Arc::new).or(before).unwrap_or_default();
        self.sources
            .0
            .insert(file.to_owned(), (stamp, items.clone()));
        self.stopped = (self.is_late)();
        Some(items)
    }
}

/// The folder a file is in.
fn parent(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// `path` from `folder`, without `.` and `..`.
fn join(folder: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in folder.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    const METADATA: &str = r#"{"workspace_root": "/ws", "target_directory": "/ws/target", "packages": [
        {"name": "shop", "targets": [
            {"name": "shop", "kind": ["lib"], "crate_types": ["lib"],
             "src_path": "/ws/shop/src/lib.rs", "test": true},
            {"name": "demo", "kind": ["example"], "crate_types": ["bin"],
             "src_path": "/ws/shop/examples/demo.rs", "test": false},
            {"name": "buy", "kind": ["test"], "crate_types": ["bin"],
             "src_path": "/ws/shop/tests/buy.rs", "test": true}]},
        {"name": "prices", "targets": [
            {"name": "prices", "kind": ["lib"], "crate_types": ["lib"],
             "src_path": "/ws/prices/src/lib.rs", "test": true}]},
        {"name": "empty", "targets": [
            {"name": "empty", "kind": ["lib"], "crate_types": ["lib"],
             "src_path": "/ws/empty/src/lib.rs", "test": true}]}]}"#;

    /// The files of a workspace, each with its text, and the ones that were read.
    #[derive(Default)]
    struct Disk {
        texts: HashMap<String, String>,
        sources: Sources,
        read: Vec<String>,
    }

    impl Disk {
        fn with(files: &[(&str, &str)]) -> Self {
            let mut disk = Self::default();
            for (path, text) in files {
                disk.write(path, text);
            }
            disk
        }

        fn write(&mut self, path: &str, text: &str) {
            self.texts.insert(path.to_string(), text.to_string());
        }

        fn find(&mut self, is_late: bool) -> Option<Vec<TestItem>> {
            let workspace = Workspace::parse(METADATA).unwrap();
            let files = self.texts.iter();
            let files = files.map(|(path, text)| (path.clone(), (text.len() as u64, None)));
            let read = |path: &str| {
                self.read.push(path.to_owned());
                self.texts.get(path).cloned()
            };
            let (files, sources) = (files.collect(), &mut self.sources);
            find("/ws", &workspace, &files, sources, read, || is_late)
        }

        /// The items as lines: how deep, the label, and where it is.
        fn tree(&mut self) -> Vec<String> {
            let items = self.find(false).unwrap();
            let depth = |item: &TestItem| {
                let parent = |item: &TestItem| {
                    let parent = item.parent.as_ref()?;
                    Some(items.iter().find(|it| it.id == *parent).expect("a parent"))
                };
                std::iter::successors(parent(item), |item| parent(item)).count()
            };
            let line = |item: &TestItem| {
                let file = item.file.as_deref().unwrap_or("-");
                let line = item.line.map(|line| format!(":{line}")).unwrap_or_default();
                format!("{}{} {file}{line}", "  ".repeat(depth(item)), item.label)
            };
            items.iter().map(line).collect()
        }
    }

    #[test]
    fn the_tests_are_by_crate_target_and_module() {
        let mut disk = Disk::with(&[
            (
                "shop/src/lib.rs",
                "mod cart;\nmod nothing;\n#[test] fn top() {}",
            ),
            (
                "shop/src/cart.rs",
                "mod tax;\nmod tests { #[test] fn adds() {} }",
            ),
            ("shop/src/cart/tax.rs", "#[test] fn is_added() {}"),
            ("shop/src/nothing/mod.rs", "mod inner { fn f() {} }"),
            ("shop/examples/demo.rs", "#[test] fn not_run() {}"),
            ("shop/tests/buy.rs", "mod common;\n#[test] fn buys() {}"),
            ("shop/tests/common/mod.rs", "mod deep;"),
            ("shop/tests/common/deep.rs", "#[test] fn shared() {}"),
            ("prices/src/lib.rs", "mod tests {\n#[test] fn total() {} }"),
            ("empty/src/lib.rs", "fn f() {}"),
        ]);
        let expected = [
            "shop -",
            "  shop (library) /ws/shop/src/lib.rs",
            "    cart /ws/shop/src/cart.rs",
            "      tax /ws/shop/src/cart/tax.rs",
            "        is_added /ws/shop/src/cart/tax.rs:0",
            "      tests /ws/shop/src/cart.rs:1",
            "        adds /ws/shop/src/cart.rs:1",
            "    top /ws/shop/src/lib.rs:2",
            "  buy (test) /ws/shop/tests/buy.rs",
            "    common /ws/shop/tests/common/mod.rs",
            "      deep /ws/shop/tests/common/deep.rs",
            "        shared /ws/shop/tests/common/deep.rs:0",
            "    buys /ws/shop/tests/buy.rs:1",
            // Nothing but the tests of its library: they are right under it.
            "prices -",
            "  tests /ws/prices/src/lib.rs:0",
            "    total /ws/prices/src/lib.rs:1",
        ];
        assert_eq!(disk.tree(), expected);
        let items = disk.find(false).unwrap();
        assert_eq!(items[6].id, "shop/lib/shop/cart::tests::adds");
        assert_eq!(items[12].id, "shop/test/buy/buys");
        assert_eq!(items[15].id, "prices/lib/prices/tests::total");
    }

    #[test]
    fn a_module_can_say_where_its_file_is() {
        let mut disk = Disk::with(&[
            (
                "prices/src/lib.rs",
                "#[path = \"../shared/a.rs\"] mod a; mod b { #[path = \"c.rs\"] mod c; }
                 #[cfg(unix)] mod os { #[test] fn one() {} }
                 #[cfg(windows)] mod os { #[test] fn one() {} #[test] fn two() {} }",
            ),
            // With itself as a module, which is left out.
            ("prices/shared/a.rs", "mod d; #[path = \"a.rs\"] mod a;"),
            ("prices/shared/d.rs", "#[test] fn in_d() {}"),
            ("prices/src/b/c.rs", "#[test] fn in_c() {}"),
        ]);
        let expected = [
            "prices -",
            "  a /ws/prices/shared/a.rs",
            "    d /ws/prices/shared/d.rs",
            "      in_d /ws/prices/shared/d.rs:0",
            "  b /ws/prices/src/lib.rs:0",
            "    c /ws/prices/src/b/c.rs",
            "      in_c /ws/prices/src/b/c.rs:0",
            "  os /ws/prices/src/lib.rs:1",
            "    one /ws/prices/src/lib.rs:1",
            "    two /ws/prices/src/lib.rs:2",
        ];
        assert_eq!(disk.tree(), expected);
    }

    #[test]
    fn only_the_files_that_changed_are_read_again() {
        let mut disk = Disk::with(&[
            ("prices/src/lib.rs", "mod a;"),
            ("prices/src/a.rs", "#[test] fn one() {}"),
        ]);
        assert_eq!(disk.tree().len(), 3);
        assert_eq!(disk.read, ["prices/src/lib.rs", "prices/src/a.rs"]);
        disk.read.clear();
        disk.write(
            "prices/src/a.rs",
            "#[test] fn one() {}\n#[test] fn two() {}",
        );
        assert_eq!(disk.tree().len(), 4);
        assert_eq!(disk.read, ["prices/src/a.rs"]);

        // While a brace is missing, what was there stays.
        disk.write("prices/src/a.rs", "#[test] fn one() {");
        assert_eq!(disk.tree().len(), 4);
        disk.texts.remove("prices/src/a.rs");
        assert_eq!(disk.tree(), Vec::<String>::new());
    }

    #[test]
    fn without_time_it_goes_on_in_the_next_call() {
        let mut disk = Disk::with(&[
            ("prices/src/lib.rs", "mod a;"),
            ("prices/src/a.rs", "#[test] fn one() {}"),
        ]);
        assert!(disk.find(true).is_none());
        assert_eq!(disk.read, ["prices/src/lib.rs"]);
        assert!(disk.find(true).is_none());
        // All are read: nothing to wait for.
        assert_eq!(disk.find(true).unwrap().len(), 3);
        assert_eq!(disk.read.len(), 2);
    }
}
