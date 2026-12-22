use axiom_rules_engine::rulespec::*;
use axiom_rules_engine::source::{ModuleSource, SourceError};

struct Modules(String);

impl ModuleSource for Modules {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        Ok(Some(match target {
            "us:policies/main" => "format: rulespec/v1\nimports: [us:policies/p]\n".into(),
            "us:policies/p" => self.0.clone(),
            _ => panic!("{target}"),
        }))
    }
}

const BASE: &str = "format: rulespec/v1
module: {proof_validation: true}
rules:
  - name: p
    kind: parameter
    metadata: {proof: {}}
    versions:
      - {from: 2025-01-01, to: 2025-12-31, formula: '1'}
";

fn exercise(source: &str, failure: Option<&str>, warnings: &[&str]) {
    let modules = Modules(source.into());
    for strict in [false, true] {
        let options = RuleSpecLoweringOptions { strict };
        for root in ["<memory>", "us:policies/p", "us:policies/main"] {
            let result = if root == "<memory>" {
                lower_rulespec_str_with_options(source, options)
            } else {
                load_rulespec_with_source_with_options(root, &modules, options)
            };
            let origin = if root == "<memory>" {
                root
            } else {
                "us:policies/p"
            };
            if let Some(reason) = failure {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(origin) && error.contains(reason), "{error}");
                continue;
            }
            let diagnostics = if strict && !warnings.is_empty() {
                let RuleSpecError::StrictDiagnostics(report) = result.unwrap_err() else {
                    panic!("expected strict diagnostics");
                };
                report.diagnostics
            } else {
                result.unwrap().diagnostics
            };
            assert_eq!(diagnostics.len(), warnings.len());
            for (d, expected) in diagnostics.iter().zip(warnings) {
                assert_eq!(d.code.as_str(), "unknown_rulespec_key");
                assert_eq!(d.rule, "p");
                assert_eq!(d.path, origin);
                assert!(d.message.contains(*expected), "{d}");
            }
        }
    }
}

#[test]
fn unknown_keys_and_aliases() {
    exercise(BASE, None, &[]);
    let source = BASE
        .replace("kind:", "proof: {}\n    kind:")
        .replace("to:", "effective_form: x, formulla: x, effective_until:");
    // Nothing tells which end of the period a wrong date key meant.
    let dates = "use `effective_from` for the first day or `effective_to` for the last day";
    exercise(
        &source,
        None,
        &[
            "rules[0].proof\"",
            &format!("rules[0].versions[0].effective_form\"; {dates}"),
            "rules[0].versions[0].formulla\"; did you mean `formula`?",
            &format!("rules[0].versions[0].effective_until\"; {dates}"),
        ],
    );
}

#[test]
fn messages_bound_and_escape_what_they_quote() {
    let long = "k".repeat(2_000);
    let short = format!("{}… (2000 bytes)", &long[..64]);
    let source = BASE.replace("kind:", &format!("? {long}\n    : 1\n    kind:"));
    let expected = format!("unknown key \"rules[0].{short}\"");
    exercise(&source, None, &[expected.as_str()]);

    let source = BASE.replace("kind:", "\"a\\nb\": 1\n    kind:");
    exercise(&source, None, &["unknown key \"rules[0].a\\nb\""]);

    let source = BASE.replace("name: p", &format!("name: {long}\n    formula: 1"));
    let expected = format!("rule \"{short}\": rules[0].formula conflicts");
    exercise(&source, Some(&expected), &[]);
}

#[test]
fn lowering_errors_add_the_unknown_keys_of_their_rule() {
    let other = "  - {name: q, kind: parameter, stray: 1, from: 2025-01-01, formula: '1'}\n";
    for (known, typo, reason, hint) in [
        (
            "from:",
            "effective_form:",
            "without effective_from",
            "use `effective_from` for the first day",
        ),
        (
            "formula:",
            "formulla:",
            "has no formula version",
            "did you mean `formula`?",
        ),
        (
            "kind:",
            "kindd:",
            "must declare `kind`",
            "did you mean `kind`?",
        ),
    ] {
        let source = format!("{}{other}", BASE.replace(known, typo));
        exercise(&source, Some(reason), &[]);
        exercise(&source, Some(hint), &[]);
        let message = lower_rulespec_str(&source).unwrap_err().to_string();
        assert!(!message.contains("stray"), "{message}");
    }
}

/// The errors for a module with this one rule: as written, then with an
/// unknown key added.
fn errors(rule: &str) -> [RuleSpecError; 2] {
    ["{name: p", "{name: p, stray: 1"].map(|start| {
        let rule = rule.replacen("{name: p", start, 1);
        lower_rulespec_str(&format!("format: rulespec/v1\nrules:\n  - {rule}\n")).unwrap_err()
    })
}

