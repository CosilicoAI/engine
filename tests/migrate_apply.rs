use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use axiom_rules_engine::migrate::{extract_version_formula, gate_rewrite, plan_rewrites};

const HEADER: &str = "format: rulespec/v1\nrules:\n";
const OLD: &str = "(a and not b) or (not a and b)";
const NEW: &str = "exactly_one(a, b)";

fn rule(name: &str, versions: &str) -> String {
    format!(
        "  - name: {name}\n    kind: derived\n    entity: Household\n    dtype: Judgment\n    versions:{versions}\n"
    )
}

fn apply(inputs: &[&str], write: bool, success: bool) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!(
        "apply-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir(&dir).unwrap();
    let paths: Vec<PathBuf> = inputs
        .iter()
        .enumerate()
        .map(|(i, input)| {
            let path = dir.join(format!("{i}.yaml"));
            fs::write(&path, input).unwrap();
            path
        })
        .collect();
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
            panic!("apply timed out on {inputs:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    let results = paths
        .iter()
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    if !success {
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
    }
    results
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
            assert_eq!(apply(&[&input], true, true)[0], expected.replace(OLD, NEW));
        }
    }
}

#[test]
fn dangling_alias_aborts_only_the_current_and_later_files() {
    let date = "effective_from: 2026-01-01";
    let single = format!("\n      - {date}\n        formula: {OLD}");
    let good = format!("{HEADER}{}", rule("gate", &single));
    for versions in [
        format!("\n      - {date}\n        formula: &gate |-\n          {OLD}"),
        format!(" [{{metadata: {{}}, formula: &gate '{OLD}', {date}}}]"),
        format!(
            "\n      - metadata: {{}}\n        # keep\n        {date}\n        formula: &gate >-\n          {OLD}"
        ),
    ] {
        let first = rule("first", &versions);
        let second = rule(
            "second",
            &format!("\n      - {date}\n        formula: *gate"),
        );
        for ending in ["\n", "\r\n"] {
            let bad = format!("{HEADER}{first}{second}").replace('\n', ending);
            assert_eq!(plan_rewrites(&bad).unwrap().0.len(), 2);
            assert_eq!(apply(&[&bad], false, false)[0], bad);
            let files = apply(&[&good, &bad, &good], true, false);
            assert_eq!(files, [good.replace(OLD, NEW), bad, good.clone()]);
        }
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
            let result = apply(&[&input], true, true).remove(0);
            assert_eq!(result, input.replace(OLD, NEW));
            assert!(plan_rewrites(&result).unwrap().0.is_empty());
            assert_eq!(apply(&[&result], true, true)[0], result);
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
