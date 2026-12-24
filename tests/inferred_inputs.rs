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
    match CompiledProgramArtifact::from_rulespec_str_with_options(
        source,
        CompileOptions::strict_inputs(),
    ) {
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

/// Each option refuses its own list and prints the other, and `--strict`
/// refuses both. Two options add up, in either order.
#[test]
fn each_strict_option_refuses_its_own_list() {
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("inferred-inputs-{}", std::process::id()));
    let root = temp.join("rulespec-us");
    std::fs::create_dir_all(root.join("us/policies")).unwrap();
    let program = root.join("us/policies/p.yaml");
    let output = temp.join("out.json");
    let inputs = "inputs: [{name: income}]";
    let misspelt = module(inputs, "if snap_eligibile: 1 else: 0");
    let input = "us:policies/p#input.snap_eligibile (did you mean `snap_eligible`?)";
    let dropped = module(
        &format!("stray: 1\n{inputs}"),
        "if snap_eligible: 1 else: 0",
    );
    let key = "module: unknown key \"stray\"";
    for (options, refuses_input, refuses_key) in [
        ("", false, false),
        ("--strict-inputs", true, false),
        ("--strict-keys", false, true),
        ("--strict", true, true),
        ("--strict-inputs --strict-keys", true, true),
        ("--strict-keys --strict-inputs", true, true),
        ("--strict --strict-keys", true, true),
    ] {
        for (source, line, refused) in [
            (&misspelt, input, refuses_input),
            (&dropped, key, refuses_key),
        ] {
            std::fs::write(&program, source).unwrap();
            let _ = std::fs::remove_file(&output);
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"));
            command.args(["compile", "--program"]).arg(&program);
            command.arg("--rulespec-root").arg(&root);
            command.arg("--output").arg(&output);
            command.args(options.split_whitespace());
            let ran = command.output().unwrap();
            let text = String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap();
            assert!(text.contains(line), "{options}: {text}");
            assert_eq!(ran.status.success(), !refused, "{options}: {text}");
            assert_eq!(output.exists(), !refused, "{options}: {text}");
        }
    }
    std::fs::remove_dir_all(&temp).unwrap();
}

/// The warnings are checked first, so `strict()` refuses a module with both
/// faults for its warnings. A default compile reports both.
#[test]
fn warnings_are_refused_before_inputs() {
    let head = "stray: 1\ninputs: [{name: income}]";
    let source = module(head, "if snap_eligibile: 1 else: 0");
    let compile =
        |options| CompiledProgramArtifact::from_rulespec_str_with_options(&source, options);
    let artifact = compile(CompileOptions::default()).unwrap();
    assert_eq!(artifact.diagnostics.len(), 1);
    assert_eq!(artifact.inferred_inputs.len(), 1);
    for options in [CompileOptions::strict(), CompileOptions::strict_keys()] {
        let refused = compile(options);
        assert!(matches!(refused, Err(CompileError::RuleSpec { .. })));
    }
    let refused = compile(CompileOptions::strict_inputs());
    assert!(matches!(refused, Err(CompileError::InferredInputs { .. })));
}

/// One edit for a name of four to seven letters, two from eight, and
/// the closest name wins over the first in the alphabet.
#[test]
fn the_closest_name_keeps_to_its_limit() {
    let head = "inputs: [{name: income}, {name: net_incom_totl}, {name: net_income_totl}]";
    for (name, meant) in [
        // Two edits from `income`, and only six letters long.
        ("incmoe", None),
        // Two edits, thirteen letters.
        ("snap_eligbile", Some("snap_eligible")),
        // Three edits.
        ("snap_elgbile", None),
        // Two edits from `net_incom_totl`, one from `net_income_totl`.
        ("net_income_total", Some("net_income_totl")),
    ] {
        let line = meant.map_or_else(
            || name.to_string(),
            |meant| format!("{name} (did you mean `{meant}`?)"),
        );
        assert_eq!(
            report(&module(head, &format!("{name} * 2"))),
            [line],
            "{name}"
        );
    }
}

/// A name under four letters gets no suggestion, but a rule that has
/// exactly that name is still pointed out.
#[test]
fn a_three_letter_rule_name_is_still_pointed_out() {
    let source = "format: rulespec/v1
rules:
  - {name: members, kind: data_relation, data_relation: {arity: 2, arguments: [Person, Household]}}
  - {name: seen, kind: derived, entity: Person, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: '1'}]}
  - {name: fee, kind: parameter, dtype: Integer, versions: [{from: 2025-01-01, formula: '2'}]}
  - {name: first_total, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: 'sum(members.fee)'}]}
  - {name: second_total, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: 'sum(members.fed)'}]}
";
    assert_eq!(
        report(source),
        [
            "fed",
            "fee (a rule has this name, but a formula reads an input here)"
        ]
    );
}

