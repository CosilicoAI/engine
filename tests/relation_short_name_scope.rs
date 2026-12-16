//! A relation name that a module reads without declaring it (#226).
//!
//! RuleSpec scopes a declared relation by its module: `member_of_household`
//! declared in `us:policies/e1` is the relation
//! `us:policies/e1#relation.member_of_household`, and a dataset supplies its
//! tuples under that legal id. A module reads its own declaration first,
//! then the unique declaration in its direct or transitive imports.
//! Multiple imported declarations are ambiguous. Declarations only outside
//! those imports, even a bare one at the root, cannot supply the read.
//! With no declaration anywhere an aggregate remains untyped.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axiom_rules_engine::api::{
    ExecutionMode, ExecutionQuery, ExecutionRequest, OutputValue, execute_request,
};
use axiom_rules_engine::compile::{CompileError, CompiledProgramArtifact};
use axiom_rules_engine::relation_typing::RelationTypingCode;
use axiom_rules_engine::rulespec::CanonicalRuleSpecRoots;
use axiom_rules_engine::source::{ModuleSource, SourceError};
use axiom_rules_engine::spec::{
    DatasetSpec, IntervalSpec, PeriodKindSpec, PeriodSpec, RelationRecordSpec, ScalarValueSpec,
};

struct Modules(HashMap<String, String>);

impl Modules {
    fn new(modules: &[(&str, &str)]) -> Self {
        Self(
            modules
                .iter()
                .map(|(target, text)| ((*target).to_string(), (*text).to_string()))
                .collect(),
        )
    }
}

impl ModuleSource for Modules {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        Ok(self.0.get(target).cloned())
    }
}

fn compile(modules: &[(&str, &str)], root: &str) -> Result<CompiledProgramArtifact, CompileError> {
    CompiledProgramArtifact::from_rulespec_with_source(root, &Modules::new(modules))
}

const E1: &str = r#"
format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: household_size_a
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
"#;

const E1_TARGET: &str = "us:policies/e1";
const E1_RELATION: &str = "us:policies/e1#relation.member_of_household";

/// A second declaration of the same short name in another module.
const E1B: &str = r#"
format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
"#;

const E1B_TARGET: &str = "us:policies/e1b";
const E1B_RELATION: &str = "us:policies/e1b#relation.member_of_household";

const E2: &str = r#"
format: rulespec/v1
imports:
  - us:policies/e1
rules:
  - name: household_size_b
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
"#;

const E2_TARGET: &str = "us:policies/e2";

fn period() -> PeriodSpec {
    PeriodSpec {
        kind: PeriodKindSpec::Month,
        start: "2026-01-01".parse().expect("valid date"),
        end: "2026-01-31".parse().expect("valid date"),
    }
}

/// `count` tuples of `relation`, each a distinct person in `household-1`.
fn members(relation: &str, count: usize) -> Vec<RelationRecordSpec> {
    let period = period();
    (0..count)
        .map(|index| RelationRecordSpec {
            name: relation.to_string(),
            tuple: vec![
                format!("person-{relation}-{index}"),
                "household-1".to_string(),
            ],
            interval: IntervalSpec {
                start: period.start,
                end: period.end,
            },
        })
        .collect()
}

/// An integer-dtype output's value. Arithmetic over a count can carry the
/// value as an integral decimal.
fn integer(output: &OutputValue) -> i64 {
    match output {
        OutputValue::Scalar {
            value: ScalarValueSpec::Integer { value },
            ..
        } => *value,
        OutputValue::Scalar {
            value: ScalarValueSpec::Decimal { value },
            ..
        } => value
            .parse()
            .unwrap_or_else(|_| panic!("expected an integral value, got {value}")),
        other => panic!("expected an integer output, got {other:?}"),
    }
}

/// Run `outputs` for `household-1` in `mode` and return each as an integer.
fn run(
    artifact: &CompiledProgramArtifact,
    mode: ExecutionMode,
    relations: Vec<RelationRecordSpec>,
    outputs: &[&str],
) -> BTreeMap<String, i64> {
    let response = execute_request(ExecutionRequest {
        relation_binding: Default::default(),
        mode,
        program: artifact.program.clone(),
        dataset: DatasetSpec {
            inputs: vec![],
            relations,
        },
        queries: vec![ExecutionQuery {
            assessment_date: None,
            entity_id: "household-1".to_string(),
            period: period(),
            outputs: outputs.iter().map(|output| (*output).to_string()).collect(),
        }],
    })
    .expect("the request executes");
    response.results[0]
        .outputs
        .iter()
        .map(|(name, output)| (name.clone(), integer(output)))
        .collect()
}

fn assert_counts(
    artifact: &CompiledProgramArtifact,
    relations: Vec<RelationRecordSpec>,
    expected: &[(&str, i64)],
) {
    let outputs = expected.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    let expected = expected
        .iter()
        .map(|(name, count)| ((*name).to_string(), *count))
        .collect::<BTreeMap<_, _>>();
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        assert_eq!(
            run(artifact, mode.clone(), relations.clone(), &outputs),
            expected,
            "{mode:?}"
        );
    }
}

fn relation_names(artifact: &CompiledProgramArtifact) -> Vec<&str> {
    artifact
        .program
        .relations
        .iter()
        .map(|relation| relation.name.as_str())
        .collect()
}

