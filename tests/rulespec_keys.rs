use axiom_rules_engine::compile::{CompileError, CompileOptions, CompiledProgramArtifact};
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
        "kind: data_relation, data_relation: {arity: 2}}",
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

/// One module with a dropped key at every level but a rule's and a version's
/// own, and the message each gives.
const NESTED: &str = "format: rulespec/v1
import: []
module:
  sumary: x
  proof_validation: {}
  deferred_outputs: []
  validation: [{oracle: o, status: matches, lastrun: x}]
units: [{name: k, kind: count, minor_units: 2}]
rules:
  - name: members
    kind: data_relation
    data_relation:
      arity: 2
      predicate: age < 18
      arguments: [{name: a, entity: Person, entitty: x}, {name: b, entity: Person}]
  - name: kids
    kind: derived_relation
    sources: [{citation: c, page: 3}]
    derived_relation: {arity: 2, source_relation: members, current_slot: 1, related_slot: 0, where: age < 18, effective_to: x}
    versions: [{effective_from: 2025-01-01, formula: age < 18}]
  - name: cited
    kind: source_relation
    source_relation:
      type: cites
      target: us:policies/z
      note: x
      basis: {delegations: x}
      amendment: {efective: x}
  - name: seen
    kind: derived
    entity: Person
    dtype: Integer
    period: Year
    versions: [{effective_from: 2025-01-01, formula: '1'}]
";

const NESTED_WARNINGS: [(&str, &str); 12] = [
    (
        "",
        "module: unknown key \"import\"; did you mean `imports`?",
    ),
    (
        "",
        "module: unknown key \"module.sumary\"; did you mean `summary`?",
    ),
    (
        "",
        "module: unknown key \"module.validation[0].lastrun\"; did you mean `last_run`?",
    ),
    ("", "module: unknown key \"units[0].minor_units\""),
    (
        "members",
        "unknown key \"rules[0].data_relation.predicate\"",
    ),
    (
        "members",
        "unknown key \"rules[0].data_relation.arguments[0].entitty\"; did you mean `entity`?",
    ),
    ("kids", "unknown key \"rules[1].sources[0].page\""),
    ("kids", "unknown key \"rules[1].derived_relation.where\""),
    (
        "kids",
        "unknown key \"rules[1].derived_relation.effective_to\"",
    ),
    ("cited", "unknown key \"rules[2].source_relation.note\""),
    (
        "cited",
        "unknown key \"rules[2].source_relation.basis.delegations\"; did you mean `delegation`?",
    ),
    (
        "cited",
        "unknown key \"rules[2].source_relation.amendment.efective\"; did you mean `effective`?",
    ),
];

#[test]
fn keys_in_nested_blocks_are_reported() {
    let load = |source: &str, strict| {
        load_rulespec_with_source_with_options(
            "us:policies/main",
            &Modules(source.into()),
            RuleSpecLoweringOptions { strict },
        )
    };
    let error = load(NESTED, true).unwrap_err();
    let RuleSpecError::StrictDiagnostics(report) = error else {
        panic!("{error}");
    };
    let outcome = load(NESTED, false).unwrap();
    assert_eq!(report.diagnostics, outcome.diagnostics);
    assert_eq!(outcome.diagnostics.len(), NESTED_WARNINGS.len());
    let mut clean = NESTED.to_string();
    for (found, (rule, message)) in outcome.diagnostics.iter().zip(NESTED_WARNINGS) {
        assert_eq!(
            (found.path.as_str(), found.rule.as_str()),
            ("us:policies/p", rule)
        );
        assert!(found.message.ends_with(message), "{found}");
    }
    // Without those keys the module lowers to the same program, silently.
    for key in [
        "import: []\n",
        "  sumary: x\n",
        ", lastrun: x",
        ", minor_units: 2",
        "      predicate: age < 18\n",
        ", entitty: x",
        ", page: 3",
        ", where: age < 18",
        ", effective_to: x",
        "      note: x\n",
        "delegations: x",
        "efective: x",
    ] {
        assert!(clean.contains(key), "{key}");
        clean = clean.replace(key, "");
    }
    let silent = load(&clean, true).unwrap();
    assert!(silent.diagnostics.is_empty());
    let json = |outcome: &RuleSpecLoweringOutcome| serde_json::to_string(&outcome.program).unwrap();
    assert_eq!(json(&silent), json(&outcome));
}

