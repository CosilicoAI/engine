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
      - {from: 2024-01-01, stray: 1, values: {1: 10}}
      - {from: 2025-01-01, vales: {1: 20}}",
    );
    assert!(matches!(error, RuleSpecError::InvalidKey { .. }));
    let message = error.to_string();
    assert!(
        message.contains("needs non-empty values")
            && message.contains("rules[0].versions[1].vales")
            && !message.contains("stray"),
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

#[test]
fn a_composed_root_names_its_own_misspelled_key() {
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("key-hints-composed-{}", std::process::id()));
    let root = temp.join("rulespec-us");
    std::fs::create_dir_all(root.join("us/policies")).unwrap();
    std::fs::write(
        root.join("us/policies/other.yaml"),
        "format: rulespec/v1\nrules: [{name: p, kind: parameter, stray: 1, from: 2024-01-01, formula: '2'}]",
    )
    .unwrap();
    let program = temp.join("composed.yaml");
    std::fs::write(
        &program,
        "format: rulespec/v1\nmodule: {kind: composition}\nimports: [us:policies/other]
rules: [{name: p, kind: parameter, formla: '1', from: 2025-01-01}]",
    )
    .unwrap();
    let roots = CanonicalRuleSpecRoots::new([&root]).unwrap();
    let error = load_composed_rulespec_file(&program, &roots)
        .unwrap_err()
        .to_string();
    std::fs::remove_dir_all(&temp).unwrap();
    assert!(
        error.contains("rules[0].formla") && !error.contains("stray"),
        "{error}"
    );
}

#[test]
fn strict_loading_reports_a_key_once() {
    let stderr = stderr_for("strict_loading_reports_a_key_once", || {
        let error = lower_rulespec_str_with_options(
            "format: rulespec/v1\nrules: [{name: p, kind: parameter, stray: 1, from: 2024-01-01, formula: '2'}]",
            RuleSpecLoweringOptions { strict: true },
        )
        .unwrap_err();
        assert!(
            matches!(error, RuleSpecError::StrictDiagnostics(_)),
            "{error}"
        );
        assert!(error.to_string().contains("rules[0].stray"), "{error}");
    });
    if let Some(stderr) = stderr {
        assert!(!stderr.contains("warning["), "{stderr}");
    }
}

#[test]
fn a_formula_error_prints_its_own_rules_keys() {
    let stderr = stderr_for("a_formula_error_prints_its_own_rules_keys", || {
        refusal(
            "rules:
  - {name: a, kind: parameter, stray_a: 1, from: 2025-01-01, formula: '1 +'}
  - {name: b, kind: parameter, stray_b: 1, from: 2025-01-01, formula: '1'}",
        );
    });
    if let Some(stderr) = stderr {
        assert!(
            stderr.contains("stray_a") && !stderr.contains("stray_b"),
            "{stderr}"
        );
    }
}

#[test]
fn a_module_error_prints_every_rules_keys() {
    let stderr = stderr_for("a_module_error_prints_every_rules_keys", || {
        let error = refusal(
            "relations: [{name: r, arity: 2}]
rules:
  - {name: a, kind: parameter, stray_a: 1, from: 2025-01-01, formula: '1'}
  - {name: b, kind: parameter, stray_b: 1, from: 2025-01-01, formula: '1'}",
        );
        assert!(
            matches!(error, RuleSpecError::TopLevelRelationsUnsupported),
            "{error}"
        );
    });
    if let Some(stderr) = stderr {
        assert!(
            stderr.contains("stray_a") && stderr.contains("stray_b"),
            "{stderr}"
        );
    }
}

/// A misspelt `imports` may be why a rule fails, whichever error it gives.
#[test]
fn a_rules_error_prints_the_modules_own_keys() {
    let stderr = stderr_for("a_rules_error_prints_the_modules_own_keys", || {
        for rule in [
            "{name: p, knd: parameter, from: 2024-01-01, formula: '1'}",
            "{name: p, kind: parameter, from: 2024-01-01, formula: '1 +'}",
        ] {
            let source = format!("format: rulespec/v1\nimport: []\nrules: [{rule}]");
            lower_rulespec_str(&source).unwrap_err();
        }
    });
    if let Some(stderr) = stderr {
        assert_eq!(
            stderr.matches("unknown key \"import\"").count(),
            2,
            "{stderr}"
        );
    }
}

/// A misspelt kind does not tell which fields the rule reads, so the kind is
/// all that is reported, and not the block that belongs to it.
#[test]
fn a_misspelt_kind_gives_one_message() {
    let stderr = stderr_for("a_misspelt_kind_gives_one_message", || {
        for rule in [
            "{name: p, kind: data_relatoin, data_relation: {arity: 2}}",
            "{name: p, kind: derived_relatoin, from: 2025-01-01, formula: '1', derived_relation: {arity: 2}}",
            "{name: p, kind: source_relatoin, source_relation: {type: cites, target: 'us:policies/z'}}",
        ] {
            let source = format!("format: rulespec/v1\nrules: [{rule}]");
            let error = lower_rulespec_str(&source).unwrap_err();
            assert!(
                matches!(error, RuleSpecError::UnsupportedRuleKind { .. }),
                "{error}"
            );
        }
    });
    if let Some(stderr) = stderr {
        assert!(!stderr.contains("warning["), "{stderr}");
    }
}
