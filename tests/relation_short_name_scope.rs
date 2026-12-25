//! A relation name that a module reads without declaring it (#226).
//!
//! Count tuples under each declaration's id to detect changes of ownership.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use axiom_rules_engine::api::{
    ExecutionMode, ExecutionQuery, ExecutionRequest, OutputValue, execute_request,
};
use axiom_rules_engine::compile::{CompileError, CompiledProgramArtifact as Artifact};
use axiom_rules_engine::relation_typing::RelationTypingCode;
use axiom_rules_engine::rulespec::{
    CanonicalRuleSpecRoots, RuleDefinition, RuleKind, RuleSpecError, RulesDocument,
    SourceRelationRef, SourceRelationType,
};
use axiom_rules_engine::source::{ModuleSource, SourceError};
use axiom_rules_engine::spec::{
    DatasetSpec, DerivedSemanticsSpec, IntervalSpec, PeriodKindSpec, PeriodSpec,
    RelationPathStepSpec, RelationRecordSpec, ScalarExprSpec, ScalarValueSpec,
};

struct Modules<'a>(&'a [(&'a str, &'a str)]);

impl ModuleSource for Modules<'_> {
    fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
        Ok(self
            .0
            .iter()
            .find(|(name, _)| *name == target)
            .map(|(_, text)| text.to_string()))
    }
}

fn compile(modules: &[(&str, &str)], root: &str) -> Result<Artifact, CompileError> {
    Artifact::from_rulespec_with_source(root, &Modules(modules))
}

