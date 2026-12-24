use axiom_rules_engine::rulespec::*;
use axiom_rules_engine::source::{ModuleSource, SourceError};
use std::process::Command;

struct Modules(&'static str, &'static str);

impl ModuleSource for Modules {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        let body = match target {
            "us:policies/main" => self.0,
            "us:policies/other" => self.1,
            _ => return Ok(None),
        };
        Ok(Some(format!("format: rulespec/v1\n{body}")))
    }
}

fn refusal(body: &'static str) -> RuleSpecError {
    load_rulespec_with_source("us:policies/main", &Modules(body, "")).unwrap_err()
}

// Capture warnings independently of the typed error returned to Rust callers.
fn stderr_for(test: &str, check: impl FnOnce()) -> Option<String> {
    if std::env::var("KEY_HINT_CHILD").as_deref() == Ok(test) {
        check();
        return None;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("KEY_HINT_CHILD", test)
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    Some(stderr)
}

#[test]
fn lowering_preserves_variants() {
    let stderr = stderr_for("lowering_preserves_variants", || {
        let arity = refusal("rules: [{name: a, kindd: data_relation, arity: 2}]");
        assert!(
            matches!(arity, RuleSpecError::TopLevelArityUnsupported { .. }),
            "{arity}"
        );
        let judgment = refusal(
            "rules: [{name: j, kind: derived, entity: Person, dtyep: Judgment, from: 2025-01-01, formula: '1 > 0'}]",
        );
        assert!(
            matches!(judgment, RuleSpecError::Formula { .. })
                && judgment.to_string().contains("scalar position"),
            "{judgment}"
        );
        let sets = refusal(
            "rules:
  - {name: a, kind: parameter, indexed_by: size, from: 2025-01-01, formula: '1'}
  - {name: b, kind: parameter, indexd_by: size, from: 2025-01-01, formula: '2'}
  - name: assign
    kind: source_relation
    source_relation:
      type: sets
      target: us:policies/main#a
      value: us:policies/main#b
      basis: {delegation: us:policies/main#authority}",
        );
        assert!(
            matches!(
                sets,
                RuleSpecError::SourceRelationSetIndexedByMismatch { .. }
            ),
            "{sets}"
        );
    });
    if let Some(stderr) = stderr {
        for path in ["rules[0].kindd", "rules[0].dtyep", "rules[1].indexd_by"] {
            assert!(stderr.contains(path), "{path}: {stderr}");
        }
    }
}

#[test]
fn table_version_names_misspelled_values() {
    let error = refusal(
        "rules:
  - name: t
    kind: parameter
    indexed_by: size
    versions:
      - {from: 2024-01-01, values: {1: 10}}
      - {from: 2025-01-01, vales: {1: 20}}",
    );
    assert!(matches!(error, RuleSpecError::InvalidKey { .. }));
    let message = error.to_string();
    assert!(
        message.contains("needs non-empty values")
            && message.contains("rules[0].versions[1].vales"),
        "{message}"
    );
}

#[test]
fn same_name_in_an_import() {
    let modules = Modules(
        "imports: [us:policies/other]
rules: [{name: p, kind: parameter, effective_form: 2025-01-01, formula: '1'}]",
        "rules: [{name: p, kind: parameter, stray: 1, from: 2024-01-01, formula: '2'}]",
    );
    let error = load_rulespec_with_source("us:policies/main", &modules)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("effective_form") && !error.contains("stray"),
        "{error}"
    );
}
