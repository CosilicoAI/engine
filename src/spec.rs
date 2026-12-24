//! Rust callers constructing RuleSpec structs with literals must account for
//! both `RuleDefinition.metadata` and the public, doc-hidden
//! `RulesDocument.key_diagnostics`. The latter holds loader diagnostics and
//! is not part of the compiled program.

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::interval_table::{
    IntervalTable, IntervalTableError, IntervalTableOp, IntervalTableSpec, check_operation,
    name_read, reject_name_collisions,
};
use crate::model::{
    ComparisonOp, DType, DataSet, Derived, DerivedSemantics, DerivedVersion, Extreme,
    IndexedParameter, InputRecord, Interval, JudgmentExpr, JudgmentOutcome, OverPeriodsKind,
    ParameterVersion, Period, PeriodKind, Program, RelatedValueRef, RelationDerivation,
    RelationPathStep, RelationRecord, RelationSchema, Rounding, RoundingMode, ScalarExpr,
    ScalarValue, Term, UnitDef, UnitKind,
};

#[derive(Debug, Error)]
pub enum SpecError {
    #[error("{kind} `{prefix}…` exceeds the limit of {} bytes", MAX_NAME_BYTES)]
    NameTooLong { kind: &'static str, prefix: String },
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
    #[error("{location} nests more than {max} levels deep")]
    ExpressionTooDeep { location: String, max: usize },
    #[error("{location} expands to {} nodes; the limit is {}", display_count(*.measured), display_count(*.max))]
    ExpressionTooLarge {
        location: String,
        measured: u64,
        max: u64,
    },
    #[error("{location} expands to {} payload bytes; the limit is {}", display_count(*.measured), display_count(*.max))]
    ExpressionPayloadTooLarge {
        location: String,
        measured: u64,
        max: u64,
    },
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
    #[error(transparent)]
    IntervalTable(#[from] Box<IntervalTableError>),
    #[error(
        "dataset input `{reference}` names interval table `{table}`; a table is law, not a dataset input; use `interval_table_overrides` to change it"
    )]
    IntervalTableDatasetInput { reference: String, table: String },
}