/// A known field that the rule's kind never reads is dropped as well.
#[test]
fn a_field_the_kind_does_not_read_is_reported() {
    let module = |rule: &str| format!("format: rulespec/v1\nrules:\n  - {{name: p, {rule}}}\n");
    let relation = "kind: data_relation, data_relation: {arity: 2}";
    for (rule, key) in [
        (format!("{relation}, formula: age < 18"), "formula"),
        (format!("{relation}, from: 2025-01-01"), "from"),
        (
            format!("{relation}, versions: [{{from: 2025-01-01, formula: '1'}}]"),
            "versions",
        ),
        (
            format!("{relation}, derived_relation: {{arity: 2}}"),
            "derived_relation",
        ),
        (
            "kind: parameter, from: 2025-01-01, formula: '1', data_relation: {arity: 2}".into(),
            "data_relation",
        ),
    ] {
        exercise(
            &module(&rule),
            None,
            &[&format!("does not read key \"rules[0].{key}\"")],
        );
    }
    // Null counts as absent.
    exercise(
        &module(&format!("{relation}, formula: ~, from: ~")),
        None,
        &[],
    );
    // A misspelling is not corrected to a field the kind does not read.
    for (rule, key) in [
        (format!("{relation}, formulla: x"), "formulla"),
        (format!("{relation}, effective_form: x"), "effective_form"),
        (format!("{relation}, indexd_by: x"), "indexd_by"),
    ] {
        exercise(
            &module(&rule),
            None,
            &[&format!("unknown key \"rules[0].{key}\"")],
        );
        let warning = lower_rulespec_str_with_options(
            &module(&rule),
            RuleSpecLoweringOptions { strict: false },
        );
        let message = warning.unwrap().diagnostics[0].message.clone();
        assert!(message.ends_with(&format!("rules[0].{key}\"")), "{message}");
    }
}

/// A relation has no type, period, unit or index.
#[test]
fn a_relation_reads_no_type_period_unit_or_index() {
    let filtered = "derived_relation: {arity: 2, source_relation: members, current_slot: 1, related_slot: 0}, from: 2025-01-01, formula: age < 18";
    for (kind, body) in [
        ("data_relation", "data_relation: {arity: 2}"),
        ("derived_relation", filtered),
    ] {
        let module = |fields: &str| {
            format!(
                "format: rulespec/v1
rules:
  - {{name: members, kind: data_relation, data_relation: {{arity: 2}}}}
  - {{name: p, kind: {kind}, {fields}{body}}}
"
            )
        };
        exercise(&module(""), None, &[]);
        let expected = ["dtype", "period", "unit", "indexed_by"]
            .map(|key| format!("`kind: {kind}` does not read key \"rules[1].{key}\""));
        exercise(
            &module("dtype: Integer, period: Month, unit: USD, indexed_by: size, "),
            None,
            &expected.each_ref().map(String::as_str),
        );
    }
}

/// A derived relation has one version and holds at every date, so an end date
/// does nothing. Nor does any date on a source relation.
#[test]
fn a_date_a_relation_does_not_read_is_reported() {
    let filtered = |date: &str| {
        format!(
            "format: rulespec/v1
rules:
  - {{name: members, kind: data_relation, data_relation: {{arity: 2}}}}
  - name: p
    kind: derived_relation
    derived_relation: {{arity: 2, source_relation: members, current_slot: 1, related_slot: 0}}
    {date}
"
        )
    };
    let version = "versions: [{from: 2025-01-01, formula: age < 18}]";
    exercise(&filtered(version), None, &[]);
    exercise(
        &filtered(&version.replace("formula", "effective_to: 2025-01-31, formula")),
        None,
        &["does not read key \"rules[1].versions[0].effective_to\""],
    );
    // A misspelt end date is not corrected to the start date.
    let misspelt = version.replace("formula", "effective_until: 2025-01-31, formula");
    let lowered = lower_rulespec_str_with_options(
        &filtered(&misspelt),
        RuleSpecLoweringOptions { strict: false },
    );
    let message = lowered.unwrap().diagnostics[0].message.clone();
    assert!(message.ends_with(".effective_until\""), "{message}");
    exercise(
        &filtered("from: 2025-01-01\n    to: 2025-01-31\n    formula: age < 18"),
        None,
        &["does not read key \"rules[1].to\""],
    );
    exercise(
        "format: rulespec/v1
rules:
  - {name: p, kind: source_relation, from: 2025-01-01, to: 2025-01-31, source_relation: {type: cites, target: 'us:policies/z'}}
",
        None,
        &["\"rules[0].from\"", "\"rules[0].to\""],
    );
}

