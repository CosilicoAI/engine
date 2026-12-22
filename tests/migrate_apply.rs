use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use axiom_rules_engine::migrate::{
    extract_version_formula, gate_rewrite, plan_rewrites, replace_version_formula,
};
use serde_json::Value;

const HEADER: &str = "format: rulespec/v1\nrules:\n";
const OLD: &str = "(a and not b) or (not a and b)";
const NEW: &str = "exactly_one(a, b)";

fn rule(name: &str, versions: &str) -> String {
    format!(
        "  - name: {name}\n    kind: derived\n    entity: Household\n    dtype: Judgment\n    versions:{versions}\n"
    )
}

fn version(formula: &str) -> String {
    format!("\n      - effective_from: 2026-01-01\n        formula: {formula}")
}

fn good() -> String {
    format!("{HEADER}{}", rule("gate", &version(OLD)))
}

/// A new folder, removed when it goes out of scope.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "apply-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&dir).unwrap();
        Folder(dir)
    }

    fn file(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(paths: &[&Path], write: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"));
    cmd.args(["migrate", "apply", "--json"]);
    if write {
        cmd.arg("--write");
    }
    let start = Instant::now();
    let mut child = cmd
        .args(paths.iter().rev())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() >= Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("apply timed out on {paths:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

fn report(output: &Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The error text of a run that failed and printed no report.
fn error(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// Write each input to a file, apply, and return the files and the report.
fn apply(inputs: &[&str]) -> (Vec<String>, Value) {
    let folder = Folder::new();
    let paths: Vec<PathBuf> = inputs
        .iter()
        .enumerate()
        .map(|(i, input)| folder.file(&format!("{i}.yaml"), input))
        .collect();
    let args: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let report = report(&run(&args, true));
    let files = paths
        .iter()
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    (files, report)
}

/// The rule and the reason of each manual site in a report.
fn manual_sites(report: &Value) -> Vec<(&str, &str)> {
    let sites: Vec<_> = report["reports"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| Some((entry["rule"].as_str()?, entry["manual"].as_str()?)))
        .collect();
    assert_eq!(report["manual_sites"], sites.len());
    sites
}

#[test]
fn first_formula_and_flow_versions() {
    let block = format!(
        "\n      - formula: {OLD}\n        effective_from: 2026-01-01\n      - effective_from: 2025-01-01\n        formula: {NEW}"
    );
    let flow = format!(
        " [{{formula: '{OLD}', effective_from: 2026-01-01}}, {{effective_from: 2025-01-01, formula: '{NEW}'}}]"
    );
    for ending in ["\n", "\r\n"] {
        for versions in [
            block.clone(),
            block.replace(OLD, &format!("|-\n          {OLD}\n        # keep")),
            block.replace("formula:", "metadata: {}\n        # keep\n        formula:"),
            flow.clone(),
        ] {
            let input = format!("{HEADER}{}", rule("gate", &versions)).replace('\n', ending);
            let literal = format!("|-{ending}          {OLD}");
            let expected = input.replace(&literal, NEW);
            let expected = expected.replace(&format!("'{OLD}'"), &format!("\"{NEW}\""));
            assert_eq!(apply(&[&input]).0[0], expected.replace(OLD, NEW));
        }
    }
}

#[test]
fn an_anchor_stays_until_nothing_uses_it() {
    let date = "effective_from: 2026-01-01";
    let good = good();
    for versions in [
        format!("\n      - {date}\n        formula: &gate |-\n          {OLD}"),
        format!(" [{{metadata: {{}}, formula: &gate '{OLD}', {date}}}]"),
        format!(
            "\n      - metadata: {{}}\n        # keep\n        {date}\n        formula: &gate >-\n          {OLD}"
        ),
    ] {
        // The aliased formula is rewritten first, which frees the anchor.
        let freed = format!(
            "{HEADER}{}{}",
            rule("first", &versions),
            rule("second", &version("*gate"))
        );
        // The description isn't a formula, so its anchor has to stay.
        let held = format!("{versions}\n    description: *gate");
        let held = format!("{HEADER}{}", rule("first", &held));
        for ending in ["\n", "\r\n"] {
            let freed = freed.replace('\n', ending);
            let held = held.replace('\n', ending);
            assert_eq!(plan_rewrites(&freed).unwrap().0.len(), 2);
            let (files, report) = apply(&[&freed, &held, &good]);
            assert!(!files[0].contains("gate"), "{}", files[0]);
            assert_eq!(files[0].matches(NEW).count(), 2);
            assert_eq!(files[1..], [held, good.replace(OLD, NEW)]);
            let sites = manual_sites(&report);
            assert_eq!(sites.len(), 1);
            assert!(sites[0].0 == "first" && sites[0].1.contains("anchor"));
        }
    }
}

#[test]
fn a_comment_after_the_formula_is_kept() {
    let flow = |formula: &str| {
        format!(
            "\n      - {{effective_from: 2026-01-01,\n         formula: {formula}  # one, two\n        }}"
        )
    };
    for (versions, expected) in [
        (
            version(&format!("{OLD}  # 7 CFR 273.1, (a)")),
            version(&format!("{NEW}  # 7 CFR 273.1, (a)")),
        ),
        (
            version(&format!("'{OLD}' # note # more")),
            version(&format!("{NEW} # note # more")),
        ),
        (flow(OLD), flow(&format!("\"{NEW}\""))),
    ] {
        for ending in ["\n", "\r\n"] {
            let module = |versions: &str| {
                format!("{HEADER}{}", rule("gate", versions)).replace('\n', ending)
            };
            let (files, report) = apply(&[&module(&versions)]);
            assert_eq!(files[0], module(&expected));
            assert!(manual_sites(&report).is_empty());
        }
    }
}

#[test]
fn text_that_cannot_be_edited_is_left_for_hands() {
    let good = good();
    for (formula, reason) in [
        (format!("|- # note\n          {OLD}"), "comment"),
        (format!("|-\n          # note\n          {OLD}"), "comment"),
        (format!("|-\n          {OLD}\n         # note"), "comment"),
        (format!("'{OLD} # note'"), "comment"),
        (
            format!("|-\n          \"\"\" note \"\"\"\n          {OLD}"),
            "comment",
        ),
        (OLD.replace(" or ", "\n          or "), "wrap"),
        (
            format!("'{}'", OLD.replace(" or ", "\n          or ")),
            "wrap",
        ),
        (format!("\n          {OLD}"), "wrap"),
    ] {
        let kept = rule("kept", &version(&formula));
        let other = rule("other", &version(OLD));
        let (files, report) = apply(&[&format!("{HEADER}{kept}{other}"), &good]);
        let other = other.replace(OLD, NEW);
        assert_eq!(files[0], format!("{HEADER}{kept}{other}"));
        assert_eq!(files[1], good.replace(OLD, NEW));
        let sites = manual_sites(&report);
        assert_eq!(sites.len(), 1, "{formula}");
        assert!(sites[0].0 == "kept" && sites[0].1.contains(reason));
    }
}

#[test]
fn a_formula_on_the_rule_itself_is_rewritten() {
    for formula in [OLD.to_owned(), format!("|-\n      {OLD}")] {
        let input = format!(
            "{HEADER}  - name: gate\n    kind: derived\n    entity: Household\n    dtype: Judgment\n    effective_from: 2026-01-01\n    formula: {formula}\n"
        );
        let (files, report) = apply(&[&input]);
        assert_eq!(files[0], input.replace(&formula, NEW));
        assert!(manual_sites(&report).is_empty());
    }
}

#[test]
fn preview_reports_what_a_write_does_and_changes_nothing() {
    let mixed = "(income > 1 and not a) or (not (income > 1) and a)";
    let input = format!(
        "{}{}{}",
        good(),
        rule("mixed", &version(mixed)),
        rule("last", &version(OLD))
    );
    let folder = Folder::new();
    let path = folder.file("0.yaml", &input);
    // The folder already holds the file, so naming both must not count twice.
    let args = [folder.0.as_path(), path.as_path()];
    let mut preview = report(&run(&args, false));
    assert_eq!(fs::read_to_string(&path).unwrap(), input);
    let mut written = report(&run(&args, true));
    assert_eq!(fs::read_to_string(&path).unwrap(), input.replace(OLD, NEW));
    assert_eq!(preview["files_rewritten"], 1);
    assert_eq!(preview["rewrites_gated"], 2);
    let sites = manual_sites(&preview);
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].0, "mixed");
    assert_eq!(preview["mode"].take(), "dry-run");
    assert_eq!(written["mode"].take(), "write");
    assert_eq!(preview, written);
}

#[test]
fn one_file_that_cannot_be_read_or_planned_stops_every_write() {
    // The gate refuses a formula over more than 12 facts.
    let branches: Vec<String> = (0..13)
        .map(|i| {
            let facts: Vec<String> = (0..13)
                .map(|j| format!("{}f{j}", if i == j { "" } else { "not " }))
                .collect();
            format!("({})", facts.join(" and "))
        })
        .collect();
    let wide = version(&branches.join(" or "));
    let wide = format!("{HEADER}{}", rule("wide", &wide));
    assert_eq!(plan_rewrites(&wide).unwrap().0.len(), 1);
    let good = good();
    for bad in [wide.as_bytes(), &b"format: rulespec/v1 \xff"[..]] {
        let folder = Folder::new();
        let first = folder.file("0.yaml", &good);
        let second = folder.file("1.yaml", bad);
        for write in [false, true] {
            let error = error(&run(&[&first, &second], write));
            assert!(error.contains(second.to_str().unwrap()), "{error}");
            assert_eq!(fs::read_to_string(&first).unwrap(), good);
            assert_eq!(fs::read(&second).unwrap(), bad);
        }
        let missing = folder.0.join("missing");
        let error = error(&run(&[&missing], false));
        assert!(error.contains(missing.to_str().unwrap()), "{error}");
    }
}

#[test]
fn a_document_that_is_not_a_mapping_has_no_formula() {
    for source in ["- a\n", "text\n"] {
        assert_eq!(extract_version_formula(source, "gate", 0), None);
        assert_eq!(replace_version_formula(source, "gate", 0, NEW), None);
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_write_keeps_the_mode_and_the_symbolic_link() {
        let folder = Folder::new();
        let target = folder.file("target", good());
        set_mode(&target, 0o640);
        let link = folder.0.join("link.yaml");
        symlink(&target, &link).unwrap();
        report(&run(&[&link], true));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            good().replace(OLD, NEW)
        );
        let mode = fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn a_dangling_link_in_a_folder_is_named() {
        let folder = Folder::new();
        let first = folder.file("0.yaml", good());
        let link = folder.0.join("1.yaml");
        symlink("missing", &link).unwrap();
        let error = error(&run(&[&folder.0], true));
        assert!(error.contains(link.to_str().unwrap()), "{error}");
        assert_eq!(fs::read_to_string(&first).unwrap(), good());
    }

    #[test]
    fn a_read_only_file_stops_every_write() {
        let folder = Folder::new();
        let first = folder.file("0.yaml", good());
        let second = folder.file("1.yaml", good());
        set_mode(&second, 0o444);
        report(&run(&[&first, &second], false));
        let error = error(&run(&[&first, &second], true));
        assert!(error.contains(second.to_str().unwrap()), "{error}");
        for path in [&first, &second] {
            assert_eq!(fs::read_to_string(path).unwrap(), good());
        }
    }

    #[test]
    fn a_failed_write_names_the_files_already_saved() {
        let folder = Folder::new();
        let first = folder.file("0.yaml", good());
        // No new file can be made in this folder, so the second write fails.
        let locked = folder.0.join("locked");
        fs::create_dir(&locked).unwrap();
        let second = folder.file("locked/1.yaml", good());
        set_mode(&locked, 0o555);
        let output = run(&[&first, &second], true);
        set_mode(&locked, 0o755);
        let error = error(&output);
        assert!(error.contains(second.to_str().unwrap()), "{error}");
        let saved = format!("files already saved: {}", first.display());
        assert!(error.contains(&saved), "{error}");
        assert_eq!(
            fs::read_to_string(&first).unwrap(),
            good().replace(OLD, NEW)
        );
        assert_eq!(fs::read_to_string(&second).unwrap(), good());
    }
}

#[test]
fn generated_versions_preserve_unplanned_text_and_truth_tables() {
    let mut seed = 0x41ce_u32;
    let mut draw = |n: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 16) as usize % n
    };
    for count in 1..=4 {
        for depth in 1..=3 {
            let mut input = HEADER.to_owned();
            for i in 0..count {
                let mut versions = String::new();
                for j in 0..depth {
                    let formula = if i + j == 0 || draw(2) == 0 {
                        OLD
                    } else {
                        "a and b"
                    };
                    let mut keys = [
                        format!("effective_from: {}-01-01", 2026 - j),
                        format!("formula: {formula}"),
                        "metadata: {}".to_owned(),
                    ];
                    keys.swap(2, draw(3));
                    keys.swap(1, draw(2));
                    versions.push_str("\n      - ");
                    versions.push_str(&keys.join("\n        # between keys\n        "));
                }
                input += &rule(&format!("gate_{i}"), &versions);
            }
            let (plans, _) = plan_rewrites(&input).unwrap();
            assert_eq!(plans.len(), input.matches(OLD).count());
            let result = apply(&[&input]).0.remove(0);
            assert_eq!(result, input.replace(OLD, NEW));
            assert!(plan_rewrites(&result).unwrap().0.is_empty());
            assert_eq!(apply(&[&result]).0[0], result);
            for plan in plans {
                let index = plan.site.split(['[', ']']).nth(1).unwrap().parse().unwrap();
                let read = |s: &str| extract_version_formula(s, &plan.rule, index).unwrap();
                let gate = gate_rewrite(&read(&input), &read(&result), &plan.bases).unwrap();
                assert_eq!(gate.assignments, 4);
                assert!(gate.outcomes_match);
            }
        }
    }
}