/// The example from #226: `e2` imports `e1` and aggregates `e1`'s relation by
/// its short name. Tuples supplied under `e1`'s legal id reach both rules.
#[test]
fn an_undeclared_short_name_reads_the_one_declaration_its_imports_supply() {
    let artifact = compile(&[(E1_TARGET, E1), (E2_TARGET, E2)], E2_TARGET)
        .expect("the short name binds to e1's declaration");
    assert_eq!(relation_names(&artifact), [E1_RELATION]);
    assert_counts(
        &artifact,
        members(E1_RELATION, 2),
        &[
            ("us:policies/e1#household_size_a", 2),
            ("us:policies/e2#household_size_b", 2),
        ],
    );
}

#[test]
fn calendar_years_to_months_binds_the_relation_in_its_argument() {
    let reader = E2.replace(
        "len(member_of_household)",
        "calendar_years_to_months(len(member_of_household))",
    );
    let artifact = compile(&[(E1_TARGET, E1), (E2_TARGET, &reader)], E2_TARGET)
        .expect("the years expression reads the imported declaration");
    assert_eq!(relation_names(&artifact), [E1_RELATION]);
    assert_counts(
        &artifact,
        members(E1_RELATION, 2),
        &[("us:policies/e2#household_size_b", 24)],
    );
}

/// The import closure is transitive: `e4` imports `e2`, which imports `e1`.
#[test]
fn a_declaration_reached_through_an_import_of_an_import_binds() {
    let e4 = r#"
format: rulespec/v1
imports:
  - us:policies/e2
rules:
  - name: household_size_d
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household) + 10
"#;
    let artifact = compile(
        &[(E1_TARGET, E1), (E2_TARGET, E2), ("us:policies/e4", e4)],
        "us:policies/e4",
    )
    .expect("the short name binds through the transitive closure");
    assert_eq!(relation_names(&artifact), [E1_RELATION]);
    assert_counts(
        &artifact,
        members(E1_RELATION, 3),
        &[("us:policies/e4#household_size_d", 13)],
    );
}

/// Two declarations of the short name are in scope, so the name does not say
/// whose tuples to read. Compiling refuses and names both.
#[test]
fn an_ambiguous_short_name_is_refused_naming_every_declaration() {
    let e3 = r#"
format: rulespec/v1
imports:
  - us:policies/e1
  - us:policies/e1b
rules:
  - name: household_size_c
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
"#;
    let error = compile(
        &[(E1_TARGET, E1), (E1B_TARGET, E1B), ("us:policies/e3", e3)],
        "us:policies/e3",
    )
    .expect_err("two declarations are in scope");
    let message = error.to_string();
    assert!(
        message.contains("[ambiguous_relation_reference]"),
        "{message}"
    );
    assert!(
        message.contains("us:policies/e3#household_size_c"),
        "{message}"
    );
    assert!(
        message.contains(&format!("`{E1_RELATION}`"))
            && message.contains(&format!("`{E1B_RELATION}`")),
        "{message}"
    );
}

/// Each module resolves the short name in its own imports. The root imports
/// `e2` (which imports `e1`) and, separately, `e1b`: two declarations are in
/// the program, but only `e1`'s is in `e2`'s closure, so `e2` reads `e1`'s
/// tuples and none of `e1b`'s.
#[test]
fn a_module_reads_the_declaration_in_its_own_imports() {
    let root = r#"
format: rulespec/v1
imports:
  - us:policies/e2
  - us:policies/e1b
rules: []
"#;
    let artifact = compile(
        &[
            (E1_TARGET, E1),
            (E1B_TARGET, E1B),
            (E2_TARGET, E2),
            ("us:policies/root", root),
        ],
        "us:policies/root",
    )
    .expect("e2's closure holds one declaration");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members(E1B_RELATION, 5));
    assert_counts(
        &artifact,
        relations,
        &[
            ("us:policies/e1#household_size_a", 2),
            ("us:policies/e2#household_size_b", 2),
        ],
    );
}

