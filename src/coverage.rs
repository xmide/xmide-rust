//! Tests with coverage: the tests are run under `cargo llvm-cov`, which measures which
//! lines they run, and what it measured is read from its report.
//!
//! A run with coverage is three steps where a plain one is the tests alone: what was
//! measured before is thrown away (`cargo llvm-cov clean`), the tests are run without a
//! report, each `cargo test` of the run as `cargo llvm-cov` with the same options, and at
//! the end the report of all of it is printed in the lcov format, which says for each
//! file the lines that can be run and how often each was.

/// The arguments of the cargo that throws away what was measured before.
pub fn clean() -> Vec<String> {
    to_owned(&["llvm-cov", "clean", "--workspace"])
}

/// The arguments of the cargo that prints what was measured, in the lcov format.
pub fn report() -> Vec<String> {
    to_owned(&["llvm-cov", "report", "--lcov"])
}

fn to_owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// The arguments of a `cargo test` (see `test_output.rs`), to run the same tests measured
/// and without a report at its end.
pub fn measured(test: &[String]) -> Vec<String> {
    let mut args = to_owned(&["llvm-cov", "--no-report"]);
    // Without the `test` they begin with, which is what `cargo llvm-cov` runs, and without
    // the format of cargo's messages, which it does not take: what was built is then
    // told from what cargo says it runs (see `Reader::measured`).
    let mut rest = test.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--message-format" => drop(rest.next()),
            _ => args.push(arg.clone()),
        }
    }
    args
}

/// Whether what cargo printed as it failed says that `cargo llvm-cov` is not installed.
pub fn is_missing(stderr: &str) -> bool {
    stderr.contains("no such command: `llvm-cov`")
}

/// What to tell the user then.
pub const HOW_TO_GET: &str = "Coverage needs cargo-llvm-cov, which is not installed: \
     run `cargo install cargo-llvm-cov` and `rustup component add llvm-tools-preview`.";

/// The lines of a file that can be run, counted from 0, and how often each was.
pub type Lines = Vec<(u32, u64)>;

/// Reads a report in the lcov format: each file with its lines. A line the report has
/// twice counts as the sum, as the tools that read lcov do.
pub fn read_lcov(report: &str) -> Vec<(String, Lines)> {
    let mut files: Vec<(String, Lines)> = Vec::new();
    let mut open = false;
    for line in report.lines() {
        let line = line.trim();
        if let Some(file) = line.strip_prefix("SF:") {
            files.push((file.to_owned(), Vec::new()));
            open = true;
        } else if line == "end_of_record" {
            open = false;
        } else if let Some(said) = line.strip_prefix("DA:").filter(|_| open) {
            let mut parts = said.split(',');
            let number = parts.next().and_then(|it| it.parse::<u32>().ok());
            let hits = parts.next().and_then(|it| it.parse::<u64>().ok());
            // The first line is 1 in the report.
            let (Some(number @ 1..), Some(hits)) = (number, hits) else {
                continue;
            };
            let lines = &mut files.last_mut().expect("a file is open").1;
            match lines.iter_mut().find(|(it, _)| *it == number - 1) {
                Some((_, before)) => *before += hits,
                None => lines.push((number - 1, hits)),
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_command_is_run_measured_with_the_same_options() {
        let test = [
            "test",
            "--no-fail-fast",
            "--message-format",
            "json-render-diagnostics",
            "--package",
            "shop",
            "--",
            "--exact",
            "a",
        ];
        let test = to_owned(&test);
        let expected = [
            "llvm-cov",
            "--no-report",
            "--no-fail-fast",
            "--package",
            "shop",
            "--",
            "--exact",
            "a",
        ];
        assert_eq!(measured(&test), expected);
        assert_eq!(clean(), ["llvm-cov", "clean", "--workspace"]);
        assert_eq!(report(), ["llvm-cov", "report", "--lcov"]);
        assert!(is_missing(
            "error: no such command: `llvm-cov`\n\n\tView all installed commands"
        ));
        assert!(!is_missing("error: could not compile `shop`"));
    }

    #[test]
    fn the_report_says_the_lines_of_each_file() {
        let report = "TN:\nSF:/shop/src/lib.rs\nFN:1,deal\nFNDA:3,deal\nDA:1,3\nDA:2,0\n\
                      DA:7,12\nDA:7,1\nDA:0,4\nDA:x,1\nLF:3\nLH:2\nend_of_record\n\
                      DA:9,9\nSF:/shop/src/main.rs\nend_of_record\n";
        let files = read_lcov(report);
        let lib = ("/shop/src/lib.rs".to_owned(), vec![(0, 3), (1, 0), (6, 13)]);
        assert_eq!(files, [lib, ("/shop/src/main.rs".to_owned(), Vec::new())]);
        assert!(read_lcov("").is_empty());
    }
}
