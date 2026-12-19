//! Equal-length same-name-swap checksum enforcement tests for compiled artifacts,
//! corpus provisions, and CLI file loaders.

use axiom_rules_engine::compile::{
    CompileError, sha256_hex, validate_expected_sha256, verify_bytes_sha256,
};

#[cfg(feature = "fs")]
mod fs_tests {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use axiom_rules_engine::compile::{
        CompileError, CompiledProgramArtifact, CorpusProvisionIndex, sha256_hex,
    };
    use serde_json::{Value, json};

    const MODULE: &str = r#"
format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: member_income
    kind: derived
    entity: Person
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: 2026-01-01
        formula: earned_income + 10
  - name: household_income
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: 2026-01-01
        formula: sum(member_of_household.member_income)
"#;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "axiom-loader-checksums-{label}-{}",
                std::process::id()
            ));
            if dir.exists() {
                std::fs::remove_dir_all(&dir).unwrap();
            }
            std::fs::create_dir_all(&dir).unwrap();
            let canonical = std::fs::canonicalize(&dir).unwrap();
            Self(canonical)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn compiled() -> CompiledProgramArtifact {
        CompiledProgramArtifact::from_rulespec_str(MODULE).expect("module compiles")
    }

    fn as_format_2(artifact: &CompiledProgramArtifact) -> Value {
        let mut value = serde_json::to_value(artifact).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("engine_build");
        object.remove("source_closure");
        object.insert("artifact_format_version".to_string(), json!(2));
        value["program"]
            .as_object_mut()
            .unwrap()
            .remove("interface");
        value
    }

    fn equal_length_swap(orig: &str, from: &str, to: &str) -> String {
        assert_eq!(from.len(), to.len(), "replacement must preserve length");
        assert!(orig.contains(from), "original must contain `{from}`");
        let swapped = orig.replacen(from, to, 1);
        assert_eq!(swapped.len(), orig.len());
        assert_ne!(sha256_hex(swapped.as_bytes()), sha256_hex(orig.as_bytes()));
        swapped
    }

    #[test]
    fn compiled_artifact_loaders_reject_equal_length_same_name_swap() {
        let scratch = ScratchDir::new("artifacts");
        let dir = scratch.path();
        let artifact = compiled();

        // Format 3 artifact
        let f3_path = dir.join("format3.json");
        let f3_orig = serde_json::to_string_pretty(&artifact).unwrap();
        let f3_swap = equal_length_swap(&f3_orig, "\"10\"", "\"99\"");
        let f3_sha = sha256_hex(f3_orig.as_bytes());
        std::fs::write(&f3_path, &f3_orig).unwrap();

        CompiledProgramArtifact::from_json_file_verified(&f3_path, &f3_sha).unwrap();
        assert!(matches!(
            CompiledProgramArtifact::from_json_file_verified(&f3_path, "bad"),
            Err(CompileError::InvalidExpectedSha256 { .. })
        ));
        // Malformed pin fails fast even for a nonexistent path.
        assert!(matches!(
            CompiledProgramArtifact::from_json_file_verified(dir.join("missing.json"), "bad"),
            Err(CompileError::InvalidExpectedSha256 { .. })
        ));

        std::fs::write(&f3_path, &f3_swap).unwrap();
        assert!(matches!(
            CompiledProgramArtifact::from_json_file_verified(&f3_path, &f3_sha),
            Err(CompileError::ChecksumMismatch { .. })
        ));

        // Format 2 legacy artifact
        let f2_path = dir.join("format2.json");
        let f2_orig = serde_json::to_string_pretty(&as_format_2(&artifact)).unwrap();
        let f2_swap = equal_length_swap(&f2_orig, "\"10\"", "\"99\"");
        let f2_sha = sha256_hex(f2_orig.as_bytes());
        std::fs::write(&f2_path, &f2_orig).unwrap();

        CompiledProgramArtifact::from_legacy_format_2_json_file_verified(&f2_path, &f2_sha)
            .unwrap();
        std::fs::write(&f2_path, &f2_swap).unwrap();
        assert!(matches!(
            CompiledProgramArtifact::from_legacy_format_2_json_file_verified(&f2_path, &f2_sha),
            Err(CompileError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn corpus_provision_index_rejects_equal_length_same_name_swap_and_directory() {
        let scratch = ScratchDir::new("provisions");
        let dir = scratch.path();
        let jsonl_path = dir.join("provisions.jsonl");
        let orig =
            "{\"citation_path\":\"us/statute/1\",\"source_url\":\"https://example.org/v1\"}\n";
        let swap = equal_length_swap(orig, "/v1", "/v9");
        let sha = sha256_hex(orig.as_bytes());
        std::fs::write(&jsonl_path, orig).unwrap();

        let mut ok_index = CorpusProvisionIndex::default();
        ok_index.add_path_verified(&jsonl_path, &sha).unwrap();
        assert_eq!(ok_index.len(), 1);

        // Directory cannot be verified against a single-file SHA-256 pin.
        let mut dir_index = CorpusProvisionIndex::default();
        assert!(matches!(
            dir_index.add_path_verified(dir, &sha),
            Err(CompileError::ReadProvisionsFile { .. })
        ));

        std::fs::write(&jsonl_path, &swap).unwrap();
        let mut swap_index = CorpusProvisionIndex::default();
        assert!(matches!(
            swap_index.add_path_verified(&jsonl_path, &sha),
            Err(CompileError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn cli_readers_reject_equal_length_same_name_swap_when_sha256_pinned() {
        let scratch = ScratchDir::new("cli");
        let dir = scratch.path();
        let artifact = compiled();
        let f3_path = dir.join("artifact.json");
        let f3_orig = serde_json::to_string_pretty(&artifact).unwrap();
        let f3_swap = equal_length_swap(&f3_orig, "\"10\"", "\"99\"");
        let f3_sha = sha256_hex(f3_orig.as_bytes());
        std::fs::write(&f3_path, &f3_orig).unwrap();

        let interval = json!({"start": "2026-01-01", "end": "2026-01-31"});
        let request = json!({
            "mode": "explain",
            "dataset": {
                "inputs": [{"name": "earned_income", "entity": "Person", "entity_id": "p1",
                            "interval": interval, "value": {"kind": "decimal", "value": "120"}}],
                "relations": [{"name": "member_of_household", "tuple": ["p1", "h1"],
                               "interval": interval}]
            },
            "queries": [{"entity_id": "h1",
                         "period": {"period_kind": "month", "start": "2026-01-01", "end": "2026-01-31"},
                         "outputs": ["household_income"]}]
        })
        .to_string();

        let run_compiled = |path: &Path, extra_args: &[&str]| {
            let mut child = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
                .args(["run-compiled", "--artifact"])
                .arg(path)
                .args(extra_args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            if let Err(error) = child.stdin.take().unwrap().write_all(request.as_bytes()) {
                assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
            }
            child.wait_with_output().unwrap()
        };

        let ok_out = run_compiled(&f3_path, &["--artifact-sha256", &f3_sha]);
        assert!(
            ok_out.status.success(),
            "run-compiled failed: {}",
            String::from_utf8_lossy(&ok_out.stderr)
        );

        // Repeated --artifact-sha256 fails closed rather than silently overwriting.
        let dup_out = run_compiled(
            &f3_path,
            &["--artifact-sha256", &f3_sha, "--artifact-sha256", &f3_sha],
        );
        assert!(!dup_out.status.success());
        let dup_err = String::from_utf8_lossy(&dup_out.stderr);
        assert!(dup_err.contains("specified more than once"), "{dup_err}");

        // Legacy format-2 fallback verifies single-read SHA-256 cleanly and rejects swap.
        let f2_path = dir.join("artifact-f2.json");
        let f2_orig = serde_json::to_string_pretty(&as_format_2(&artifact)).unwrap();
        let f2_swap = equal_length_swap(&f2_orig, "\"10\"", "\"99\"");
        let f2_sha = sha256_hex(f2_orig.as_bytes());
        std::fs::write(&f2_path, &f2_orig).unwrap();
        let f2_ok = run_compiled(
            &f2_path,
            &[
                "--accept-artifact-format",
                "2",
                "--artifact-sha256",
                &f2_sha,
            ],
        );
        assert!(
            f2_ok.status.success(),
            "format-2 run-compiled failed: {}",
            String::from_utf8_lossy(&f2_ok.stderr)
        );
        std::fs::write(&f2_path, &f2_swap).unwrap();
        let f2_bad = run_compiled(
            &f2_path,
            &[
                "--accept-artifact-format",
                "2",
                "--artifact-sha256",
                &f2_sha,
            ],
        );
        assert!(!f2_bad.status.success());
        let f2_err = String::from_utf8_lossy(&f2_bad.stderr);
        assert!(f2_err.contains("SHA-256 mismatch"), "{f2_err}");
        assert!(
            !f2_err.contains("notice[legacy_artifact_format]"),
            "must fail before legacy notice: {f2_err}"
        );

        std::fs::write(&f3_path, &f3_swap).unwrap();
        let bad_out = run_compiled(&f3_path, &["--artifact-sha256", &f3_sha]);
        assert!(!bad_out.status.success());
        let bad_err = String::from_utf8_lossy(&bad_out.stderr);
        assert!(bad_err.contains("SHA-256 mismatch"), "{bad_err}");

        // `run-lifetime --artifact-sha256` rejects swapped artifact with JSON diagnostic.
        let lifetime_out = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["run-lifetime", "--artifact"])
            .arg(&f3_path)
            .args(["--artifact-sha256", &f3_sha])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert!(!lifetime_out.status.success());
        let lifetime_diag: Value = serde_json::from_slice(&lifetime_out.stderr).unwrap();
        assert_eq!(lifetime_diag["field"], "artifact");
        assert!(
            lifetime_diag["message"]
                .as_str()
                .unwrap_or_default()
                .contains("SHA-256 mismatch"),
            "{lifetime_diag}"
        );

        // `migrate artifact --artifact-sha256` rejects equal-length swap before migration.
        let migrate_out = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["migrate", "artifact", "--artifact"])
            .arg(&f3_path)
            .args(["--artifact-sha256", &f3_sha])
            .output()
            .unwrap();
        assert!(!migrate_out.status.success());
        let migrate_err = String::from_utf8_lossy(&migrate_out.stderr);
        assert!(migrate_err.contains("SHA-256 mismatch"), "{migrate_err}");

        // `compile --rulespec-root ... --corpus-provisions ... --corpus-provisions-sha256 ...`
        // under a canonical `rulespec-us` tree.
        let rulespec_root = dir.join("rulespec-us");
        let rules_path = rulespec_root.join("us/policies/program.yaml");
        std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
        std::fs::write(&rules_path, MODULE).unwrap();
        let compiled_out_path = dir.join("out.json");
        let prov_path = dir.join("provisions.jsonl");
        let prov_orig =
            "{\"citation_path\":\"us/statute/1\",\"source_url\":\"https://example.org/v1\"}\n";
        let prov_swap = equal_length_swap(prov_orig, "/v1", "/v9");
        let prov_sha = sha256_hex(prov_orig.as_bytes());
        std::fs::write(&prov_path, prov_orig).unwrap();

        let compile_ok = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["compile", "--program"])
            .arg(&rules_path)
            .arg("--rulespec-root")
            .arg(&rulespec_root)
            .arg("--output")
            .arg(&compiled_out_path)
            .arg("--corpus-provisions")
            .arg(&prov_path)
            .args(["--corpus-provisions-sha256", &prov_sha])
            .output()
            .unwrap();
        assert!(
            compile_ok.status.success(),
            "compile failed: {}",
            String::from_utf8_lossy(&compile_ok.stderr)
        );

        // Non-adjacent / orphaned --corpus-provisions-sha256 fails closed.
        let compile_orphan = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["compile", "--program"])
            .arg(&rules_path)
            .arg("--rulespec-root")
            .arg(&rulespec_root)
            .arg("--corpus-provisions")
            .arg(&prov_path)
            .arg("--output")
            .arg(&compiled_out_path)
            .args(["--corpus-provisions-sha256", &prov_sha])
            .output()
            .unwrap();
        assert!(!compile_orphan.status.success());
        let orphan_err = String::from_utf8_lossy(&compile_orphan.stderr);
        assert!(
            orphan_err.contains("must immediately follow"),
            "{orphan_err}"
        );

        std::fs::write(&prov_path, &prov_swap).unwrap();
        let compile_bad = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["compile", "--program"])
            .arg(&rules_path)
            .arg("--rulespec-root")
            .arg(&rulespec_root)
            .arg("--output")
            .arg(&compiled_out_path)
            .arg("--corpus-provisions")
            .arg(&prov_path)
            .args(["--corpus-provisions-sha256", &prov_sha])
            .output()
            .unwrap();
        assert!(!compile_bad.status.success());
        let compile_err = String::from_utf8_lossy(&compile_bad.stderr);
        assert!(compile_err.contains("SHA-256 mismatch"), "{compile_err}");
    }

    #[cfg(feature = "unit-derivation")]
    #[test]
    fn unit_aggregation_cli_rejects_equal_length_same_name_swaps() {
        let scratch = ScratchDir::new("unit-agg");
        let dir = scratch.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/unit_derivation");

        let rulespec_root = dir.join("rulespec-nz");
        let source_program =
            rulespec_root.join("nz/statutes/income_tax/family_scheme/tax_credits.yaml");
        std::fs::create_dir_all(source_program.parent().unwrap()).unwrap();
        std::fs::copy(
            fixtures.join("nz_best_start_gross.rulespec.yaml"),
            &source_program,
        )
        .unwrap();
        let source_artifact = dir.join("source.json");
        let compile_src = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["compile", "--program"])
            .arg(&source_program)
            .arg("--rulespec-root")
            .arg(&rulespec_root)
            .arg("--output")
            .arg(&source_artifact)
            .output()
            .unwrap();
        assert!(
            compile_src.status.success(),
            "{}",
            String::from_utf8_lossy(&compile_src.stderr)
        );

        let plan_path = dir.join("plan.yaml");
        let plan_orig =
            std::fs::read_to_string(fixtures.join("nz_income_explorer_family.yaml")).unwrap();
        let plan_sha = sha256_hex(plan_orig.as_bytes());
        std::fs::write(&plan_path, &plan_orig).unwrap();

        let src_orig = std::fs::read_to_string(&source_artifact).unwrap();
        let src_sha = sha256_hex(src_orig.as_bytes());
        let agg_out = dir.join("agg.json");

        // Matching pins compile cleanly.
        let ok = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["compile-unit-aggregation", "--plan"])
            .arg(&plan_path)
            .args(["--plan-sha256", &plan_sha])
            .arg("--source-artifact")
            .arg(&source_artifact)
            .args(["--source-artifact-sha256", &src_sha])
            .arg("--output")
            .arg(&agg_out)
            .output()
            .unwrap();
        assert!(
            ok.status.success(),
            "{}",
            String::from_utf8_lossy(&ok.stderr)
        );

        // Equal-length swap on plan.yaml fails closed.
        let plan_swap = equal_length_swap(&plan_orig, "2026", "2027");
        std::fs::write(&plan_path, &plan_swap).unwrap();
        let bad_plan = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["compile-unit-aggregation", "--plan"])
            .arg(&plan_path)
            .args(["--plan-sha256", &plan_sha])
            .arg("--source-artifact")
            .arg(&source_artifact)
            .args(["--source-artifact-sha256", &src_sha])
            .arg("--output")
            .arg(&agg_out)
            .output()
            .unwrap();
        assert!(!bad_plan.status.success());
        assert!(
            String::from_utf8_lossy(&bad_plan.stderr).contains("SHA-256 mismatch"),
            "{}",
            String::from_utf8_lossy(&bad_plan.stderr)
        );

        // Restore plan; equal-length swap on compiled aggregation artifact fails in run-unit-aggregation.
        std::fs::write(&plan_path, &plan_orig).unwrap();
        let agg_orig = std::fs::read_to_string(&agg_out).unwrap();
        let agg_sha = sha256_hex(agg_orig.as_bytes());
        let agg_swap = equal_length_swap(&agg_orig, "2026", "2027");
        std::fs::write(&agg_out, &agg_swap).unwrap();

        let bad_run = Command::new(env!("CARGO_BIN_EXE_axiom-rules-engine"))
            .args(["run-unit-aggregation", "--artifact"])
            .arg(&agg_out)
            .args(["--artifact-sha256", &agg_sha])
            .arg("--enable-experimental-unit-derivation")
            .output()
            .unwrap();
        assert!(!bad_run.status.success());
        assert!(
            String::from_utf8_lossy(&bad_run.stderr).contains("SHA-256 mismatch"),
            "{}",
            String::from_utf8_lossy(&bad_run.stderr)
        );
    }
}

#[test]
fn verify_bytes_sha256_rejects_malformed_and_mismatched_pins() {
    let data = b"hello world";
    let digest = sha256_hex(data);
    assert_eq!(
        validate_expected_sha256(&format!("  {}  ", digest.to_ascii_uppercase()), "mem").unwrap(),
        digest
    );
    verify_bytes_sha256(data, &format!("  {}  ", digest.to_ascii_uppercase()), "mem").unwrap();
    assert!(matches!(
        verify_bytes_sha256(data, "not-a-sha", "mem"),
        Err(CompileError::InvalidExpectedSha256 { .. })
    ));
    assert!(matches!(
        verify_bytes_sha256(b"hello worle", &digest, "mem"),
        Err(CompileError::ChecksumMismatch { .. })
    ));
}