/// The predicate is imported, but the relation is declared only in siblings.
/// Report each reading rule or derived relation once, including when the
/// root itself has an ambiguous read.
#[test]
fn a_read_whose_imports_declare_nothing_refuses_program_declarations() {
    let predicate = r#"
format: rulespec/v1
rules:
  - name: counts_as_member
    kind: derived
    entity: Person
    dtype: Judgment
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: weight > 0
"#;
    let e5 = r#"
format: rulespec/v1
imports:
  - us:policies/predicate
rules:
  - name: household_size_e5
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
  - name: counted
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: count_where(member_of_household, counts_as_member)
  - name: roster
    kind: data_relation
    data_relation: {arity: 2, arguments: [Person, Household]}
  - name: by_atom
    kind: derived_relation
    derived_relation: {arity: 2, source_relation: roster, slot_entities: [Person, Household]}
    versions:
      - effective_from: 2026-01-01
        formula: member_of_household(candidate, anchor)
  - name: by_membership
    kind: derived_relation
    derived_relation: {arity: 2, source_relation: roster, slot_entities: [Person, Household]}
    versions:
      - effective_from: 2026-01-01
        formula: member_of_household
  - name: by_exists
    kind: derived_relation
    derived_relation: {arity: 2, source_relation: roster, slot_entities: [Person, Household]}
    versions:
      - effective_from: 2026-01-01
        formula: exists(member_of_household(p, anchor), p == candidate)
  - name: by_source
    kind: derived_relation
    derived_relation: {arity: 2, source_relation: member_of_household, slot_entities: [Person, Household]}
    versions:
      - effective_from: 2026-01-01
        formula: "true"
  - name: by_path
    kind: derived_relation
    derived_relation:
      arity: 2
      current_slot: 0
      related_slot: 1
      slot_entities: [Person, Person]
      source_path:
        - {relation: roster, from_slot: 0, to_slot: 1}
        - {relation: member_of_household, from_slot: 1, to_slot: 0}
    versions:
      - effective_from: 2026-01-01
        formula: "true"
"#;
    let readers = [
        "household_size_e5",
        "counted",
        "relation.by_atom",
        "relation.by_membership",
        "relation.by_exists",
        "relation.by_source",
        "relation.by_path",
    ];
    for two in [false, true] {
        let imports = if two {
            "  - us:policies/e1\n  - us:policies/e1b\n  - us:policies/e5"
        } else {
            "  - us:policies/e1\n  - us:policies/e5"
        };
        let root = E2.replace("  - us:policies/e1", imports);
        let message = compile(
            &[
                (E1_TARGET, E1),
                (E1B_TARGET, E1B),
                ("us:policies/predicate", predicate),
                ("us:policies/e5", e5),
                ("us:policies/root", &root),
            ],
            "us:policies/root",
        )
        .expect_err("a sibling cannot supply any form of read")
        .to_string();
        assert_eq!(
            message.matches("[relation_not_imported]").count(),
            readers.len(),
            "{message}"
        );
        for reader in readers {
            let prefix = format!(
                "[relation_not_imported] `us:policies/e5#{reader}` reads relation `member_of_household`"
            );
            let line = message
                .lines()
                .find(|line| line.contains(&prefix))
                .unwrap_or_else(|| panic!("{prefix} missing from {message}"));
            assert!(line.contains(&format!("`{E1_RELATION}`")), "{line}");
            assert_eq!(line.contains(&format!("`{E1B_RELATION}`")), two, "{line}");
            assert!(
                line.contains("Import the declaring module")
                    && line.contains("declare `member_of_household` in the module that reads it"),
                "{line}"
            );
        }
        assert_eq!(
            message.contains("[ambiguous_relation_reference] `us:policies/root#household_size_b`"),
            two,
            "{message}"
        );
    }
}

#[test]
fn a_missing_import_record_gives_a_manual_document_no_imports() {
    let mut document: axiom_rules_engine::rulespec::RulesDocument =
        serde_yaml::from_str(E1).unwrap();
    document.rules[0].origin_target = Some(E1_TARGET.into());
    document.rules[1].origin_target = Some(E2_TARGET.into());
    let message = document
        .to_program_spec()
        .expect_err("the reader has no recorded imports")
        .to_string();
    assert!(
        message.contains("[relation_not_imported] `us:policies/e2#household_size_a`")
            && message.contains(E1_RELATION),
        "{message}"
    );
}

/// A module's own declaration of the name wins over an imported one, as
/// before: the module reads its own tuples.
#[test]
fn a_local_declaration_shadows_an_imported_one() {
    let local = r#"
format: rulespec/v1
imports:
  - us:policies/e1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: household_size_local
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
"#;
    let artifact = compile(
        &[(E1_TARGET, E1), ("us:policies/local", local)],
        "us:policies/local",
    )
    .expect("the local declaration is typed");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members("us:policies/local#relation.member_of_household", 4));
    assert_counts(
        &artifact,
        relations,
        &[
            ("us:policies/e1#household_size_a", 2),
            ("us:policies/local#household_size_local", 4),
        ],
    );
}

const PEOPLE: &str = r#"
format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: person_weight
    kind: derived
    entity: Person
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: weight
  - name: counts_as_member
    kind: derived
    entity: Person
    dtype: Judgment
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: weight > 0
"#;

const PEOPLE_RELATION: &str = "us:policies/people#relation.member_of_household";

