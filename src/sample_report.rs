//! The report of macOS's `sample`: a tree of calls, each with the samples it was found in, a
//! line each. Read into stacks with a weight, as the IDE takes a profile.

use rustc_demangle::demangle;

/// A place in a stack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    /// The program or the library it is in.
    pub module: Option<String>,
    /// Its source and the line that ran, the first being 0.
    pub source: Option<(String, u32)>,
}

/// What was found: the places, and the stacks as indexes of them, the outermost first, each
/// with the number of samples.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stacks {
    pub places: Vec<Place>,
    pub stacks: Vec<(Vec<u32>, u64)>,
}

/// Where a thread is in the system while it waits: `sample` looks at every thread, whether it
/// runs or not, and what waits takes no time of the processor. Reading may be waiting, for
/// another process or the network, or work, for a file: it is taken for waiting.
const WAITING: [&str; 30] = [
    "__accept",
    "__connect",
    "__poll",
    "__psynch_cvwait",
    "__psynch_mutexwait",
    "__psynch_rw_rdlock",
    "__psynch_rw_wrlock",
    "__read",
    "__recvfrom",
    "__recvmsg",
    "__select",
    "__semwait_signal",
    "__sigsuspend",
    "__sigwait",
    "__ulock_wait",
    "__ulock_wait2",
    "__wait4",
    "__workq_kernreturn",
    "flock",
    "kevent",
    "kevent64",
    "kevent_id",
    "kevent_qos",
    "mach_msg2_trap",
    "poll",
    "read",
    "readv",
    "sem_wait",
    "semaphore_timedwait_trap",
    "semaphore_wait_trap",
];

/// Whether what is in `place` waits. A function of the program's own may be called `read`.
fn is_waiting(place: &Place) -> bool {
    let name = place.name.strip_suffix("_nocancel").unwrap_or(&place.name);
    place.module.as_deref() == Some("libsystem_kernel.dylib") && WAITING.contains(&name)
}

/// The name of a function as it is written in Rust, without the hash that tells apart what the
/// compiler made of it. Those of the older way to write them were half read by `sample`
/// (`_$LT$alloc..string..String$GT$::len::h0123456789abcdef`): they are put as they were.
fn rust_name(name: &str) -> String {
    let hash = name.rsplit_once("::h").map(|(_, hash)| hash);
    let is_hash = |it: &str| it.len() == 16 && it.bytes().all(|it| it.is_ascii_hexdigit());
    if !hash.is_some_and(is_hash) {
        return format!("{:#}", demangle(name));
    }
    let parts = name.split("::").map(|part| format!("{}{part}", part.len()));
    let whole = format!("_ZN{}E", parts.collect::<String>());
    match rustc_demangle::try_demangle(&whole) {
        Ok(name) => format!("{name:#}"),
        Err(_) => name.to_owned(),
    }
}

/// A line of the tree.
struct Row {
    /// How far it is from the left: more than what called it.
    indent: usize,
    count: u64,
    place: Place,
}

/// What the report says, or nothing if it has no tree.
pub fn read(report: &str) -> Stacks {
    let lines = report.lines().skip_while(|line| *line != "Call graph:");
    let lines = lines.skip(1).take_while(|line| !line.is_empty());
    let rows: Vec<Row> = lines.filter_map(row).collect();

    let mut found = Stacks::default();
    // What each row was called by, itself the last: its indent and its index.
    let mut open: Vec<(usize, u32)> = Vec::new();
    for (at, it) in rows.iter().enumerate() {
        while open.last().is_some_and(|(indent, _)| *indent >= it.indent) {
            open.pop();
        }
        open.push((it.indent, at as u32));
        // Those that were in it and in nothing that it called.
        let inside = rows[at + 1..]
            .iter()
            .take_while(|row| row.indent > it.indent);
        let mut nearest = None;
        let called: u64 = inside
            .filter(|row| *nearest.get_or_insert(row.indent) == row.indent)
            .map(|row| row.count)
            .sum();
        let own = it.count.saturating_sub(called);
        if own > 0 && !is_waiting(&it.place) {
            let stack = open.iter().map(|(_, at)| *at).collect();
            found.stacks.push((stack, own));
        }
    }
    found.places = rows.into_iter().map(|row| row.place).collect();
    found
}

/// Reads `    + ! 508 name  (in program) + 104  [0x102a5dd1c]  /src/cards.rs:18`. A thread is
/// in a row of its own, with its name in place of that of a function.
fn row(line: &str) -> Option<Row> {
    let start = line.find(|it: char| !" +!:|".contains(it))?;
    let (count, rest) = line[start..].split_once(' ')?;
    let count = count.parse().ok()?;
    let place = match rest.split_once("  (in ") {
        Some((name, rest)) => {
            let (module, rest) = rest.split_once(')')?;
            // After the address, if the program says where its code comes from.
            let source = rest.rsplit_once("]  ").and_then(|(_, source)| {
                let (file, line) = source.rsplit_once(':')?;
                let line: u32 = line.parse().ok()?;
                file.starts_with('/')
                    .then(|| (file.to_owned(), line.saturating_sub(1)))
            });
            Place {
                name: rust_name(name),
                module: Some(module.to_owned()),
                source,
            }
        }
        None => Place {
            name: thread_name(rest),
            ..Place::default()
        },
    };
    Some(Row {
        indent: start,
        count,
        place,
    })
}

