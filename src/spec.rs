use std::collections::BTreeMap;
use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::{
    ComparisonOp, DType, DataSet, Derived, DerivedSemantics, DerivedVersion, Extreme,
    IndexedParameter, InputRecord, Interval, JudgmentExpr, JudgmentOutcome, OverPeriodsKind,
    ParameterVersion, Period, PeriodKind, Program, RelatedValueRef, RelationDerivation,
    RelationPathStep, RelationRecord, RelationSchema, Rounding, RoundingMode, ScalarExpr,
    ScalarValue, Term, UnitDef, UnitKind,
};

#[derive(Debug, Error)]
pub enum SpecError {
    #[error("invalid selected-year input: {0}")]
    SelectedYearInput(String),
    #[error("input declaration `{input}`: {message}")]
    InputDeclaration { input: String, message: String },
    #[error(
        "relation_path_source_conflict: a derived relation must declare exactly one of source_relation or source_path"
    )]
    RelationPathSourceConflict,
    #[error("relation_path_empty: a source_path must contain at least one step")]
    RelationPathEmpty,
    #[error(
        "relation_path_forbidden_field: a path-sourced derived relation cannot declare {field}"
    )]
    RelationPathForbiddenField { field: &'static str },
    #[error("only_related requires a Boolean input reference")]
    InvalidOnlyRelatedValue,
    #[error("only_related requires distinct binary relation slots 0 and 1")]
    InvalidOnlyRelatedSlots,
    #[error(transparent)]
    InvalidModuleMetadata(Box<crate::rulespec::RuleSpecError>),
    #[error(transparent)]
    NamespaceCollision(#[from] crate::model::NamespaceCollisionError),
    #[error("invalid decimal literal `{literal}`")]
    InvalidDecimal { literal: String },
    #[error("{location} declares non-canonical corpus_citation_path `{value}`")]
    InvalidCorpusCitationPath { location: String, value: String },
    #[error(
        "{location} declares source_sha256 `{value}`, which is not a 64-character hexadecimal SHA-256 digest"
    )]
    InvalidSourceSha256 { location: String, value: String },
    #[error("{location} declares non-canonical public rule id `{value}`")]
    InvalidPublicRuleId { location: String, value: String },
    #[error("{kind}s {names} share the public id `{id}`; give each its own id")]
    DuplicatePublicId {
        kind: &'static str,
        id: String,
        names: String,
    },
    /// A parameter whose cells a lookup or direct query cannot read as
    /// declared. Compiled RuleSpec never has one; raw IR or an artifact that
    /// skipped the compiler can.
    #[error("[parameter_key_shape] parameter `{parameter}` {problem}")]
    ParameterKeyShape { parameter: String, problem: String },
    /// A parameter and a derived rule share a name or public id.
    #[error(
        "[parameter_derived_collision] `{reference}` names parameter `{parameter}` and derived rule `{derived}`. Give them distinct names and public ids"
    )]
    ParameterDerivedCollision {
        reference: String,
        parameter: String,
        derived: String,
    },
    #[error(
        "dataset input `{reference}` must use an absolute legal RuleSpec reference that resolves to an input slot in the compiled program; use a request name from the input catalog"
    )]
    InvalidDatasetInputReference { reference: String },
    #[error(
        "dataset input `{reference}` names derived rule `{rule}`, which the engine computes; supply the rule's inputs or, for a scalar rule, use request pins (\"pins\": [{{\"rule\": \"{rule}\", \"value\": ...}}])"
    )]
    DerivedRuleDatasetInput { reference: String, rule: String },
    #[error(
        "dataset input `{reference}` names parameter `{parameter}`; parameters are law values, not dataset inputs; change the program parameter instead"
    )]
    ParameterDatasetInput {
        reference: String,
        parameter: String,
    },
    #[error(
        "dataset relation `{reference}` must use an absolute legal RuleSpec reference that resolves to a declared relation in the compiled program"
    )]
    InvalidDatasetRelationReference { reference: String },
    #[error(
        "supplied_tuples_for_derived_relation: dataset relation `{relation}` is derived by the program; supply its source tuples instead"
    )]
    SuppliedTuplesForDerivedRelation { relation: String },
    #[error(
        "lenient_binding_with_relation_roles: a program using relation atoms or exists requires strict relation binding"
    )]
    LenientBindingWithRelationRoles,
    #[error("relation `{relation}` declares {slot_count} slot entity kinds, but has arity {arity}")]
    InvalidRelationSlotEntityCount {
        relation: String,
        arity: usize,
        slot_count: usize,
    },
    #[error(
        "dataset relation `{relation}` has arity {arity}, but a tuple lists {found} entity ids"
    )]
    RelationTupleArity {
        relation: String,
        arity: usize,
        found: usize,
    },
    #[error("strict dataset relation entity validation failed:\n{0}")]
    StrictDatasetBindingDiagnostics(DatasetBindingDiagnosticReport),
    #[error(
        "derived rule `{derived}` declares `rounding: {mode}` but its unit {unit} is not a declared currency unit; output rounding only applies to Currency units (with minor_units)"
    )]
    RoundingOnNonCurrencyUnit {
        derived: String,
        mode: String,
        unit: String,
    },
    #[error(
        "rule `{rule}` has an effective_to date {effective_to} before effective_from {effective_from}"
    )]
    InvalidEffectiveRange {
        rule: String,
        effective_from: NaiveDate,
        effective_to: NaiveDate,
    },
    /// `max()` or `min()` with no operand, which has no value. A
    /// `model::Program` built directly in Rust skips this check; explain, fast
    /// and dense then each fail with a type mismatch carrying this text.
    #[error("{function}() requires at least one operand")]
    EmptyExtremum { function: &'static str },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProgramSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_year_inputs: Vec<crate::selected_year::SelectedYearInput>,
    /// Module-level metadata (source pinning, encoding provenance,
    /// validation status, interpretations) carried through RuleSpec lowering for tooling and
    /// artifact pass-through. Load/compile boundaries validate it; execution
    /// semantics do not depend on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<crate::rulespec::ModuleMetadata>,
    #[serde(default)]
    pub units: Vec<UnitSpec>,
    #[serde(default)]
    pub relations: Vec<RelationSpec>,
    #[serde(default)]
    pub parameters: Vec<IndexedParameterSpec>,
    #[serde(default)]
    pub derived: Vec<DerivedSpec>,
    /// What the program's modules declare about their inputs, sorted by
    /// `input`: today, which inputs are elections. Carried for the artifact
    /// interface (`docs/artifact-format.md`); execution never reads it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_declarations: Vec<InputDeclarationSpec>,
}

/// A module's declaration about one input it reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InputDeclarationSpec {
    /// The declaring module's request name for the input:
    /// `<module>#input.<slot>`, or the bare slot for an originless
    /// composition root.
    pub input: String,
    pub election: InputElection,
}

/// A choice the law gives a named actor: the input records which way the
/// actor chose. The engine evaluates the value it is given and never
/// defaults one; choosing among values belongs to the simulation layer. An
/// input without an election is a fact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InputElection {
    /// The entity kind that makes the choice, an UpperCamelCase label. The
    /// program need not evaluate on it.
    pub actor: String,
    /// The corpus citation path of the provision that gives the choice.
    pub provision: String,
}

impl InputElection {
    /// Why the election is malformed, or `None`.
    pub(crate) fn shape_error(&self) -> Option<String> {
        if !crate::rulespec::is_relation_entity_kind_label(&self.actor) {
            return Some(format!(
                "election actor `{}` is not an UpperCamelCase entity kind",
                self.actor
            ));
        }
        if !crate::rulespec::is_canonical_corpus_citation_path(&self.provision) {
            return Some(format!(
                "election provision `{}` is not a canonical corpus citation path",
                self.provision
            ));
        }
        None
    }
}