/// Every aggregation form reads the imported declaration, whether or not its
/// `where` clause or value reads an imported rule.
#[test]
fn every_aggregation_form_reads_the_imported_declaration() {
    let household = r#"
format: rulespec/v1
imports:
  - us:policies/people
rules:
  - name: local_counts_as_member
    kind: derived
    entity: Person
    dtype: Judgment
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: person_weight > 1
  - name: local_weight
    kind: derived
    entity: Person
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: person_weight * 10
  - name: by_len
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
  - name: by_count_where_imported
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: count_where(member_of_household, counts_as_member)
  - name: by_count_where_local
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: count_where(member_of_household, local_counts_as_member)
  - name: by_sum_imported
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: sum(member_of_household.person_weight)
  - name: by_sum_local
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: sum(member_of_household.local_weight)
  - name: by_sum_where_local
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: sum_where(member_of_household, local_weight, local_counts_as_member)
  - name: by_max_local
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: |-
          if len(member_of_household) > 0: max(member_of_household.local_weight)
          else: 0
"#;
    let artifact = compile(
        &[
            ("us:policies/people", PEOPLE),
            ("us:policies/household", household),
        ],
        "us:policies/household",
    )
    .expect("every form binds to the imported declaration");
    assert_eq!(relation_names(&artifact), [PEOPLE_RELATION]);

    let period = period();
    let weights = [0_i64, 1, 2, 3];
    let relations = members(PEOPLE_RELATION, weights.len());
    let inputs = relations
        .iter()
        .zip(weights)
        .map(
            |(tuple, weight)| axiom_rules_engine::spec::InputRecordSpec {
                name: "us:policies/people#input.weight".to_string(),
                entity: "Person".to_string(),
                entity_id: tuple.tuple[0].clone(),
                interval: IntervalSpec {
                    start: period.start,
                    end: period.end,
                },
                value: ScalarValueSpec::Integer { value: weight },
            },
        )
        .collect::<Vec<_>>();
    let outputs = [
        ("by_len", 4),
        ("by_count_where_imported", 3),
        ("by_count_where_local", 2),
        ("by_sum_imported", 6),
        ("by_sum_local", 60),
        ("by_sum_where_local", 50),
        ("by_max_local", 30),
    ];
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        let response = execute_request(ExecutionRequest {
            relation_binding: Default::default(),
            mode: mode.clone(),
            program: artifact.program.clone(),
            dataset: DatasetSpec {
                inputs: inputs.clone(),
                relations: relations.clone(),
            },
            queries: vec![ExecutionQuery {
                assessment_date: None,
                entity_id: "household-1".to_string(),
                period: period.clone(),
                outputs: outputs
                    .iter()
                    .map(|(name, _)| format!("us:policies/household#{name}"))
                    .collect(),
            }],
        })
        .expect("the request executes");
        for (name, expected) in outputs {
            let output = &response.results[0].outputs[&format!("us:policies/household#{name}")];
            assert_eq!(integer(output), expected, "{name} in {mode:?}");
        }
    }
}

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

/// A fresh directory holding a `rulespec-us` checkout and a separate
/// directory for generated compositions, as `compile-composed` requires.
struct Checkout {
    temp: PathBuf,
    root: PathBuf,
}

impl Checkout {
    fn new(modules: &[(&str, &str)]) -> Self {
        let temp = std::env::temp_dir()
            .canonicalize()
            .expect("system temp directory has an exact path")
            .join(format!(
                "axiom-rules-engine-short-name-{}-{}",
                std::process::id(),
                TEMP_NONCE.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::remove_dir_all(&temp).ok();
        let root = temp.join("rulespec-us");
        for (target, text) in modules {
            let relative = target
                .strip_prefix("us:")
                .expect("test modules are under us:");
            let path = root.join("us").join(format!("{relative}.yaml"));
            std::fs::create_dir_all(path.parent().expect("module has a parent"))
                .expect("create module directory");
            std::fs::write(&path, text).expect("write module");
        }
        Self { temp, root }
    }

    fn composition(&self, text: &str) -> PathBuf {
        let path = self.temp.join("generated/composition.yaml");
        std::fs::create_dir_all(path.parent().expect("composition has a parent"))
            .expect("create composition directory");
        std::fs::write(&path, text).expect("write composition");
        path
    }

    fn compile_composed(&self, path: &Path) -> Result<CompiledProgramArtifact, CompileError> {
        let roots = CanonicalRuleSpecRoots::new([&self.root]).expect("canonical root");
        CompiledProgramArtifact::from_composed_rulespec_file(path, &roots)
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.temp).ok();
    }
}

fn composition(imports: &[&str], formula: &str) -> String {
    let imports = imports
        .iter()
        .map(|import| format!("  - {import}\n"))
        .collect::<String>();
    format!(
        r#"
format: rulespec/v1
module:
  kind: composition
  summary: Test composition.
imports:
{imports}rules:
  - name: household_size_root
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: {formula}
"#
    )
}

/// An originless composition root resolves the short name the same way: its
/// imports hold one declaration, so the root reads that declaration's tuples.
#[test]
fn a_composition_root_reads_the_one_imported_declaration() {
    let checkout = Checkout::new(&[(E1_TARGET, E1)]);
    let path = checkout.composition(&composition(&[E1_TARGET], "len(member_of_household)"));
    let artifact = checkout
        .compile_composed(&path)
        .expect("the root's short name binds to e1's declaration");
    assert_eq!(relation_names(&artifact), [E1_RELATION]);
    assert_counts(
        &artifact,
        members(E1_RELATION, 3),
        &[
            ("us:policies/e1#household_size_a", 3),
            ("household_size_root", 3),
        ],
    );
}

/// A composition root whose imports declare the name twice is refused, naming
/// both declarations.
#[test]
fn a_composition_root_refuses_an_ambiguous_short_name() {
    let checkout = Checkout::new(&[(E1_TARGET, E1), (E1B_TARGET, E1B)]);
    let path = checkout.composition(&composition(
        &[E1_TARGET, E1B_TARGET],
        "len(member_of_household)",
    ));
    let error = checkout
        .compile_composed(&path)
        .expect_err("two declarations are in scope");
    let message = error.to_string();
    assert!(
        message.contains("[ambiguous_relation_reference]"),
        "{message}"
    );
    assert!(message.contains("`household_size_root`"), "{message}");
    assert!(
        message.contains(&format!("`{E1_RELATION}`"))
            && message.contains(&format!("`{E1B_RELATION}`")),
        "{message}"
    );
}

fn composition_with_members(import: &str) -> String {
    composition(&[import], "len(member_of_household)").replace(
        "rules:\n",
        "rules:\n  - name: member_of_household\n    kind: data_relation\n    data_relation:\n      arity: 2\n      arguments: [Person, Household]\n",
    )
}

/// A composition root's own declaration of the name keeps its bare name and
/// wins over an imported declaration.
#[test]
fn a_composition_root_reads_its_own_declaration_first() {
    let checkout = Checkout::new(&[(E1_TARGET, E1)]);
    let text = composition_with_members(E1_TARGET);
    let path = checkout.composition(&text);
    let artifact = checkout
        .compile_composed(&path)
        .expect("the root's own declaration is typed");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members("member_of_household", 6));
    assert_counts(
        &artifact,
        relations,
        &[
            ("us:policies/e1#household_size_a", 2),
            ("household_size_root", 6),
        ],
    );
}

