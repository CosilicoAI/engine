use std::collections::BTreeMap;

use axiom_rules_engine::compile::{
    CompileError, CompileOptions, CompiledProgramArtifact, compile_summary_lines,
};
use axiom_rules_engine::source::{ModuleSource, SourceError};

struct Modules(BTreeMap<&'static str, String>);

impl ModuleSource for Modules {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        Ok(self.0.get(target).cloned())
    }
}

/// A module whose rule `benefit` has `formula`, beside a rule it may read.
fn module(head: &str, formula: &str) -> String {
    format!(
        "format: rulespec/v1
{head}
rules:
  - {{name: snap_eligible, kind: derived, entity: Household, dtype: Judgment, period: Month, versions: [{{from: 2025-01-01, formula: income < 100}}]}}
  - name: benefit
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - from: 2025-01-01
        formula: '{formula}'
"
    )
}

const STRICT: CompileOptions = CompileOptions {
    strict_namespaces: false,
    strict_relation_entities: false,
    strict_rulespec: false,
    strict_inputs: true,
};

/// The report's lines, which a strict compile must refuse with.
fn report(source: &str) -> Vec<String> {
    let artifact = CompiledProgramArtifact::from_rulespec_str(source).unwrap();
    let lines: Vec<String> = artifact
        .inferred_inputs
        .iter()
        .map(ToString::to_string)
        .collect();
    let summary = compile_summary_lines(&artifact);
    let count = summary.get("inferred_inputs").map(String::as_str);
    match lines.len() {
        0 => assert_eq!(count, None),
        n => assert_eq!(count, Some(n.to_string().as_str())),
    }
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(&summary[&format!("inferred_input_{:03}", index + 1)], line);
    }
    match CompiledProgramArtifact::from_rulespec_str_with_options(source, STRICT) {
        Ok(strict) => {
            assert!(lines.is_empty(), "{lines:?}");
            let bytes = |artifact| serde_json::to_vec(artifact).unwrap();
            assert_eq!(bytes(&strict), bytes(&artifact));
        }
        Err(error @ CompileError::InferredInputs { .. }) => {
            assert!(!lines.is_empty());
            let message = error.to_string();
            for line in &lines {
                assert!(message.contains(line.as_str()), "{message}");
            }
        }
        Err(error) => panic!("{error}"),
    }
    lines
}

#[test]
fn a_misspelt_rule_is_reported_with_the_rule_it_resembles() {
    let declared = "inputs: [{name: income}]";
    for formula in [
        "if snap_eligibile: 1 else: 0",
        "if snap_eligibile == true: 1 else: 0",
    ] {
        assert_eq!(
            report(&module(declared, formula)),
            ["snap_eligibile (did you mean `snap_eligible`?)"],
            "{formula}"
        );
    }
    // A misspelt input resembles its declaration.
    assert_eq!(
        report(&module(declared, "incme * 2")),
        ["incme (did you mean `income`?)"]
    );
}

#[test]
fn a_declared_input_is_not_reported_in_either_form() {
    for head in ["inputs: [{name: income}]", "inputs: {income: {}}"] {
        assert!(report(&module(head, "if snap_eligible: 1 else: 0")).is_empty());
    }
    // Nothing resembles these: a short name, and one a word apart.
    assert_eq!(
        report(&module("", "if snap_eligible: x else: snap_net_income")),
        ["income", "snap_net_income", "x"]
    );
}

/// A program has one slot per name, so any module's declaration covers it. The
/// report names the module that reads the slot.
#[test]
fn imports_count() {
    let main = "format: rulespec/v1
imports: [us:policies/lib]
rules:
  - {name: own, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: income + benefitt}]}
";
    let compile = |head: &str| {
        let modules = Modules(BTreeMap::from([
            ("us:policies/main", main.to_string()),
            ("us:policies/lib", module(head, "stray")),
        ]));
        let artifact =
            CompiledProgramArtifact::from_rulespec_with_source("us:policies/main", &modules);
        let inputs = artifact.unwrap().inferred_inputs;
        inputs.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    let own = "us:policies/main#input.benefitt (did you mean `benefit`?)";
    let stray = "us:policies/lib#input.stray";
    assert_eq!(compile("inputs: [{name: income}]"), [own, stray]);
    assert_eq!(
        compile(""),
        [
            own,
            "us:policies/lib#input.income, us:policies/main#input.income",
            stray
        ]
    );
}

#[test]
fn a_relation_predicate_and_a_related_read_are_covered() {
    let source = "format: rulespec/v1
rules:
  - {name: members, kind: data_relation, data_relation: {arity: 2, arguments: [Person, Household]}}
  - {name: kids, kind: derived_relation, derived_relation: {arity: 2, source_relation: members, current_slot: 1, related_slot: 0}, versions: [{from: 2025-01-01, formula: age_now < 18}]}
  - {name: seen, kind: derived, entity: Person, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: '1'}]}
  - {name: rate, kind: parameter, dtype: Integer, versions: [{from: 2025-01-01, formula: '2'}]}
  - {name: rated, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: 'sum(members.rate)'}]}
  - {name: total, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: 'sum(kids.wages)'}]}
";
    // A related read takes an input even where a parameter has its name.
    let rate = "rate (a rule has this name, but a formula reads an input here)";
    assert_eq!(report(source), ["age_now", rate, "wages"]);
}

#[test]
fn the_command_line_reports_and_strict_refuses() {
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("inferred-inputs-{}", std::process::id()));
    let root = temp.join("rulespec-us");
    std::fs::create_dir_all(root.join("us/policies")).unwrap();
    let program = root.join("us/policies/p.yaml");
    let source = module("inputs: [{name: income}]", "if snap_eligibile: 1 else: 0");
    std::fs::write(&program, source).unwrap();
    let output = temp.join("out.json");
    let line = "us:policies/p#input.snap_eligibile (did you mean `snap_eligible`?)";
    for strict in [true, false] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"));
        command.args(["compile", "--program"]).arg(&program);
        command.arg("--rulespec-root").arg(&root);
        command.arg("--output").arg(&output);
        command.args(strict.then_some("--strict"));
        let ran = command.output().unwrap();
        assert_eq!((ran.status.success(), output.exists()), (!strict, !strict));
        let text = String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap();
        assert!(text.contains(line), "{text}");
    }
    std::fs::remove_dir_all(&temp).unwrap();
}