#[test]
fn an_error_for_something_a_rule_lacks_wraps_the_original() {
    let mut variants = std::collections::HashSet::new();
    for rule in [
        "{name: p, from: 2025-01-01, formula: '1'}",
        "{name: p, kind: parameter, from: 2025-01-01}",
        "{name: p, kind: parameter, formula: '1'}",
        "{name: p, kind: parameter, versions: [{from: 2025-01-01, values: {1: 10}}]}",
        "{name: p, kind: data_relation}",
        "{name: p, kind: derived_relation}",
        "{name: p, kind: derived_relation, derived_relation: {source_relation: q}}",
        "{name: p, kind: derived_relation, derived_relation: {arity: 2}}",
        "{name: p, kind: derived_relation, derived_relation: {source_path: []}}",
        "{name: p, kind: derived_relation, derived_relation: {arity: 2, source_relation: q}}",
        "{name: p, kind: source_relation}",
        "{name: p, kind: source_relation, source_relation: {target: 'us:policies/a#b'}}",
        "{name: p, kind: source_relation, source_relation: {type: restates}}",
        "{name: p, kind: source_relation, source_relation: {type: sets, target: 'us:policies/a#b'}}",
        "{name: p, kind: source_relation, source_relation: {type: amends, target: 'us:policies/a#b'}}",
        "{name: p, kind: source_relation, source_relation: {type: amends, target: 'us:policies/a#b', amendment: {operation: replace}}}",
    ] {
        let [plain, listed] = errors(rule);
        // Each rule lacks something else, so each has a variant of its own.
        assert!(
            variants.insert(std::mem::discriminant(&plain)),
            "{rule}: {plain}"
        );
        let source = std::error::Error::source(&listed).map(|error| error.to_string());
        assert_eq!(source, Some(plain.to_string()), "{rule}");
        let RuleSpecError::WithUnknownKeys { error, keys } = listed else {
            panic!("{rule}: expected the unknown keys");
        };
        assert_eq!(format!("{error:?}"), format!("{plain:?}"), "{rule}");
        assert_eq!(keys.diagnostics.len(), 1, "{rule}");
        assert!(keys.to_string().contains("rules[0].stray"), "{keys}");
    }
}

#[test]
fn every_other_lowering_error_comes_back_unchanged() {
    for rule in [
        "{name: p, kind: mystery, from: 2025-01-01, formula: '1'}",
        "{name: p, kind: parameter, from: 2025-01-01, formula: '1 $'}",
        r#"{name: p, kind: parameter, from: 2025-01-01, formula: "'a\nb'"}"#,
        "{name: p, kind: parameter, from: 2025-01-01, formula: '1', default: 0}",
        "{name: p, kind: parameter, versions: [{from: 2025-01-01, formula: '1'}, {from: 2025-01-01, formula: '2'}]}",
        "{name: p, kind: source_relation, entity: Person}",
    ] {
        let [plain, listed] = errors(rule);
        assert!(plain.to_string().contains("`p`"), "{plain}");
        assert_eq!(format!("{listed:?}"), format!("{plain:?}"), "{rule}");
    }
}

#[test]
fn null_fields_conflict_with_nothing() {
    for key in ["from", "effective_from", "to", "effective_to", "formula"] {
        let source = BASE.replace("versions:", &format!("{key}:\n    versions:"));
        exercise(&source, None, &[]);
    }
    let source = BASE.replace("formula:", "values: , formula:");
    exercise(&source, None, &[]);
    let table = BASE
        .replace("kind: parameter", "kind: parameter\n    indexed_by: size")
        .replace("formula: '1'", "formula: null, values: {1: 10}");
    exercise(&table, None, &[]);
}

#[test]
fn reject_nested_relation_arguments() {
    let module = |arguments: &str| {
        format!(
            "format: rulespec/v1
rules:
  - name: member_of
    kind: data_relation
    data_relation: {{arity: 2, arguments: {arguments}}}
"
        )
    };
    for arguments in [
        "[Person, Household]",
        "[{entity: Person, name: member}, {entity: Household}]",
    ] {
        let document: RulesDocument = serde_yaml::from_str(&module(arguments)).unwrap();
        let relation = document.rules[0].data_relation.as_ref().unwrap();
        assert_eq!(relation.arguments, ["Person", "Household"]);
    }
    for arguments in [
        "[[Person]]",
        "[[Person], [Household]]",
        "[[Person, Household], [Household]]",
    ] {
        let message = lower_rulespec_str(&module(arguments))
            .unwrap_err()
            .to_string();
        assert!(message.contains("DataRelationArgumentRef"), "{message}");
    }
}

#[test]
fn reject_merges() {
    for source in [
        format!("{BASE}<<: {{extra: 1}}\n"),
        BASE.replace("proof: {}", "proof: [{<<: {x: 1}}]"),
        BASE.replace("formula:", "<<: {effective_to: 2026-01-01}, formula:"),
    ] {
        exercise(&source, Some("merge key"), &[]);
    }
}