/// A root that declares the name without `arguments` still reads its own
/// relation, so compiling refuses it as untyped. The error names the imported
/// declaration of the same name, whose tuples the root would not read.
#[test]
fn an_untyped_local_declaration_is_refused_and_names_the_imported_one() {
    let checkout = Checkout::new(&[(E1_TARGET, E1)]);
    let typed = composition_with_members(E1_TARGET);
    let text = typed.replace("      arguments: [Person, Household]\n", "");
    assert_ne!(text, typed, "the root's declaration loses its arguments");
    let error = checkout
        .compile_composed(&checkout.composition(&text))
        .expect_err("the root's own declaration has no entity kinds");
    let CompileError::RelationTyping { report, .. } = &error else {
        panic!("expected a relation typing error, got {error}");
    };
    let violations = report
        .violations
        .iter()
        .map(|violation| {
            (
                violation.code,
                violation.relation.as_str(),
                violation.citing.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        violations,
        [(
            RelationTypingCode::UntypedRelation,
            "member_of_household",
            "household_size_root",
        )],
        "{report}"
    );
    let message = &report.violations[0].message;
    assert!(
        message.contains(&format!("same-named `{E1_RELATION}`")),
        "{message}"
    );
    assert!(message.contains("with `arguments`"), "{message}");
}

/// The root's own declaration is not in an imported module's scope. `e2`
/// imports `e1` and reads `member_of_household` without declaring it, and the
/// root declares a bare `member_of_household` of its own. Before #226 `e2`'s
/// read stayed on the bare short name, so it read the root's relation and
/// returned zero for tuples supplied under `e1`'s legal id, with no error.
#[test]
fn an_imported_module_never_reads_the_composition_root_declaration() {
    let checkout = Checkout::new(&[(E1_TARGET, E1), (E2_TARGET, E2)]);
    let text = composition_with_members(E2_TARGET);
    let path = checkout.composition(&text);
    let artifact = checkout
        .compile_composed(&path)
        .expect("each module's read is typed");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members("member_of_household", 6));
    assert_counts(
        &artifact,
        relations.clone(),
        &[
            ("us:policies/e1#household_size_a", 2),
            ("us:policies/e2#household_size_b", 2),
            ("household_size_root", 6),
        ],
    );
    // With only e1's tuples, e2 still sees them and the root sees none.
    assert_counts(
        &artifact,
        members(E1_RELATION, 2),
        &[
            ("us:policies/e2#household_size_b", 2),
            ("household_size_root", 0),
        ],
    );
}

#[test]
fn an_imported_module_cannot_bind_to_a_bare_root_declaration() {
    let reader = E2.replace("imports:\n  - us:policies/e1\n", "");
    let checkout = Checkout::new(&[(E2_TARGET, &reader)]);
    let text = composition_with_members(E2_TARGET);
    let path = checkout.composition(&text);
    let message = checkout
        .compile_composed(&path)
        .expect_err("the reader imports nothing")
        .to_string();
    assert!(message.contains("[relation_not_imported] `us:policies/e2#household_size_b` reads relation `member_of_household`"), "{message}");
    assert!(
        message.contains("The program declares `member_of_household`."),
        "{message}"
    );
    assert!(!message.contains("household_size_root"), "{message}");
}

/// A bare declaration must not absorb another module's inferred two-slot
/// relation before the reader has resolved its own imports.
#[test]
fn an_unrelated_root_declaration_does_not_set_the_imported_reads_arity() {
    let checkout = Checkout::new(&[(E1_TARGET, E1), (E2_TARGET, E2)]);
    let text = composition_with_members(E2_TARGET)
        .replace("arity: 2", "arity: 1")
        .replace("[Person, Household]", "[Person]")
        .replace("len(member_of_household)", "1");
    let artifact = checkout
        .compile_composed(&checkout.composition(&text))
        .expect("only e1's binary relation is aggregated");
    assert_counts(
        &artifact,
        members(E1_RELATION, 2),
        &[("us:policies/e2#household_size_b", 2)],
    );
}

/// On the same filtered entity, the imported rule reads the member alias
/// while the root reads its own declaration of the alias's name.
#[test]
fn a_filtered_member_alias_and_a_bare_root_declaration_stay_separate() {
    let reader = r#"
format: rulespec/v1
rules:
  - name: roster
    kind: data_relation
    data_relation: {arity: 2, arguments: [Person, Household]}
  - name: selected
    kind: derived_relation
    derived_relation:
      arity: 2
      source_relation: roster
      entity: SelectedHousehold
      member_relation: member_of_household
      slot_entities: [Person, Household]
    versions:
      - effective_from: 2026-01-01
        formula: roster
  - name: selected_size
    kind: derived
    entity: SelectedHousehold
    dtype: Integer
    period: Month
    versions:
      - effective_from: 2026-01-01
        formula: len(member_of_household)
"#;
    let checkout = Checkout::new(&[(E2_TARGET, reader)]);
    let text = composition_with_members(E2_TARGET)
        .replace("entity: Household", "entity: SelectedHousehold");
    let artifact = checkout
        .compile_composed(&checkout.composition(&text))
        .expect("both reads have typed declarations");
    let mut relations = members("us:policies/e2#relation.roster", 2);
    relations.extend(members("member_of_household", 6));
    assert_counts(
        &artifact,
        relations,
        &[
            ("us:policies/e2#selected_size", 2),
            ("household_size_root", 6),
        ],
    );
}

// ---------------------------------------------------------------------------
// Property: over generated module graphs, a compile that succeeds gives every
// aggregate the tuples supplied under the legal id of the declaration it
// resolves to, and explain, fast and dense agree.
// ---------------------------------------------------------------------------

use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue, DenseRelationBatchSpec,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::collections::BTreeSet;

/// How a module's rule reads `member_of_household`.
#[derive(Clone, Copy, Debug)]
enum Form {
    /// `len(member_of_household)`.
    Len,
    /// `sum(member_of_household.unit_weight_<module>)`, where the module's
    /// own Person rule is `1`: a related-derived sum that counts members.
    SumOfLocalRule,
}

/// One module of a generated graph.
#[derive(Clone, Debug)]
struct GeneratedModule {
    /// Indices of earlier modules this one imports.
    imports: Vec<usize>,
    declares: bool,
    reads: Option<Form>,
}

#[derive(Clone, Debug)]
struct Graph {
    modules: Vec<GeneratedModule>,
    /// The root: atomic module `us:policies/root`, or an originless
    /// composition.
    root: GeneratedModule,
    composition: bool,
}

fn form() -> impl Strategy<Value = Form> {
    prop_oneof![Just(Form::Len), Just(Form::SumOfLocalRule)]
}

fn graph() -> impl Strategy<Value = Graph> {
    (2usize..=5)
        .prop_flat_map(|count| {
            (
                proptest::collection::vec(
                    (any::<u8>(), any::<bool>(), proptest::option::of(form())),
                    count,
                ),
                (any::<u8>(), any::<bool>(), proptest::option::of(form())),
                any::<bool>(),
            )
        })
        .prop_map(
            |(modules, (root_imports, root_declares, root_reads), composition)| {
                let count = modules.len();
                let modules = modules
                    .into_iter()
                    .enumerate()
                    .map(|(index, (imports, declares, reads))| GeneratedModule {
                        imports: (0..index).filter(|j| imports & (1 << j) != 0).collect(),
                        declares,
                        reads,
                    })
                    .collect();
                let mut imports = (0..count)
                    .filter(|j| root_imports & (1 << j) != 0)
                    .collect::<Vec<_>>();
                if imports.is_empty() {
                    imports.push(count - 1);
                }
                Graph {
                    modules,
                    root: GeneratedModule {
                        imports,
                        declares: root_declares,
                        reads: root_reads,
                    },
                    composition,
                }
            },
        )
}

/// A module in a generated program: one of the graph's modules, or the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Module(usize),
    Root,
}

