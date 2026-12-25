//! The axiom-compose bridge is explicit and cannot weaken atomic loading.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use axiom_rules_engine::compile::CompiledProgramArtifact;
use axiom_rules_engine::rulespec::{CanonicalRuleSpecRoots, RuleSpecError};

const ATOMIC_MODULE: &str = r#"
format: rulespec/v1
rules:
  - name: base_amount
    kind: parameter
    dtype: Money
    unit: USD
    versions:
      - effective_from: 2026-01-01
        formula: "10"
  - name: atomic_adjusted_amount
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: 2026-01-01
        formula: amount
"#;

const COMPOSITION: &str = r#"
format: rulespec/v1
module:
  kind: composition
  summary: Deterministic test composition.
imports:
  - us:policies/base
rules:
  - name: adjusted_amount
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: 2026-01-01
        formula: base_amount + amount
"#;

const NESTED_COMPOSITION: &str = r#"
format: rulespec/v1
module:
  kind: composition
  source_verification:
    corpus_citation_path: us/guidance/test/nested-composition
imports:
  - us:policies/base
rules:
  - name: nested_amount
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: 2026-01-01
        formula: base_amount + amount
"#;

fn fixture(label: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let temp = std::env::temp_dir()
        .canonicalize()
        .expect("system temp directory has an exact path")
        .join(format!(
            "axiom-rules-engine-composed-{label}-{}",
            std::process::id()
        ));
    std::fs::remove_dir_all(&temp).ok();
    let root = temp.join("rulespec-us");
    let atomic = root.join("us/policies/base.yaml");
    let composed = temp.join("generated/composition.yaml");
    std::fs::create_dir_all(atomic.parent().expect("atomic parent")).expect("atomic dir");
    std::fs::create_dir_all(composed.parent().expect("composed parent")).expect("composed dir");
    std::fs::write(&atomic, ATOMIC_MODULE).expect("atomic module");
    std::fs::write(&composed, COMPOSITION).expect("composition");
    (temp, root, atomic, composed)
}