#[test]
fn reject_shadowed_fields() {
    for key in ["from", "effective_from", "to", "effective_to", "formula"] {
        let source = BASE.replace("versions:", &format!("{key}: 2024-01-01\n    versions:"));
        exercise(&source, Some(&format!("rules[0].{key} conflicts")), &[]);
    }
}

#[test]
fn reject_mixed_tables() {
    let table = BASE.replace("formula: '1'", "values: {1: 10}");
    exercise(
        &table.replace("values:", "formula: '2', values:"),
        Some("formula conflicts"),
        &[],
    );
    for (entry, error) in [
        ("formula: '2'", "formula conflicts"),
        ("", "needs non-empty values"),
        ("values: {}", "needs non-empty values"),
    ] {
        let source = format!("{table}      - {{from: 2026-01-01, {entry}}}\n");
        exercise(&source, Some(error), &[]);
    }
}

#[test]
fn duplicates_and_typed_parse_errors_keep_their_locations() {
    for key in ["kind", "proof"] {
        let source = BASE.replace("kind: parameter", &format!("{key}: x\n    {key}: y"));
        let modules = Modules(source.clone());
        let result = load_rulespec_with_source("us:policies/main", &modules);
        let RuleSpecError::ModuleYaml { error, .. } = result.unwrap_err() else {
            panic!("expected duplicate mapping key");
        };
        assert!(error.to_string().contains("duplicate"));
        assert!(error.location().is_some());
        assert!(matches!(
            lower_rulespec_str(&source),
            Err(RuleSpecError::MissingDiscriminator)
        ));
    }
    let bad = BASE.replace("2025-01-01", "bad-date");
    let original = serde_yaml::from_str::<RulesDocument>(&bad).unwrap_err();
    let message = lower_rulespec_str(&bad).unwrap_err().to_string();
    assert!(message.contains(&original.to_string()), "{message}");
}

/// The reader has a field for each of these keys, but only an interval table
/// reads them, so on another kind they do nothing.
#[test]
fn an_interval_tables_own_keys_are_unknown_on_any_other_kind() {
    let own = ["input", "boundary_dtype", "rows", "columns", "allow_gaps"];
    let expected = own.map(|key| format!("unknown key \"rules[0].{key}\""));
    let expected = expected.each_ref().map(String::as_str);
    let keys = own.map(|key| format!("{key}: x, ")).concat();
    for rule in [
        "kind: parameter, versions: [{from: 2025-01-01, formula: '1'}]}",
        "kind: derived, entity: Person, dtype: Decimal, period: Year, versions: [{from: 2025-01-01, formula: '1'}]}",
        "kind: data_relation, data_relation: {arity: 2, arguments: [Person, Household]}}",
    ] {
        let module =
            |keys: &str| format!("format: rulespec/v1\nrules:\n  - {{name: p, {keys}{rule}\n");
        exercise(&module(""), None, &[]);
        exercise(&module(&keys), None, &expected);
        // Nor is one of them what a misspelt key should have been.
        let lowered = lower_rulespec_str_with_options(
            &module("colums: x, "),
            RuleSpecLoweringOptions { strict: false },
        );
        let message = lowered.unwrap().diagnostics[0].message.clone();
        assert!(
            message.ends_with("unknown key \"rules[0].colums\""),
            "{message}"
        );
    }
}

/// An interval table reads all five and lists its rows under `values`, so the
/// key check has nothing to say about it. Its own reader refuses a key it does
/// not know, whether or not loading is strict.
#[test]
fn an_interval_table_refuses_an_unknown_key() {
    let table = "format: rulespec/v1
rules:
  - name: p
    kind: interval_table
    input: income
    boundary_dtype: Money
    rows: {upper_inclusive: false}
    columns: {rate: {dtype: Rate}}
    allow_gaps: false
    versions:
      - from: 2025-01-01
        to: 2025-12-31
        values:
          - {key: 1, lower: 0, upper: null, values: {rate: 0.1}}
";
    exercise(table, None, &[]);
    for (module, code) in [
        ("    input:", "stray: 1"),
        ("    input:", "effective_from: 2025-01-01"),
        ("    input:", "formula: '1'"),
        ("        to:", "stray: 1"),
        ("        to:", "formula: '1'"),
    ]
    .map(|(at, key)| {
        let indent = &at[..at.len() - at.trim_start().len()];
        (
            table.replace(at, &format!("{indent}{key}\n{at}")),
            "interval_table_unknown_key",
        )
    })
    .into_iter()
    .chain([(
        table.replace(&table[table.find("        values:").unwrap()..], ""),
        "interval_table_missing_key",
    )]) {
        for strict in [false, true] {
            let options = RuleSpecLoweringOptions { strict };
            let error = lower_rulespec_str_with_options(&module, options).unwrap_err();
            assert!(error.to_string().contains(&format!("[{code}]")), "{error}");
        }
    }
}