impl Graph {
    fn module(&self, node: Node) -> &GeneratedModule {
        match node {
            Node::Module(index) => &self.modules[index],
            Node::Root => &self.root,
        }
    }

    fn target(&self, node: Node) -> Option<String> {
        match node {
            Node::Module(index) => Some(format!("us:policies/g{index}")),
            Node::Root if self.composition => None,
            Node::Root => Some("us:policies/root".to_string()),
        }
    }

    fn suffix(node: Node) -> String {
        match node {
            Node::Module(index) => format!("g{index}"),
            Node::Root => "root".to_string(),
        }
    }

    /// The name a dataset supplies the node's declaration under.
    fn relation(&self, node: Node) -> String {
        self.target(node).map_or_else(
            || "member_of_household".to_string(),
            |target| format!("{target}#relation.member_of_household"),
        )
    }

    /// The id a query names the node's reading rule by.
    fn output(&self, node: Node) -> String {
        let name = format!("size_{}", Self::suffix(node));
        self.target(node)
            .map_or_else(|| name.clone(), |target| format!("{target}#{name}"))
    }

    /// The modules the node imports, directly or transitively.
    fn closure(&self, node: Node) -> BTreeSet<usize> {
        let mut closure = BTreeSet::new();
        let mut pending = self.module(node).imports.clone();
        while let Some(index) = pending.pop() {
            if closure.insert(index) {
                pending.extend(self.modules[index].imports.iter().copied());
            }
        }
        closure
    }

    /// Every node the compiled program holds: the root and its closure.
    fn program(&self) -> Vec<Node> {
        self.closure(Node::Root)
            .into_iter()
            .map(Node::Module)
            .chain([Node::Root])
            .collect()
    }

    /// How many tuples the dataset supplies for the node's declaration: a
    /// different count per declaration, so a read of the wrong one shows.
    fn tuple_count(node: Node) -> usize {
        match node {
            Node::Module(index) => index + 1,
            Node::Root => 10,
        }
    }

