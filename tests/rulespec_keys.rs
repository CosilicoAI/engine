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
        .replace("to:", "effective_form: x, effective_until:");
    exercise(
        &source,
        None,
        &[
            "rules[0].proof",
            "rules[0].versions[0].effective_form`; did you mean `effective_from`",
            "rules[0].versions[0].effective_until`; did you mean `effective_to`",
        ],
    );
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