/// `sets` applies from a rule of any kind. The other types are read only on a
/// rule of `kind: source_relation`.
#[test]
fn only_sets_is_read_on_another_kind() {
    let module = |relation: &str| {
        format!(
            "format: rulespec/v1
rules:
  - {{name: p, kind: parameter, from: 2025-01-01, formula: '1', source_relation: {{type: {relation}, target: 'us:policies/z'}}}}
"
        )
    };
    exercise(&module("sets"), None, &[]);
    let key = "does not read key \"rules[0].source_relation\"";
    exercise(&module("restates"), None, &[key]);
}

/// The reader refuses an interval table's own unknown keys, and warns about
/// one in its `sources` as on any other kind.
#[test]
fn an_interval_tables_sources_are_checked() {
    exercise(
        "format: rulespec/v1
rules:
  - {name: p, kind: interval_table, input: income, boundary_dtype: Integer, columns: {rate: {dtype: Decimal}}, sources: [{citation: c, page: 3}], versions: [{from: 2025-01-01, values: [{key: 1, lower: 0, upper: ~, values: {rate: 1}}]}]}
",
        None,
        &["unknown key \"rules[0].sources[0].page\""],
    );
}

/// It covers the aliases `source`, both forms of an argument, and every kind
/// of unit.
#[test]
fn every_spelling_the_reader_takes_is_silent() {
    let source = "format: rulespec/v1
module: {title: t, status: s, validation: [{oracle: o, status: matches, last_run: 2025-01-01}]}
inputs: {age: {entity: Person, note: x}}
units:
  - {name: USD, kind: currency, minor_units: 2}
  - {name: heads, kind: count}
  - {name: share, kind: ratio}
  - {name: span, kind: duration}
  - {name: odd, kind: custom, label: x}
rules:
  - {name: members, kind: data_relation, data_relation: {arity: 2, arguments: [Person, {entity: Person}]}}
  - name: kids
    kind: derived_relation
    sources: [{source: c, url: x}]
    derived_relation: {arity: 2, source: members, current_slot: 1, related_slot: 0}
    versions: [{from: 2025-01-01, formula: age < 18}]
  - {name: seen, kind: derived, entity: Person, dtype: Integer, period: Year, effective_from: 2025-01-01, effective_to: 2025-12-31, formula: '1'}
";
    exercise(source, None, &[]);
}

/// The artifact is the same once `source_closure`, which digests the module's
/// text, is cleared.
#[test]
fn dropped_keys_do_not_change_the_artifact() {
    let noisy = "format: rulespec/v1
rules_end_marker: 1
module: {title: t, reason: x}
rules:
  - {name: members, kind: data_relation, from: 2025-01-01, data_relation: {arity: 2, arguments: [Person, Person], predicate: age < 18}}
  - {name: seen, kind: derived, entity: Person, dtype: Integer, period: Year, from: 2025-01-01, formula: '1'}
";
    let mut clean = noisy.replace("data_relation, from: 2025-01-01,", "data_relation,");
    for part in [
        "rules_end_marker: 1\n",
        ", reason: x",
        ", predicate: age < 18",
    ] {
        assert!(clean.contains(part), "{part}");
        clean = clean.replace(part, "");
    }
    let compiled = |source: &str| {
        let mut artifact = CompiledProgramArtifact::from_rulespec_str(source).unwrap();
        artifact.source_closure = None;
        let bytes = serde_json::to_string(&artifact).unwrap();
        (artifact.diagnostics.len(), bytes)
    };
    let (warnings, with_keys) = compiled(noisy);
    let (none, without_keys) = compiled(&clean);
    assert_eq!((warnings, none), (4, 0));
    assert_eq!(with_keys, without_keys);
}

/// A key inside a block may be why its rule is refused.
#[test]
fn a_key_in_a_block_joins_the_refusal() {
    let source = "format: rulespec/v1
rules: [{name: p, kind: data_relation, data_relation: {arty: 2}}]
";
    exercise(source, Some("did you mean `arity`?"), &[]);
    let error = lower_rulespec_str(source).unwrap_err();
    let RuleSpecError::WithUnknownKeys { error, .. } = error else {
        panic!("{error}");
    };
    assert!(
        matches!(*error, RuleSpecError::MissingDataRelationArity { .. }),
        "{error}"
    );
}