impl ProgramSpec {
    /// Validate provenance carried by compiled IR, including artifacts loaded
    /// directly without passing through RuleSpec lowering.
    pub fn validate_provenance(&self) -> Result<(), SpecError> {
        if let Some(verification) = self
            .module
            .as_ref()
            .and_then(|module| module.source_verification.as_ref())
        {
            validate_citation_path(
                "program.module.source_verification",
                &verification.corpus_citation_path,
            )?;
            if let Some(digest) = verification.source_sha256.as_deref()
                && (digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
            {
                return Err(SpecError::InvalidSourceSha256 {
                    location: "program.module.source_verification".to_string(),
                    value: digest.to_string(),
                });
            }
        }
        if let Some(module) = &self.module {
            // The compiled IR preserves root metadata but no longer records
            // each document's rules. Validate entry shape here; local affects
            // resolution belongs to RuleSpec loading before imports merge.
            module
                .validate("program.module")
                .map_err(|error| SpecError::InvalidModuleMetadata(Box::new(error)))?;
        }
        for parameter in &self.parameters {
            if let Some(id) = parameter.id.as_deref() {
                validate_public_rule_id(
                    &format!("parameter `{}`", parameter.name),
                    id,
                    &parameter.name,
                )?;
            }
            if let Some(citation_path) = parameter.corpus_citation_path.as_deref() {
                validate_citation_path(&format!("parameter `{}`", parameter.name), citation_path)?;
            }
        }
        for derived in &self.derived {
            if let Some(id) = derived.id.as_deref() {
                validate_public_rule_id(&format!("derived `{}`", derived.name), id, &derived.name)?;
            }
            if let Some(citation_path) = derived.corpus_citation_path.as_deref() {
                validate_citation_path(&format!("derived `{}`", derived.name), citation_path)?;
            }
        }
        Ok(())
    }

    /// Validate every declared `rounding:` against its rule's unit, without
    /// building the full runtime [`Program`]. A rule that declares rounding on a
    /// non-currency (or undeclared) unit is rejected. Called at compile time
    /// (`CompiledProgramArtifact::compile`) so a malformed artifact never ships;
    /// `to_program` performs the same check while resolving `minor_units`, so
    /// the execution path is guarded too.
    pub fn validate_rounding(&self) -> Result<(), SpecError> {
        // A lightweight units view; the full `to_program` also does this, but
        // this stays cheap and independent of relation/derived-graph checks.
        let mut program = Program::default();
        for unit in &self.units {
            program.add_unit(unit.to_model())?;
        }
        for derived in &self.derived {
            derived.resolve_rounding(&program)?;
        }
        Ok(())
    }

    /// Reject a version whose inclusive upper bound precedes its lower bound.
    /// Called at both compile and artifact-load boundaries so malformed dated
    /// rules fail before any execution path can see them.
    pub fn validate_effective_ranges(&self) -> Result<(), SpecError> {
        for parameter in &self.parameters {
            validate_effective_ranges(
                &parameter.name,
                parameter
                    .versions
                    .iter()
                    .map(|version| (version.effective_from, version.effective_to)),
            )?;
        }
        for derived in &self.derived {
            validate_effective_ranges(
                &derived.name,
                derived
                    .versions
                    .iter()
                    .map(|version| (version.effective_from, version.effective_to)),
            )?;
        }
        Ok(())
    }

    pub fn to_program(&self) -> Result<Program, SpecError> {
        crate::selected_year::validate(self)?;
        let mut program = Program::default();
        program.selected_year_inputs = self
            .selected_year_inputs
            .iter()
            .map(|input| (input.id.clone(), input.clone()))
            .collect();

        for unit in &self.units {
            program.add_unit(unit.to_model())?;
        }

        for relation in &self.relations {
            program.add_relation_schema(relation.to_model()?)?;
        }

        for parameter in &self.parameters {
            program.add_parameter(parameter.to_model()?)?;
        }

        // Units are already in `program`, so a derived rule's `rounding:` mode
        // can be resolved against its currency unit here. A rule that declares
        // rounding on a non-currency (or undeclared) unit is rejected — this is
        // the compile-time validation the contract requires, enforced on every
        // `to_program` so a malformed artifact cannot execute either.
        for derived in &self.derived {
            let mut model = derived.to_model()?;
            model.rounding = derived.resolve_rounding(&program)?;
            program.add_derived(model)?;
        }

        // References resolve by public id, so an id two rules share would
        // resolve to whichever the program's hash map yields first.
        reject_duplicate_public_ids(
            "parameter",
            self.parameters
                .iter()
                .map(|parameter| (parameter.id.as_deref(), parameter.name.as_str())),
        )?;
        reject_duplicate_public_ids(
            "derived rule",
            self.derived
                .iter()
                .map(|derived| (derived.id.as_deref(), derived.name.as_str())),
        )?;
        reject_parameter_derived_collisions(&self.parameters, &self.derived)?;
        reject_malformed_parameter_keys(&self.parameters)?;

        if !program.selected_year_inputs.is_empty() {
            let catalog = program.input_catalog();
            for input in program.selected_year_inputs.values() {
                if catalog
                    .get(&input.slot)
                    .is_none_or(|names| names.as_slice() != [input.id.as_str()])
                {
                    return Err(SpecError::SelectedYearInput(format!(
                        "{} shares a runtime slot across module identities",
                        input.id
                    )));
                }
            }
        }
        Ok(program)
    }
}

fn validate_public_rule_id(
    location: &str,
    value: &str,
    expected_name: &str,
) -> Result<(), SpecError> {
    let valid = value.split_once('#').is_some_and(|(target, fragment)| {
        fragment == expected_name
            && !fragment.is_empty()
            && !fragment.chars().any(char::is_whitespace)
            && crate::rulespec::validate_module_target(target).is_ok()
    });
    if !valid {
        return Err(SpecError::InvalidPublicRuleId {
            location: location.to_string(),
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_citation_path(location: &str, value: &str) -> Result<(), SpecError> {
    if !crate::rulespec::is_canonical_corpus_citation_path(value) {
        return Err(SpecError::InvalidCorpusCitationPath {
            location: location.to_string(),
            value: value.to_string(),
        });
    }
    Ok(())
}

fn reject_duplicate_public_ids<'a>(
    kind: &'static str,
    rules: impl Iterator<Item = (Option<&'a str>, &'a str)>,
) -> Result<(), SpecError> {
    let mut names_by_id = BTreeMap::<&str, Vec<&str>>::new();
    for (id, name) in rules {
        if let Some(id) = id {
            names_by_id.entry(id).or_default().push(name);
        }
    }
    match names_by_id.into_iter().find(|(_, names)| names.len() > 1) {
        Some((id, mut names)) => {
            names.sort_unstable();
            Err(SpecError::DuplicatePublicId {
                kind,
                id: id.to_string(),
                names: names
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
            })
        }
        None => Ok(()),
    }
}

/// Keep the two sets of names and public ids disjoint. A query reference
/// that resolves to both would select the derived rule first. Check names
/// even when a public id hides the bare name from queries, as RuleSpec
/// checks declaration names before lowering (`declaration_name_clash`).
fn reject_parameter_derived_collisions(
    parameters: &[IndexedParameterSpec],
    derived: &[DerivedSpec],
) -> Result<(), SpecError> {
    let mut rules_by_reference = BTreeMap::<&str, &str>::new();
    for rule in derived {
        for reference in std::iter::once(rule.name.as_str()).chain(rule.id.as_deref()) {
            rules_by_reference
                .entry(reference)
                .or_insert(rule.name.as_str());
        }
    }
    let collision = parameters
        .iter()
        .flat_map(|parameter| {
            std::iter::once(parameter.name.as_str())
                .chain(parameter.id.as_deref())
                .filter_map(|reference| {
                    rules_by_reference
                        .get(reference)
                        .map(|rule| (reference, parameter.name.as_str(), *rule))
                })
        })
        .min();
    match collision {
        Some((reference, parameter, derived)) => Err(SpecError::ParameterDerivedCollision {
            reference: reference.to_string(),
            parameter: parameter.to_string(),
            derived: derived.to_string(),
        }),
        None => Ok(()),
    }
}

/// Refuse a parameter whose cells do not have the shape lookups and direct
/// queries rely on: at least one version, at least one value in each
/// version, and, for a parameter without `indexed_by`, exactly key 0 in each
/// version. A direct query reads a non-indexed parameter's key 0, so another
/// key would be ignored without an error. Compiled RuleSpec always has this
/// shape; raw IR and artifacts can skip the compiler, so loading checks it.
fn reject_malformed_parameter_keys(parameters: &[IndexedParameterSpec]) -> Result<(), SpecError> {
    for parameter in parameters {
        let problem = if parameter.versions.is_empty() {
            Some("declares no version, so every read of it fails".to_string())
        } else if let Some(version) = parameter
            .versions
            .iter()
            .find(|version| version.values.is_empty())
        {
            Some(format!(
                "has no value in its version effective from {}, so every read in that version fails",
                version.effective_from
            ))
        } else if parameter.indexed_by.is_none() {
            parameter
                .versions
                .iter()
                .find(|version| !version.values.keys().eq([0].iter()))
                .map(|version| {
                    let keys = version
                        .values
                        .keys()
                        .map(i64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "declares no `indexed_by` but holds keys {keys} in its version effective from {}; a parameter without `indexed_by` holds one value per version, under key 0. Declare `indexed_by` for a table, or keep only key 0",
                        version.effective_from
                    )
                })
        } else {
            None
        };
        if let Some(problem) = problem {
            return Err(SpecError::ParameterKeyShape {
                parameter: parameter.name.clone(),
                problem,
            });
        }
    }
    Ok(())
}

/// Options for binding a wire [`DatasetSpec`] to a compiled [`Program`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatasetBindingOptions {
    /// Reject relation tuple entity-kind mismatches (enabled by default).
    pub strict_relation_entities: bool,
}

impl Default for DatasetBindingOptions {
    fn default() -> Self {
        Self::strict()
    }
}

impl DatasetBindingOptions {
    /// Accept mismatched tuples unchanged and return their diagnostics.
    pub const fn lenient() -> Self {
        Self {
            strict_relation_entities: false,
        }
    }

    pub const fn strict() -> Self {
        Self {
            strict_relation_entities: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatasetBindingDiagnosticCode {
    RelationSlotEntityMismatch,
}

impl DatasetBindingDiagnosticCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RelationSlotEntityMismatch => "relation_slot_entity_mismatch",
        }
    }
}

/// A relation tuple position whose concrete ID has a known, different kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatasetBindingDiagnostic {
    pub code: DatasetBindingDiagnosticCode,
    pub relation: String,
    pub slot: usize,
    pub entity_id: String,
    pub expected_entity: String,
    pub actual_entity: String,
}

impl std::fmt::Display for DatasetBindingDiagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "dataset relation `{}` tuple slot {} contains entity id `{}`, expected `{}` but found `{}` from the dataset input records or the queries; reorder the tuple to match the program's relation slots and supply the corresponding entity kinds",
            self.relation, self.slot, self.entity_id, self.expected_entity, self.actual_entity
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatasetBindingDiagnosticReport {
    pub diagnostics: Vec<DatasetBindingDiagnostic>,
}

impl std::fmt::Display for DatasetBindingDiagnosticReport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 {
                formatter.write_str("\n")?;
            }
            write!(formatter, "{diagnostic}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct DatasetBindingOutcome {
    pub dataset: DataSet,
    pub diagnostics: Vec<DatasetBindingDiagnostic>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DatasetSpec {
    #[serde(default)]
    pub inputs: Vec<InputRecordSpec>,
    #[serde(default)]
    pub relations: Vec<RelationRecordSpec>,
}

impl DatasetSpec {
    pub fn to_dataset(&self) -> Result<DataSet, SpecError> {
        Ok(DataSet {
            inputs: self
                .inputs
                .iter()
                .map(InputRecordSpec::to_model)
                .collect::<Result<Vec<InputRecord>, SpecError>>()?,
            relations: self
                .relations
                .iter()
                .map(RelationRecordSpec::to_model)
                .collect::<Result<Vec<RelationRecord>, SpecError>>()?,
        })
    }

    pub fn to_dataset_for_program(&self, program: &Program) -> Result<DataSet, SpecError> {
        let outcome =
            self.to_dataset_for_program_with_options(program, DatasetBindingOptions::default())?;
        emit_dataset_binding_diagnostics(&outcome.diagnostics);
        Ok(outcome.dataset)
    }

    pub fn to_dataset_for_program_with_options(
        &self,
        program: &Program,
        options: DatasetBindingOptions,
    ) -> Result<DatasetBindingOutcome, SpecError> {
        self.to_dataset_for_queries_with_options(program, &[], options)
    }

    /// Bind for a request whose queries evaluate the given `(entity_id,
    /// entity)` pairs. A query evaluates each output rule on its entity id, so
    /// that id has the rule's entity kind: this is kind evidence even for an
    /// id no input record labels, such as a household that has members but
    /// no household-level inputs.
    pub fn to_dataset_for_queries(
        &self,
        program: &Program,
        query_entities: &[(String, String)],
    ) -> Result<DataSet, SpecError> {
        let outcome = self.to_dataset_for_queries_with_options(
            program,
            query_entities,
            DatasetBindingOptions::default(),
        )?;
        emit_dataset_binding_diagnostics(&outcome.diagnostics);
        Ok(outcome.dataset)
    }

    pub fn to_dataset_for_queries_with_options(
        &self,
        program: &Program,
        query_entities: &[(String, String)],
        options: DatasetBindingOptions,
    ) -> Result<DatasetBindingOutcome, SpecError> {
        if !options.strict_relation_entities && program.uses_relation_atoms() {
            return Err(SpecError::LenientBindingWithRelationRoles);
        }
        let input_catalog = program.input_catalog();
        let inputs = self
            .inputs
            .iter()
            .map(|input| input.to_model_for_program(program, &input_catalog))
            .collect::<Result<Vec<InputRecord>, SpecError>>()?;
        let relations = self
            .relations
            .iter()
            .map(|relation| relation.to_model_for_program(program))
            .collect::<Result<Vec<RelationRecord>, SpecError>>()?;
        if program.uses_relation_roles() {
            if let Some(record) = relations.iter().find(|record| {
                program
                    .relations
                    .get(&record.name)
                    .is_some_and(|schema| schema.derivation.is_some())
            }) {
                return Err(SpecError::SuppliedTuplesForDerivedRelation {
                    relation: record.name.clone(),
                });
            }
        }
        let diagnostics =
            relation_slot_entity_diagnostics(program, &inputs, query_entities, &relations);
        if options.strict_relation_entities && !diagnostics.is_empty() {
            return Err(SpecError::StrictDatasetBindingDiagnostics(
                DatasetBindingDiagnosticReport { diagnostics },
            ));
        }
        Ok(DatasetBindingOutcome {
            dataset: DataSet { inputs, relations },
            diagnostics,
        })
    }
}

pub(crate) fn emit_dataset_binding_diagnostics(diagnostics: &[DatasetBindingDiagnostic]) {
    for diagnostic in diagnostics {
        eprintln!("warning[{}]: {diagnostic}", diagnostic.code.as_str());
    }
}

fn relation_slot_entity_diagnostics(
    program: &Program,
    inputs: &[InputRecord],
    query_entities: &[(String, String)],
    relations: &[RelationRecord],
) -> Vec<DatasetBindingDiagnostic> {
    // Program schemas say what each slot expects, but program metadata cannot
    // assign opaque runtime IDs to kinds. Two binding-time authorities can:
    // input records carry both `entity_id` and `entity`, and each query
    // evaluates its output rules' entity on its `entity_id`. A filtered
    // entity (a derived relation's `entity`, e.g. `SnapUnit`) is queried with
    // its source's ids, so its evidence counts as that source kind. If an ID
    // appears under multiple kinds, leave it unknown so validation is
    // independent of input order and cannot report a false mismatch.
    // Resolved once for the program: asking per tuple would follow a chain of
    // derived relations again for every tuple naming one.
    let slot_kinds = crate::relation_typing::EffectiveSlotEntities::new(program);
    let filtered_kinds = crate::relation_typing::filtered_entity_kinds_with(program, &slot_kinds);
    let canonical = |entity: &str| {
        filtered_kinds
            .get(entity)
            .cloned()
            .unwrap_or_else(|| entity.to_string())
    };
    let mut entity_by_id = BTreeMap::<String, Option<String>>::new();
    let evidence = inputs
        .iter()
        .map(|input| (input.entity_id.as_str(), input.entity.as_str()))
        .chain(
            query_entities
                .iter()
                .map(|(entity_id, entity)| (entity_id.as_str(), entity.as_str())),
        );
    for (entity_id, entity) in evidence {
        let entity = canonical(entity);
        entity_by_id
            .entry(entity_id.to_string())
            .and_modify(|known| {
                if known.as_deref() != Some(entity.as_str()) {
                    *known = None;
                }
            })
            .or_insert_with(|| Some(entity));
    }

    let mut diagnostics = Vec::new();
    for record in relations {
        // Executed relations are entity-typed (`relation_typing`), and
        // execution reads each slot by its declared kind, so the declaration
        // is the expected tuple order. An untyped relation no rule executes
        // has no expectation to check.
        let Some(expected_entities) = slot_kinds.get(&record.name) else {
            continue;
        };
        for (slot, entity_id) in record.tuple.iter().enumerate() {
            // A slot declared with a filtered entity holds that entity's
            // source ids, the same canonical kind the evidence uses.
            let Some(expected_entity) = expected_entities.get(slot).map(|entity| canonical(entity))
            else {
                continue;
            };
            let Some(Some(actual_entity)) = entity_by_id.get(entity_id) else {
                continue;
            };
            if *actual_entity != expected_entity {
                diagnostics.push(DatasetBindingDiagnostic {
                    code: DatasetBindingDiagnosticCode::RelationSlotEntityMismatch,
                    relation: record.name.clone(),
                    slot,
                    entity_id: entity_id.clone(),
                    expected_entity: expected_entity.clone(),
                    actual_entity: actual_entity.clone(),
                });
            }
        }
    }
    diagnostics
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UnitSpec {
    pub name: String,
    #[serde(flatten)]
    pub kind: UnitKindSpec,
}

impl UnitSpec {
    fn to_model(&self) -> UnitDef {
        UnitDef {
            name: self.name.clone(),
            kind: self.kind.to_model(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnitKindSpec {
    Currency { minor_units: u8 },
    Count,
    Ratio,
    Duration,
    Custom { label: String },
}

impl UnitKindSpec {
    fn to_model(&self) -> UnitKind {
        match self {
            Self::Currency { minor_units } => UnitKind::Currency {
                minor_units: *minor_units,
            },
            Self::Count => UnitKind::Count,
            Self::Ratio => UnitKind::Ratio,
            Self::Duration => UnitKind::Duration,
            Self::Custom { label } => UnitKind::Custom(label.clone()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RelationSpec {
    pub name: String,
    pub arity: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slot_entities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation: Option<RelationDerivationSpec>,
}

impl RelationSpec {
    fn to_model(&self) -> Result<RelationSchema, SpecError> {
        if !self.slot_entities.is_empty() && self.slot_entities.len() != self.arity {
            return Err(SpecError::InvalidRelationSlotEntityCount {
                relation: self.name.clone(),
                arity: self.arity,
                slot_count: self.slot_entities.len(),
            });
        }
        Ok(RelationSchema {
            name: self.name.clone(),
            arity: self.arity,
            slot_entities: self.slot_entities.clone(),
            derivation: self
                .derivation
                .as_ref()
                .map(RelationDerivationSpec::to_model)
                .transpose()?,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RelationDerivationSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_relation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<Vec<RelationPathStepSpec>>,
    pub current_slot: usize,
    pub related_slot: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_relation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slot_entities: Vec<String>,
    pub predicate: JudgmentExprSpec,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RelationPathStepSpec {
    pub relation: String,
    pub from_slot: usize,
    pub to_slot: usize,
}

impl RelationDerivationSpec {
    pub fn source_relations(&self) -> impl Iterator<Item = &str> {
        self.source_relation.as_deref().into_iter().chain(
            self.source_path
                .iter()
                .flatten()
                .map(|step| step.relation.as_str()),
        )
    }

    fn to_model(&self) -> Result<RelationDerivation, SpecError> {
        if self.source_relation.is_some() == self.source_path.is_some() {
            return Err(SpecError::RelationPathSourceConflict);
        }
        if let Some(path) = &self.source_path {
            if path.is_empty() {
                return Err(SpecError::RelationPathEmpty);
            }
            for (field, value) in [
                ("entity", &self.entity),
                ("member_relation", &self.member_relation),
            ] {
                if value.is_some() {
                    return Err(SpecError::RelationPathForbiddenField { field });
                }
            }
        }
        Ok(RelationDerivation {
            source_relation: self.source_relation.clone(),
            source_path: self.source_path.as_ref().map(|steps| {
                steps
                    .iter()
                    .map(|step| RelationPathStep {
                        relation: step.relation.clone(),
                        from_slot: step.from_slot,
                        to_slot: step.to_slot,
                    })
                    .collect()
            }),
            current_slot: self.current_slot,
            related_slot: self.related_slot,
            entity: self.entity.clone(),
            member_relation: self.member_relation.clone(),
            slot_entities: self.slot_entities.clone(),
            predicate: self.predicate.to_model()?,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct IndexedParameterSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub unit: Option<String>,
    #[serde(default)]
    pub indexed_by: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    /// Corpus provision path of the rule's origin module
    /// (`module.source_verification.corpus_citation_path`), carried per rule
    /// so artifact consumers can join the parameter to its legal source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_citation_path: Option<String>,
    #[serde(default)]
    pub versions: Vec<ParameterVersionSpec>,
}

impl IndexedParameterSpec {
    fn to_model(&self) -> Result<IndexedParameter, SpecError> {
        validate_effective_ranges(
            &self.name,
            self.versions
                .iter()
                .map(|version| (version.effective_from, version.effective_to)),
        )?;
        Ok(IndexedParameter {
            id: self.id.clone(),
            name: self.name.clone(),
            unit: self.unit.clone(),
            indexed_by: self.indexed_by.clone(),
            source: self.source.clone(),
            source_url: self.source_url.clone(),
            corpus_citation_path: self.corpus_citation_path.clone(),
            versions: self
                .versions
                .iter()
                .map(ParameterVersionSpec::to_model)
                .collect::<Result<Vec<ParameterVersion>, SpecError>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ParameterVersionSpec {
    pub effective_from: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    pub values: BTreeMap<i64, ScalarValueSpec>,
}

impl ParameterVersionSpec {
    fn to_model(&self) -> Result<ParameterVersion, SpecError> {
        let mut values = BTreeMap::new();
        for (key, value) in &self.values {
            values.insert(*key, value.to_model()?);
        }
        Ok(ParameterVersion {
            effective_from: self.effective_from,
            effective_to: self.effective_to,
            values,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DerivedSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub entity: String,
    pub dtype: DTypeSpec,
    pub unit: Option<String>,
    // Time granularity of the calculation (Year / Month / Day / Instant).
    // Parsed for RuleSpec authoring and round-trip serialisation; the
    // engine treats the query period as authoritative at runtime.
    #[serde(default)]
    pub period: Option<String>,
    /// Opt-in output-rounding mode. When present AND `unit` is a declared
    /// currency, the rule's output is rounded to the unit's `minor_units` under
    /// this mode in every execution path. Absent means today's behavior (no
    /// rounding). Declaring it on a non-currency unit is a compile error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounding: Option<RoundingModeSpec>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    /// Corpus provision path of the rule's origin module
    /// (`module.source_verification.corpus_citation_path`), carried per rule
    /// so artifact consumers can join the rule to its legal source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_citation_path: Option<String>,
    #[serde(flatten)]
    pub semantics: DerivedSemanticsSpec,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<DerivedVersionSpec>,
}

impl DerivedSpec {
    fn to_model(&self) -> Result<Derived, SpecError> {
        validate_effective_ranges(
            &self.name,
            self.versions
                .iter()
                .map(|version| (version.effective_from, version.effective_to)),
        )?;
        Ok(Derived {
            id: self.id.clone(),
            name: self.name.clone(),
            entity: self.entity.clone(),
            dtype: self.dtype.to_model(),
            unit: self.unit.clone(),
            // Resolved separately in `to_program`, where the units map is
            // available to read `minor_units` and to validate.
            rounding: None,
            source: self.source.clone(),
            source_url: self.source_url.clone(),
            corpus_citation_path: self.corpus_citation_path.clone(),
            semantics: self.semantics.to_model()?,
            versions: self
                .versions
                .iter()
                .map(DerivedVersionSpec::to_model)
                .collect::<Result<Vec<DerivedVersion>, SpecError>>()?,
        })
    }

    /// Resolve this rule's declared `rounding:` mode into a concrete
    /// [`Rounding`] (mode + the unit's `minor_units`), or `None` when no
    /// rounding is declared. Errors if rounding is declared but the rule's
    /// `unit` is not a declared currency — the contract's compile-time check.
    fn resolve_rounding(&self, program: &Program) -> Result<Option<Rounding>, SpecError> {
        let Some(mode) = self.rounding else {
            return Ok(None);
        };
        let mode = mode.to_model();
        let minor_units = self
            .unit
            .as_deref()
            .and_then(|unit| program.currency_minor_units(unit));
        match minor_units {
            Some(minor_units) => Ok(Some(Rounding { mode, minor_units })),
            None => Err(SpecError::RoundingOnNonCurrencyUnit {
                derived: self.name.clone(),
                mode: mode.as_str().to_string(),
                unit: match self.unit.as_deref() {
                    Some(unit) => format!("`{unit}`"),
                    None => "(none declared)".to_string(),
                },
            }),
        }
    }
}

fn validate_effective_ranges(
    rule: &str,
    versions: impl IntoIterator<Item = (NaiveDate, Option<NaiveDate>)>,
) -> Result<(), SpecError> {
    for (effective_from, effective_to) in versions {
        if let Some(effective_to) = effective_to
            && effective_to < effective_from
        {
            return Err(SpecError::InvalidEffectiveRange {
                rule: rule.to_string(),
                effective_from,
                effective_to,
            });
        }
    }
    Ok(())
}

/// The RuleSpec `rounding:` vocabulary, mirroring [`crate::model::RoundingMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RoundingModeSpec {
    HalfUp,
    HalfEven,
    Floor,
    Ceil,
}

impl RoundingModeSpec {
    fn to_model(self) -> RoundingMode {
        match self {
            Self::HalfUp => RoundingMode::HalfUp,
            Self::HalfEven => RoundingMode::HalfEven,
            Self::Floor => RoundingMode::Floor,
            Self::Ceil => RoundingMode::Ceil,
        }
    }

    pub fn from_model(mode: RoundingMode) -> Self {
        match mode {
            RoundingMode::HalfUp => Self::HalfUp,
            RoundingMode::HalfEven => Self::HalfEven,
            RoundingMode::Floor => Self::Floor,
            RoundingMode::Ceil => Self::Ceil,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DerivedVersionSpec {
    pub effective_from: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    #[serde(flatten)]
    pub semantics: DerivedSemanticsSpec,
}

impl DerivedVersionSpec {
    fn to_model(&self) -> Result<DerivedVersion, SpecError> {
        Ok(DerivedVersion {
            effective_from: self.effective_from,
            effective_to: self.effective_to,
            semantics: self.semantics.to_model()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
// `schemars` derives only the canonical snake_case names and drops the serde
// aliases below, which would make the schema reject a `dtype` serde accepts.
// Override with the full accepted set (canonical + aliases).
#[cfg_attr(
    feature = "schema",
    schemars(schema_with = "crate::schema::dtype_schema")
)]
#[serde(rename_all = "snake_case")]
pub enum DTypeSpec {
    // Accept RuleSpec's PascalCase vocabulary alongside our snake_case. `Money`
    // and `Rate` both map to Decimal — the engine doesn't distinguish them
    // at runtime, but they preserve authoring intent from source documents.
    #[serde(alias = "Judgment")]
    Judgment,
    #[serde(alias = "Bool", alias = "Boolean", alias = "boolean")]
    Bool,
    #[serde(alias = "Integer")]
    Integer,
    #[serde(
        alias = "Decimal",
        alias = "Money",
        alias = "money",
        alias = "Rate",
        alias = "rate"
    )]
    Decimal,
    #[serde(alias = "Text")]
    Text,
    #[serde(alias = "Date")]
    Date,
}

impl DTypeSpec {
    /// Runtime dtype of an already-evaluated value. Parameters do not carry a
    /// declared dtype in the compiled program, so their query outputs report
    /// the dtype of the selected value.
    pub fn from_scalar_value(value: &ScalarValue) -> Self {
        match value {
            ScalarValue::Bool(_) => Self::Bool,
            ScalarValue::Integer(_) => Self::Integer,
            ScalarValue::Decimal(_) => Self::Decimal,
            ScalarValue::Text(_) => Self::Text,
            ScalarValue::Date(_) => Self::Date,
        }
    }

    pub fn from_model(dtype: &DType) -> Self {
        match dtype {
            DType::Judgment => Self::Judgment,
            DType::Bool => Self::Bool,
            DType::Integer => Self::Integer,
            DType::Decimal => Self::Decimal,
            DType::Text => Self::Text,
            DType::Date => Self::Date,
        }
    }

    fn to_model(&self) -> DType {
        match self {
            Self::Judgment => DType::Judgment,
            Self::Bool => DType::Bool,
            Self::Integer => DType::Integer,
            Self::Decimal => DType::Decimal,
            Self::Text => DType::Text,
            Self::Date => DType::Date,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "semantics", rename_all = "snake_case")]
pub enum DerivedSemanticsSpec {
    Scalar { expr: ScalarExprSpec },
    Judgment { expr: JudgmentExprSpec },
}

impl DerivedSemanticsSpec {
    fn to_model(&self) -> Result<DerivedSemantics, SpecError> {
        match self {
            Self::Scalar { expr } => Ok(DerivedSemantics::Scalar(expr.to_model()?)),
            Self::Judgment { expr } => Ok(DerivedSemantics::Judgment(expr.to_model()?)),
        }
    }
}

fn deserialise_decimal_as_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Accept either a quoted string (preserves arbitrary precision) or a
    // YAML integer literal (no precision loss; converted to its base-10
    // representation). YAML float literals are intentionally rejected
    // because f64 can't exactly represent most decimal fractions (£0.1,
    // for example, round-trips through f64 as 0.1000000000000000055…),
    // which would silently corrupt currency parameters.
    #[derive(Deserialize)]
    #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
    #[serde(untagged)]
    enum DecimalInput {
        Str(String),
        Int(i64),
    }
    match DecimalInput::deserialize(deserializer)? {
        DecimalInput::Str(s) => Ok(s),
        DecimalInput::Int(n) => Ok(n.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScalarValueSpec {
    Bool {
        value: bool,
    },
    Integer {
        value: i64,
    },
    Decimal {
        // `deserialise_decimal_as_string` accepts a quoted string (arbitrary
        // precision) or a JSON/YAML integer, and rejects floats. The Rust
        // field is `String`, but the accepted JSON is string-or-integer, so
        // the schema says so rather than the misleading `string`.
        #[cfg_attr(
            feature = "schema",
            schemars(schema_with = "crate::schema::string_or_integer_schema")
        )]
        #[serde(deserialize_with = "deserialise_decimal_as_string")]
        value: String,
    },
    Text {
        value: String,
    },
    Date {
        value: NaiveDate,
    },
}

impl ScalarValueSpec {
    pub fn from_model(value: ScalarValue) -> Self {
        match value {
            ScalarValue::Bool(value) => Self::Bool { value },
            ScalarValue::Integer(value) => Self::Integer { value },
            ScalarValue::Decimal(value) => Self::Decimal {
                value: value.normalize().to_string(),
            },
            ScalarValue::Text(value) => Self::Text { value },
            ScalarValue::Date(value) => Self::Date { value },
        }
    }

    fn to_model(&self) -> Result<ScalarValue, SpecError> {
        match self {
            Self::Bool { value } => Ok(ScalarValue::Bool(*value)),
            Self::Integer { value } => Ok(ScalarValue::Integer(*value)),
            Self::Decimal { value } => Ok(ScalarValue::Decimal(Decimal::from_str(value).map_err(
                |_| SpecError::InvalidDecimal {
                    literal: value.clone(),
                },
            )?)),
            Self::Text { value } => Ok(ScalarValue::Text(value.clone())),
            Self::Date { value } => Ok(ScalarValue::Date(*value)),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScalarExprSpec {
    Literal {
        value: ScalarValueSpec,
    },
    Input {
        name: String,
    },
    InputForYear {
        input: String,
        year: i32,
    },
    InputOrElse {
        name: String,
        default: ScalarValueSpec,
    },
    Derived {
        name: String,
    },
    ParameterLookup {
        parameter: String,
        index: Box<ScalarExprSpec>,
    },
    Add {
        items: Vec<ScalarExprSpec>,
    },
    Sub {
        left: Box<ScalarExprSpec>,
        right: Box<ScalarExprSpec>,
    },
    Mul {
        left: Box<ScalarExprSpec>,
        right: Box<ScalarExprSpec>,
    },
    Div {
        left: Box<ScalarExprSpec>,
        right: Box<ScalarExprSpec>,
    },
    Max {
        // `to_program` refuses an empty list, so the schema does too.
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        items: Vec<ScalarExprSpec>,
    },
    Min {
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        items: Vec<ScalarExprSpec>,
    },
    Ceil {
        value: Box<ScalarExprSpec>,
    },
    Floor {
        value: Box<ScalarExprSpec>,
    },
    /// Exact whole Gregorian calendar-year units to month units.
    CalendarYearsToMonths {
        years: Box<ScalarExprSpec>,
    },
    PeriodStart,
    PeriodEnd,
    DateAddDays {
        date: Box<ScalarExprSpec>,
        days: Box<ScalarExprSpec>,
    },
    DateAddMonths {
        date: Box<ScalarExprSpec>,
        months: Box<ScalarExprSpec>,
    },
    DateAddYears {
        date: Box<ScalarExprSpec>,
        years: Box<ScalarExprSpec>,
    },
    DaysBetween {
        from: Box<ScalarExprSpec>,
        to: Box<ScalarExprSpec>,
    },
    OnlyRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRefSpec,
    },
    CountRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        #[serde(default, rename = "where")]
        where_clause: Option<Box<JudgmentExprSpec>>,
    },
    SumRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRefSpec,
        #[serde(default, rename = "where")]
        where_clause: Option<Box<JudgmentExprSpec>>,
    },
    /// `min`/`max` (and `min_where`/`max_where`) over related entities. A
    /// new variant: an engine without it refuses the artifact on load, and a
    /// program that does not use it serializes exactly as before.
    ExtremeRelated {
        extreme: ExtremeSpec,
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRefSpec,
        #[serde(default, rename = "where")]
        where_clause: Option<Box<JudgmentExprSpec>>,
    },
    /// `only(relation.field)`: the value of the single related entity. Zero
    /// or several members fail the evaluation.
    SingleRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRefSpec,
        #[serde(default, rename = "where")]
        where_clause: Option<Box<JudgmentExprSpec>>,
    },
    If {
        condition: Box<JudgmentExprSpec>,
        then_expr: Box<ScalarExprSpec>,
        else_expr: Box<ScalarExprSpec>,
    },
    /// The fallback of a `match` without a `_ =>` arm, reached only when the
    /// subject equals none of `patterns`; evaluating it is an error, never a
    /// value. It carries the subject and every listed pattern so evaluators
    /// that compute both branches of a conditional can tell which rows reach
    /// it.
    NoMatch {
        subject: Box<ScalarExprSpec>,
        patterns: Vec<ScalarExprSpec>,
    },
    /// Reduction over an entity's own period axis (lifetime execution only).
    /// `n` is present only for the `sum_top_n` reduction. Expression-level,
    /// additive to the serialized surface — no artifact-format-version bump.
    OverPeriods {
        over: OverPeriodsKindSpec,
        value: Box<ScalarExprSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        n: Option<Box<ScalarExprSpec>>,
    },
    /// `t.name` for an input in a derived relation's predicate: the input
    /// read at the term's id. An engine without relation roles refuses the
    /// unknown `kind` on load.
    RoleInput {
        term: TermSpec,
        name: String,
    },
    /// `t.name` for a scalar derived rule in a derived relation's predicate:
    /// the rule evaluated at the term's id.
    RoleDerived {
        term: TermSpec,
        name: String,
    },
}

/// An entity id in a derived relation's predicate, mirroring
/// [`crate::model::Term`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TermSpec {
    /// The id the relation is read from: its current slot.
    Anchor,
    /// The id being tested: its related slot.
    Candidate,
    /// Index counted from the innermost enclosing `exists`.
    Var(usize),
}

impl TermSpec {
    pub fn to_model(self) -> Term {
        match self {
            Self::Anchor => Term::Anchor,
            Self::Candidate => Term::Candidate,
            Self::Var(index) => Term::Var(index),
        }
    }

    pub fn from_model(term: Term) -> Self {
        match term {
            Term::Anchor => Self::Anchor,
            Term::Candidate => Self::Candidate,
            Term::Var(index) => Self::Var(index),
            #[cfg(test)]
            Term::Id(_) => panic!("test-only literal id terms cannot be serialized"),
        }
    }

    /// The name a predicate spells this term with.
    pub fn as_str(self) -> &'static str {
        self.to_model().as_str()
    }
}

/// The over-periods reduction vocabulary, mirroring
/// [`crate::model::OverPeriodsKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OverPeriodsKindSpec {
    Sum,
    Max,
    Count,
    SumTopN,
}

impl OverPeriodsKindSpec {
    fn to_model(self) -> OverPeriodsKind {
        match self {
            Self::Sum => OverPeriodsKind::Sum,
            Self::Max => OverPeriodsKind::Max,
            Self::Count => OverPeriodsKind::Count,
            Self::SumTopN => OverPeriodsKind::SumTopN,
        }
    }

    pub fn from_model(kind: OverPeriodsKind) -> Self {
        match kind {
            OverPeriodsKind::Sum => Self::Sum,
            OverPeriodsKind::Max => Self::Max,
            OverPeriodsKind::Count => Self::Count,
            OverPeriodsKind::SumTopN => Self::SumTopN,
        }
    }
}

/// Which end an [`ScalarExprSpec::ExtremeRelated`] takes, mirroring
/// [`crate::model::Extreme`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ExtremeSpec {
    Min,
    Max,
}

impl ExtremeSpec {
    fn to_model(self) -> Extreme {
        match self {
            Self::Min => Extreme::Min,
            Self::Max => Extreme::Max,
        }
    }

    pub fn from_model(extreme: Extreme) -> Self {
        match extreme {
            Extreme::Min => Self::Min,
            Extreme::Max => Self::Max,
        }
    }
}

/// Convert the operands of `max()` or `min()`, refusing an empty list. With
/// no operand there is no value; refusing it on load keeps a program that
/// could only fail at evaluation from compiling at all.
fn extremum_operands(
    function: &'static str,
    items: &[ScalarExprSpec],
) -> Result<Vec<ScalarExpr>, SpecError> {
    if items.is_empty() {
        return Err(SpecError::EmptyExtremum { function });
    }
    items.iter().map(ScalarExprSpec::to_model).collect()
}

impl ScalarExprSpec {
    fn to_model(&self) -> Result<ScalarExpr, SpecError> {
        match self {
            Self::Literal { value } => Ok(ScalarExpr::Literal(value.to_model()?)),
            Self::InputForYear { input, year } => Ok(ScalarExpr::InputForYear {
                input: input.clone(),
                year: *year,
            }),
            Self::Input { name } => Ok(ScalarExpr::Input(name.clone())),
            Self::InputOrElse { name, default } => Ok(ScalarExpr::InputOrElse {
                name: name.clone(),
                default: default.to_model()?,
            }),
            Self::Derived { name } => Ok(ScalarExpr::Derived(name.clone())),
            Self::ParameterLookup { parameter, index } => Ok(ScalarExpr::ParameterLookup {
                parameter: parameter.clone(),
                index: Box::new(index.to_model()?),
            }),
            Self::Add { items } => Ok(ScalarExpr::Add(
                items
                    .iter()
                    .map(ScalarExprSpec::to_model)
                    .collect::<Result<Vec<ScalarExpr>, SpecError>>()?,
            )),
            Self::Sub { left, right } => Ok(ScalarExpr::Sub(
                Box::new(left.to_model()?),
                Box::new(right.to_model()?),
            )),
            Self::Mul { left, right } => Ok(ScalarExpr::Mul(
                Box::new(left.to_model()?),
                Box::new(right.to_model()?),
            )),
            Self::Div { left, right } => Ok(ScalarExpr::Div(
                Box::new(left.to_model()?),
                Box::new(right.to_model()?),
            )),
            Self::Max { items } => Ok(ScalarExpr::Max(extremum_operands("max", items)?)),
            Self::Min { items } => Ok(ScalarExpr::Min(extremum_operands("min", items)?)),
            Self::Ceil { value } => Ok(ScalarExpr::Ceil(Box::new(value.to_model()?))),
            Self::Floor { value } => Ok(ScalarExpr::Floor(Box::new(value.to_model()?))),
            Self::CalendarYearsToMonths { years } => Ok(ScalarExpr::CalendarYearsToMonths {
                years: Box::new(years.to_model()?),
            }),
            Self::PeriodStart => Ok(ScalarExpr::PeriodStart),
            Self::PeriodEnd => Ok(ScalarExpr::PeriodEnd),
            Self::DateAddDays { date, days } => Ok(ScalarExpr::DateAddDays {
                date: Box::new(date.to_model()?),
                days: Box::new(days.to_model()?),
            }),
            Self::DateAddMonths { date, months } => Ok(ScalarExpr::DateAddMonths {
                date: Box::new(date.to_model()?),
                months: Box::new(months.to_model()?),
            }),
            Self::DateAddYears { date, years } => Ok(ScalarExpr::DateAddYears {
                date: Box::new(date.to_model()?),
                years: Box::new(years.to_model()?),
            }),
            Self::DaysBetween { from, to } => Ok(ScalarExpr::DaysBetween {
                from: Box::new(from.to_model()?),
                to: Box::new(to.to_model()?),
            }),
            Self::OnlyRelated {
                relation,
                current_slot,
                related_slot,
                value,
            } => {
                if !matches!(value, RelatedValueRefSpec::Input { .. }) {
                    return Err(SpecError::InvalidOnlyRelatedValue);
                }
                if current_slot == related_slot || *current_slot > 1 || *related_slot > 1 {
                    return Err(SpecError::InvalidOnlyRelatedSlots);
                }
                Ok(ScalarExpr::OnlyRelated {
                    relation: relation.clone(),
                    current_slot: *current_slot,
                    related_slot: *related_slot,
                    value: value.to_model(),
                })
            }
            Self::CountRelated {
                relation,
                current_slot,
                related_slot,
                where_clause,
            } => Ok(ScalarExpr::CountRelated {
                relation: relation.clone(),
                current_slot: *current_slot,
                related_slot: *related_slot,
                where_clause: where_clause
                    .as_ref()
                    .map(|inner| inner.to_model().map(Box::new))
                    .transpose()?,
            }),
            Self::SumRelated {
                relation,
                current_slot,
                related_slot,
                value,
                where_clause,
            } => Ok(ScalarExpr::SumRelated {
                relation: relation.clone(),
                current_slot: *current_slot,
                related_slot: *related_slot,
                value: value.to_model(),
                where_clause: where_clause
                    .as_ref()
                    .map(|inner| inner.to_model().map(Box::new))
                    .transpose()?,
            }),
            Self::ExtremeRelated {
                extreme,
                relation,
                current_slot,
                related_slot,
                value,
                where_clause,
            } => Ok(ScalarExpr::ExtremeRelated {
                extreme: extreme.to_model(),
                relation: relation.clone(),
                current_slot: *current_slot,
                related_slot: *related_slot,
                value: value.to_model(),
                where_clause: where_clause
                    .as_ref()
                    .map(|inner| inner.to_model().map(Box::new))
                    .transpose()?,
            }),
            Self::SingleRelated {
                relation,
                current_slot,
                related_slot,
                value,
                where_clause,
            } => Ok(ScalarExpr::SingleRelated {
                relation: relation.clone(),
                current_slot: *current_slot,
                related_slot: *related_slot,
                value: value.to_model(),
                where_clause: where_clause
                    .as_ref()
                    .map(|inner| inner.to_model().map(Box::new))
                    .transpose()?,
            }),
            Self::If {
                condition,
                then_expr,
                else_expr,
            } => Ok(ScalarExpr::If {
                condition: Box::new(condition.to_model()?),
                then_expr: Box::new(then_expr.to_model()?),
                else_expr: Box::new(else_expr.to_model()?),
            }),
            Self::NoMatch { subject, patterns } => Ok(ScalarExpr::NoMatch {
                subject: Box::new(subject.to_model()?),
                patterns: patterns
                    .iter()
                    .map(ScalarExprSpec::to_model)
                    .collect::<Result<_, _>>()?,
            }),
            Self::OverPeriods { over, value, n } => Ok(ScalarExpr::OverPeriods {
                kind: over.to_model(),
                value: Box::new(value.to_model()?),
                n: n.as_ref()
                    .map(|inner| inner.to_model().map(Box::new))
                    .transpose()?,
            }),
            Self::RoleInput { term, name } => Ok(ScalarExpr::RoleInput {
                term: term.to_model(),
                name: name.clone(),
            }),
            Self::RoleDerived { term, name } => Ok(ScalarExpr::RoleDerived {
                term: term.to_model(),
                name: name.clone(),
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RelatedValueRefSpec {
    Input { name: String },
    Derived { name: String },
}

impl RelatedValueRefSpec {
    fn to_model(&self) -> RelatedValueRef {
        match self {
            Self::Input { name } => RelatedValueRef::Input(name.clone()),
            Self::Derived { name } => RelatedValueRef::Derived(name.clone()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JudgmentExprSpec {
    Comparison {
        left: Box<ScalarExprSpec>,
        op: ComparisonOpSpec,
        right: Box<ScalarExprSpec>,
    },
    Derived {
        name: String,
    },
    RelationMember {
        relation: String,
        current_slot: usize,
        related_slot: usize,
    },
    /// Test a declared relation's tuple in its slot order, inside a predicate.
    RelationAtom {
        relation: String,
        terms: Vec<TermSpec>,
    },
    Exists {
        relation: String,
        terms: Vec<TermSpec>,
        variable_slot: usize,
        body: Box<JudgmentExprSpec>,
    },
    /// Compare term ids; both terms must have the same entity kind.
    SameEntity {
        left: TermSpec,
        right: TermSpec,
        negated: bool,
    },
    And {
        items: Vec<JudgmentExprSpec>,
    },
    Or {
        items: Vec<JudgmentExprSpec>,
    },
    Not {
        item: Box<JudgmentExprSpec>,
    },
    /// Holds when exactly one item holds. First-class in the serialized
    /// surface so artifacts and graph consumers see one n-input gate;
    /// `to_model` lowers it to the flat Or-of-And-of-Nots expansion the
    /// formula sugar produced before this variant existed, so evaluation,
    /// short-circuit reads, missing-input faults, and trace text are
    /// unchanged. Outcomes and faults also match hand-written expansions
    /// on every input; trace TEXT does not match those byte-for-byte,
    /// because hand-chained and/or nest as binary pairs while this
    /// lowering is flat n-ary. Expression-level, additive to the
    /// serialized surface — no artifact-format-version bump.
    ExactlyOne {
        items: Vec<JudgmentExprSpec>,
    },
    /// `t.name` for a judgment derived rule in a derived relation's
    /// predicate: the rule evaluated at the term's id.
    RoleDerived {
        term: TermSpec,
        name: String,
    },
}

impl JudgmentExprSpec {
    fn to_model(&self) -> Result<JudgmentExpr, SpecError> {
        match self {
            Self::Comparison { left, op, right } => Ok(JudgmentExpr::Comparison {
                left: left.to_model()?,
                op: op.to_model(),
                right: right.to_model()?,
            }),
            Self::Derived { name } => Ok(JudgmentExpr::Derived(name.clone())),
            Self::RelationAtom { relation, terms } => Ok(JudgmentExpr::RelationAtom {
                relation: relation.clone(),
                terms: terms.iter().map(|term| term.to_model()).collect(),
            }),
            Self::Exists {
                relation,
                terms,
                variable_slot,
                body,
            } => Ok(JudgmentExpr::Exists {
                relation: relation.clone(),
                terms: terms.iter().map(|term| term.to_model()).collect(),
                variable_slot: *variable_slot,
                body: Box::new(body.to_model()?),
            }),
            Self::SameEntity {
                left,
                right,
                negated,
            } => Ok(JudgmentExpr::SameEntity {
                left: left.to_model(),
                right: right.to_model(),
                negated: *negated,
            }),
            Self::RelationMember {
                relation,
                current_slot,
                related_slot,
            } => Ok(JudgmentExpr::RelationMember {
                relation: relation.clone(),
                current_slot: *current_slot,
                related_slot: *related_slot,
            }),
            Self::And { items } => Ok(JudgmentExpr::And(
                items
                    .iter()
                    .map(JudgmentExprSpec::to_model)
                    .collect::<Result<Vec<JudgmentExpr>, SpecError>>()?,
            )),
            Self::Or { items } => Ok(JudgmentExpr::Or(
                items
                    .iter()
                    .map(JudgmentExprSpec::to_model)
                    .collect::<Result<Vec<JudgmentExpr>, SpecError>>()?,
            )),
            Self::Not { item } => Ok(JudgmentExpr::Not(Box::new(item.to_model()?))),
            Self::RoleDerived { term, name } => Ok(JudgmentExpr::RoleDerived {
                term: term.to_model(),
                name: name.clone(),
            }),
            Self::ExactlyOne { items } => {
                let lowered = items
                    .iter()
                    .map(JudgmentExprSpec::to_model)
                    .collect::<Result<Vec<JudgmentExpr>, SpecError>>()?;
                Ok(JudgmentExpr::Or(
                    (0..lowered.len())
                        .map(|holds| {
                            JudgmentExpr::And(
                                lowered
                                    .iter()
                                    .enumerate()
                                    .map(|(position, item)| {
                                        if position == holds {
                                            item.clone()
                                        } else {
                                            JudgmentExpr::Not(Box::new(item.clone()))
                                        }
                                    })
                                    .collect(),
                            )
                        })
                        .collect(),
                ))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ComparisonOpSpec {
    Lt,
    Lte,
    Gt,
    Gte,
    Eq,
    Ne,
}

impl ComparisonOpSpec {
    fn to_model(self) -> ComparisonOp {
        match self {
            Self::Lt => ComparisonOp::Lt,
            Self::Lte => ComparisonOp::Lte,
            Self::Gt => ComparisonOp::Gt,
            Self::Gte => ComparisonOp::Gte,
            Self::Eq => ComparisonOp::Eq,
            Self::Ne => ComparisonOp::Ne,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum JudgmentOutcomeSpec {
    Holds,
    NotHolds,
    Undetermined,
}

impl From<JudgmentOutcome> for JudgmentOutcomeSpec {
    fn from(value: JudgmentOutcome) -> Self {
        match value {
            JudgmentOutcome::Holds => Self::Holds,
            JudgmentOutcome::NotHolds => Self::NotHolds,
            JudgmentOutcome::Undetermined => Self::Undetermined,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PeriodSpec {
    #[serde(flatten)]
    pub kind: PeriodKindSpec,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl PeriodSpec {
    pub fn to_model(&self) -> Result<Period, SpecError> {
        Ok(Period {
            kind: self.kind.to_model(),
            start: self.start,
            end: self.end,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "period_kind", rename_all = "snake_case")]
pub enum PeriodKindSpec {
    Month,
    BenefitWeek,
    TaxYear,
    Custom { name: String },
}

impl PeriodKindSpec {
    fn to_model(&self) -> PeriodKind {
        match self {
            Self::Month => PeriodKind::Month,
            Self::BenefitWeek => PeriodKind::BenefitWeek,
            Self::TaxYear => PeriodKind::TaxYear,
            Self::Custom { name } => PeriodKind::Custom(name.clone()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct IntervalSpec {
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl IntervalSpec {
    fn to_model(&self) -> Interval {
        Interval {
            start: self.start,
            end: self.end,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InputRecordSpec {
    /// A request name from the program's input catalog. Derived rules and
    /// parameters cannot be supplied as dataset inputs; scalar rule overrides
    /// belong in the compiled request's `pins`.
    pub name: String,
    pub entity: String,
    pub entity_id: String,
    pub interval: IntervalSpec,
    pub value: ScalarValueSpec,
}

impl InputRecordSpec {
    fn to_model(&self) -> Result<InputRecord, SpecError> {
        Ok(InputRecord {
            name: self.name.clone(),
            entity: self.entity.clone(),
            entity_id: self.entity_id.clone(),
            interval: self.interval.to_model(),
            value: self.value.to_model()?,
        })
    }

    fn to_model_for_program(
        &self,
        program: &Program,
        input_catalog: &std::collections::BTreeMap<String, Vec<String>>,
    ) -> Result<InputRecord, SpecError> {
        let name = program
            .resolve_input_name_with_catalog(&self.name, input_catalog)
            .ok_or_else(|| {
                if let Some(rule) = program.derived.get(&self.name).or_else(|| {
                    program
                        .derived
                        .values()
                        .find(|rule| rule.id.as_deref() == Some(&self.name))
                }) {
                    return SpecError::DerivedRuleDatasetInput {
                        reference: self.name.clone(),
                        rule: rule.name.clone(),
                    };
                }
                if let Some(parameter) = program.parameters.get(&self.name).or_else(|| {
                    program
                        .parameters
                        .values()
                        .find(|parameter| parameter.id.as_deref() == Some(&self.name))
                }) {
                    return SpecError::ParameterDatasetInput {
                        reference: self.name.clone(),
                        parameter: parameter.name.clone(),
                    };
                }
                SpecError::InvalidDatasetInputReference {
                    reference: self.name.clone(),
                }
            })?;
        Ok(InputRecord {
            name,
            entity: self.entity.clone(),
            entity_id: self.entity_id.clone(),
            interval: self.interval.to_model(),
            value: self.value.to_model()?,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RelationRecordSpec {
    pub name: String,
    pub tuple: Vec<String>,
    pub interval: IntervalSpec,
}

impl RelationRecordSpec {
    fn to_model(&self) -> Result<RelationRecord, SpecError> {
        Ok(RelationRecord {
            name: self.name.clone(),
            tuple: self.tuple.clone(),
            interval: self.interval.to_model(),
        })
    }

    fn to_model_for_program(&self, program: &Program) -> Result<RelationRecord, SpecError> {
        let name = program.resolve_relation_name(&self.name).ok_or_else(|| {
            SpecError::InvalidDatasetRelationReference {
                reference: self.name.clone(),
            }
        })?;
        // A short tuple has no id at the slot a lookup reads, so it would be
        // dropped without a trace; a long one carries ids nothing reads.
        if let Some(schema) = program.relations.get(&name)
            && self.tuple.len() != schema.arity
        {
            return Err(SpecError::RelationTupleArity {
                relation: self.name.clone(),
                arity: schema.arity,
                found: self.tuple.len(),
            });
        }
        Ok(RelationRecord {
            name,
            tuple: self.tuple.clone(),
            interval: self.interval.to_model(),
        })
    }
}

#[cfg(test)]
mod namespace_tests {
    use serde_json::json;

    use super::{ProgramSpec, SpecError};

    fn program_with(field: &str, declarations: serde_json::Value) -> ProgramSpec {
        let mut value = json!({});
        value[field] = declarations;
        serde_json::from_value(value).expect("test program spec is valid")
    }

    fn assert_collision(spec: ProgramSpec, namespace: &'static str, name: &str) {
        let error = spec
            .to_program()
            .expect_err("a duplicate declaration must not silently shadow");
        match error {
            SpecError::NamespaceCollision(error) => {
                assert_eq!(error.namespace, namespace);
                assert_eq!(error.name, name);
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn to_program_rejects_duplicate_unit_names() {
        let unit = json!({"name": "USD", "kind": "currency", "minor_units": 2});
        let spec = program_with("units", json!([unit.clone(), unit]));

        assert_collision(spec, "unit", "USD");
    }

    #[test]
    fn to_program_rejects_duplicate_relation_names() {
        let relation = json!({"name": "member_of_household", "arity": 2});
        let spec = program_with("relations", json!([relation.clone(), relation]));

        assert_collision(spec, "relation", "member_of_household");
    }

    #[test]
    fn to_program_rejects_duplicate_parameter_names() {
        let parameter = json!({
            "name": "certification_months",
            "unit": null,
            "versions": [{
                "effective_from": "2026-01-01",
                "values": {"0": {"kind": "integer", "value": 6}}
            }]
        });
        let spec = program_with("parameters", json!([parameter.clone(), parameter]));

        assert_collision(spec, "parameter", "certification_months");
    }

    #[test]
    fn to_program_rejects_duplicate_derived_names() {
        let derived = json!({
            "name": "benefit",
            "entity": "Household",
            "dtype": "integer",
            "unit": null,
            "semantics": "scalar",
            "expr": {
                "kind": "literal",
                "value": {"kind": "integer", "value": 1}
            }
        });
        let spec = program_with("derived", json!([derived.clone(), derived]));

        assert_collision(spec, "derived rule", "benefit");
    }
}

#[cfg(test)]
mod literal_id_term_tests {
    #[test]
    #[should_panic(expected = "test-only literal id terms cannot be serialized")]
    fn literal_ids_have_no_spec_or_artifact_representation() {
        super::TermSpec::from_model(crate::model::Term::Id("oracle-only"));
    }
}
