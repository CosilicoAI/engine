use axiom_rules_engine::rulespec::*;
use axiom_rules_engine::source::{ModuleSource, SourceError};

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