#[test]
fn strict_compile_options_reach_every_loader_and_warning() {
    let strict = CompileOptions::strict();
    let stray = BASE.replace("module: {", "module: {stray: 1, ");
    let warned = CompiledProgramArtifact::from_rulespec_str(&stray).unwrap();
    assert_eq!(warned.diagnostics.len(), 1);
    for refused in [
        CompiledProgramArtifact::from_rulespec_str_with_options(&stray, strict),
        CompiledProgramArtifact::from_rulespec_with_source_and_options(
            "us:policies/main",
            &Modules(stray.clone()),
            strict,
        ),
    ] {
        assert!(matches!(
            refused,
            Err(CompileError::RuleSpec {
                error: RuleSpecError::StrictDiagnostics(_),
                ..
            })
        ));
    }
    let twice = "format: rulespec/v1
rules:
  - {name: q, kind: parameter, from: 2024-01-01, formula: '1'}
  - {name: q, kind: parameter, from: 2025-01-01, formula: '1'}
";
    let merged = CompiledProgramArtifact::from_rulespec_str(twice).unwrap();
    assert_eq!(merged.diagnostics[0].code, "duplicate_parameter_name");
    assert!(matches!(
        CompiledProgramArtifact::from_rulespec_str_with_options(twice, strict),
        Err(CompileError::DuplicateParameterDeclaration { .. })
    ));
}

/// Only `Household` has a rule here, so the kind `Person` gives a warning. A
/// relation that is counted must state its kinds, so no spelling avoids it.
const COUNTED: &str = "format: rulespec/v1
rules:
  - {name: members, kind: data_relation, data_relation: {arity: 2, arguments: [Person, Household]}}
  - {name: size, kind: derived, entity: Household, dtype: Integer, period: Month, from: 2025-01-01, formula: len(members)}
";

#[test]
fn strict_compile_options_let_an_unused_argument_kind_pass() {
    let compile = CompiledProgramArtifact::from_rulespec_str_with_options;
    for options in [CompileOptions::default(), CompileOptions::strict()] {
        let artifact = compile(COUNTED, options).unwrap();
        let codes: Vec<_> = artifact.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, ["unknown_relation_argument_entity"]);
    }
    let kinds = CompileOptions {
        strict_relation_entities: true,
        ..CompileOptions::strict()
    };
    assert!(matches!(
        compile(COUNTED, kinds),
        Err(CompileError::StrictRelationEntityDiagnostics(_))
    ));
    // Any other warning beside it is still an error, and so is a kind that is
    // not spelt as one.
    let malformed = COUNTED
        .replace("[Person,", "[person,")
        .replace("len(members)", "'1'");
    for (source, code) in [
        (
            COUNTED.replace("rules:", "stray: 1\nrules:"),
            "unknown_rulespec_key",
        ),
        (malformed, "invalid_relation_argument_entity_shape"),
    ] {
        let Err(CompileError::RuleSpec { error, .. }) = compile(&source, CompileOptions::strict())
        else {
            panic!("{code} passed");
        };
        let RuleSpecError::StrictDiagnostics(report) = error else {
            panic!("{error}");
        };
        let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, [code]);
    }
}

#[test]
fn the_strict_option_refuses_what_compile_warns_about() {
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("strict-option-{}", std::process::id()));
    let root = temp.join("rulespec-us");
    std::fs::create_dir_all(root.join("us/policies")).unwrap();
    let program = root.join("us/policies/p.yaml");
    let output = temp.join("out.json");
    let compile = |source: &str, strict: bool| {
        std::fs::write(&program, source).unwrap();
        let _ = std::fs::remove_file(&output);
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"));
        command.args(["compile", "--program"]).arg(&program);
        command.arg("--rulespec-root").arg(&root);
        command.arg("--output").arg(&output);
        command.args(strict.then_some("--strict"));
        let ran = command.output().unwrap();
        assert_eq!(ran.status.success(), output.exists());
        let text = [ran.stdout, ran.stderr].concat();
        (ran.status.success(), String::from_utf8(text).unwrap())
    };
    let (compiled, text) = compile(NESTED, false);
    assert!(compiled && text.contains("warning_012: "), "{text}");
    let (compiled, text) = compile(NESTED, true);
    assert!(!compiled, "{text}");
    for (_, message) in NESTED_WARNINGS {
        assert!(text.contains(message), "{text}");
    }
    let (compiled, text) = compile(BASE, true);
    assert!(compiled && !text.contains("warning_"), "{text}");
    let (compiled, text) = compile(COUNTED, true);
    assert!(compiled && text.contains("warning_001: "), "{text}");
    // A module that is refused prints its own keys first, then why.
    let broken = BASE.replace("module: {", "module: {deferred_reason: x, ");
    let (compiled, text) = compile(&broken.replace("'1'", "'1 +'"), false);
    let key = "warning[unknown_rulespec_key]: RuleSpec file `us:policies/p`: module: unknown key \"module.deferred_reason\"";
    assert!(!compiled && text.starts_with(key), "{text}");
    assert!(text.contains("formula of RuleSpec rule `p`"), "{text}");
    std::fs::remove_dir_all(&temp).unwrap();
}