fn compile_document(doc: &RulesDocument) -> Result<Artifact, String> {
    let program = doc.to_program_spec().map_err(|e| e.to_string())?;
    Artifact::compile(program).map_err(|e| e.to_string())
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

const SIZE_A: &str = "us:policies/e1#household_size_a";
const SIZE_B: &str = "us:policies/e2#household_size_b";
const SIZE_ROOT: &str = "household_size_root";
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

fn rules_from(text: &str, module: &str) -> Vec<RuleDefinition> {
    let mut doc: RulesDocument = serde_yaml::from_str(text).unwrap();
    for rule in &mut doc.rules {
        rule.origin_target = Some(module.into());
    }
    doc.rules
}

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

fn integer(output: &OutputValue) -> i64 {
    let OutputValue::Scalar { value, .. } = output else {
        panic!("{output:?}")
    };
    match value {
        ScalarValueSpec::Integer { value } => *value,
        ScalarValueSpec::Decimal { value } => value.parse().expect("integral decimal"),
        other => panic!("expected an integer, got {other:?}"),
    }
}

fn dataset(relations: Vec<RelationRecordSpec>) -> DatasetSpec {
    DatasetSpec {
        inputs: vec![],
        relations,
    }
}

fn run(
    artifact: &Artifact,
    mode: ExecutionMode,
    dataset: &DatasetSpec,
    entity_id: &str,
    outputs: &[&str],
) -> BTreeMap<String, i64> {
    let response = execute_request(ExecutionRequest {
        relation_binding: Default::default(),
        mode,
        program: artifact.program.clone(),
        dataset: dataset.clone(),
        queries: vec![ExecutionQuery {
            assessment_date: None,
            entity_id: entity_id.to_string(),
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
    artifact: &Artifact,
    relations: Vec<RelationRecordSpec>,
    expected: &[(&str, i64)],
) {
    let outputs = expected.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    let expected = expected
        .iter()
        .map(|(name, count)| ((*name).to_string(), *count))
        .collect::<BTreeMap<_, _>>();
    let data = dataset(relations);
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        let actual = run(artifact, mode.clone(), &data, "household-1", &outputs);
        assert_eq!(actual, expected, "{mode:?}");
    }
}

fn relation_names(artifact: &Artifact) -> Vec<&str> {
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
        &[(SIZE_A, 2), (SIZE_B, 2)],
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
    assert_counts(&artifact, members(E1_RELATION, 2), &[(SIZE_B, 24)]);
}

/// The import closure is transitive: `e4` imports `e2`, which imports `e1`.
#[test]
fn a_declaration_reached_through_an_import_of_an_import_binds() {
    let e4 = E2
        .replace(E1_TARGET, E2_TARGET)
        .replace("household_size_b", "household_size_d")
        .replace("len(member_of_household)", "len(member_of_household) + 10");
    let artifact = compile(
        &[(E1_TARGET, E1), (E2_TARGET, E2), ("us:policies/e4", &e4)],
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

fn assert_ambiguous(error: CompileError, reader: &str) {
    let message = error.to_string();
    assert!(
        message.contains("[ambiguous_relation_reference]"),
        "{message}"
    );
    for id in [reader, E1_RELATION, E1B_RELATION] {
        assert!(message.contains(&format!("`{id}`")), "{message}");
    }
}

#[test]
fn an_ambiguous_short_name_is_refused_naming_every_declaration() {
    let e3 = E2
        .replace(E1_TARGET, "us:policies/e1\n  - us:policies/e1b")
        .replace("household_size_b", "household_size_c");
    let error = compile(
        &[(E1_TARGET, E1), (E1B_TARGET, E1B), ("us:policies/e3", &e3)],
        "us:policies/e3",
    )
    .unwrap_err();
    assert_ambiguous(error, "us:policies/e3#household_size_c");
}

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
    assert_counts(&artifact, relations, &[(SIZE_A, 2), (SIZE_B, 2)]);
}

const E5: &str = r#"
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
                ("us:policies/e5", E5),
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

fn assert_short_name_required(doc: &RulesDocument, name: &str) {
    let message = doc.to_program_spec().unwrap_err().to_string();
    assert!(message.contains(&format!("`{name}`")), "{message}");
    assert!(message.contains("short name"), "{message}");
}

#[test]
fn a_root_derivation_cannot_merge_into_an_imported_data_relation() {
    let mut doc: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
    doc.rules.truncate(2);
    let id = format!("{E1_TARGET}#relation.selected");
    doc.rules[1].name = id.clone();
    doc.rules[1].versions[0].formula = Some("true".into());
    let mut imported = rules_from(E1, E1_TARGET);
    imported[0].name = "selected".into();
    imported[1].versions[0].formula = Some("len(selected)".into());
    let mut roster = imported[0].clone();
    roster.name = "roster".into();
    imported.push(roster);
    doc.rules.splice(..0, imported);
    doc.module_imports.push((None, vec![E1_TARGET.into()]));
    assert_short_name_required(&doc, &id);
}

#[test]
fn filter_boolean_inputs_follow_the_catalog_owner() {
    let mut doc: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
    doc.rules.truncate(2);
    doc.rules[1].versions[0].formula = Some("only_related(r, flag) == true".into());
    let mut r = rules_from(E1B, E2_TARGET).remove(0);
    r.name = "r".into();
    doc.rules.push(r);
    let inputs = serde_yaml::to_value([BTreeMap::from([
        ("name", "flag"),
        ("entity", "Household"),
        ("dtype", "Boolean"),
    ])])
    .unwrap();
    let check = |module: &str| {
        let mut doc = doc.clone();
        doc.module_imports
            .push((None, vec![module.into(), E2_TARGET.into()]));
        doc.imported_input_declarations
            .push((Some(module.into()), inputs.clone()));
        let id = format!("{module}#relation.selected");
        doc.rules[1].name = id.clone();
        assert_short_name_required(&doc, &id);

        // A literal '#' with a nonempty fragment keeps the historical
        // module owner for both only_related and the input catalog.
        let mut root_flag = doc.clone();
        root_flag.imported_input_declarations.clear();
        root_flag.inputs = inputs.clone();
        for (name, request, allowed, denied) in [
            ("selected".to_string(), "flag".to_string(), &root_flag, &doc),
            (
                format!("{module}#selected"),
                format!("{module}#input.flag"),
                &doc,
                &root_flag,
            ),
        ] {
            let lower = |document: &RulesDocument| {
                let mut filter = document.clone();
                filter.rules[1].name = name.clone();
                filter.to_program_spec()
            };
            let error = lower(denied).unwrap_err();
            let RuleSpecError::OnlyRelatedInput { citing, input, .. } = error else {
                panic!("expected a missing input, got {error}");
            };
            prop_assert_eq!(&citing, &name);
            prop_assert_eq!(input, "flag");
            let program = lower(allowed).expect("the owner declares flag");
            let catalog = program.to_program().unwrap().input_catalog();
            prop_assert_eq!(&catalog["flag"], &[request]);
        }
        // The same filter declared by the import really does own its flag.
        doc.rules[1].name = "selected".into();
        for rule in &mut doc.rules[..2] {
            rule.origin_target = Some(module.into());
        }
        doc.module_imports
            .push((Some(module.into()), vec![E2_TARGET.into()]));
        let program = doc.to_program_spec().unwrap();
        let catalog = program.to_program().unwrap().input_catalog();
        prop_assert_eq!(&catalog["flag"], &[format!("{module}#input.flag")]);
        Ok(())
    };
    check(E1_TARGET).unwrap();
    runner(8, 10)
        .run(&any::<u16>(), |n| check(&format!("us:policies/other{n}")))
        .unwrap();
}

#[test]
fn a_qualified_looking_name_does_not_move_a_root_derivation_into_an_import() {
    let mut root: RulesDocument = serde_yaml::from_str(E1B).unwrap();
    let readers: RulesDocument = serde_yaml::from_str(E5).unwrap();
    root.rules
        .extend(readers.rules.into_iter().filter(|r| r.name == "by_source"));
    let check = |module: &str| {
        let mut doc = root.clone();
        let name = format!("{module}#relation.by_source");
        for imported in [false, true] {
            if imported {
                doc.rules.extend(rules_from(E1B, E1_TARGET));
                doc.module_imports = vec![
                    (None, vec![module.into()]),
                    (Some(module.into()), vec![E1_TARGET.into()]),
                ];
            }
            for index in 0..doc.rules.len() {
                let original = std::mem::replace(&mut doc.rules[index].name, name.clone());
                assert_short_name_required(&doc, &name);
                doc.rules[index].name = original;
            }
            let program = doc.to_program_spec().unwrap();
            let reader = program
                .relations
                .iter()
                .find(|r| r.name == "by_source")
                .unwrap();
            let body = reader.derivation.as_ref().unwrap();
            prop_assert_eq!(body.source_relation.as_deref(), Some("member_of_household"));
        }
        Ok(())
    };
    check(E2_TARGET).unwrap();
    check("team").unwrap();
    runner(12, 5)
        .run(&any::<u16>(), |n| check(&format!("us:policies/reader{n}")))
        .unwrap();
}

#[test]
fn sources_and_path_steps_require_valid_relation_ids() {
    let mut doc: RulesDocument = serde_yaml::from_str(E5).unwrap();
    doc.rules
        .retain(|rule| matches!(rule.name.as_str(), "roster" | "by_source" | "by_path"));
    let read = |source: &str, step: &str| {
        let mut doc = doc.clone();
        doc.rules[1]
            .derived_relation
            .as_mut()
            .unwrap()
            .source_relation = Some(source.into());
        let path = doc.rules[2]
            .derived_relation
            .as_mut()
            .unwrap()
            .source_path
            .as_mut()
            .unwrap();
        path[1].relation = step.into();
        doc.to_program_spec()
    };
    let program = read(" roster ", "roster").unwrap();
    let source = program
        .relations
        .iter()
        .find(|r| r.name == "by_source")
        .unwrap();
    let body = source.derivation.as_ref().unwrap();
    assert_eq!(body.source_relation.as_deref(), Some("roster"));
    let check = |target: &str| {
        let valid = format!("{target}#relation.member-of");
        let program = read(&valid, &valid).unwrap();
        for relation in program
            .relations
            .iter()
            .filter_map(|r| r.derivation.as_ref())
        {
            prop_assert_eq!(relation.source_relations().last(), Some(valid.as_str()));
        }
        for id in [
            "team#relation.members".to_string(),
            format!("{target}.yaml#relation.members"),
            format!("{target}#relation."),
            format!("{target}#relation.two words"),
            format!("{target}#relation.members#relation.extra"),
            format!("{target}#relation.roster "),
            format!(" {target}#relation.roster"),
        ] {
            let message = read(&id, &id).unwrap_err().to_string();
            for reader in ["by_source", "by_path"] {
                let prefix = format!("[invalid_relation_id] `{reader}` reads relation `{id}`");
                prop_assert!(message.contains(&prefix), "{}", message);
            }
        }
        Ok(())
    };
    check(E1_TARGET).unwrap();
    runner(12, 7)
        .run(&any::<u16>(), |n| check(&format!("us-co:policies/team{n}")))
        .unwrap();
}

#[test]
fn imported_relations_supply_derived_sources_paths_and_predicates() {
    let mut doc: RulesDocument = serde_yaml::from_str(E5).unwrap();
    let mut reader = doc.rules.remove(0);
    doc.rules.remove(0); // Drop the count that needs a separate predicate rule.
    // These competing aliases must never enter a source or predicate's scope.
    for filter in doc
        .rules
        .iter_mut()
        .filter_map(|r| r.derived_relation.as_mut())
    {
        if filter.source_relation.is_some() {
            filter.entity = Some("SelectedHousehold".into());
            filter.member_relation = Some("member_of_household".into());
        }
    }
    doc.rules.extend(rules_from(E1B, E1_TARGET));
    doc.module_imports = vec![(None, vec![E1_TARGET.into()]), (None, vec![])];
    let mut tuples = members(E1_RELATION, 2);
    let mut roster = tuples[0].clone();
    let person = roster.tuple[0].clone();
    roster.name = "roster".into();
    tuples.push(roster);
    let data = dataset(tuples);
    for (name, entity, id, count) in [
        ("by_source", "Household", "household-1", 2),
        ("by_membership", "Household", "household-1", 1),
        ("by_atom", "Household", "household-1", 1),
        ("by_exists", "Household", "household-1", 1),
        ("by_path", "Person", person.as_str(), 2),
    ] {
        reader.entity = Some(entity.into());
        reader.versions[0].formula = Some(format!("len({name})"));
        doc.rules.push(reader.clone());
        let artifact = compile_document(&doc).unwrap();
        for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
            let result = run(&artifact, mode, &data, id, &[&reader.name]);
            assert_eq!(result[&reader.name], count, "{name}");
        }
        doc.rules.pop();
    }
}

#[test]
fn both_single_value_forms_bind_the_import_even_with_a_sibling_alias() {
    for formula in [
        "only_related(member_of_household, flag)",
        "only(member_of_household.flag)",
    ] {
        let mut doc = RulesDocument::default();
        doc.rules = rules_from(FILTERED, E2_TARGET);
        let reader = &mut doc.rules[2];
        reader.origin_target = None;
        reader.dtype = Some("Boolean".into());
        reader.versions[0].formula = Some(formula.into());
        doc.inputs = serde_yaml::to_value([BTreeMap::from([
            ("name", "flag"),
            ("entity", "Person"),
            ("dtype", "Boolean"),
        ])])
        .unwrap();
        doc.rules.extend(rules_from(E1B, E1_TARGET));
        doc.module_imports.push((None, vec![E1_TARGET.into()]));
        let artifact = compile_document(&doc).unwrap();
        let DerivedSemanticsSpec::Scalar { expr } = &artifact.program.derived[0].semantics else {
            panic!("{formula}")
        };
        let (kind, target) = match expr {
            ScalarExprSpec::OnlyRelated { relation, .. } => ("only_related", relation),
            ScalarExprSpec::SingleRelated { relation, .. } => ("only", relation),
            _ => panic!("{expr:?}"),
        };
        assert_eq!(kind, formula.split_once('(').unwrap().0);
        assert_eq!(target, E1_RELATION);
    }
}

#[test]
fn a_missing_import_record_gives_a_manual_document_no_imports() {
    let mut document: RulesDocument = serde_yaml::from_str(E1).unwrap();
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

#[test]
fn repeated_import_records_preserve_every_edge() {
    runner(16, 4)
        .run(&(1usize..=5, any::<bool>()), |(copies, reverse)| {
            let mut doc: RulesDocument = serde_yaml::from_str(E2).unwrap();
            for module in [E1_TARGET, E1B_TARGET] {
                doc.rules.extend(rules_from(E1B, module));
                doc.module_imports.push((None, vec![module.into(); copies]));
            }
            if reverse {
                doc.module_imports.reverse();
            }
            let error = doc.to_program_spec().unwrap_err().to_string();
            prop_assert!(error.contains("[ambiguous_relation_reference]"));
            prop_assert!(error.contains(E1_RELATION) && error.contains(E1B_RELATION));
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_local_declaration_shadows_an_imported_one() {
    let local = E1
        .replace("rules:", "imports:\n  - us:policies/e1\nrules:")
        .replace("household_size_a", "household_size_local");
    let artifact = compile(
        &[(E1_TARGET, E1), ("us:policies/local", &local)],
        "us:policies/local",
    )
    .expect("the local declaration is typed");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members("us:policies/local#relation.member_of_household", 4));
    assert_counts(
        &artifact,
        relations,
        &[(SIZE_A, 2), ("us:policies/local#household_size_local", 4)],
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

/// Imported and local predicates and values have the same relation scope.
#[test]
fn every_aggregation_form_reads_the_imported_declaration() {
    let mut household = String::from(
        r#"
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
"#,
    );
    let cases = [
        ("by_len", "len(member_of_household)", 4),
        (
            "by_count_where_imported",
            "count_where(member_of_household, counts_as_member)",
            3,
        ),
        (
            "by_count_where_local",
            "count_where(member_of_household, local_counts_as_member)",
            2,
        ),
        (
            "by_sum_imported",
            "sum(member_of_household.person_weight)",
            6,
        ),
        ("by_sum_local", "sum(member_of_household.local_weight)", 60),
        (
            "by_sum_where_local",
            "sum_where(member_of_household, local_weight, local_counts_as_member)",
            50,
        ),
        (
            "by_max_local",
            "|-\n          if len(member_of_household) > 0: max(member_of_household.local_weight)\n          else: 0",
            30,
        ),
    ];
    let template = E2.split_once("rules:\n").unwrap().1;
    for (name, formula, _) in cases {
        household.push_str(
            &template
                .replace("household_size_b", name)
                .replace("len(member_of_household)", formula),
        );
    }
    let artifact = compile(
        &[
            ("us:policies/people", PEOPLE),
            ("us:policies/household", &household),
        ],
        "us:policies/household",
    )
    .expect("every form binds to the imported declaration");
    assert_eq!(relation_names(&artifact), [PEOPLE_RELATION]);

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
                interval: tuple.interval.clone(),
                value: ScalarValueSpec::Integer { value: weight },
            },
        )
        .collect::<Vec<_>>();
    let data = DatasetSpec { inputs, relations };
    let ids = cases.map(|(name, _, _)| format!("us:policies/household#{name}"));
    let outputs = ids.each_ref().map(String::as_str);
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        let actual = run(&artifact, mode.clone(), &data, "household-1", &outputs);
        for (id, (_, _, expected)) in ids.iter().zip(cases) {
            assert_eq!(actual[id], expected, "{id} in {mode:?}");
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

    fn compile(&self, text: &str) -> Result<Artifact, CompileError> {
        let path = self.temp.join("generated/composition.yaml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        let roots = CanonicalRuleSpecRoots::new([&self.root]).expect("canonical root");
        Artifact::from_composed_rulespec_file(&path, &roots)
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.temp).ok();
    }
}

fn composition(imports: &[&str], local: bool) -> String {
    let mut text = String::from(
        "format: rulespec/v1\nmodule:\n  kind: composition\n  summary: Test composition.\nimports:\n",
    );
    for import in imports {
        text.push_str(&format!("  - {import}\n"));
    }
    let (source, name) = if local {
        (E1, "household_size_a")
    } else {
        (E2, "household_size_b")
    };
    let rules = source.split_once("rules:\n").unwrap().1;
    text.push_str("rules:\n");
    text.push_str(&rules.replace(name, SIZE_ROOT));
    text
}

#[test]
fn a_composition_root_reads_the_one_imported_declaration() {
    let checkout = Checkout::new(&[(E1_TARGET, E1)]);
    let text = composition(&[E1_TARGET], false);
    let artifact = checkout
        .compile(&text)
        .expect("the root's short name binds to e1's declaration");
    assert_eq!(relation_names(&artifact), [E1_RELATION]);
    assert_counts(
        &artifact,
        members(E1_RELATION, 3),
        &[(SIZE_A, 3), (SIZE_ROOT, 3)],
    );
}

#[test]
fn a_composition_root_refuses_an_ambiguous_short_name() {
    let checkout = Checkout::new(&[(E1_TARGET, E1), (E1B_TARGET, E1B)]);
    let text = composition(&[E1_TARGET, E1B_TARGET], false);
    let error = checkout
        .compile(&text)
        .expect_err("two declarations are in scope");
    assert_ambiguous(error, SIZE_ROOT);
}

#[test]
fn a_composition_root_reads_its_own_declaration_first() {
    let checkout = Checkout::new(&[(E1_TARGET, E1)]);
    let text = composition(&[E1_TARGET], true);
    let artifact = checkout
        .compile(&text)
        .expect("the root's own declaration is typed");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members("member_of_household", 6));
    assert_counts(&artifact, relations, &[(SIZE_A, 2), (SIZE_ROOT, 6)]);
}

#[test]
fn an_untyped_local_declaration_is_refused_and_names_the_imported_one() {
    let checkout = Checkout::new(&[(E1_TARGET, E1)]);
    let typed = composition(&[E1_TARGET], true);
    let text = typed.replace("      arguments: [Person, Household]\n", "");
    assert_ne!(text, typed, "the root's declaration loses its arguments");
    let error = checkout
        .compile(&text)
        .expect_err("the root's own declaration has no entity kinds");
    let CompileError::RelationTyping { report, .. } = &error else {
        panic!("expected a relation typing error, got {error}");
    };
    let [violation] = report.violations.as_slice() else {
        panic!("{report}")
    };
    assert_eq!(violation.code, RelationTypingCode::UntypedRelation);
    assert_eq!(violation.relation, "member_of_household");
    assert_eq!(violation.citing, SIZE_ROOT);
    let message = &violation.message;
    assert!(
        message.contains(&format!("same-named `{E1_RELATION}`")),
        "{message}"
    );
    assert!(message.contains("with `arguments`"), "{message}");
    assert!(
        message.contains("remove the local declaration"),
        "{message}"
    );
}

#[test]
fn provenance_cannot_supply_an_executables_id_or_citation() {
    let mut root: RulesDocument = serde_yaml::from_str(E1).unwrap();
    root.rules[1].name = SIZE_ROOT.into();
    let mut parameter = root.rules[1].clone();
    parameter.name = "limit".into();
    parameter.entity = None;
    parameter.versions[0].formula = Some("1".into());
    root.rules.push(parameter);
    root.rules.extend(rules_from(E1, E1_TARGET));
    root.module_imports = vec![
        (None, vec![E2_TARGET.into()]),
        (Some(E2_TARGET.into()), vec![E1_TARGET.into()]),
    ];
    let mut tuples = members(E1_RELATION, 2);
    tuples.extend(members("member_of_household", 6));
    runner(12, 1)
        .run(&(0..=root.rules.len()), |index| {
            let mut doc = root.clone();
            for name in [SIZE_ROOT, "limit"] {
                doc.rules.insert(
                    index,
                    RuleDefinition {
                        name: name.into(),
                        kind: Some(RuleKind::SourceRelation),
                        origin_target: Some(E2_TARGET.into()),
                        origin_citation_path: Some("us/policies/e2".into()),
                        source_relation: Some(SourceRelationRef {
                            relation_type: Some(SourceRelationType::Restates),
                            target: Some(SIZE_A.into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                );
            }
            let program = doc.to_program_spec().unwrap();
            let reader = program
                .derived
                .iter()
                .find(|d| d.name == SIZE_ROOT)
                .unwrap();
            prop_assert!(reader.id.is_none() && reader.corpus_citation_path.is_none());
            let limit = &program.parameters[0];
            prop_assert!(limit.id.is_none() && limit.corpus_citation_path.is_none());
            let artifact = Artifact::compile(program).unwrap();
            assert_counts(&artifact, tuples.clone(), &[(SIZE_ROOT, 6)]);
            Ok(())
        })
        .unwrap();
}

/// Only the root may see its own bare declaration.
#[test]
fn an_imported_module_never_reads_the_composition_root_declaration() {
    let checkout = Checkout::new(&[(E1_TARGET, E1), (E2_TARGET, E2)]);
    let text = composition(&[E2_TARGET], true);
    let artifact = checkout
        .compile(&text)
        .expect("each module's read is typed");
    let mut relations = members(E1_RELATION, 2);
    relations.extend(members("member_of_household", 6));
    assert_counts(
        &artifact,
        relations.clone(),
        &[(SIZE_A, 2), (SIZE_B, 2), (SIZE_ROOT, 6)],
    );
    // With only e1's tuples, e2 still sees them. The root does not borrow them:
    // counting its own relation alone is refused.
    assert_counts(&artifact, members(E1_RELATION, 2), &[(SIZE_B, 2)]);
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        let error = execute_request(ExecutionRequest {
            relation_binding: Default::default(),
            mode,
            program: artifact.program.clone(),
            dataset: dataset(members(E1_RELATION, 2)),
            queries: vec![ExecutionQuery {
                assessment_date: None,
                entity_id: "household-1".into(),
                period: period(),
                outputs: vec![SIZE_ROOT.into()],
            }],
        })
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("`member_of_household`") && error.contains(E1_RELATION),
            "{error}"
        );
    }
}

#[test]
fn an_imported_module_cannot_bind_to_a_bare_root_declaration() {
    let reader = E2.replace("imports:\n  - us:policies/e1\n", "");
    let checkout = Checkout::new(&[(E2_TARGET, &reader)]);
    let text = composition(&[E2_TARGET], true);
    let message = checkout
        .compile(&text)
        .expect_err("the reader imports nothing")
        .to_string();
    assert!(message.contains("[relation_not_imported] `us:policies/e2#household_size_b` reads relation `member_of_household`"), "{message}");
    assert!(
        message.contains("The program declares `member_of_household`."),
        "{message}"
    );
    assert!(!message.contains(SIZE_ROOT), "{message}");
}

/// A bare declaration must not absorb another module's inferred two-slot
/// relation before the reader has resolved its own imports.
#[test]
fn an_unrelated_root_declaration_does_not_set_the_imported_reads_arity() {
    let checkout = Checkout::new(&[(E1_TARGET, E1), (E2_TARGET, E2)]);
    let text = composition(&[E2_TARGET], true)
        .replace("arity: 2", "arity: 1")
        .replace("[Person, Household]", "[Person]")
        .replace("len(member_of_household)", "1");
    let artifact = checkout
        .compile(&text)
        .expect("only e1's binary relation is aggregated");
    assert_counts(&artifact, members(E1_RELATION, 2), &[(SIZE_B, 2)]);
}

const FILTERED: &str = r#"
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

fn count_traversal(semantics: &DerivedSemanticsSpec) -> (&str, usize, usize) {
    let DerivedSemanticsSpec::Scalar {
        expr:
            ScalarExprSpec::CountRelated {
                relation,
                current_slot,
                related_slot,
                ..
            },
    } = semantics
    else {
        panic!("expected a count, got {semantics:?}");
    };
    (relation, *current_slot, *related_slot)
}

#[test]
fn member_aliases_use_the_filters_arity_and_traversal() {
    let check = |current_slot: usize| {
        let arity = 3.max(current_slot + 1);
        let mut slots = vec!["Person".to_string(), "Household".to_string()];
        slots.resize(arity, "Region".into());
        slots.swap(1, current_slot);
        for (imported, binary_namesake) in [(false, false), (true, false), (false, true)] {
            let mut doc: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
            let source = doc.rules[0].data_relation.as_mut().unwrap();
            source.arity = Some(arity);
            source.arguments = slots.clone();
            let filter = doc.rules[1].derived_relation.as_mut().unwrap();
            filter.arity = Some(arity);
            filter.slot_entities = slots.clone();
            filter.current_slot = Some(current_slot);
            filter.related_slot = Some(0);
            doc.rules[1].versions[0].formula = Some("true".into());
            let target = if imported {
                doc.rules[0].origin_target = Some(E1_TARGET.into());
                doc.rules[1].origin_target = Some(E1_TARGET.into());
                doc.module_imports.push((None, vec![E1_TARGET.into()]));
                "us:policies/e1#relation.selected"
            } else {
                "selected"
            };
            if binary_namesake {
                // The import's len(selected) infers a binary schema before
                // its read binds to the import's own declaration.
                let mut other = rules_from(E1, E1_TARGET);
                other[0].name = "selected".into();
                other[1].versions[0].formula = Some("len(selected)".into());
                doc.rules.extend(other);
                doc.module_imports.push((None, vec![E1_TARGET.into()]));
            }
            let artifact = compile_document(&doc).unwrap();
            let program = &artifact.program;
            prop_assert_eq!(
                count_traversal(&program.derived[0].semantics),
                (target, current_slot, 0)
            );
            prop_assert_eq!(program.relations.len(), 2 + usize::from(binary_namesake));
            let selected = program.relations.iter().find(|r| r.name == target).unwrap();
            prop_assert_eq!(selected.arity, arity);
            if binary_namesake {
                let id = "us:policies/e1#relation.selected";
                prop_assert_eq!(count_traversal(&program.derived[1].semantics), (id, 1, 0));
                let binary = program.relations.iter().find(|r| r.name == id).unwrap();
                prop_assert_eq!(binary.arity, 2);
            }

            doc.rules[2].versions[0].formula = Some("len(selected)".into());
            let error = doc.to_program_spec().unwrap_err();
            prop_assert!(
                matches!(error, RuleSpecError::RelationArityConflict {
                existing: 2, new, ..
            } if new == arity),
                "direct reads still check arity"
            );
        }
        Ok(())
    };
    check(1).unwrap();
    runner(12, 8).run(&(1usize..=6), check).unwrap();
}

/// On the same filtered entity, the imported rule reads the member alias
/// while the root reads its own declaration of the alias's name.
#[test]
fn a_filtered_member_alias_and_a_bare_root_declaration_stay_separate() {
    let checkout = Checkout::new(&[(E2_TARGET, FILTERED)]);
    let text =
        composition(&[E2_TARGET], true).replace("entity: Household", "entity: SelectedHousehold");
    let artifact = checkout
        .compile(&text)
        .expect("both reads have typed declarations");
    let mut relations = members("us:policies/e2#relation.roster", 2);
    relations.extend(members("member_of_household", 6));
    assert_counts(
        &artifact,
        relations,
        &[("us:policies/e2#selected_size", 2), (SIZE_ROOT, 6)],
    );
}

/// Each row runs for both a module and an originless root. The manual
/// document can also model an unreachable sibling of a root.
#[test]
fn member_alias_scope_matrix() {
    const NAME: &str = "member_of_household";
    const ALIAS: &str = "us:policies/e2#relation.selected";
    const OUT: &str = "[relation_not_imported]";
    const AMBIG: &str = "[ambiguous_relation_reference]";
    const UNTYPED: &str = "[untyped_relation]";
    for module in [None, Some("us:policies/reader")] {
        let local = module.map_or_else(|| NAME.to_string(), |m| format!("{m}#relation.{NAME}"));
        // Declaration location, visible filter, filtered read, ordinary read.
        for (place, visible, filtered, ordinary) in [
            ("local", true, local.as_str(), local.as_str()),
            ("one", true, ALIAS, E1_RELATION),
            ("outside", true, ALIAS, OUT),
            ("none", true, ALIAS, UNTYPED),
            ("two", true, ALIAS, AMBIG),
            ("one", false, E1_RELATION, E1_RELATION),
            ("none", false, OUT, UNTYPED),
        ] {
            for (entity, expected) in [("SelectedHousehold", filtered), ("Household", ordinary)] {
                let mut doc = RulesDocument::default();
                doc.rules = rules_from(FILTERED, E2_TARGET);
                let reader = &mut doc.rules[2];
                reader.origin_target = module.map(str::to_owned);
                reader.entity = Some(entity.into());
                let mut imports = Vec::new();
                if visible {
                    imports.push(E2_TARGET.into());
                }
                if place == "local" {
                    let mut declaration = rules_from(E1B, E1_TARGET).remove(0);
                    declaration.origin_target = module.map(str::to_owned);
                    doc.rules.push(declaration);
                } else if place != "none" {
                    doc.rules.extend(rules_from(E1B, E1_TARGET));
                    if place != "outside" {
                        imports.push(E1_TARGET.into());
                    }
                    if place == "two" {
                        doc.rules.extend(rules_from(E1B, E1B_TARGET));
                        imports.push(E1B_TARGET.into());
                    }
                }
                doc.module_imports
                    .push((module.map(str::to_owned), imports));
                let result = compile_document(&doc);
                if expected.starts_with('[') {
                    let error = result.unwrap_err();
                    assert!(error.contains(expected), "{error}");
                    if expected == OUT && !visible {
                        assert!(
                            error.contains(ALIAS) && error.contains("Import the declaring module"),
                            "{error}"
                        );
                    }
                } else {
                    let artifact = result.unwrap();
                    let output = module
                        .map_or_else(|| "selected_size".into(), |m| format!("{m}#selected_size"));
                    let source = if expected == ALIAS {
                        "us:policies/e2#relation.roster"
                    } else {
                        expected
                    };
                    assert_counts(&artifact, members(source, 3), &[(&output, 3)]);
                }
            }
        }
    }
}

#[test]
fn an_alias_cannot_capture_a_resolved_id() {
    let mut doc = RulesDocument::default();
    doc.rules = rules_from(FILTERED, E2_TARGET);
    doc.rules[1]
        .derived_relation
        .as_mut()
        .unwrap()
        .member_relation = Some(E1_RELATION.into());
    doc.rules.extend(rules_from(E1B, E1_TARGET));
    doc.module_imports
        .push((Some(E2_TARGET.into()), vec![E1_TARGET.into()]));
    assert_short_name_required(&doc, E1_RELATION);
    doc.rules[1]
        .derived_relation
        .as_mut()
        .unwrap()
        .member_relation = Some("members".into());
    let artifact = compile_document(&doc).unwrap();
    assert_counts(
        &artifact,
        members(E1_RELATION, 3),
        &[("us:policies/e2#selected_size", 3)],
    );
}

#[test]
fn only_the_retained_derivation_can_supply_a_member_alias() {
    fn set_roster(rule: &mut RuleDefinition, name: &str) {
        rule.derived_relation.as_mut().unwrap().source_relation = Some(name.into());
        rule.versions[0].formula = Some(name.into());
    }

    const MEMBER: &str = "member_of_household";
    const REAL: &str = "us:policies/e1#relation.real";
    let mut root: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
    let mut member = root.rules.remove(1);
    let mut other = member.clone();
    other.derived_relation.as_mut().unwrap().member_relation = Some("other".into());
    let mut empty = root.rules[0].clone();
    empty.name = "empty_roster".into();
    root.rules.push(empty);
    set_roster(&mut member, "empty_roster");

    let mut imported = rules_from(FILTERED, E1_TARGET);
    imported.truncate(2);
    imported[0].name = "real_roster".into();
    imported[1].name = "real".into();
    set_roster(&mut imported[1], "real_roster");
    root.rules.extend(imported);
    root.module_imports.push((None, vec![E1_TARGET.into()]));

    runner(12, 6)
        .run(&(0..=root.rules.len()), |index| {
            for (first, second, alias, source, target) in [
                (&other, &member, "other", "roster", REAL),
                (&member, &other, MEMBER, "empty_roster", "selected"),
            ] {
                let mut doc = root.clone();
                doc.rules
                    .splice(index..index, [first.clone(), second.clone()]);
                let program = doc.to_program_spec().unwrap();
                let DerivedSemanticsSpec::Scalar {
                    expr: ScalarExprSpec::CountRelated { relation, .. },
                } = &program.derived[0].semantics
                else {
                    panic!("expected a count");
                };
                prop_assert_eq!(relation, target);
                for (name, alias, source) in [
                    ("selected", alias, source),
                    (REAL, MEMBER, "us:policies/e1#relation.real_roster"),
                ] {
                    let filter = program.relations.iter().find(|r| r.name == name).unwrap();
                    let body = filter.derivation.as_ref().unwrap();
                    prop_assert_eq!(body.member_relation.as_deref(), Some(alias));
                    prop_assert_eq!(body.source_relation.as_deref(), Some(source));
                }
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn duplicate_data_relations_must_agree_on_slot_kinds_in_either_order() {
    let mut root: RulesDocument = serde_yaml::from_str(E1).unwrap();
    let mut roster = root.rules.remove(0);
    roster.name = "roster".into();
    root.rules[0].versions[0].formula = Some("len(roster)".into());
    let mut reversed = roster.clone();
    reversed.data_relation.as_mut().unwrap().arguments.reverse();

    let check = |copies: usize| {
        for (first, second) in [(&roster, &reversed), (&reversed, &roster)] {
            let mut doc = root.clone();
            doc.rules.extend(std::iter::repeat_n(first.clone(), copies));
            let program = doc.to_program_spec().expect("matching declarations merge");
            let kinds = &first.data_relation.as_ref().unwrap().arguments;
            prop_assert_eq!(&program.relations[0].slot_entities, kinds);

            doc.rules.push(second.clone());
            let error = doc.to_program_spec().unwrap_err();
            let RuleSpecError::RelationSlotEntitiesConflict {
                name,
                existing,
                new,
            } = error
            else {
                panic!("expected conflicting slot kinds, got {error}");
            };
            prop_assert_eq!(name, "roster");
            prop_assert_eq!(&existing, kinds);
            prop_assert_eq!(&new, &second.data_relation.as_ref().unwrap().arguments);
        }
        Ok(())
    };
    check(1).unwrap();
    runner(8, 11).run(&(1usize..=5), check).unwrap();
}

#[test]
fn only_the_retained_derivation_can_default_traversal_slots() {
    let mut root: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
    root.rules[0].data_relation.as_mut().unwrap().arguments[1] = "Person".into();
    root.rules[1].versions[0].formula = Some("true".into());
    let filter = root.rules[1].derived_relation.as_mut().unwrap();
    filter.slot_entities[1] = "Person".into();
    let defaulted = root.rules[1].clone();
    let check = |copies: usize| {
        for (current, related) in [(0, 1), (1, 0)] {
            let mut doc = root.clone();
            let filter = doc.rules[1].derived_relation.as_mut().unwrap();
            filter.current_slot = Some(current);
            filter.related_slot = Some(related);
            doc.rules
                .extend(std::iter::repeat_n(defaulted.clone(), copies));
            let program = doc.to_program_spec().unwrap();
            prop_assert_eq!(
                count_traversal(&program.derived[0].semantics),
                ("selected", current, related)
            );

            doc.rules.swap(1, root.rules.len());
            prop_assert!(
                matches!(
                    doc.to_program_spec(),
                    Err(RuleSpecError::AmbiguousDerivedRelationSlots { .. })
                ),
                "a retained same-kind filter must specify both slots"
            );
        }
        Ok(())
    };
    check(1).unwrap();
    runner(8, 12).run(&(1usize..=5), check).unwrap();
}

#[test]
fn only_the_retained_derivation_resolves_its_body() {
    let mut root: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
    for module in [E1_TARGET, E1B_TARGET] {
        let mut extra = rules_from(E1B, module).remove(0);
        extra.name = "extra".into();
        root.rules.push(extra);
        root.module_imports.push((None, vec![module.into()]));
    }
    let check = |copies: usize| {
        for site in ["source", "path", "predicate"] {
            let mut doc = root.clone();
            let mut duplicate = doc.rules[1].clone();
            let filter = duplicate.derived_relation.as_mut().unwrap();
            match site {
                "source" => filter.source_relation = Some("extra".into()),
                "path" => {
                    filter.source_relation = None;
                    filter.member_relation = None;
                    filter.entity = None;
                    filter.current_slot = Some(1);
                    filter.related_slot = Some(0);
                    filter.source_path = Some(vec![RelationPathStepSpec {
                        relation: "extra".into(),
                        from_slot: 1,
                        to_slot: 0,
                    }]);
                }
                _ => duplicate.versions[0].formula = Some("extra".into()),
            }
            doc.rules.extend(std::iter::repeat_n(duplicate, copies));
            let artifact = compile_document(&doc).unwrap();
            let selected = artifact
                .program
                .relations
                .iter()
                .find(|r| r.name == "selected")
                .unwrap();
            let body = selected.derivation.as_ref().unwrap();
            prop_assert_eq!(body.source_relation.as_deref(), Some("roster"));

            doc.rules.swap(1, root.rules.len());
            let error = doc.to_program_spec().unwrap_err().to_string();
            prop_assert!(
                error.contains("[ambiguous_relation_reference] `selected` reads relation `extra`"),
                "{}",
                error
            );
        }
        Ok(())
    };
    check(1).unwrap();
    runner(8, 9).run(&(1usize..=5), check).unwrap();

    // A discarded body still declares a schema.
    let mut duplicate = root.rules[1].clone();
    let filter = duplicate.derived_relation.as_mut().unwrap();
    filter.source_relation = Some("extra".into());
    filter.slot_entities.reverse();
    root.rules.push(duplicate);
    assert!(matches!(
        root.to_program_spec(),
        Err(RuleSpecError::RelationSlotEntitiesConflict { .. })
    ));
    root.rules
        .last_mut()
        .unwrap()
        .derived_relation
        .as_mut()
        .unwrap()
        .arity = Some(3);
    assert!(matches!(
        root.to_program_spec(),
        Err(RuleSpecError::RelationArityConflict { .. })
    ));
}

#[test]
fn competing_member_aliases_are_ambiguous_only_on_use() {
    runner(12, 3)
        .run(&(1usize..=5), |depth| {
            for imported in [false, true] {
                let mut doc: RulesDocument = serde_yaml::from_str(FILTERED).unwrap();
                let mut owner = None;
                if imported {
                    for i in 0..depth {
                        let next = format!("us:policies/filter{i}");
                        doc.module_imports.push((owner, vec![next.clone()]));
                        owner = Some(next);
                    }
                    doc.rules[0].origin_target = owner.clone();
                    doc.rules[1].origin_target = owner.clone();
                }
                let mut second = doc.rules[1].clone();
                second.name = "second".into();
                second.versions[0].formula = Some("false".into());
                doc.rules.push(second);
                let target = |name: &str| {
                    owner
                        .as_ref()
                        .map_or_else(|| name.to_owned(), |m| format!("{m}#relation.{name}"))
                };
                for _ in 0..2 {
                    let error = doc.to_program_spec().unwrap_err().to_string();
                    prop_assert!(error.contains("[ambiguous_relation_reference]"));
                    prop_assert!(
                        error.contains(&target("selected")) && error.contains(&target("second"))
                    );
                    let mut unused = doc.clone();
                    unused.rules[2].versions[0].formula = Some("len(second)".into());
                    compile_document(&unused).unwrap();
                    if imported {
                        // Moving just one alias into the reader makes it win.
                        let mut local = doc.clone();
                        local.rules[1].origin_target = None;
                        let artifact = compile_document(&local).unwrap();
                        let count = if doc.rules[1].name == "selected" {
                            2
                        } else {
                            0
                        };
                        assert_counts(
                            &artifact,
                            members(&target("roster"), 2),
                            &[("selected_size", count)],
                        );
                    }
                    doc.rules.swap(1, 3);
                }
            }
            Ok(())
        })
        .unwrap();
}

// Generated graphs exercise both loader surfaces and all three executors.
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompiledProgram, DenseOutputValue, DenseRelationBatchSpec,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

#[derive(Clone, Copy, Debug)]
enum Form {
    Len,
    SumOfLocalRule,
}

#[derive(Clone, Debug)]
struct GeneratedModule {
    imports: Vec<usize>,
    declares: bool,
    reads: Option<Form>,
}

#[derive(Clone, Debug)]
struct Graph {
    modules: Vec<GeneratedModule>, // The last module is the root.
    composition: bool,
}

fn graph() -> impl Strategy<Value = Graph> {
    let module = || {
        (
            any::<u8>(),
            any::<bool>(),
            proptest::option::of(prop_oneof![Just(Form::Len), Just(Form::SumOfLocalRule)]),
        )
    };
    (2usize..=5)
        .prop_flat_map(move |count| {
            (
                proptest::collection::vec(module(), count),
                module(),
                any::<bool>(),
            )
        })
        .prop_map(|(mut nodes, root, composition)| {
            let last = nodes.len();
            nodes.push(root);
            let modules = nodes
                .into_iter()
                .enumerate()
                .map(|(i, (mask, declares, reads))| {
                    let mut imports = (0..i).filter(|j| mask & (1 << j) != 0).collect::<Vec<_>>();
                    if i == last && imports.is_empty() {
                        imports.push(last - 1);
                    }
                    GeneratedModule {
                        imports,
                        declares,
                        reads,
                    }
                })
                .collect();
            Graph {
                modules,
                composition,
            }
        })
}

impl Graph {
    fn root(&self) -> usize {
        self.modules.len() - 1
    }

    fn suffix(&self, i: usize) -> String {
        if i == self.root() {
            "root".into()
        } else {
            format!("g{i}")
        }
    }

    fn target(&self, i: usize) -> String {
        format!("us:policies/{}", self.suffix(i))
    }

    fn id(&self, i: usize, name: &str) -> String {
        if i == self.root() && self.composition {
            name.strip_prefix("relation.").unwrap_or(name).into()
        } else {
            format!("{}#{name}", self.target(i))
        }
    }

    // Imports always point to lower indices, so one reverse sweep suffices.
    fn reachable(&self, i: usize) -> BTreeSet<usize> {
        let mut nodes = BTreeSet::from([i]);
        for j in (0..=i).rev() {
            if nodes.contains(&j) {
                nodes.extend(self.modules[j].imports.iter().copied());
            }
        }
        nodes
    }

    fn text(&self, node: usize) -> String {
        let module = &self.modules[node];
        let suffix = self.suffix(node);
        let mut text = String::from("format: rulespec/v1\n");
        if node == self.root() && self.composition {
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

fn compile_graph(graph: &Graph) -> Result<Artifact, CompileError> {
    let root = graph.root();
    let modules = (0..=root)
        .map(|i| (graph.target(i), graph.text(i)))
        .collect::<Vec<_>>();
    let borrowed = modules
        .iter()
        .map(|(target, text)| (target.as_str(), text.as_str()))
        .collect::<Vec<_>>();
    if graph.composition {
        Checkout::new(&borrowed[..root]).compile(borrowed[root].1)
    } else {
        compile(&borrowed, borrowed[root].0)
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

fn check_graph(graph: &Graph) -> Result<&'static str, TestCaseError> {
    let nodes = graph.reachable(graph.root());
    let mut declarations = BTreeMap::new();
    let mut counts = BTreeMap::new();
    for &i in &nodes {
        if graph.modules[i].declares {
            let name = graph.id(i, "relation.member_of_household");
            counts.insert(name.clone(), if i == graph.root() { 10 } else { i + 1 });
            declarations.insert(i, name);
        }
    }

    let compiled = compile_graph(graph);
    let mut expected = BTreeMap::new();
    let mut refusal = None;
    for &i in &nodes {
        let module = &graph.modules[i];
        if module.reads.is_none() {
            continue;
        }
        let reader = graph.id(i, &format!("size_{}", graph.suffix(i)));
        let reachable = graph.reachable(i);
        let mut visible = declarations
            .iter()
            .filter(|(j, _)| {
                if module.declares {
                    **j == i
                } else {
                    reachable.contains(*j)
                }
            })
            .map(|(_, id)| id)
            .collect::<Vec<_>>();
        if let [only] = visible.as_slice() {
            expected.insert(reader, counts[*only] as i64);
            continue;
        }

        let message = compiled.as_ref().unwrap_err().to_string();
        if declarations.is_empty() {
            refusal = Some("undeclared");
            let id = format!("`{reader}`");
            prop_assert!(
                message
                    .lines()
                    .any(|line| line.contains("[untyped_relation]")
                        && line.contains(&id)
                        && line.contains("`member_of_household`")),
                "{}",
                message
            );
            continue;
        }
        let (code, label) = if visible.is_empty() {
            refusal.get_or_insert("not imported");
            visible.extend(declarations.values());
            ("relation_not_imported", "The program declares")
        } else {
            refusal = Some("ambiguous");
            ("ambiguous_relation_reference", "Matching relations are")
        };
        visible.sort();
        let targets = visible
            .iter()
            .map(|id| format!("`{id}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let prefix = format!("[{code}] `{reader}` reads relation `member_of_household`");
        let list = format!("{label} {targets}.");
        prop_assert!(
            message
                .lines()
                .any(|line| line.contains(&prefix) && line.contains(&list)),
            "{}",
            message
        );
    }
    if let Some(outcome) = refusal {
        return Ok(outcome);
    }
    let artifact = compiled.map_err(|e| TestCaseError::fail(e.to_string()))?;
    let actual = relation_names(&artifact)
        .into_iter()
        .collect::<BTreeSet<_>>();
    prop_assert_eq!(
        actual,
        counts.keys().map(String::as_str).collect::<BTreeSet<_>>()
    );
    if expected.is_empty() {
        return Ok("nothing read");
    }

    let tuples = counts
        .iter()
        .flat_map(|(id, n)| members(id, *n))
        .collect::<Vec<_>>();
    let data = dataset(tuples);
    let outputs = expected.keys().map(String::as_str).collect::<Vec<_>>();
    for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
        let values = run(&artifact, mode.clone(), &data, "household-1", &outputs);
        prop_assert_eq!(&values, &expected, "{:?}", mode);
    }

    // Dense reads each relation by the key it compiled, so its batch is
    // keyed by the declarations' legal ids too.
    let dense = DenseCompiledProgram::from_artifact(&artifact, Some("Household"))
        .map_err(|error| TestCaseError::fail(format!("dense compile: {error}")))?;
    let mut batch_relations = HashMap::new();
    for schema in dense.relations() {
        let count = counts[&schema.key.name];
        batch_relations
            .entry(schema.key.clone())
            .or_insert_with(|| DenseRelationBatchSpec {
                offsets: vec![0, count],
                related_row_count: Some(count),
                ..Default::default()
            });
    }
    let names = expected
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
    for (output, name) in expected.keys().zip(&names) {
        prop_assert_eq!(
            dense_integer(&result.outputs[name]),
            expected[output],
            "dense {}",
            output
        );
    }
    Ok("reads")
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

#[test]
fn generated_module_graphs_read_the_declaration_in_scope() {
    let outcomes = std::cell::RefCell::new(BTreeMap::<&str, usize>::new());
    runner(256, 226)
        .run(&graph(), |graph| {
            let outcome = check_graph(&graph)?;
            *outcomes.borrow_mut().entry(outcome).or_default() += 1;
            Ok(())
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
