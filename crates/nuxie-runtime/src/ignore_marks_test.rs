//! Every ignored unit test of this crate says which kind it is.
//!
//! The oracle target (`nuxie-runtime__oracle_test`, see
//! tools/bazel/emit.py) runs this crate's ignored unit tests. An oracle
//! sweep is ignored with a reason that starts `oracle:`. A test ignored for
//! any other reason (disabled, or run only on request) must stay ignored
//! in that target too, so it is ignored only when `nuxie_oracle_tests` is
//! not set. Any other ignore would run the test there. Integration tests
//! (`tests/*.rs`) are their own targets and run no ignored tests, so only
//! the files compiled into the unit tests are read: `src`, and the files
//! outside it that a `#[path]` in `src` names.

use std::path::{Component, Path, PathBuf};

/// The reason that marks an oracle sweep, as the attribute begins.
const ORACLE: &str = "ignore = \"oracle:";
/// Any other ignored test, as the attribute begins.
const OTHERWISE: &str = "cfg_attr(not(nuxie_oracle_tests), ignore = \"";

#[test]
fn every_ignored_unit_test_is_an_oracle_sweep_or_ignored_in_both_targets() {
    let root =
        Path::new(option_env!("BAZEL_CARGO_MANIFEST_DIR").unwrap_or(env!("CARGO_MANIFEST_DIR")));
    let source = normalized(&root.join("src"));
    let mut pending = Vec::new();
    collect_rs(&source, &mut pending);
    let mut read = 0;
    let mut oracle_sweeps = 0;
    let mut wrong = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(file) = pending.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        let text = std::fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", file.display()));
        read += 1;
        for (line, attribute) in attributes(&text) {
            if let Some(target) = path_target(&attribute) {
                let named =
                    normalized(&file.parent().expect("a file has a directory").join(target));
                if !named.starts_with(&source) {
                    pending.push(named);
                }
            }
            if !is_ignore(&attribute) {
                continue;
            }
            if is_oracle_sweep(&attribute) {
                oracle_sweeps += 1;
            } else if !is_ignored_in_both_targets(&attribute) {
                wrong.push(format!("{}:{line}: #[{attribute}]", file.display()));
            }
        }
    }
    assert!(
        read > 100,
        "read only {read} files under {}",
        source.display()
    );
    assert!(
        oracle_sweeps > 0,
        "no oracle sweep under {}",
        source.display()
    );
    assert!(
        wrong.is_empty(),
        "these ignored tests would run in nuxie-runtime__oracle_test, which runs \
         this crate's ignored unit tests:\n  {}\n\
         An oracle sweep (a test over a corpus of scenes) is ignored with a reason \
         that starts `oracle:`, as ignore = \"oracle: <what it sweeps>\". Any other \
         ignored test (disabled, or run only on request) is ignored outside the \
         oracle target only: cfg_attr(not(nuxie_oracle_tests), ignore = \"<why>\").",
        wrong.join("\n  ")
    );
}

fn is_oracle_sweep(attribute: &str) -> bool {
    attribute.starts_with(ORACLE) && attribute.ends_with('"')
}

fn is_ignored_in_both_targets(attribute: &str) -> bool {
    attribute.starts_with(OTHERWISE) && attribute.ends_with("\")")
}

fn collect_rs(directory: &Path, files: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()));
    for entry in entries {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            collect_rs(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(normalized(&path));
        }
    }
}

/// The path with each `..` applied.
fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::ParentDir)
                ) =>
            {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Each outer attribute that begins a line, with the line it begins on:
/// the text between `#[` and its closing `]`, with each run of white space
/// made one space and none just inside parentheses, as rustfmt may break
/// one attribute over several lines.
fn attributes(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let Some(rest) = line.trim_start().strip_prefix("#[") else {
            continue;
        };
        let mut attribute = String::new();
        let mut depth = 1;
        let mut in_string = false;
        let mut escaped = false;
        let mut part = rest.to_owned();
        'lines: loop {
            for character in part.chars() {
                if in_string {
                    in_string = !(character == '"' && !escaped);
                    escaped = character == '\\' && !escaped;
                } else if character == '"' {
                    in_string = true;
                } else if character == '[' {
                    depth += 1;
                } else if character == ']' {
                    depth -= 1;
                    if depth == 0 {
                        break 'lines;
                    }
                }
                attribute.push(character);
            }
            attribute.push(' ');
            match lines.next() {
                Some((_, next)) => part = next.to_owned(),
                None => break,
            }
        }
        let attribute = attribute.split_whitespace().collect::<Vec<_>>().join(" ");
        let attribute = attribute
            .replace("( ", "(")
            .replace(" )", ")")
            .replace(",)", ")");
        found.push((index + 1, attribute));
    }
    found
}

/// The file a `#[path = "..."]` attribute names.
fn path_target(attribute: &str) -> Option<&str> {
    attribute.strip_prefix("path = \"")?.strip_suffix('"')
}

/// Whether the attribute ignores a test: an ignore, or a cfg_attr that
/// applies one.
fn is_ignore(attribute: &str) -> bool {
    attribute == "ignore"
        || attribute.starts_with("ignore ")
        || attribute.starts_with("ignore=")
        || attribute.starts_with("ignore(")
        || (attribute.starts_with("cfg_attr(")
            && (attribute.contains(", ignore") || attribute.contains(",ignore")))
}

#[test]
fn the_ignore_check_reads_each_kind_of_attribute() {
    // Each line of the sample is its own literal, so no line of this file
    // begins with an attribute the check above would read.
    let text = [
        "#[test]",
        "#[ignore]",
        "fn a() {}",
        "#[ignore = \"waiting on X\"]",
        "#[ignore = \"oracle: a sweep\"]",
        "#[cfg_attr(",
        "    not(nuxie_oracle_tests),",
        "    ignore = \"report only\"",
        ")]",
        "#[cfg_attr(target_os = \"ios\", ignore)]",
        "#[cfg_attr(not(test), allow(dead_code))]",
        "/// #[ignore]",
    ]
    .join("\n");
    let ignores: Vec<(usize, bool)> = attributes(&text)
        .into_iter()
        .filter(|(_, attribute)| is_ignore(attribute))
        .map(|(line, attribute)| {
            let right = is_oracle_sweep(&attribute) || is_ignored_in_both_targets(&attribute);
            (line, right)
        })
        .collect();
    assert_eq!(
        ignores,
        [(2, false), (4, false), (5, true), (6, true), (10, false)]
    );
    assert_eq!(
        path_target("path = \"../../tests/support/fixture.rs\""),
        Some("../../tests/support/fixture.rs")
    );
    assert_eq!(
        normalized(Path::new("crates/nuxie-runtime/src/a/../../tests/b.rs")),
        PathBuf::from("crates/nuxie-runtime/tests/b.rs")
    );
}