/// `Thread_81: worker` is its name. Those without one are all the same to the user.
fn thread_name(said: &str) -> String {
    if said.contains("com.apple.main-thread") || said.contains(": Main Thread") {
        return "main thread".into();
    }
    if !said.starts_with("Thread_") {
        return said.split("  ").next().unwrap_or(said).to_owned();
    }
    let name = said.split_once(": ").filter(|(id, _)| !id.contains(' '));
    let name = name.and_then(|(_, name)| name.split("  ").next());
    name.map_or_else(|| "thread".into(), |name| name.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `sample` printed of a program that shuffles cards, with fewer lines.
    const REPORT: &str = "\
Analysis of sampling shuffler (pid 77545) every 1 millisecond
Process:         shuffler [77545]

Call graph:
    23 Thread_4993006: Main Thread
    + 23 _dyld_start  (in dyld) + 0  [0x100944bf0]
    2290 Thread_4993006   DispatchQueue_1: com.apple.main-thread  (serial)
    + 2290 main  (in shuffler) + 52  [0x100685de4]
    +   1846 _RNvNtCsdXj1aO7tqrJ_8shuffler5cards4deal  (in shuffler) + 140  [0x100685c68]  /cards/src/cards.rs:5
    +   ! 965 _RNvNtCsdXj1aO7tqrJ_8shuffler5cards5score  (in shuffler) + 128  [0x100685d34]  /cards/src/cards.rs:18
    +   ! : 651 _xzm_free_main  (in libsystem_malloc.dylib) + 736  [0x1924f1400]
    +   ! : | 18 DYLD-STUB$$mach_absolute_time  (in libsystem_malloc.dylib) + 12,0  [0x19250ad4c,0x19250ad40]
    +   ! 842 shuffler::cards::score::h0123456789abcdef  (in shuffler) + 104  [0x100685d1c]  cards.rs:18
    +   444 __ulock_wait  (in libsystem_kernel.dylib) + 8  [0x190b85af4]
    7 Thread_4993010: dealer
      7 dyld4::prepare(dyld4::APIs&, char const*)  (in dyld) + 4500  [0x190af6ac4]
    5 Thread_4993011
      5 mach_msg2_trap  (in libsystem_kernel.dylib) + 8  [0x190ac472c]
    9 Thread_4993012: reader
      5 poll  (in libsystem_kernel.dylib) + 8  [0x190ac4738]
      3 read  (in libsystem_kernel.dylib) + 8  [0x190ac4730]
      1 read  (in shuffler) + 8  [0x100685d40]

Total number in stack (recursive counted multiple, when >=5):
        9       _platform_memmove  (in libsystem_platform.dylib) + 0  [0x195b91d60]
";

    #[test]
    fn the_tree_is_read_into_stacks_with_what_each_call_took_itself() {
        let found = read(REPORT);
        let stacks = found.stacks.iter().map(|(stack, weight)| {
            let names = stack
                .iter()
                .map(|at| found.places[*at as usize].name.as_str());
            format!("{} {weight}", names.collect::<Vec<_>>().join(";"))
        });
        let expected = [
            "main thread;_dyld_start 23",
            // 39 of the 1846 were in none of the two below.
            "main thread;main;shuffler::cards::deal 39",
            "main thread;main;shuffler::cards::deal;shuffler::cards::score 314",
            "main thread;main;shuffler::cards::deal;shuffler::cards::score;_xzm_free_main 633",
            "main thread;main;shuffler::cards::deal;shuffler::cards::score;_xzm_free_main;\
             DYLD-STUB$$mach_absolute_time 18",
            "main thread;main;shuffler::cards::deal;shuffler::cards::score 842",
            "dealer;dyld4::prepare(dyld4::APIs&, char const*) 7",
            "reader;read 1",
        ];
        assert_eq!(stacks.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_place_says_its_library_and_its_source_if_that_can_be_found() {
        let places = read(REPORT).places;
        let of = |name: &str| places.iter().find(|it| it.name == name).unwrap();
        let deal = of("shuffler::cards::deal");
        assert_eq!(deal.module.as_deref(), Some("shuffler"));
        assert_eq!(deal.source, Some(("/cards/src/cards.rs".into(), 4)));
        assert_eq!(of("main").source, None);
        let free = of("_xzm_free_main");
        assert_eq!(free.module.as_deref(), Some("libsystem_malloc.dylib"));
        // Only the name of the file does not say where it is.
        let scores = places.iter().filter(|it| it.name.ends_with("score"));
        let sources: Vec<_> = scores.map(|it| it.source.is_some()).collect();
        assert_eq!(sources, [true, false]);
        assert_eq!(of("dealer").module, None);
    }

    #[test]
    fn a_name_is_as_it_is_written_whichever_way_the_compiler_put_it() {
        for (said, name) in [
            (
                "_RNvNtCsdXj1aO7tqrJ_8shuffler5cards4deal",
                "shuffler::cards::deal",
            ),
            (
                "shuffler::cards::score::h0123456789abcdef",
                "shuffler::cards::score",
            ),
            (
                "_$LT$alloc..string..String$u20$as$u20$core..fmt..Write$GT$::write_str::h0123456789abcdef",
                "<alloc::string::String as core::fmt::Write>::write_str",
            ),
            (
                "std::vector<int>::size() const",
                "std::vector<int>::size() const",
            ),
            ("shop::h01", "shop::h01"),
        ] {
            assert_eq!(rust_name(said), name);
        }
    }

    #[test]
    fn a_report_without_a_tree_has_no_stacks() {
        let empty = "Analysis\n\nCall graph:\n\nTotal number in stack\n";
        assert_eq!(read(empty), Stacks::default());
        assert_eq!(read("sample cannot examine process"), Stacks::default());
    }
}