/// The report covers what formulas read. A misspelt `indexed_by`
/// label is not read, so it is not reported, although the artifact's input
/// catalog lists it.
#[test]
fn an_indexed_by_label_is_not_a_read() {
    let source = |index: &str| {
        format!(
            "format: rulespec/v1
inputs: [{{name: household_size}}]
rules:
  - {{name: amount, kind: parameter, dtype: Integer, indexed_by: houshold_size, versions: [{{from: 2025-01-01, values: {{1: 10, 2: 20}}}}]}}
  - {{name: benefit, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{{from: 2025-01-01, formula: 'amount[{index}]'}}]}}
"
        )
    };
    let label_only = source("household_size");
    assert!(report(&label_only).is_empty());
    let artifact = CompiledProgramArtifact::from_rulespec_str(&label_only).unwrap();
    let catalog = &artifact.metadata.input_catalog;
    assert!(catalog.iter().any(|entry| entry.slot == "houshold_size"));
    assert_eq!(
        report(&source("houshold_size")),
        ["houshold_size (did you mean `household_size`?)"]
    );
}

/// An input that only an ended version reads is listed, and a
/// declared input read for a selected year, under its full id, is not.
#[test]
fn dated_versions_and_selected_years() {
    let dated = "format: rulespec/v1
inputs: [{name: income}]
rules:
  - {name: amount, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2020-01-01, to: 2020-12-31, formula: old_slot}, {from: 2025-01-01, formula: income}]}
";
    assert_eq!(report(dated), ["old_slot"]);
    let selected = "format: rulespec/v1
units: [{name: CAD, kind: currency, minor_units: 2}]
inputs: [{name: income, entity: Person, dtype: Money, unit: CAD, period: Year}]
rules:
  - {name: out, kind: derived, entity: Person, dtype: Money, unit: CAD, period: Month, versions: [{from: 2026-07-01, formula: 'input_for_year(income, 2025)'}]}
";
    let modules = Modules(BTreeMap::from([("us:policies/main", selected.to_string())]));
    let artifact =
        CompiledProgramArtifact::from_rulespec_with_source("us:policies/main", &modules).unwrap();
    assert!(artifact.inferred_inputs.is_empty());
}

/// A read through a term of a relation's predicate counts, declared
/// or not. A misspelt relation is refused by the typing check, so it needs no
/// line of its own.
#[test]
fn terms_and_a_misspelt_relation() {
    let source = |relation: &str| {
        format!(
            "format: rulespec/v1
inputs: [{{name: age}}]
rules:
  - {{name: relative_of, kind: data_relation, data_relation: {{arity: 2, arguments: [Person, Person]}}}}
  - {{name: seen, kind: derived, entity: Person, dtype: Integer, period: Month, versions: [{{from: 2025-01-01, formula: '1'}}]}}
  - {{name: older, kind: derived_relation, derived_relation: {{arity: 2, source_relation: relative_of, slot_entities: [Person, Person], current_slot: 0, related_slot: 1}}, versions: [{{from: 2025-01-01, formula: 'candidate.age >= anchor.agee'}}]}}
  - {{name: count_older, kind: derived, entity: Person, dtype: Integer, period: Month, versions: [{{from: 2025-01-01, formula: 'len({relation})'}}]}}
"
        )
    };
    assert_eq!(report(&source("older")), ["agee (did you mean `age`?)"]);
    let error = CompiledProgramArtifact::from_rulespec_str(&source("oldr"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("[untyped_relation]"), "{error}");
}

/// `sets` copies a formula into another module's rule. The input the
/// copy reads is listed once, under both modules, and the input of the formula
/// it replaced is gone. One declaration in either module covers it.
#[test]
fn a_formula_that_sets_copies() {
    let compile = |head: &str| {
        let base = "format: rulespec/v1
rules:
  - {name: amount, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{from: 2025-01-01, formula: old_slot}]}
";
        let state = format!(
            "format: rulespec/v1
imports: [us:policies/base]
{head}
rules:
  - {{name: state_amount, kind: derived, entity: Household, dtype: Integer, period: Month, versions: [{{from: 2025-01-01, formula: new_slot}}]}}
  - name: sets_amount
    kind: source_relation
    source_relation:
      type: sets
      target: us:policies/base#amount
      value: us:policies/state#state_amount
      basis: {{delegation: 'us:policies/base#power'}}
"
        );
        let modules = Modules(BTreeMap::from([
            ("us:policies/base", base.to_string()),
            ("us:policies/state", state),
        ]));
        CompiledProgramArtifact::from_rulespec_with_source("us:policies/state", &modules)
            .unwrap()
            .inferred_inputs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        compile(""),
        ["us:policies/base#input.new_slot, us:policies/state#input.new_slot"]
    );
    assert!(compile("inputs: [{name: new_slot}]").is_empty());
}