    fn text(&self, node: Node) -> String {
        let module = self.module(node);
        let suffix = Self::suffix(node);
        let mut text = String::from("format: rulespec/v1\n");
        if node == Node::Root && self.composition {
            text.push_str("module:\n  kind: composition\n  summary: Generated composition.\n");
        }
        if !module.imports.is_empty() {
            text.push_str("imports:\n");
            for import in &module.imports {
                text.push_str(&format!("  - us:policies/g{import}\n"));
            }
        }
        let mut rules = Vec::new();
        if module.declares {
            rules.push(
                "  - name: member_of_household\n    kind: data_relation\n    data_relation:\n      arity: 2\n      arguments: [Person, Household]\n"
                    .to_string(),
            );
        }
        if let Some(form) = module.reads {
            let formula = match form {
                Form::Len => "len(member_of_household)".to_string(),
                Form::SumOfLocalRule => {
                    rules.push(format!(
                        "  - name: unit_weight_{suffix}\n    kind: derived\n    entity: Person\n    dtype: Integer\n    period: Month\n    versions:\n      - effective_from: 2026-01-01\n        formula: \"1\"\n"
                    ));
                    format!("sum(member_of_household.unit_weight_{suffix})")
                }
            };
            rules.push(format!(
                "  - name: size_{suffix}\n    kind: derived\n    entity: Household\n    dtype: Integer\n    period: Month\n    versions:\n      - effective_from: 2026-01-01\n        formula: {formula}\n"
            ));
        }
        if rules.is_empty() {
            text.push_str("rules: []\n");
        } else {
            text.push_str("rules:\n");
            for rule in rules {
                text.push_str(&rule);
            }
        }
        text
    }
}

/// The graph alone decides which declarations a reader can reach.
/// Declarations elsewhere serve only to explain a refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Expected {
    Reads(Node),
    Ambiguous(Vec<Node>),
    NotImported(Vec<Node>),
    Undeclared,
}

fn expected(graph: &Graph, node: Node) -> Expected {
    if graph.module(node).declares {
        return Expected::Reads(node);
    }
    let declarations = graph
        .program()
        .into_iter()
        .filter(|candidate| graph.module(*candidate).declares)
        .collect::<Vec<_>>();
    if declarations.is_empty() {
        return Expected::Undeclared;
    }
    let reachable = graph.closure(node);
    let imported = declarations
        .iter()
        .copied()
        .filter(|candidate| matches!(candidate, Node::Module(index) if reachable.contains(index)))
        .collect::<Vec<_>>();
    match imported.as_slice() {
        [] => Expected::NotImported(declarations),
        [only] => Expected::Reads(*only),
        _ => Expected::Ambiguous(imported),
    }
}

/// Compile the graph's root through the surface its kind takes.
fn compile_graph(graph: &Graph) -> Result<CompiledProgramArtifact, CompileError> {
    let modules = (0..graph.modules.len())
        .map(|index| {
            let node = Node::Module(index);
            (
                graph.target(node).expect("graph modules have origins"),
                graph.text(node),
            )
        })
        .collect::<Vec<_>>();
    if graph.composition {
        let borrowed = modules
            .iter()
            .map(|(target, text)| (target.as_str(), text.as_str()))
            .collect::<Vec<_>>();
        let checkout = Checkout::new(&borrowed);
        let path = checkout.composition(&graph.text(Node::Root));
        checkout.compile_composed(&path)
    } else {
        let mut modules = modules;
        modules.push(("us:policies/root".to_string(), graph.text(Node::Root)));
        let borrowed = modules
            .iter()
            .map(|(target, text)| (target.as_str(), text.as_str()))
            .collect::<Vec<_>>();
        compile(&borrowed, "us:policies/root")
    }
}

fn dense_integer(output: &DenseOutputValue) -> i64 {
    match output {
        DenseOutputValue::Scalar(DenseColumn::Integer(values)) => values[0],
        DenseOutputValue::Scalar(DenseColumn::Decimal(values)) => values[0]
            .to_string()
            .parse()
            .expect("an integral dense value"),
        other => panic!("expected an integer dense output, got {other:?}"),
    }
}