impl From<IntervalTableError> for SpecError {
    fn from(error: IntervalTableError) -> Self {
        Self::IntervalTable(Box::new(error))
    }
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
    /// Law whose rows are keyed by ranges of a number
    /// ([`crate::interval_table`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interval_tables: Vec<IntervalTableSpec>,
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

/// The deepest a program's expressions may nest, counting each expression
/// node as a level.
///
/// The formula parser bounds a RuleSpec formula at
/// [`crate::rulespec::MAX_FORMULA_DEPTH`] levels, and lowering adds at most two
/// (`src/formula.rs` tests it), so every compiled rule is within
/// `MAX_FORMULA_DEPTH + 2`. A request pin wraps a rule's expression in one more
/// `if`, which makes `MAX_FORMULA_DEPTH + 3`.
///
/// A program read from JSON never passes the parser, and the engine reads JSON
/// nested deeper than serde_json's 128 levels ([`crate::compile::MAX_JSON_DEPTH`]),
/// so its expressions are checked against this bound instead, before any stage
/// walks them: [`ProgramSpec::to_program`] checks every program, and the
/// artifact loader and `api::execute_request` check before anything else.
pub const MAX_EXPRESSION_DEPTH: usize = crate::formula::MAX_FORMULA_DEPTH + 3;

/// Maximum runtime nodes per rule, dated version or relation predicate.
/// Lowering copies a `match` subject into each comparison and, without a
/// wildcard, into the fallback. Nesting matches in subjects can multiply size
/// within the depth limit.
pub const MAX_EXPRESSION_SIZE: u64 = 100_000;

/// Bound the names that resolution can substitute after a formula was measured.
pub const MAX_NAME_BYTES: usize = 1_024;

pub(crate) fn name_prefix(name: &str) -> &str {
    let mut end = 64.min(name.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// A caller-supplied string as an error quotes it: whole up to
/// [`MAX_NAME_BYTES`], otherwise its [`name_prefix`] and its length.
pub(crate) fn bounded_for_error(value: &str) -> String {
    if value.len() > MAX_NAME_BYTES {
        format!("{}… ({} bytes)", name_prefix(value), value.len())
    } else {
        value.to_string()
    }
}

pub(crate) fn check_name(kind: &'static str, name: &str) -> Result<(), SpecError> {
    if name.len() > MAX_NAME_BYTES {
        return Err(SpecError::NameTooLong {
            kind,
            prefix: name_prefix(name).to_string(),
        });
    }
    Ok(())
}

pub(crate) fn check_input_slot(origin: Option<&str>, slot: &str) -> Result<(), SpecError> {
    check_name("input slot", slot)?;
    if let Some(target) = origin
        && target.len() + "#input.".len() + slot.len() > MAX_NAME_BYTES
    {
        check_name("input id", &format!("{target}#input.{slot}"))?;
    }
    Ok(())
}

/// Independent allowance for variable-size payloads in the expanded tree.
/// Pool 64 bytes per permitted node so a long literal can use the space
/// left by shorter ones. This bounds copies even in a small tree.
pub const MAX_EXPRESSION_BYTES: u64 = 64 * MAX_EXPRESSION_SIZE;

/// The nodes a request pin adds to a rule's expression. A pin rewrites the
/// rule to `if 0 == 0 then <literal> else <original>`: the `if`, the
/// comparison, its two literals and the pinned literal.
pub const PIN_NODES: u64 = 5;

/// Reserve the nodes for one pin. Its value still has to fit the byte budget.
pub const MAX_FORMULA_SIZE: u64 = MAX_EXPRESSION_SIZE - PIN_NODES;

impl ProgramSpec {
    fn check_names(&self) -> Result<(), SpecError> {
        if let Some(module) = &self.module {
            module.check_names()?;
        }
        for unit in &self.units {
            check_name("unit", &unit.name)?;
        }
        for rule in &self.derived {
            check_name("rule", &rule.name)?;
            check_name("rule id", rule.id.as_deref().unwrap_or_default())?;
            check_name("entity", &rule.entity)?;
            check_name("unit", rule.unit.as_deref().unwrap_or_default())?;
        }
        for parameter in &self.parameters {
            check_name("parameter", &parameter.name)?;
            check_name("parameter id", parameter.id.as_deref().unwrap_or_default())?;
            check_name("unit", parameter.unit.as_deref().unwrap_or_default())?;
            if let Some(slot) = &parameter.indexed_by {
                check_input_slot(
                    parameter
                        .id
                        .as_deref()
                        .and_then(crate::model::public_rule_target),
                    slot,
                )?;
            }
        }
        for table in &self.interval_tables {
            check_name("interval table", &table.name)?;
            check_name("interval table id", table.id.as_deref().unwrap_or_default())?;
            check_name("interval table input", &table.input)?;
            for (column, spec) in &table.columns {
                check_name("interval table column", column)?;
                check_name("unit", spec.unit.as_deref().unwrap_or_default())?;
            }
        }
        for relation in &self.relations {
            check_name("relation", &relation.name)?;
            for entity in &relation.slot_entities {
                check_name("entity", entity)?;
            }
            if let Some(d) = &relation.derivation {
                for source in d.source_relations() {
                    check_name("source relation", source)?;
                }
                check_name(
                    "relation alias",
                    d.member_relation.as_deref().unwrap_or_default(),
                )?;
                for entity in d.entity.iter().chain(&d.slot_entities) {
                    check_name("entity", entity)?;
                }
            }
        }
        for input in &self.input_declarations {
            check_name("input", &input.input)?;
            check_name("entity", &input.election.actor)?;
        }
        for input in &self.selected_year_inputs {
            check_name("input id", &input.id)?;
            check_name("input slot", &input.slot)?;
            check_name("entity", &input.entity)?;
            check_name("unit", input.unit.as_deref().unwrap_or_default())?;
        }
        Ok(())
    }

    /// Each expression with its owner's name and id.
    fn expressions(&self) -> impl Iterator<Item = (&str, Option<&str>, Expression<'_>)> {
        self.derived
            .iter()
            .flat_map(|derived| {
                derived.all_semantics().map(move |semantics| {
                    (
                        derived.name.as_str(),
                        derived.id.as_deref(),
                        Expression::Semantics(semantics),
                    )
                })
            })
            .chain(self.relations.iter().filter_map(|relation| {
                relation.derivation.as_ref().map(|derivation| {
                    (
                        relation.name.as_str(),
                        Some(relation.name.as_str()),
                        Expression::Judgment(&derivation.predicate),
                    )
                })
            }))
    }

    /// Check depth first. This walk stops at the first level past the limit,
    /// however deep the input is.
    pub fn check_expression_depth(&self) -> Result<(), SpecError> {
        for (name, _, expression) in self.expressions() {
            expression.check_depth(name)?;
        }
        Ok(())
    }

    /// Check depth before counting the nodes and payload of each expansion.
    pub fn check_expressions(&self) -> Result<(), SpecError> {
        self.check_names()?;
        self.check_expression_depth()?;
        for (name, id, expression) in self.expressions() {
            expression.check_size(name, id, None)?;
        }
        Ok(())
    }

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
                    value: bounded_for_error(digest),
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
        for table in &self.interval_tables {
            let location = format!("interval table `{}`", table.name);
            if let Some(id) = table.id.as_deref() {
                validate_public_rule_id(&location, id, &table.name)?;
            }
            if let Some(citation_path) = table.corpus_citation_path.as_deref() {
                validate_citation_path(&location, citation_path)?;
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

    /// Check `tables` as this program's interval tables: what each is called,
    /// what it holds, and every formula that reads one.
    /// [`Self::to_program`] passes the program's own and an override passes
    /// the ones it would put in their place, so both meet the same checks.
    pub(crate) fn check_interval_tables(
        &self,
        tables: &[IntervalTableSpec],
    ) -> Result<HashMap<String, IntervalTable>, SpecError> {
        reject_name_collisions(self, tables)?;
        let mut checked = Program::default();
        for table in tables {
            checked.add_interval_table(table.to_model()?)?;
        }
        for (name, id, expression) in self.expressions() {
            expression.check_interval_tables(name, id, &checked.interval_tables)?;
        }
        Ok(checked.interval_tables)
    }

    pub fn to_program(&self) -> Result<Program, SpecError> {
        self.to_program_with(|_| Ok(()))
    }

    /// [`Self::to_program`], calling `check_rule` with each derived rule's
    /// name just before that rule's expressions are converted.
    pub(crate) fn to_program_with(
        &self,
        mut check_rule: impl FnMut(&str) -> Result<(), SpecError>,
    ) -> Result<Program, SpecError> {
        self.check_expressions()?;
        // After the depth and size checks: this serializes every expression.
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

        program.interval_tables = self.check_interval_tables(&self.interval_tables)?;

        // Units are already in `program`, so a derived rule's `rounding:` mode
        // can be resolved against its currency unit here. A rule that declares
        // rounding on a non-currency (or undeclared) unit is rejected — this is
        // the compile-time validation the contract requires, enforced on every
        // `to_program` so a malformed artifact cannot execute either.
        for derived in &self.derived {
            let mut model = derived.to_model(&mut check_rule)?;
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
            value: bounded_for_error(value),
        });
    }
    Ok(())
}

fn validate_citation_path(location: &str, value: &str) -> Result<(), SpecError> {
    if !crate::rulespec::is_canonical_corpus_citation_path(value) {
        return Err(SpecError::InvalidCorpusCitationPath {
            location: location.to_string(),
            value: bounded_for_error(value),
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
    pub(crate) fn all_semantics(&self) -> impl Iterator<Item = &DerivedSemanticsSpec> {
        std::iter::once(&self.semantics)
            .chain(self.versions.iter().map(|version| &version.semantics))
    }

    /// Whether the rule and every version still fit the depth limit once a
    /// pin wraps them. The original becomes the else branch, one level below
    /// the `if`.
    pub(crate) fn check_pin_depth(&self) -> Result<(), SpecError> {
        for semantics in self.all_semantics() {
            let original = Expression::Semantics(semantics);
            if original.deeper_than(MAX_EXPRESSION_DEPTH - 1) {
                return Err(SpecError::ExpressionTooDeep {
                    location: original.location(&self.name),
                    max: MAX_EXPRESSION_DEPTH,
                });
            }
        }
        Ok(())
    }

    /// Check the size of the entire pin before making any copies of its
    /// value. Callers check [`Self::check_pin_depth`] on every pinned rule
    /// first, as the depth check of the wrapped program ran first.
    pub(crate) fn check_pin_size(&self, value: &ScalarValueSpec) -> Result<(), SpecError> {
        let wrapper = ExpressionSize::nodes(PIN_NODES) + ExpressionSize::literal(value);
        for semantics in self.all_semantics() {
            let original = Expression::Semantics(semantics);
            (original.runtime_size(self.id.as_deref(), None, None)? + wrapper)
                .check(MAX_EXPRESSION_SIZE, || original.location(&self.name))?;
        }
        Ok(())
    }

    fn to_model(
        &self,
        check_rule: &mut impl FnMut(&str) -> Result<(), SpecError>,
    ) -> Result<Derived, SpecError> {
        validate_effective_ranges(
            &self.name,
            self.versions
                .iter()
                .map(|version| (version.effective_from, version.effective_to)),
        )?;
        check_rule(&self.name)?;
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
            ScalarValue::Decimal(_) | ScalarValue::Fraction(_) => Self::Decimal,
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

/// An expression a program holds: a rule's, or a derived relation's predicate.
pub(crate) enum Expression<'a> {
    Semantics(&'a DerivedSemanticsSpec),
    Judgment(&'a JudgmentExprSpec),
}

impl Expression<'_> {
    fn location(&self, name: &str) -> String {
        match self {
            Self::Semantics(_) => format!("the expression of derived rule `{name}`"),
            Self::Judgment(_) => format!("the predicate of derived relation `{name}`"),
        }
    }

    fn deeper_than(&self, levels: usize) -> bool {
        match self {
            Self::Semantics(DerivedSemanticsSpec::Scalar { expr }) => expr.deeper_than(levels),
            Self::Semantics(DerivedSemanticsSpec::Judgment { expr }) => expr.deeper_than(levels),
            Self::Judgment(expr) => expr.deeper_than(levels),
        }
    }

    pub(crate) fn check_depth(&self, name: &str) -> Result<(), SpecError> {
        if self.deeper_than(MAX_EXPRESSION_DEPTH) {
            return Err(SpecError::ExpressionTooDeep {
                location: self.location(name),
                max: MAX_EXPRESSION_DEPTH,
            });
        }
        Ok(())
    }

    /// After checking depth, charge each read at the exact id that will
    /// replace it. Unbound reads keep their spelling.
    pub(crate) fn check_size(
        &self,
        name: &str,
        id: Option<&str>,
        bindings: Option<&HashMap<String, String>>,
    ) -> Result<(), SpecError> {
        self.runtime_size(id, bindings, None)?
            .check(MAX_EXPRESSION_SIZE, || self.location(name))
    }

    /// Check every interval table operation against the table it reads.
    fn check_interval_tables(
        &self,
        name: &str,
        id: Option<&str>,
        tables: &HashMap<String, IntervalTable>,
    ) -> Result<(), SpecError> {
        self.runtime_size(id, None, Some((name, tables)))
            .map(|_| ())
    }

    fn runtime_size(
        &self,
        id: Option<&str>,
        bindings: Option<&HashMap<String, String>>,
        tables: Option<(&str, &HashMap<String, IntervalTable>)>,
    ) -> Result<ExpressionSize, SpecError> {
        let mut names = Names {
            bindings,
            // Binding qualifies a rule's selected-year reads with its module.
            module: match self {
                Self::Semantics(_) => id
                    .and_then(|id| id.split_once('#'))
                    .map(|(module, _)| module),
                Self::Judgment(_) => None,
            },
            // A read declares an input even without an explicit inputs block.
            origin: id.and_then(crate::model::public_rule_target),
            tables,
            valid: Ok(()),
        };
        let size = match self {
            Self::Semantics(DerivedSemanticsSpec::Scalar { expr }) => expr.measure(&mut names),
            Self::Semantics(DerivedSemanticsSpec::Judgment { expr }) => expr.measure(&mut names),
            Self::Judgment(expr) => expr.measure(&mut names),
        };
        names.valid.map(|()| size)
    }
}

/// What resolution will do to the names an expression reads, so the count
/// charges each name at the length it will have.
struct Names<'a> {
    /// The replacements for this expression, if relation binding is pending.
    bindings: Option<&'a HashMap<String, String>>,
    /// The module whose `#input.` id a selected-year read becomes.
    module: Option<&'a str>,
    /// The module whose input ids an input slot must fit.
    origin: Option<&'a str>,
    /// This expression's owner and the program's tables, to check the
    /// expression's table reads against.
    tables: Option<(&'a str, &'a HashMap<String, IntervalTable>)>,
    valid: Result<(), SpecError>,
}

impl Default for Names<'_> {
    /// Names as they are, for expressions no resolution will rewrite.
    fn default() -> Self {
        Self {
            bindings: None,
            module: None,
            origin: None,
            tables: None,
            valid: Ok(()),
        }
    }
}

impl Names<'_> {
    fn input(&mut self, slot: &str) {
        if self.valid.is_ok() {
            self.valid = check_input_slot(self.origin, slot);
        }
        self.value(slot);
    }

    /// A name read as a value, which a table's is not.
    fn value(&mut self, name: &str) {
        if let Some((reader, tables)) = self.tables
            && self.valid.is_ok()
            && tables.contains_key(name)
        {
            self.valid = Err(name_read(reader, name).into());
        }
    }

    fn table_operation(&mut self, table: &str, op: &IntervalTableOp) -> ExpressionSize {
        if let Some((reader, tables)) = self.tables
            && self.valid.is_ok()
        {
            self.valid = check_operation(tables, reader, table, op).map_err(SpecError::from);
        }
        ExpressionSize::text(table) + op.columns().map(ExpressionSize::text).sum()
    }

    fn relation(&self, relation: &str) -> ExpressionSize {
        ExpressionSize::text(
            self.bindings
                .and_then(|bindings| bindings.get(relation))
                .map_or(relation, String::as_str),
        )
    }

    /// A selected-year read as `<module>#input.<slot>`, the id binding gives
    /// it. An id already in that form counts once.
    fn input_for_year(&mut self, name: &str) -> ExpressionSize {
        let (slot, prefix) = match name.rsplit_once("#input.") {
            Some((_, slot)) => (slot, 0),
            None => (
                name,
                self.module
                    .map_or(0, |module| module.len().saturating_add("#input.".len())),
            ),
        };
        self.input(slot);
        ExpressionSize::payload(prefix.saturating_add(name.len()))
    }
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
            ScalarValue::Fraction(value) => Self::Decimal {
                value: value.written().normalize().to_string(),
            },
            ScalarValue::Text(value) => Self::Text { value },
            ScalarValue::Date(value) => Self::Date { value },
        }
    }

    /// Whether this value converts, as a literal in a program would.
    pub(crate) fn check_literal(&self) -> Result<(), SpecError> {
        // Only a decimal can fail conversion. Don't clone text to check it.
        if matches!(self, Self::Decimal { .. }) {
            self.to_model()?;
        }
        Ok(())
    }

    /// [`Self::check_literal`] without building an error.
    pub(crate) fn converts(&self) -> bool {
        match self {
            Self::Decimal { value } => Decimal::from_str(value).is_ok(),
            _ => true,
        }
    }

    fn to_model(&self) -> Result<ScalarValue, SpecError> {
        match self {
            Self::Bool { value } => Ok(ScalarValue::Bool(*value)),
            Self::Integer { value } => Ok(ScalarValue::Integer(*value)),
            Self::Decimal { value } => Ok(ScalarValue::Decimal(Decimal::from_str(value).map_err(
                |_| SpecError::InvalidDecimal {
                    literal: bounded_for_error(value),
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
    /// An operation on the row of an interval table that covers `input`.
    IntervalTable {
        table: String,
        op: IntervalTableOp,
        input: Box<ScalarExprSpec>,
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
    /// A `match` that evaluates its subject once: the value of the first arm
    /// whose pattern equals the subject, or `default`, or without one the
    /// error of a `no_match`. Lowering writes a `match` this way when that is
    /// smaller than an `if` chain that repeats the subject, which it writes
    /// otherwise. Additive to the serialized surface, so there is no
    /// artifact-format-version bump. An engine without it refuses the
    /// unknown `kind` on load.
    Match {
        subject: Box<ScalarExprSpec>,
        arms: Vec<MatchArmSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<Box<ScalarExprSpec>>,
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

/// Count the same expansion in both passes. Arithmetic saturates so even a
/// tree too large to represent exceeds the limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExpressionSize {
    pub(crate) nodes: u64,
    pub(crate) bytes: u64,
}

/// Counts saturate at u64::MAX, so the largest value is a lower bound.
fn display_count(value: u64) -> String {
    let mut digits = value.to_string();
    let mut end = digits.len();
    while end > 3 {
        end -= 3;
        digits.insert(end, ',');
    }
    if value == u64::MAX {
        digits.insert_str(0, "at least ");
    }
    digits
}

impl ExpressionSize {
    pub(crate) fn check(
        self,
        max_nodes: u64,
        location: impl FnOnce() -> String,
    ) -> Result<(), SpecError> {
        if self.nodes > max_nodes {
            return Err(SpecError::ExpressionTooLarge {
                location: location(),
                measured: self.nodes,
                max: max_nodes,
            });
        }
        if self.bytes > MAX_EXPRESSION_BYTES {
            return Err(SpecError::ExpressionPayloadTooLarge {
                location: location(),
                measured: self.bytes,
                max: MAX_EXPRESSION_BYTES,
            });
        }
        Ok(())
    }

    pub(crate) fn nodes(nodes: u64) -> Self {
        Self { nodes, bytes: 0 }
    }

    pub(crate) fn text(value: &str) -> Self {
        Self::payload(value.len())
    }

    fn payload(bytes: usize) -> Self {
        Self {
            nodes: 0,
            bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
        }
    }

    fn literal(value: &ScalarValueSpec) -> Self {
        match value {
            ScalarValueSpec::Text { value } | ScalarValueSpec::Decimal { value } => {
                Self::text(value)
            }
            _ => Self::default(),
        }
    }

    /// Charge a fixed two 64-bit words per term on every target so artifact
    /// admission agrees across native and wasm builds.
    pub(crate) fn atom(relation: &str, arity: usize) -> Self {
        Self::text(relation) + Self::atom_terms(arity)
    }

    /// A relation atom without its name.
    fn atom_terms(arity: usize) -> Self {
        Self {
            nodes: 1,
            bytes: u64::try_from(arity).unwrap_or(u64::MAX).saturating_mul(16),
        }
    }
}

/// The nodes a [`ScalarExprSpec::Match`] adds to itself and its parts: an `if`,
/// a comparison and a read of the subject for each arm. Without a wildcard, the
/// fallback and its read of the subject too, beside its copy of the patterns.
pub(crate) fn match_nodes(arms: usize, fallback: bool) -> ExpressionSize {
    let arms = u64::try_from(arms).unwrap_or(u64::MAX);
    ExpressionSize::nodes(
        arms.saturating_mul(3)
            .saturating_add(2 * u64::from(fallback)),
    )
}

/// Whether a `match` is smaller with its subject once than with `copies` of
/// it: 1 + size + copies nodes, not size * copies. Never for a plain name.
pub(crate) fn shares_match_subject(subject: ExpressionSize, copies: usize) -> bool {
    let copies = u64::try_from(copies).unwrap_or(u64::MAX);
    let extra = subject.nodes.saturating_sub(1);
    extra.saturating_mul(copies.saturating_sub(1)) >= 2
}

impl std::ops::Add for ExpressionSize {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            nodes: self.nodes.saturating_add(other.nodes),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }
}

impl std::iter::Sum for ExpressionSize {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |total, item| total + item)
    }
}

/// One arm of a [`ScalarExprSpec::Match`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MatchArmSpec {
    pub pattern: ScalarExprSpec,
    pub value: ScalarExprSpec,
}

/// Every expression directly inside a [`ScalarExprSpec::Match`].
pub(crate) fn match_parts<'a>(
    subject: &'a ScalarExprSpec,
    arms: &'a [MatchArmSpec],
    default: &'a Option<Box<ScalarExprSpec>>,
) -> impl Iterator<Item = &'a ScalarExprSpec> {
    std::iter::once(subject)
        .chain(arms.iter().flat_map(|arm| [&arm.pattern, &arm.value]))
        .chain(default.as_deref())
}

/// [`match_parts`], to rewrite each in place.
pub(crate) fn match_parts_mut<'a>(
    subject: &'a mut ScalarExprSpec,
    arms: &'a mut [MatchArmSpec],
    default: &'a mut Option<Box<ScalarExprSpec>>,
) -> impl Iterator<Item = &'a mut ScalarExprSpec> {
    std::iter::once(subject)
        .chain(
            arms.iter_mut()
                .flat_map(|arm| [&mut arm.pattern, &mut arm.value]),
        )
        .chain(default.as_deref_mut())
}

impl ScalarExprSpec {
    /// Size after conversion, including text in defaults and names as well
    /// as literals. Check depth before recursing through the expression.
    pub(crate) fn runtime_size(&self) -> ExpressionSize {
        self.measure(&mut Names::default())
    }

    fn measure(&self, names: &mut Names<'_>) -> ExpressionSize {
        use ExpressionSize as Size;
        let sum = |items: &[ScalarExprSpec], names: &mut Names<'_>| {
            items.iter().map(|item| item.measure(names)).sum::<Size>()
        };
        let related = |value: &RelatedValueRefSpec, names: &mut Names<'_>| match value {
            RelatedValueRefSpec::Input { name } => {
                names.input(name);
                Size::text(name)
            }
            RelatedValueRefSpec::Derived { name } => Size::text(name),
        };
        let clause = |expr: &Option<Box<JudgmentExprSpec>>, names: &mut Names<'_>| {
            expr.as_deref()
                .map(|expr| expr.measure(names))
                .unwrap_or_default()
        };
        Size::nodes(1)
            + match self {
                Self::Literal { value } => Size::literal(value),
                Self::Input { name } | Self::RoleInput { name, .. } => {
                    names.input(name);
                    Size::text(name)
                }
                Self::InputForYear { input, .. } => names.input_for_year(input),
                Self::Derived { name } | Self::RoleDerived { name, .. } => Size::text(name),
                Self::InputOrElse { name, default } => {
                    names.input(name);
                    Size::text(name) + Size::literal(default)
                }
                Self::PeriodStart | Self::PeriodEnd => Size::default(),
                Self::ParameterLookup { parameter, index } => {
                    names.value(parameter);
                    Size::text(parameter) + index.measure(names)
                }
                Self::IntervalTable { table, op, input } => {
                    names.table_operation(table, op) + input.measure(names)
                }
                Self::Add { items } | Self::Max { items } | Self::Min { items } => {
                    sum(items, names)
                }
                Self::Sub { left, right }
                | Self::Mul { left, right }
                | Self::Div { left, right } => left.measure(names) + right.measure(names),
                Self::Ceil { value } | Self::Floor { value } => value.measure(names),
                Self::CalendarYearsToMonths { years } => years.measure(names),
                Self::DateAddDays { date, days: by }
                | Self::DateAddMonths { date, months: by }
                | Self::DateAddYears { date, years: by } => date.measure(names) + by.measure(names),
                Self::DaysBetween { from, to } => from.measure(names) + to.measure(names),
                Self::OnlyRelated {
                    relation, value, ..
                } => names.relation(relation) + related(value, names),
                Self::CountRelated {
                    relation,
                    where_clause,
                    ..
                } => names.relation(relation) + clause(where_clause, names),
                Self::SumRelated {
                    relation,
                    value,
                    where_clause,
                    ..
                }
                | Self::ExtremeRelated {
                    relation,
                    value,
                    where_clause,
                    ..
                }
                | Self::SingleRelated {
                    relation,
                    value,
                    where_clause,
                    ..
                } => names.relation(relation) + related(value, names) + clause(where_clause, names),
                Self::If {
                    condition,
                    then_expr,
                    else_expr,
                } => condition.measure(names) + then_expr.measure(names) + else_expr.measure(names),
                Self::Match {
                    subject,
                    arms,
                    default,
                } => {
                    let mut size =
                        subject.measure(names) + match_nodes(arms.len(), default.is_none());
                    for arm in arms {
                        // Measured once: a pattern can hold a `match` too.
                        let pattern = arm.pattern.measure(names);
                        size = size + pattern + arm.value.measure(names);
                        if default.is_none() {
                            size = size + pattern;
                        }
                    }
                    match default {
                        Some(default) => size + default.measure(names),
                        None => size,
                    }
                }
                Self::NoMatch { subject, patterns } => {
                    subject.measure(names) + sum(patterns, names)
                }
                Self::OverPeriods { value, n, .. } => {
                    value.measure(names)
                        + n.as_deref()
                            .map(|expr| expr.measure(names))
                            .unwrap_or_default()
                }
            }
    }

    /// Whether this expression nests more than `levels` nodes deep. It
    /// recurses at most `levels + 1` deep, however deep the expression is.
    pub(crate) fn deeper_than(&self, levels: usize) -> bool {
        let Some(below) = levels.checked_sub(1) else {
            return true;
        };
        match self {
            Self::Literal { .. }
            | Self::Input { .. }
            | Self::InputForYear { .. }
            | Self::InputOrElse { .. }
            | Self::Derived { .. }
            | Self::OnlyRelated { .. }
            | Self::RoleInput { .. }
            | Self::RoleDerived { .. }
            | Self::PeriodStart
            | Self::PeriodEnd => false,
            Self::ParameterLookup { index: item, .. } | Self::IntervalTable { input: item, .. } => {
                item.deeper_than(below)
            }
            Self::Add { items } | Self::Max { items } | Self::Min { items } => {
                items.iter().any(|item| item.deeper_than(below))
            }
            Self::Sub { left, right } | Self::Mul { left, right } | Self::Div { left, right } => {
                left.deeper_than(below) || right.deeper_than(below)
            }
            Self::Ceil { value } | Self::Floor { value } => value.deeper_than(below),
            Self::CalendarYearsToMonths { years } => years.deeper_than(below),
            Self::DateAddDays { date, days: by }
            | Self::DateAddMonths { date, months: by }
            | Self::DateAddYears { date, years: by } => {
                date.deeper_than(below) || by.deeper_than(below)
            }
            Self::DaysBetween { from, to } => from.deeper_than(below) || to.deeper_than(below),
            Self::CountRelated { where_clause, .. }
            | Self::SumRelated { where_clause, .. }
            | Self::ExtremeRelated { where_clause, .. }
            | Self::SingleRelated { where_clause, .. } => where_clause
                .as_deref()
                .is_some_and(|clause| clause.deeper_than(below)),
            Self::If {
                condition,
                then_expr,
                else_expr,
            } => {
                condition.deeper_than(below)
                    || then_expr.deeper_than(below)
                    || else_expr.deeper_than(below)
            }
            // As deep as the `if` chain it stands for. The node itself adds no
            // level, so a formula within the bound stays within it.
            Self::Match {
                subject,
                arms,
                default,
            } => {
                let mut left = if arms.is_empty() { below } else { levels };
                subject.deeper_than(below)
                    || arms.iter().any(|arm| {
                        left = left.saturating_sub(1);
                        arm.pattern.deeper_than(left.saturating_sub(1))
                            || arm.value.deeper_than(left)
                    })
                    || default
                        .as_ref()
                        .map_or(left < 2, |default| default.deeper_than(left))
            }
            Self::NoMatch { subject, patterns } => {
                subject.deeper_than(below)
                    || patterns.iter().any(|pattern| pattern.deeper_than(below))
            }
            Self::OverPeriods { value, n, .. } => {
                value.deeper_than(below) || n.as_deref().is_some_and(|n| n.deeper_than(below))
            }
        }
    }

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
            Self::IntervalTable { table, op, input } => Ok(ScalarExpr::IntervalTable {
                table: table.clone(),
                op: op.clone(),
                input: Box::new(input.to_model()?),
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
            Self::Match {
                subject,
                arms,
                default,
            } => {
                let mut chain = match default {
                    Some(default) => default.to_model()?,
                    None => ScalarExpr::NoMatch {
                        subject: Box::new(ScalarExpr::MatchSubject),
                        patterns: arms
                            .iter()
                            .map(|arm| arm.pattern.to_model())
                            .collect::<Result<_, _>>()?,
                    },
                };
                for arm in arms.iter().rev() {
                    chain = ScalarExpr::If {
                        condition: Box::new(JudgmentExpr::Comparison {
                            left: ScalarExpr::MatchSubject,
                            op: ComparisonOp::Eq,
                            right: arm.pattern.to_model()?,
                        }),
                        then_expr: Box::new(arm.value.to_model()?),
                        else_expr: Box::new(chain),
                    };
                }
                Ok(ScalarExpr::Match {
                    subject: Box::new(subject.to_model()?),
                    arms: Box::new(chain),
                })
            }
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
    /// Holds when exactly one item holds. One node here and at run time. It
    /// reads its items in order, once each, and stops at the second that
    /// holds, so outcomes, reads and missing-input faults are those of the
    /// or-of-ands an author would write instead, except that dense can refuse
    /// a mixed-type `if` in an item (`docs/rulespec.md`). Trace text says
    /// `exactly_one(...)`.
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
    /// Size after conversion, including the full `exactly_one` expansion.
    #[cfg(test)]
    pub(crate) fn runtime_size(&self) -> ExpressionSize {
        self.measure(&mut Names::default())
    }

    fn measure(&self, names: &mut Names<'_>) -> ExpressionSize {
        use ExpressionSize as Size;
        let sum = |items: &[JudgmentExprSpec], names: &mut Names<'_>| {
            items.iter().map(|item| item.measure(names)).sum::<Size>()
        };
        let one = Size::nodes(1);
        match self {
            Self::Derived { name } | Self::RoleDerived { name, .. } => one + Size::text(name),
            Self::RelationMember { relation, .. } => one + names.relation(relation),
            Self::SameEntity { .. } => one,
            Self::RelationAtom { relation, terms } => {
                names.relation(relation) + Size::atom_terms(terms.len())
            }
            Self::Exists {
                relation,
                terms,
                body,
                ..
            } => names.relation(relation) + Size::atom_terms(terms.len()) + body.measure(names),
            Self::Comparison { left, right, .. } => {
                one + left.measure(names) + right.measure(names)
            }
            Self::And { items } | Self::Or { items } | Self::ExactlyOne { items } => {
                one + sum(items, names)
            }
            Self::Not { item } => one + item.measure(names),
        }
    }

    /// Whether this expression nests more than `levels` nodes deep (see
    /// [`ScalarExprSpec::deeper_than`]).
    pub(crate) fn deeper_than(&self, levels: usize) -> bool {
        let Some(below) = levels.checked_sub(1) else {
            return true;
        };
        match self {
            Self::Derived { .. }
            | Self::RelationMember { .. }
            | Self::RelationAtom { .. }
            | Self::SameEntity { .. }
            | Self::RoleDerived { .. } => false,
            Self::Exists { body, .. } => body.deeper_than(below),
            Self::Comparison { left, right, .. } => {
                left.deeper_than(below) || right.deeper_than(below)
            }
            Self::And { items } | Self::Or { items } | Self::ExactlyOne { items } => {
                items.iter().any(|item| item.deeper_than(below))
            }
            Self::Not { item } => item.deeper_than(below),
        }
    }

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
            Self::ExactlyOne { items } => Ok(JudgmentExpr::ExactlyOne(
                items
                    .iter()
                    .map(JudgmentExprSpec::to_model)
                    .collect::<Result<Vec<JudgmentExpr>, SpecError>>()?,
            )),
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
                if let Some(table) = program.interval_tables.values().find(|table| {
                    table.name == self.name || table.id.as_deref() == Some(&self.name)
                }) {
                    return SpecError::IntervalTableDatasetInput {
                        reference: self.name.clone(),
                        table: table.name.clone(),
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
mod expression_depth_tests {
    //! [`MAX_EXPRESSION_DEPTH`] and the walk that checks it.

    use super::*;

    fn lit(value: i64) -> ScalarExprSpec {
        ScalarExprSpec::Literal {
            value: ScalarValueSpec::Integer { value },
        }
    }

    fn holds() -> JudgmentExprSpec {
        JudgmentExprSpec::Comparison {
            left: Box::new(lit(0)),
            op: ComparisonOpSpec::Eq,
            right: Box::new(lit(0)),
        }
    }

    /// A deterministic generator, as in `tests/execution.rs`.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((self.0 >> 33) % u64::try_from(bound).expect("bound fits"))
                .expect("value fits")
        }
    }

    /// Any scalar expression about `size` levels deep, every kind reachable.
    fn scalar(rng: &mut Rng, size: usize) -> ScalarExprSpec {
        if size == 0 {
            return match rng.below(10) {
                0 => lit(1),
                1 => ScalarExprSpec::Input { name: "x".into() },
                2 => ScalarExprSpec::InputOrElse {
                    name: "x".into(),
                    default: ScalarValueSpec::Integer { value: 0 },
                },
                3 => ScalarExprSpec::Derived { name: "d".into() },
                4 => ScalarExprSpec::PeriodStart,
                5 => ScalarExprSpec::InputForYear {
                    input: "m#input.x".into(),
                    year: 2026,
                },
                6 => ScalarExprSpec::OnlyRelated {
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Input { name: "x".into() },
                },
                7 => ScalarExprSpec::RoleInput {
                    term: TermSpec::Candidate,
                    name: "x".into(),
                },
                8 => ScalarExprSpec::RoleDerived {
                    term: TermSpec::Anchor,
                    name: "d".into(),
                },
                _ => ScalarExprSpec::PeriodEnd,
            };
        }
        let deep = |rng: &mut Rng| Box::new(scalar(rng, size - 1));
        let any = |rng: &mut Rng| {
            let size = rng.below(size);
            Box::new(scalar(rng, size))
        };
        let both = |rng: &mut Rng| {
            if rng.below(2) == 0 {
                (deep(rng), any(rng))
            } else {
                (any(rng), deep(rng))
            }
        };
        let items = |rng: &mut Rng| {
            let (first, second) = both(rng);
            vec![*first, *second]
        };
        let clause = |rng: &mut Rng| (rng.below(3) > 0).then(|| Box::new(judgment(rng, size - 1)));
        match rng.below(23) {
            0 => ScalarExprSpec::ParameterLookup {
                parameter: "p".into(),
                index: deep(rng),
            },
            1 => ScalarExprSpec::Add { items: items(rng) },
            2 => ScalarExprSpec::Max { items: items(rng) },
            3 => ScalarExprSpec::Min { items: items(rng) },
            4 => {
                let (left, right) = both(rng);
                ScalarExprSpec::Sub { left, right }
            }
            5 => {
                let (left, right) = both(rng);
                ScalarExprSpec::Mul { left, right }
            }
            6 => {
                let (left, right) = both(rng);
                ScalarExprSpec::Div { left, right }
            }
            7 => ScalarExprSpec::Ceil { value: deep(rng) },
            8 => ScalarExprSpec::Floor { value: deep(rng) },
            9 => {
                let (date, days) = both(rng);
                ScalarExprSpec::DateAddDays { date, days }
            }
            10 => {
                let (date, months) = both(rng);
                ScalarExprSpec::DateAddMonths { date, months }
            }
            11 => {
                let (date, years) = both(rng);
                ScalarExprSpec::DateAddYears { date, years }
            }
            12 => {
                let (from, to) = both(rng);
                ScalarExprSpec::DaysBetween { from, to }
            }
            13 => ScalarExprSpec::CountRelated {
                relation: "r".into(),
                current_slot: 1,
                related_slot: 0,
                where_clause: clause(rng),
            },
            14 => ScalarExprSpec::SumRelated {
                relation: "r".into(),
                current_slot: 1,
                related_slot: 0,
                value: RelatedValueRefSpec::Input { name: "x".into() },
                where_clause: clause(rng),
            },
            15 => {
                let condition_size = rng.below(size);
                ScalarExprSpec::If {
                    condition: Box::new(judgment(rng, condition_size)),
                    then_expr: deep(rng),
                    else_expr: any(rng),
                }
            }
            16 if rng.below(2) == 0 => ScalarExprSpec::Match {
                subject: any(rng),
                arms: (0..=rng.below(3))
                    .map(|_| MatchArmSpec {
                        pattern: *any(rng),
                        value: *any(rng),
                    })
                    .collect(),
                default: (rng.below(2) == 0).then(|| any(rng)),
            },
            16 => ScalarExprSpec::NoMatch {
                subject: any(rng),
                patterns: items(rng),
            },
            17 => ScalarExprSpec::OverPeriods {
                over: OverPeriodsKindSpec::SumTopN,
                value: any(rng),
                n: Some(deep(rng)),
            },
            18 => ScalarExprSpec::ExtremeRelated {
                extreme: ExtremeSpec::Max,
                relation: "r".into(),
                current_slot: 1,
                related_slot: 0,
                value: RelatedValueRefSpec::Input { name: "x".into() },
                where_clause: clause(rng),
            },
            19 => ScalarExprSpec::SingleRelated {
                relation: "r".into(),
                current_slot: 1,
                related_slot: 0,
                value: RelatedValueRefSpec::Derived { name: "d".into() },
                where_clause: clause(rng),
            },
            20 => ScalarExprSpec::CalendarYearsToMonths { years: deep(rng) },
            21 => ScalarExprSpec::IntervalTable {
                table: "t".into(),
                op: IntervalTableOp::Marginal { column: "c".into() },
                input: deep(rng),
            },
            _ => scalar(rng, 0),
        }
    }

    /// Any judgment about `size` levels deep, every kind reachable.
    fn judgment(rng: &mut Rng, size: usize) -> JudgmentExprSpec {
        if size == 0 {
            return match rng.below(5) {
                0 => JudgmentExprSpec::Derived { name: "j".into() },
                1 => JudgmentExprSpec::RelationAtom {
                    relation: "r".into(),
                    terms: vec![TermSpec::Candidate, TermSpec::Anchor],
                },
                2 => JudgmentExprSpec::SameEntity {
                    left: TermSpec::Anchor,
                    right: TermSpec::Var(0),
                    negated: true,
                },
                3 => JudgmentExprSpec::RoleDerived {
                    term: TermSpec::Candidate,
                    name: "j".into(),
                },
                _ => JudgmentExprSpec::RelationMember {
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                },
            };
        }
        let items = |rng: &mut Rng| {
            let other = rng.below(size);
            let mut items = vec![judgment(rng, size - 1), judgment(rng, other)];
            if rng.below(2) == 0 {
                items.swap(0, 1);
            }
            items
        };
        match rng.below(6) {
            0 => {
                let right_size = rng.below(size);
                JudgmentExprSpec::Comparison {
                    left: Box::new(scalar(rng, size - 1)),
                    op: ComparisonOpSpec::Lt,
                    right: Box::new(scalar(rng, right_size)),
                }
            }
            1 => JudgmentExprSpec::And { items: items(rng) },
            2 => JudgmentExprSpec::Or { items: items(rng) },
            3 => JudgmentExprSpec::ExactlyOne { items: items(rng) },
            4 => JudgmentExprSpec::Exists {
                relation: "r".into(),
                terms: vec![TermSpec::Var(0), TermSpec::Anchor],
                variable_slot: 0,
                body: Box::new(judgment(rng, size - 1)),
            },
            _ => JudgmentExprSpec::Not {
                item: Box::new(judgment(rng, size - 1)),
            },
        }
    }

    /// The depth of an expression, by plain recursion: the definition the
    /// bounded walk must agree with.
    fn scalar_depth(expr: &ScalarExprSpec) -> usize {
        let deepest = |children: &[&ScalarExprSpec]| {
            children
                .iter()
                .map(|child| scalar_depth(child))
                .max()
                .unwrap_or(0)
        };
        1 + match expr {
            ScalarExprSpec::Literal { .. }
            | ScalarExprSpec::Input { .. }
            | ScalarExprSpec::InputForYear { .. }
            | ScalarExprSpec::InputOrElse { .. }
            | ScalarExprSpec::Derived { .. }
            | ScalarExprSpec::OnlyRelated { .. }
            | ScalarExprSpec::RoleInput { .. }
            | ScalarExprSpec::RoleDerived { .. }
            | ScalarExprSpec::PeriodStart
            | ScalarExprSpec::PeriodEnd => 0,
            ScalarExprSpec::ParameterLookup { index, .. }
            | ScalarExprSpec::IntervalTable { input: index, .. } => scalar_depth(index),
            ScalarExprSpec::Add { items }
            | ScalarExprSpec::Max { items }
            | ScalarExprSpec::Min { items } => deepest(&items.iter().collect::<Vec<_>>()),
            ScalarExprSpec::Sub { left, right }
            | ScalarExprSpec::Mul { left, right }
            | ScalarExprSpec::Div { left, right } => deepest(&[left, right]),
            ScalarExprSpec::Ceil { value } | ScalarExprSpec::Floor { value } => scalar_depth(value),
            ScalarExprSpec::CalendarYearsToMonths { years } => scalar_depth(years),
            ScalarExprSpec::DateAddDays { date, days } => deepest(&[date, days]),
            ScalarExprSpec::DateAddMonths { date, months } => deepest(&[date, months]),
            ScalarExprSpec::DateAddYears { date, years } => deepest(&[date, years]),
            ScalarExprSpec::DaysBetween { from, to } => deepest(&[from, to]),
            ScalarExprSpec::CountRelated { where_clause, .. }
            | ScalarExprSpec::SumRelated { where_clause, .. }
            | ScalarExprSpec::ExtremeRelated { where_clause, .. }
            | ScalarExprSpec::SingleRelated { where_clause, .. } => {
                where_clause.as_deref().map_or(0, judgment_depth)
            }
            ScalarExprSpec::If {
                condition,
                then_expr,
                else_expr,
            } => judgment_depth(condition).max(deepest(&[then_expr, else_expr])),
            // As `deeper_than` counts it: no level of its own, and one for
            // each arm. This arm takes back the level `1 +` adds.
            ScalarExprSpec::Match {
                subject,
                arms,
                default,
            } => {
                let last = default.as_deref().map_or(2, scalar_depth) + arms.len();
                let arms = arms.iter().enumerate().map(|(index, arm)| {
                    index + 1 + scalar_depth(&arm.value).max(1 + scalar_depth(&arm.pattern))
                });
                (1 + scalar_depth(subject))
                    .max(last)
                    .max(arms.max().unwrap_or(0))
                    - 1
            }
            ScalarExprSpec::NoMatch { subject, patterns } => {
                scalar_depth(subject).max(deepest(&patterns.iter().collect::<Vec<_>>()))
            }
            ScalarExprSpec::OverPeriods { value, n, .. } => {
                scalar_depth(value).max(n.as_deref().map_or(0, scalar_depth))
            }
        }
    }

    fn judgment_depth(expr: &JudgmentExprSpec) -> usize {
        1 + match expr {
            JudgmentExprSpec::Derived { .. }
            | JudgmentExprSpec::RelationMember { .. }
            | JudgmentExprSpec::RelationAtom { .. }
            | JudgmentExprSpec::SameEntity { .. }
            | JudgmentExprSpec::RoleDerived { .. } => 0,
            JudgmentExprSpec::Exists { body, .. } => judgment_depth(body),
            JudgmentExprSpec::Comparison { left, right, .. } => {
                scalar_depth(left).max(scalar_depth(right))
            }
            JudgmentExprSpec::And { items }
            | JudgmentExprSpec::Or { items }
            | JudgmentExprSpec::ExactlyOne { items } => {
                items.iter().map(judgment_depth).max().unwrap_or(0)
            }
            JudgmentExprSpec::Not { item } => judgment_depth(item),
        }
    }

    /// On generated expressions of every kind, the bounded walk says an
    /// expression is deeper than `levels` exactly when it is.
    #[test]
    fn the_walk_agrees_with_the_depth_at_every_bound() {
        let mut deepest = 0;
        for seed in 0..3_000_u64 {
            let mut rng = Rng(seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
            let size = usize::try_from(seed % 30).expect("small size");
            let (depth, walk): (usize, Box<dyn Fn(usize) -> bool>) = if seed % 3 == 0 {
                let expr = judgment(&mut rng, size);
                (
                    judgment_depth(&expr),
                    Box::new(move |levels| expr.deeper_than(levels)),
                )
            } else {
                let expr = scalar(&mut rng, size);
                (
                    scalar_depth(&expr),
                    Box::new(move |levels| expr.deeper_than(levels)),
                )
            };
            deepest = deepest.max(depth);
            for levels in 0..=depth + 2 {
                assert_eq!(
                    walk(levels),
                    depth > levels,
                    "seed {seed}: depth {depth} at {levels}"
                );
            }
        }
        assert!(deepest > 25, "the generator reached only {deepest} levels");
    }

    /// The walk recurses at most one level past the bound, so it refuses an
    /// expression of any depth on a small stack.
    #[test]
    fn the_walk_refuses_an_expression_of_any_depth_on_a_small_stack() {
        let mut scalar = lit(1);
        let mut judgment = holds();
        for _ in 0..200_000 {
            scalar = ScalarExprSpec::Ceil {
                value: Box::new(scalar),
            };
            judgment = JudgmentExprSpec::Not {
                item: Box::new(judgment),
            };
        }
        let (scalar_too_deep, judgment_too_deep, scalar, judgment) = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn_scoped(scope, move || {
                    (
                        scalar.deeper_than(MAX_EXPRESSION_DEPTH),
                        judgment.deeper_than(MAX_EXPRESSION_DEPTH),
                        scalar,
                        judgment,
                    )
                })
                .expect("spawn test thread")
                .join()
                .expect("test thread")
        });
        assert!(scalar_too_deep && judgment_too_deep);
        // Dropping a tree 200,000 levels deep recurses through it.
        std::mem::forget((scalar, judgment));
    }

    /// A program is refused for an expression too deep in a rule, in a dated
    /// version of a rule, or in a derived relation's predicate, and the error
    /// names where.
    #[test]
    fn a_program_names_the_expression_that_is_too_deep() {
        let deep = |depth: usize| {
            let mut expr = lit(1);
            for _ in 1..depth {
                expr = ScalarExprSpec::Ceil {
                    value: Box::new(expr),
                };
            }
            expr
        };
        let program = |semantics: ScalarExprSpec,
                       version: ScalarExprSpec,
                       predicate_depth: usize| {
            let mut predicate = holds();
            for _ in 2..predicate_depth {
                predicate = JudgmentExprSpec::Not {
                    item: Box::new(predicate),
                };
            }
            let spec: ProgramSpec = serde_json::from_value(serde_json::json!({
                "relations": [{
                    "name": "r", "arity": 2, "slot_entities": ["Person", "Household"],
                    "derivation": {
                        "source_relation": "s", "current_slot": 1, "related_slot": 0,
                        "predicate": predicate,
                    },
                }],
                "derived": [{
                    "name": "d", "entity": "Household", "dtype": "decimal", "unit": null,
                    "semantics": "scalar", "expr": semantics,
                    "versions": [{"effective_from": "2026-01-01", "semantics": "scalar", "expr": version}],
                }],
            }))
            .expect("program deserializes");
            spec.check_expressions().map_err(|error| error.to_string())
        };
        let at = MAX_EXPRESSION_DEPTH;
        assert_eq!(program(deep(at), deep(at), at), Ok(()));
        let message = |location: &str| format!("{location} nests more than {at} levels deep");
        assert_eq!(
            program(deep(at + 1), deep(at), at),
            Err(message("the expression of derived rule `d`"))
        );
        assert_eq!(
            program(deep(at), deep(at + 1), at),
            Err(message("the expression of derived rule `d`"))
        );
        assert_eq!(
            program(deep(at), deep(at), at + 1),
            Err(message("the predicate of derived relation `r`"))
        );
    }
    /// The kinds main added after the bound was set, each with a judgment
    /// below it (`max_where`/`min_where`, `only` with a filter, and `exists`):
    /// a chain through one of them exactly at the bound passes, and one node
    /// deeper is refused.
    #[test]
    fn each_recursive_relation_kind_is_bounded() {
        let below = |depth: usize| {
            let mut expr = holds();
            for _ in 2..depth {
                expr = JudgmentExprSpec::Not {
                    item: Box::new(expr),
                };
            }
            expr
        };
        let kinds: [(&str, fn(JudgmentExprSpec) -> DerivedSemanticsSpec); 3] = [
            ("extreme_related", |clause| DerivedSemanticsSpec::Scalar {
                expr: ScalarExprSpec::ExtremeRelated {
                    extreme: ExtremeSpec::Min,
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Input { name: "x".into() },
                    where_clause: Some(Box::new(clause)),
                },
            }),
            ("single_related", |clause| DerivedSemanticsSpec::Scalar {
                expr: ScalarExprSpec::SingleRelated {
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Input { name: "x".into() },
                    where_clause: Some(Box::new(clause)),
                },
            }),
            ("exists", |body| DerivedSemanticsSpec::Judgment {
                expr: JudgmentExprSpec::Exists {
                    relation: "r".into(),
                    terms: vec![TermSpec::Var(0), TermSpec::Anchor],
                    variable_slot: 0,
                    body: Box::new(body),
                },
            }),
        ];
        let at = MAX_EXPRESSION_DEPTH;
        for (kind, wrap) in kinds {
            let check = |depth: usize| {
                let semantics = wrap(below(depth - 1));
                let expr = match &semantics {
                    DerivedSemanticsSpec::Scalar { expr } => {
                        assert_eq!(scalar_depth(expr), depth, "{kind}");
                        expr.deeper_than(at)
                    }
                    DerivedSemanticsSpec::Judgment { expr } => {
                        assert_eq!(judgment_depth(expr), depth, "{kind}");
                        expr.deeper_than(at)
                    }
                };
                let mut rule = serde_json::json!({
                    "name": "d", "entity": "Household", "dtype": "decimal", "unit": null,
                });
                let serde_json::Value::Object(fields) =
                    serde_json::to_value(&semantics).expect("semantics serialize")
                else {
                    panic!("semantics serialize to an object");
                };
                rule.as_object_mut().expect("object").extend(fields);
                let spec: ProgramSpec =
                    serde_json::from_value(serde_json::json!({ "derived": [rule] }))
                        .expect("program deserializes");
                (expr, spec.check_expressions().map_err(|e| e.to_string()))
            };
            assert_eq!(check(at), (false, Ok(())), "{kind} at the bound");
            assert_eq!(
                check(at + 1),
                (
                    true,
                    Err(format!(
                        "the expression of derived rule `d` nests more than {at} levels deep"
                    ))
                ),
                "{kind} one past the bound"
            );
        }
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

#[cfg(test)]
mod expression_size_tests {
    //! [`MAX_EXPRESSION_SIZE`] and the count that checks it.

    use super::*;
    use crate::model::{JudgmentExpr, ScalarExpr};

    fn scalar_nodes(expr: &ScalarExpr) -> u64 {
        1 + match expr {
            ScalarExpr::Literal(_)
            | ScalarExpr::Input(_)
            | ScalarExpr::InputForYear { .. }
            | ScalarExpr::InputOrElse { .. }
            | ScalarExpr::Derived(_)
            | ScalarExpr::OnlyRelated { .. }
            | ScalarExpr::RoleInput { .. }
            | ScalarExpr::RoleDerived { .. }
            | ScalarExpr::PeriodStart
            | ScalarExpr::PeriodEnd => 0,
            ScalarExpr::ParameterLookup { index, .. }
            | ScalarExpr::IntervalTable { input: index, .. } => scalar_nodes(index),
            ScalarExpr::Add(items) | ScalarExpr::Max(items) | ScalarExpr::Min(items) => {
                items.iter().map(scalar_nodes).sum()
            }
            ScalarExpr::Sub(left, right)
            | ScalarExpr::Mul(left, right)
            | ScalarExpr::Div(left, right) => scalar_nodes(left) + scalar_nodes(right),
            ScalarExpr::Ceil(value) | ScalarExpr::Floor(value) => scalar_nodes(value),
            ScalarExpr::CalendarYearsToMonths { years } => scalar_nodes(years),
            ScalarExpr::DateAddDays { date, days: by }
            | ScalarExpr::DateAddMonths { date, months: by }
            | ScalarExpr::DateAddYears { date, years: by } => scalar_nodes(date) + scalar_nodes(by),
            ScalarExpr::DaysBetween { from, to } => scalar_nodes(from) + scalar_nodes(to),
            ScalarExpr::CountRelated { where_clause, .. }
            | ScalarExpr::SumRelated { where_clause, .. }
            | ScalarExpr::ExtremeRelated { where_clause, .. }
            | ScalarExpr::SingleRelated { where_clause, .. } => {
                where_clause.as_deref().map_or(0, judgment_nodes)
            }
            ScalarExpr::If {
                condition,
                then_expr,
                else_expr,
            } => judgment_nodes(condition) + scalar_nodes(then_expr) + scalar_nodes(else_expr),
            ScalarExpr::MatchSubject => 0,
            ScalarExpr::Match { subject, arms } => scalar_nodes(subject) + scalar_nodes(arms),
            ScalarExpr::NoMatch { subject, patterns } => {
                scalar_nodes(subject) + patterns.iter().map(scalar_nodes).sum::<u64>()
            }
            ScalarExpr::OverPeriods { value, n, .. } => {
                scalar_nodes(value) + n.as_deref().map_or(0, scalar_nodes)
            }
        }
    }

    fn judgment_nodes(expr: &JudgmentExpr) -> u64 {
        1 + match expr {
            JudgmentExpr::Comparison { left, right, .. } => {
                scalar_nodes(left) + scalar_nodes(right)
            }
            JudgmentExpr::Derived(_)
            | JudgmentExpr::RelationMember { .. }
            | JudgmentExpr::RelationAtom { .. }
            | JudgmentExpr::SameEntity { .. }
            | JudgmentExpr::RoleDerived { .. } => 0,
            JudgmentExpr::Exists { body, .. } => judgment_nodes(body),
            JudgmentExpr::And(items)
            | JudgmentExpr::Or(items)
            | JudgmentExpr::ExactlyOne(items) => items.iter().map(judgment_nodes).sum(),
            JudgmentExpr::Not(item) => judgment_nodes(item),
        }
    }

    /// A deterministic generator, as in `tests/execution.rs`.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((self.0 >> 33) % u64::try_from(bound).expect("bound fits"))
                .expect("value fits")
        }
    }

    fn lit(value: i64) -> ScalarExprSpec {
        ScalarExprSpec::Literal {
            value: ScalarValueSpec::Integer { value },
        }
    }

    /// A judgment about `size` levels deep that `to_model` converts, with
    /// `exactly_one` of two to four operands anywhere.
    fn judgment(rng: &mut Rng, size: usize) -> JudgmentExprSpec {
        judgment_of(rng, size, false)
    }

    fn scalar(rng: &mut Rng, size: usize) -> ScalarExprSpec {
        scalar_of(rng, size, false)
    }

    /// [`judgment`], or with `wide` also the kinds main added for relations
    /// (relation atoms, term comparisons, reads through a term, `exists`,
    /// `min`/`max`/`only` over related entities and selected-year inputs).
    /// Without `wide` it draws exactly what it drew before they existed, so
    /// the pinned figures below still hold.
    fn judgment_of(rng: &mut Rng, size: usize, wide: bool) -> JudgmentExprSpec {
        let judgment = |rng: &mut Rng, size: usize| judgment_of(rng, size, wide);
        let scalar = |rng: &mut Rng, size: usize| scalar_of(rng, size, wide);
        if size == 0 {
            if wide && rng.below(2) == 0 {
                return match rng.below(3) {
                    0 => JudgmentExprSpec::RelationAtom {
                        relation: "r".into(),
                        terms: vec![TermSpec::Candidate, TermSpec::Anchor],
                    },
                    1 => JudgmentExprSpec::SameEntity {
                        left: TermSpec::Anchor,
                        right: TermSpec::Candidate,
                        negated: false,
                    },
                    _ => JudgmentExprSpec::RoleDerived {
                        term: TermSpec::Candidate,
                        name: "j".into(),
                    },
                };
            }
            return match rng.below(3) {
                0 => JudgmentExprSpec::Derived { name: "j".into() },
                1 => JudgmentExprSpec::RelationMember {
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                },
                _ => JudgmentExprSpec::Comparison {
                    left: Box::new(scalar(rng, 0)),
                    op: ComparisonOpSpec::Eq,
                    right: Box::new(lit(1)),
                },
            };
        }
        let items = |rng: &mut Rng, count: usize| {
            (0..count)
                .map(|item| {
                    let size = if item == 0 { size - 1 } else { rng.below(size) };
                    judgment(rng, size)
                })
                .collect()
        };
        if wide && rng.below(4) == 0 {
            return JudgmentExprSpec::Exists {
                relation: "r".into(),
                terms: vec![TermSpec::Var(0), TermSpec::Anchor],
                variable_slot: 0,
                body: Box::new(judgment(rng, size - 1)),
            };
        }
        match rng.below(6) {
            0 => JudgmentExprSpec::Comparison {
                left: Box::new(scalar(rng, size - 1)),
                op: ComparisonOpSpec::Lt,
                right: Box::new(lit(2)),
            },
            1 => JudgmentExprSpec::And {
                items: items(rng, 2),
            },
            2 => JudgmentExprSpec::Or {
                items: items(rng, 3),
            },
            3 => JudgmentExprSpec::Not {
                item: Box::new(judgment(rng, size - 1)),
            },
            _ => {
                let count = 2 + rng.below(3);
                JudgmentExprSpec::ExactlyOne {
                    items: items(rng, count),
                }
            }
        }
    }

    /// A scalar expression about `size` levels deep that `to_model` converts
    /// (see [`judgment_of`] for `wide`).
    fn scalar_of(rng: &mut Rng, size: usize, wide: bool) -> ScalarExprSpec {
        let judgment = |rng: &mut Rng, size: usize| judgment_of(rng, size, wide);
        let scalar = |rng: &mut Rng, size: usize| scalar_of(rng, size, wide);
        if size == 0 {
            if wide && rng.below(2) == 0 {
                return match rng.below(4) {
                    0 => ScalarExprSpec::InputForYear {
                        input: "m#input.x".into(),
                        year: 2026,
                    },
                    1 => ScalarExprSpec::OnlyRelated {
                        relation: "r".into(),
                        current_slot: 1,
                        related_slot: 0,
                        value: RelatedValueRefSpec::Input { name: "b".into() },
                    },
                    2 => ScalarExprSpec::RoleInput {
                        term: TermSpec::Candidate,
                        name: "x".into(),
                    },
                    _ => ScalarExprSpec::RoleDerived {
                        term: TermSpec::Anchor,
                        name: "d".into(),
                    },
                };
            }
            return match rng.below(3) {
                0 => lit(1),
                1 => ScalarExprSpec::Input { name: "x".into() },
                _ => ScalarExprSpec::Derived { name: "d".into() },
            };
        }
        let smaller = |rng: &mut Rng| {
            let size = rng.below(size);
            Box::new(scalar(rng, size))
        };
        if wide && rng.below(8) == 0 {
            return ScalarExprSpec::CalendarYearsToMonths {
                years: Box::new(scalar(rng, size - 1)),
            };
        }
        if wide && rng.below(4) == 0 {
            let where_clause = (rng.below(3) > 0).then(|| Box::new(judgment(rng, size - 1)));
            return if rng.below(2) == 0 {
                ScalarExprSpec::ExtremeRelated {
                    extreme: ExtremeSpec::Max,
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Input { name: "x".into() },
                    where_clause,
                }
            } else {
                ScalarExprSpec::SingleRelated {
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Derived { name: "d".into() },
                    where_clause,
                }
            };
        }
        match rng.below(7) {
            0 => ScalarExprSpec::Add {
                items: vec![scalar(rng, size - 1), *smaller(rng)],
            },
            1 => ScalarExprSpec::Max {
                items: vec![scalar(rng, size - 1), *smaller(rng), lit(0)],
            },
            2 => ScalarExprSpec::Div {
                left: Box::new(scalar(rng, size - 1)),
                right: smaller(rng),
            },
            3 => ScalarExprSpec::If {
                condition: Box::new(judgment(rng, size - 1)),
                then_expr: smaller(rng),
                else_expr: smaller(rng),
            },
            4 => ScalarExprSpec::CountRelated {
                relation: "r".into(),
                current_slot: 1,
                related_slot: 0,
                where_clause: Some(Box::new(judgment(rng, size - 1))),
            },
            5 if rng.below(2) == 0 => ScalarExprSpec::Match {
                subject: Box::new(scalar(rng, size - 1)),
                arms: vec![
                    MatchArmSpec {
                        pattern: lit(1),
                        value: scalar(rng, size - 1)
                    };
                    2
                ],
                default: (rng.below(2) == 0).then(|| smaller(rng)),
            },
            5 => ScalarExprSpec::NoMatch {
                subject: Box::new(scalar(rng, size - 1)),
                patterns: vec![lit(1), lit(2)],
            },
            _ => ScalarExprSpec::OverPeriods {
                over: OverPeriodsKindSpec::SumTopN,
                value: Box::new(scalar(rng, size - 1)),
                n: Some(smaller(rng)),
            },
        }
    }

    /// The count says how many nodes `to_model` builds, on generated
    /// expressions from fixed seeds.
    #[test]
    fn the_count_is_the_number_of_nodes_conversion_builds() {
        let (mut checked, mut largest) = (0, 0);
        for seed in 0..4_000_u64 {
            let mut rng = Rng(seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
            let size = 1 + usize::try_from(seed % 9).expect("small size");
            let (counted, built) = if seed % 2 == 0 {
                let expr = judgment(&mut rng, size);
                (
                    expr.runtime_size().nodes,
                    judgment_nodes(&expr.to_model().expect("converts")),
                )
            } else {
                let expr = scalar(&mut rng, size);
                (
                    expr.runtime_size().nodes,
                    scalar_nodes(&expr.to_model().expect("converts")),
                )
            };
            assert_eq!(counted, built, "seed {seed}");
            checked += 1;
            largest = largest.max(built);
        }
        assert_eq!(checked, 4_000);
        assert_eq!(largest, 1_876, "the generator changed");
    }

    /// Include calendar conversion and the relation variants. The
    /// recursive ones (`exists`, and the `where` of `min`/`max`/`only` over
    /// related entities) each sit above a generated subtree.
    #[test]
    fn the_count_covers_the_relation_kinds() {
        let (mut largest, mut kinds) = (0, std::collections::BTreeSet::new());
        for seed in 0..4_000_u64 {
            let mut rng = Rng(seed.wrapping_add(0x5851_f42d_4c95_7f2d));
            let size = 1 + usize::try_from(seed % 9).expect("small size");
            let (counted, built, json) = if seed % 2 == 0 {
                let expr = judgment_of(&mut rng, size, true);
                (
                    expr.runtime_size().nodes,
                    judgment_nodes(&expr.to_model().expect("converts")),
                    serde_json::to_string(&expr).expect("serializes"),
                )
            } else {
                let expr = scalar_of(&mut rng, size, true);
                (
                    expr.runtime_size().nodes,
                    scalar_nodes(&expr.to_model().expect("converts")),
                    serde_json::to_string(&expr).expect("serializes"),
                )
            };
            assert_eq!(counted, built, "seed {seed}");
            largest = largest.max(built);
            for kind in [
                "\"exists\"",
                "\"extreme_related\"",
                "\"single_related\"",
                "\"relation_atom\"",
                "\"same_entity\"",
                "\"role_derived\"",
                "\"role_input\"",
                "\"input_for_year\"",
                "\"only_related\"",
                "\"calendar_years_to_months\"",
            ] {
                if json.contains(kind) {
                    kinds.insert(kind);
                }
            }
        }
        assert_eq!(kinds.len(), 10, "only {kinds:?} were generated");
        assert!(largest > 300, "the largest was {largest} nodes");
    }

    /// Check each wrapper below at the node limit and one node past it.
    #[test]
    fn each_recursive_relation_kind_counts_toward_the_size_bound() {
        // `or` of `items` derived judgments: `items + 1` nodes, depth 2.
        let or_of = |items: u64| JudgmentExprSpec::Or {
            items: (0..items)
                .map(|_| JudgmentExprSpec::Derived { name: "j".into() })
                .collect(),
        };
        let kinds: [(&str, fn(JudgmentExprSpec) -> DerivedSemanticsSpec); 3] = [
            ("extreme_related", |clause| DerivedSemanticsSpec::Scalar {
                expr: ScalarExprSpec::ExtremeRelated {
                    extreme: ExtremeSpec::Max,
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Input { name: "x".into() },
                    where_clause: Some(Box::new(clause)),
                },
            }),
            ("single_related", |clause| DerivedSemanticsSpec::Scalar {
                expr: ScalarExprSpec::SingleRelated {
                    relation: "r".into(),
                    current_slot: 1,
                    related_slot: 0,
                    value: RelatedValueRefSpec::Input { name: "x".into() },
                    where_clause: Some(Box::new(clause)),
                },
            }),
            ("exists", |body| DerivedSemanticsSpec::Judgment {
                expr: JudgmentExprSpec::Exists {
                    relation: "r".into(),
                    terms: vec![TermSpec::Var(0), TermSpec::Anchor],
                    variable_slot: 0,
                    body: Box::new(body),
                },
            }),
        ];
        let max = MAX_EXPRESSION_SIZE;
        for (kind, wrap) in kinds {
            let check = |nodes: u64| {
                // The wrapper, the `or`, and `nodes - 2` operands.
                let semantics = wrap(or_of(nodes - 2));
                let mut rule = serde_json::json!({
                    "name": "d", "entity": "Household", "dtype": "decimal", "unit": null,
                });
                let serde_json::Value::Object(fields) =
                    serde_json::to_value(&semantics).expect("semantics serialize")
                else {
                    panic!("semantics serialize to an object");
                };
                rule.as_object_mut().expect("object").extend(fields);
                let spec: ProgramSpec =
                    serde_json::from_value(serde_json::json!({ "derived": [rule] }))
                        .expect("program deserializes");
                spec.check_expressions().map_err(|error| error.to_string())
            };
            assert_eq!(check(max), Ok(()), "{kind} at the bound");
            assert_eq!(
                check(max + 1),
                Err("the expression of derived rule `d` expands to 100,001 nodes; the limit is 100,000".to_string()),
                "{kind} one node past the bound"
            );
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            failure_persistence: None,
            ..proptest::test_runner::Config::default()
        })]

        #[test]
        fn payload_counts_utf8_bytes_and_input_defaults(
            text in ".{0,64}", fallback in ".{0,64}", n in 2usize..9,
        ) {
            let item = JudgmentExprSpec::Comparison {
                left: Box::new(ScalarExprSpec::Literal {
                    value: ScalarValueSpec::Text { value: text.clone() },
                }),
                op: ComparisonOpSpec::Eq,
                right: Box::new(ScalarExprSpec::InputOrElse {
                    name: "x".into(),
                    default: ScalarValueSpec::Text { value: fallback.clone() },
                }),
            };
            let expr = JudgmentExprSpec::ExactlyOne { items: vec![item; n] };
            let size = expr.runtime_size();
            let items = u64::try_from(n).unwrap();
            proptest::prop_assert_eq!(size.nodes, 1 + 3 * items);
            let bytes = u64::try_from(text.len() + fallback.len() + 1).unwrap();
            proptest::prop_assert_eq!(size.bytes, items * bytes);
        }

        #[test]
        fn relation_payload_counts_the_name_and_each_argument(arity in 1usize..128) {
            let atom = JudgmentExprSpec::RelationAtom {
                relation: "link".into(),
                terms: vec![TermSpec::Anchor; arity],
            };
            let size = atom.runtime_size();
            proptest::prop_assert_eq!(size.nodes, 1);
            proptest::prop_assert_eq!(size.bytes, 4 + 16 * u64::try_from(arity).unwrap());
        }
    }

    #[test]
    fn size_errors_report_the_count() {
        for n in [100_000_usize, 123_456] {
            let gate = JudgmentExprSpec::ExactlyOne {
                items: vec![
                    JudgmentExprSpec::Derived {
                        name: "hidden_operand".into()
                    };
                    n
                ],
            };
            let spec: ProgramSpec = serde_json::from_value(serde_json::json!({
                "derived": [{"name":"d", "entity":"Household", "dtype":"judgment",
                    "semantics":"judgment", "expr":gate}]
            }))
            .unwrap();
            let message = spec.check_expressions().unwrap_err().to_string();
            let expected = format!(
                "the expression of derived rule `d` expands to {} nodes; the limit is 100000",
                1 + n
            );
            assert_eq!(message.replace(',', ""), expected);
        }
    }

    /// The count saturates instead of overflowing.
    #[test]
    fn the_count_saturates() {
        let most = ExpressionSize {
            nodes: u64::MAX,
            bytes: u64::MAX,
        };
        let size = most + ExpressionSize::nodes(1) + ExpressionSize::text("x");
        assert_eq!((size.nodes, size.bytes), (u64::MAX, u64::MAX));
        assert_eq!(
            ExpressionSize {
                nodes: 1,
                bytes: u64::MAX
            }
            .check(MAX_EXPRESSION_SIZE, || "test".into())
            .unwrap_err()
            .to_string(),
            "test expands to at least 18,446,744,073,709,551,615 payload bytes; the limit is 6,400,000"
        );
    }

    /// A program is refused for an expression too large in a rule, a dated
    /// version, or a derived relation's predicate. The error names the owner.
    #[test]
    fn a_program_names_the_expression_that_is_too_large() {
        // `exactly_one` of `n` comparisons of two literals: 1 + 3n.
        let exactly_one = |n: usize| JudgmentExprSpec::ExactlyOne {
            items: (0..n)
                .map(|_| JudgmentExprSpec::Comparison {
                    left: Box::new(lit(0)),
                    op: ComparisonOpSpec::Eq,
                    right: Box::new(lit(0)),
                })
                .collect(),
        };
        assert_eq!(exactly_one(33_333).runtime_size().nodes, 100_000);
        assert_eq!(exactly_one(33_334).runtime_size().nodes, 100_003);
        let program = |rule: usize, version: usize, predicate: usize| {
            let spec: ProgramSpec = serde_json::from_value(serde_json::json!({
                "relations": [{
                    "name": "r", "arity": 2, "slot_entities": ["Person", "Household"],
                    "derivation": {
                        "source_relation": "s", "current_slot": 1, "related_slot": 0,
                        "predicate": exactly_one(predicate),
                    },
                }],
                "derived": [{
                    "name": "d", "entity": "Household", "dtype": "judgment", "unit": null,
                    "semantics": "judgment", "expr": exactly_one(rule),
                    "versions": [{
                        "effective_from": "2026-01-01", "semantics": "judgment",
                        "expr": exactly_one(version),
                    }],
                }],
            }))
            .expect("program deserializes");
            spec.check_expressions().map_err(|error| error.to_string())
        };
        let message =
            |location: &str| format!("{location} expands to 100,003 nodes; the limit is 100,000");
        assert_eq!(program(33_333, 33_333, 33_333), Ok(()));
        assert_eq!(
            program(33_334, 33_333, 33_333),
            Err(message("the expression of derived rule `d`"))
        );
        assert_eq!(
            program(33_333, 33_334, 33_333),
            Err(message("the expression of derived rule `d`"))
        );
        assert_eq!(
            program(33_333, 33_333, 33_334),
            Err(message("the predicate of derived relation `r`"))
        );
    }
}