fn compile_command(command: &str, program: &Path, root: &Path, output: &Path) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"));
    process.args([
        command,
        "--program",
        program.to_str().expect("utf8 program"),
        "--rulespec-root",
        root.to_str().expect("utf8 root"),
        "--output",
        output.to_str().expect("utf8 output"),
    ]);
    process
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn composed_compile_resolves_atomic_imports_and_keeps_root_rules_originless() {
    let (temp, root, _, composed) = fixture("success");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");
    let artifact = CompiledProgramArtifact::from_composed_rulespec_file(&composed, &roots)
        .expect("composition compiles");

    assert_eq!(artifact.metadata.input_catalog.len(), 1);
    assert_eq!(artifact.metadata.input_catalog[0].slot, "amount");
    assert_eq!(
        artifact.metadata.input_catalog[0].canonical_request_name,
        "amount"
    );
    assert_eq!(
        artifact.metadata.input_catalog[0].request_names,
        ["amount", "us:policies/base#input.amount"]
    );
    let runtime = artifact.program.to_program().expect("runtime program");
    assert_eq!(
        runtime.resolve_input_name("amount").as_deref(),
        Some("amount")
    );
    assert_eq!(
        runtime.resolve_input_name("us:policies/fake#input.amount"),
        None,
        "originless inputs must not admit invented module prefixes"
    );

    assert!(
        artifact
            .program
            .parameters
            .iter()
            .any(|parameter| { parameter.id.as_deref() == Some("us:policies/base#base_amount") })
    );
    let adjusted = artifact
        .program
        .derived
        .iter()
        .find(|derived| derived.name == "adjusted_amount")
        .expect("synthesized output");
    assert_eq!(adjusted.id, None, "composed root rules must be originless");

    let output = temp.join("composition.compiled.json");
    let cli = compile_command("compile-composed", &composed, &root, &output)
        .output()
        .expect("compile-composed command");
    assert!(cli.status.success(), "{}", stderr(&cli));
    assert!(output.is_file());
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn composed_compile_resolves_nested_compositions_and_preserves_their_origin() {
    let (temp, root, _, composed) = fixture("nested-success");
    let nested = root.join("us/policies/nested.yaml");
    std::fs::write(&nested, NESTED_COMPOSITION).expect("nested composition");
    std::fs::write(
        &composed,
        COMPOSITION.replace("us:policies/base", "us:policies/nested"),
    )
    .expect("root composition");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");

    let artifact = CompiledProgramArtifact::from_composed_rulespec_file(&composed, &roots)
        .expect("nested composition compiles");
    let nested_amount = artifact
        .program
        .derived
        .iter()
        .find(|derived| derived.name == "nested_amount")
        .expect("nested composition rule");
    assert_eq!(
        nested_amount.id.as_deref(),
        Some("us:policies/nested#nested_amount")
    );
    assert_eq!(
        nested_amount.corpus_citation_path.as_deref(),
        Some("us/guidance/test/nested-composition")
    );

    let root_amount = artifact
        .program
        .derived
        .iter()
        .find(|derived| derived.name == "adjusted_amount")
        .expect("root composition rule");
    assert_eq!(root_amount.id, None, "composed root rules stay originless");
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn atomic_and_composed_entry_points_are_not_interchangeable() {
    let (temp, root, atomic, composed) = fixture("separation");
    let in_root_composition = root.join("us/policies/composition.yaml");
    std::fs::write(&in_root_composition, COMPOSITION).expect("in-root composition");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");

    assert!(CompiledProgramArtifact::from_rulespec_file(&composed, &roots).is_err());
    assert!(
        CompiledProgramArtifact::from_rulespec_file(&in_root_composition, &roots).is_err(),
        "moving a composition under an atomic root must not make it atomic"
    );
    assert!(CompiledProgramArtifact::from_rulespec_str(COMPOSITION).is_err());
    assert!(CompiledProgramArtifact::from_composed_rulespec_file(&atomic, &roots).is_err());

    let atomic_cli = compile_command("compile", &composed, &root, &temp.join("atomic.json"))
        .output()
        .expect("atomic compile command");
    assert!(!atomic_cli.status.success());
    assert!(stderr(&atomic_cli).contains("outside every explicitly configured"));

    let in_root_cli = compile_command(
        "compile",
        &in_root_composition,
        &root,
        &temp.join("in-root-atomic.json"),
    )
    .output()
    .expect("in-root atomic compile command");
    assert!(!in_root_cli.status.success());
    assert!(stderr(&in_root_cli).contains("module.kind"));

    let composed_cli = compile_command(
        "compile-composed",
        &atomic,
        &root,
        &temp.join("composed.json"),
    )
    .output()
    .expect("composed compile command");
    assert!(!composed_cli.status.success());
    assert!(stderr(&composed_cli).contains("composed output must be outside"));
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn atomic_compile_still_rejects_nested_compositions() {
    let (temp, root, atomic, _) = fixture("nested-atomic-separation");
    let nested = root.join("us/policies/nested.yaml");
    std::fs::write(&nested, NESTED_COMPOSITION).expect("nested composition");
    std::fs::write(
        &atomic,
        ATOMIC_MODULE.replace(
            "format: rulespec/v1\n",
            "format: rulespec/v1\nimports: [us:policies/nested]\n",
        ),
    )
    .expect("atomic importer");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");

    let error = CompiledProgramArtifact::from_rulespec_file(&atomic, &roots)
        .expect_err("atomic surface must reject a composition dependency");
    assert!(error.to_string().contains("module.kind"), "{error}");
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn composed_compile_rejects_program_specs_atomic_sources_and_relative_dependencies() {
    let (temp, root, _, _) = fixture("negative-inputs");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");
    let generated = temp.join("generated");

    let cases = [
        (
            "program-spec.yaml",
            "program: us/snap\nperiod: fy-2026\nscope: {}\n",
            "format must be exactly `rulespec/v1`",
        ),
        (
            "atomic-source.yaml",
            ATOMIC_MODULE,
            "module must be a mapping",
        ),
        (
            "wrong-kind.yaml",
            "format: rulespec/v1\nmodule:\n  kind: atomic\nrules: []\n",
            "module.kind must be exactly `composition`",
        ),
        (
            "identified.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\n  id: us:policies/fake\nrules: []\n",
            "module.id is forbidden",
        ),
        (
            "relative-import.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\nimports: [../base]\nrules: []\n",
            "must be a canonical atomic module target",
        ),
        (
            "removed-extends.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\nextends: us:policies/base\nrules: []\n",
            "top-level `extends` was removed",
        ),
        (
            "program-import.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\nimports: [us:programs/snap]\nrules: []\n",
            "programs/ targets are forbidden",
        ),
        (
            "extension-alias.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\nimports: [us:policies/base.yaml]\nrules: []\n",
            "must be a canonical atomic module target",
        ),
        (
            "fragment-alias.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\nimports: [us:policies/base#base_amount]\nrules: []\n",
            "must be a canonical atomic module target",
        ),
        (
            "slash-alias.yaml",
            "format: rulespec/v1\nmodule:\n  kind: composition\nimports: [us:/policies/base]\nrules: []\n",
            "must be a canonical atomic module target",
        ),
        (
            "schema-alias.yaml",
            "schema: axiom.rules.module.v1\nmodule:\n  kind: composition\nrules: []\n",
            "format must be exactly `rulespec/v1`",
        ),
        (
            "dual-schema-alias.yaml",
            "format: rulespec/v1\nschema: axiom.rules.module.v1\nmodule:\n  kind: composition\nrules: []\n",
            "top-level `schema` was removed",
        ),
    ];

    for (name, source, expected) in cases {
        let path = generated.join(name);
        std::fs::write(&path, source).expect("negative fixture");
        let error = CompiledProgramArtifact::from_composed_rulespec_file(&path, &roots)
            .expect_err("invalid composition must fail");
        assert!(
            matches!(
                &error,
                axiom_rules_engine::compile::CompileError::RuleSpec {
                    error: RuleSpecError::InvalidComposedProgram { .. },
                    ..
                }
            ),
            "{name}: {error}"
        );
        assert!(error.to_string().contains(expected), "{name}: {error}");
    }
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn atomic_module_id_is_removed_in_favor_of_path_identity() {
    for id in [
        "us:policies/snap",
        "us:programs/snap",
        "us:policies/snap.yaml",
        "us:/policies/snap",
    ] {
        let source = format!("format: rulespec/v1\nmodule:\n  id: {id}\nrules: []\n");
        assert!(
            CompiledProgramArtifact::from_rulespec_str(&source).is_err(),
            "every module.id spelling must fail: {id}"
        );
    }

    let (temp, root, atomic, _) = fixture("module-id-removed");
    std::fs::write(
        &atomic,
        "format: rulespec/v1\nmodule:\n  id: us:policies/base\nrules: []\n",
    )
    .expect("identified module");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");
    let error = CompiledProgramArtifact::from_rulespec_file(&atomic, &roots)
        .expect_err("module.id must fail even when it matches the path");
    assert!(error.to_string().contains("declares removed module.id"));
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn composed_compile_rejects_yaml_like_double_extension_without_redirecting() {
    let (temp, root, _, composed) = fixture("double-extension");
    let ambiguous = composed.with_file_name("composition.yaml.yaml");
    std::fs::write(&ambiguous, COMPOSITION).expect("ambiguous composition");
    let roots = CanonicalRuleSpecRoots::new([&root]).expect("canonical root");
    let error = CompiledProgramArtifact::from_composed_rulespec_file(&ambiguous, &roots)
        .expect_err("double-extension composition must fail");
    assert!(error.to_string().contains("double extension"));
    std::fs::remove_dir_all(temp).ok();
}

#[test]
fn composition_checks_both_documents_before_merging() {
    use axiom_rules_engine::rulespec::{
        RuleSpecLoweringOptions, load_composed_rulespec_file_with_options,
    };

    let (temp, root, atomic, composed) = fixture("keys");
    let roots = CanonicalRuleSpecRoots::new([&root]).unwrap();
    for (file, text) in [(&atomic, ATOMIC_MODULE), (&composed, COMPOSITION)] {
        let load = |strict| {
            load_composed_rulespec_file_with_options(
                &composed,
                &roots,
                RuleSpecLoweringOptions { strict },
            )
        };
        let changed = text.replacen("kind: derived", "kind: derived\n    proof: {}", 1);
        std::fs::write(file, changed).unwrap();
        assert_eq!(load(false).unwrap().diagnostics.len(), 1);
        assert!(matches!(
            load(true),
            Err(RuleSpecError::StrictDiagnostics(_))
        ));
        std::fs::write(file, format!("{text}<<: {{}}\n")).unwrap();
        for strict in [true, false] {
            assert!(matches!(
                load(strict),
                Err(RuleSpecError::InvalidKey { .. })
            ));
        }
        std::fs::write(file, text).unwrap();
    }
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn composed_strict_refuses_a_dropped_key_in_either_document() {
    let (temp, root, atomic, composed) = fixture("strict-keys");
    let output = temp.join("out.json");
    for (file, text) in [(&atomic, ATOMIC_MODULE), (&composed, COMPOSITION)] {
        std::fs::write(file, format!("{text}rules_end_marker: 1\n")).unwrap();
        for strict in [false, true] {
            std::fs::remove_file(&output).ok();
            let ran = compile_command("compile-composed", &composed, &root, &output)
                .args(strict.then_some("--strict"))
                .output()
                .unwrap();
            assert_eq!(ran.status.success(), !strict, "{}", stderr(&ran));
            assert_eq!(output.exists(), !strict);
            let said = if strict { &ran.stderr } else { &ran.stdout };
            let said = String::from_utf8_lossy(said);
            let key = "module: unknown key \"rules_end_marker\"";
            assert!(said.contains(key), "{said}");
        }
        std::fs::write(file, text).unwrap();
    }
    std::fs::remove_dir_all(temp).ok();
}

/// `compile-composed` reports and refuses too, and an entry in the
/// composition covers a read in the module it imports.
#[test]
fn a_composition_declares_an_input_its_import_reads() {
    let (temp, root, _, composed) = fixture("inferred-inputs");
    let output = temp.join("out.json");
    let run = |strict: bool| {
        let mut command = compile_command("compile-composed", &composed, &root, &output);
        command.args(strict.then_some("--strict"));
        command.output().expect("the compiler runs")
    };
    let line = "amount, us:policies/base#input.amount";
    let refused = run(true);
    assert!(!refused.status.success() && !output.exists());
    assert!(stderr(&refused).contains(line), "{}", stderr(&refused));

    let ran = run(false);
    assert!(ran.status.success(), "{}", stderr(&ran));
    let text = String::from_utf8(ran.stdout).unwrap();
    let first = text.find(&format!("inferred_input_001: {line}\n")).unwrap();
    // The lines are sorted as text, so the count prints after them.
    assert!(first < text.find("inferred_inputs: 1\n").unwrap(), "{text}");

    std::fs::remove_file(&output).unwrap();
    let declared = COMPOSITION.replace("imports:", "inputs: [{name: amount}]\nimports:");
    std::fs::write(&composed, declared).unwrap();
    let ran = run(true);
    assert!(ran.status.success(), "{}", stderr(&ran));
    let text = String::from_utf8(ran.stdout).unwrap();
    assert!(!text.contains("inferred_input"), "{text}");
    std::fs::remove_dir_all(&temp).ok();
}