fn check_graph(graph: &Graph) -> Result<(), TestCaseError> {
    let program = graph.program();
    let readers = program
        .iter()
        .copied()
        .filter(|node| graph.module(*node).reads.is_some())
        .collect::<Vec<_>>();
    let expectations = readers
        .iter()
        .map(|node| (*node, expected(graph, *node)))
        .collect::<Vec<_>>();
    let compiled = compile_graph(graph);

    let refusals = expectations
        .iter()
        .filter(|(_, expected)| !matches!(expected, Expected::Reads(_)))
        .collect::<Vec<_>>();
    if !refusals.is_empty() {
        let message = compiled
            .err()
            .ok_or_else(|| {
                TestCaseError::fail("a read without a unique in-scope declaration compiled")
            })?
            .to_string();
        for (node, expected) in refusals {
            let (code, label, candidates) = match expected {
                Expected::Ambiguous(nodes) => {
                    ("ambiguous_relation_reference", "Its imports declare", nodes)
                }
                Expected::NotImported(nodes) => {
                    ("relation_not_imported", "The program declares", nodes)
                }
                Expected::Undeclared => {
                    let reader = format!("`{}`", graph.output(*node));
                    prop_assert!(
                        message
                            .lines()
                            .any(|line| line.contains("[untyped_relation]")
                                && line.contains(&reader)
                                && line.contains("`member_of_household`")),
                        "{}",
                        message
                    );
                    continue;
                }
                Expected::Reads(_) => unreachable!(),
            };
            let prefix = format!(
                "[{code}] `{}` reads relation `member_of_household`",
                graph.output(*node)
            );
            let line = message
                .lines()
                .find(|line| line.contains(&prefix))
                .ok_or_else(|| TestCaseError::fail(format!("missing {prefix} in {message}")))?;
            let mut names = candidates
                .iter()
                .map(|candidate| format!("`{}`", graph.relation(*candidate)))
                .collect::<Vec<_>>();
            names.sort();
            prop_assert!(
                line.contains(&format!("{label} {}.", names.join(", "))),
                "{}",
                line
            );
        }
        return Ok(());
    }
    let artifact = compiled.map_err(|error| TestCaseError::fail(error.to_string()))?;

    // Every relation left in the program is a declaration a dataset can
    // supply by name: no formula-synthesized relation survives.
    let declared = program
        .iter()
        .filter(|node| graph.module(**node).declares)
        .map(|node| graph.relation(*node))
        .collect::<BTreeSet<_>>();
    let relations = relation_names(&artifact)
        .into_iter()
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    prop_assert_eq!(&relations, &declared);

    let tuples = program
        .iter()
        .filter(|node| graph.module(**node).declares)
        .flat_map(|node| members(&graph.relation(*node), Graph::tuple_count(*node)))
        .collect::<Vec<_>>();
    let expected_counts = expectations
        .iter()
        .map(|(node, expected)| {
            let Expected::Reads(declaration) = expected else {
                unreachable!("only resolved reads remain");
            };
            (graph.output(*node), Graph::tuple_count(*declaration) as i64)
        })
        .collect::<BTreeMap<_, _>>();
    if expected_counts.is_empty() {
        return Ok(());
    }
    let outputs = expected_counts
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        prop_assert_eq!(
            &run(&artifact, mode.clone(), tuples.clone(), &outputs),
            &expected_counts,
            "{:?}",
            mode
        );
    }

    // Dense reads each relation by the key it compiled, so its batch is
    // keyed by the declarations' legal ids too.
    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Household"))
        .map_err(|error| TestCaseError::fail(format!("dense compile: {error}")))?;
    let mut batch_relations = HashMap::new();
    for schema in dense.relations() {
        let count = program
            .iter()
            .find(|node| graph.module(**node).declares && graph.relation(**node) == schema.key.name)
            .map(|node| Graph::tuple_count(*node))
            .ok_or_else(|| {
                TestCaseError::fail(format!(
                    "dense reads `{}`, which no module declares",
                    schema.key.name
                ))
            })?;
        batch_relations
            .entry(schema.key.clone())
            .or_insert_with(|| DenseRelationBatchSpec {
                offsets: vec![0, count],
                related_row_count: Some(count),
                ..Default::default()
            });
    }
    let names = expected_counts
        .keys()
        .map(|output| {
            output
                .rsplit_once('#')
                .map_or(output.as_str(), |(_, name)| name)
                .to_string()
        })
        .collect::<Vec<_>>();
    let result = dense
        .execute(
            &period().to_model().expect("the period converts"),
            DenseBatchSpec {
                row_count: 1,
                inputs: HashMap::new(),
                relations: batch_relations,
            },
            &names,
        )
        .map_err(|error| TestCaseError::fail(format!("dense execute: {error}")))?;
    for (output, name) in expected_counts.keys().zip(&names) {
        prop_assert_eq!(
            dense_integer(&result.outputs[name]),
            expected_counts[output],
            "dense {}",
            output
        );
    }
    Ok(())
}

fn runner(cases: u32, seed: u8) -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]),
    )
}

/// Generated graphs, atomic roots and composition roots alike: wherever the
/// compile succeeds, each aggregate counts exactly the tuples supplied under
/// its declaration's legal id in explain, fast and dense. Every refused
/// read must identify its rule, the short name and the relevant declarations.
#[test]
fn generated_module_graphs_read_the_declaration_in_scope() {
    let outcomes = std::cell::RefCell::new(BTreeMap::<&str, usize>::new());
    let mut runner = runner(256, 226);
    runner
        .run(&graph(), |graph| {
            let readers = graph
                .program()
                .into_iter()
                .filter(|node| graph.module(*node).reads.is_some())
                .map(|node| expected(&graph, node))
                .collect::<Vec<_>>();
            let outcome = if readers
                .iter()
                .any(|read| matches!(read, Expected::Ambiguous(_)))
            {
                "ambiguous"
            } else if readers
                .iter()
                .any(|read| matches!(read, Expected::NotImported(_)))
            {
                "not imported"
            } else if readers.contains(&Expected::Undeclared) {
                "undeclared"
            } else if readers.is_empty() {
                "nothing read"
            } else {
                "reads"
            };
            *outcomes.borrow_mut().entry(outcome).or_default() += 1;
            check_graph(&graph)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    // Every outcome the property distinguishes is reached.
    let outcomes = outcomes.into_inner();
    for outcome in ["ambiguous", "not imported", "undeclared", "reads"] {
        assert!(
            outcomes.get(outcome).copied().unwrap_or(0) >= 8,
            "too few `{outcome}` cases: {outcomes:?}"
        );
    }
}
