use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::formula::MAX_FORMULA_DEPTH;
use crate::interval_table::{IntervalTableError, IntervalTableSpec};
use crate::source::ModuleSource;

use crate::formula::dtype_named;
use crate::number::read_decimal;
use crate::spec::{
    DTypeSpec, DerivedSemanticsSpec, Expression, IndexedParameterSpec, InputDeclarationSpec,
    InputElection, JudgmentExprSpec, ParameterVersionSpec, ProgramSpec, RelationDerivationSpec,
    RelationPathStepSpec, RelationSpec, ScalarExprSpec, ScalarValueSpec, UnitSpec,
    bounded_for_error, check_input_slot, check_name,
};

/// The only content roots admitted directly below a jurisdiction directory.
pub const RULESPEC_FILESYSTEM_ROOTS: [&str; 5] = [
    "legislation",
    "policies",
    "programs",
    "regulations",
    "statutes",
];

/// Filesystem roots that contain atomic `rulespec/v1` modules.
///
/// `programs/` is deliberately absent: it contains declarative ProgramSpecs
/// consumed by `axiom-compose`, not atomic RuleSpec modules consumed here.
pub const RULESPEC_ATOMIC_ROOTS: [&str; 4] = ["legislation", "policies", "regulations", "statutes"];

#[derive(Debug, Error)]
pub enum RuleSpecError {
    #[error(transparent)]
    Spec(#[from] crate::spec::SpecError),
    #[error("invalid selected-year input: {0}")]
    SelectedYearInput(String),
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` has invalid id `{id}`; expected lowercase kebab-case"
    )]
    InvalidInterpretationId { path: String, id: String },
    #[error("RuleSpec module `{path}` repeats interpretation id `{id}`")]
    DuplicateInterpretationId { path: String, id: String },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` has invalid alternative id `{alternative_id}`; expected lowercase kebab-case"
    )]
    InvalidInterpretationAlternativeId {
        path: String,
        id: String,
        alternative_id: String,
    },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` repeats alternative id `{alternative_id}`"
    )]
    DuplicateInterpretationAlternativeId {
        path: String,
        id: String,
        alternative_id: String,
    },
    #[error("RuleSpec module `{path}` interpretation `{id}` has blank `{field}`: {value:?}")]
    BlankInterpretationField {
        path: String,
        id: String,
        field: String,
        value: String,
    },
    #[error("RuleSpec module `{path}` interpretation `{id}` requires non-empty `{field}`")]
    EmptyInterpretationCollection {
        path: String,
        id: String,
        field: &'static str,
    },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` has noncanonical corpus citation path `{value}`"
    )]
    InvalidInterpretationCitationPath {
        path: String,
        id: String,
        value: String,
    },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` has invalid `{field}` date `{value}`; expected a real YYYY-MM-DD date"
    )]
    InvalidInterpretationDate {
        path: String,
        id: String,
        field: &'static str,
        value: String,
    },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` has invalid `{field}` record `{value}`; expected https://"
    )]
    InvalidInterpretationRecord {
        path: String,
        id: String,
        field: &'static str,
        value: String,
    },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` with status {status:?} has `{field}` {requirement}"
    )]
    InvalidInterpretationStatusFields {
        path: String,
        id: String,
        status: InterpretationStatus,
        field: &'static str,
        requirement: &'static str,
    },
    #[error(
        "RuleSpec module `{path}` interpretation `{id}` affects rules not defined in this document: {names:?}"
    )]
    UnresolvedInterpretationAffects {
        path: String,
        id: String,
        names: Vec<String>,
    },
    #[error(
        "only_related in `{citing}` requires one declared Boolean input `{input}` owned by the related entity: {message}"
    )]
    OnlyRelatedInput {
        citing: String,
        input: String,
        message: String,
    },
    #[error("RuleSpec module `{module}` input `{input}`: {message}")]
    InputElection {
        module: String,
        input: String,
        message: String,
    },
    #[error("RuleSpec module `{module}` `inputs` entry {index} carries an `election` but no name")]
    UnnamedInputElection { module: String, index: usize },
    #[error("yaml parse error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    /// A module reached through the import walk failed to deserialize. Names
    /// the module the YAML belongs to, which may be an import several levels
    /// below the root a caller asked to load: line and column refer to it.
    #[error("RuleSpec module `{target}`: yaml parse error: {error}")]
    ModuleYaml {
        target: String,
        error: serde_yaml::Error,
    },
    /// Names the module that declares the table, which may be an import.
    #[error("RuleSpec module `{path}`: {error}")]
    IntervalTable {
        path: String,
        error: Box<IntervalTableError>,
    },
    #[error("RuleSpec requires exact `format: rulespec/v1`")]
    MissingDiscriminator,
    /// A module reached through the import walk lacks the discriminator.
    #[error("RuleSpec module `{target}` requires exact `format: rulespec/v1`")]
    ModuleMissingDiscriminator { target: String },
    #[error(
        "RuleSpec module `{path}` declares removed top-level `extends`; use `imports` for atomic dependencies and axiom-compose for program composition"
    )]
    ExtendsUnsupported { path: String },
    #[error(
        "RuleSpec module `{path}` declares removed top-level `schema`; use only exact `format: rulespec/v1`"
    )]
    SchemaDiscriminatorUnsupported { path: String },
    #[cfg(feature = "fs")]
    #[error("failed to read RuleSpec file `{path}`: {error}")]
    ReadFile { path: String, error: std::io::Error },
    #[cfg(feature = "fs")]
    #[error("invalid RuleSpec repository root configuration: {message}")]
    RepositoryRootConfiguration { message: String },
    #[cfg(feature = "fs")]
    #[error("invalid filesystem RuleSpec path `{path}`: {message}")]
    InvalidFilesystemPath { path: String, message: String },
    #[cfg(feature = "fs")]
    #[error("invalid composed RuleSpec program `{path}`: {message}")]
    InvalidComposedProgram { path: String, message: String },
    #[error(
        "atomic RuleSpec module `{path}` must not declare module.kind; `composition` is accepted only by the composed-program surface"
    )]
    ModuleKindOnAtomicSurface { path: String },
    #[error(
        "atomic RuleSpec module `{path}` declares removed module.id; canonical path/ModuleSource target is the sole module identity"
    )]
    ModuleIdUnsupported { path: String },
    #[error("RuleSpec import `{target}` in `{path}` could not be resolved")]
    UnresolvedImport { path: String, target: String },
    #[error("RuleSpec import cycle detected at `{path}`")]
    ImportCycle { path: String },
    #[error(
        "`{target}` is not a canonical RuleSpec module target of the form `<jurisdiction>:<relative path without extension>`"
    )]
    InvalidModuleTarget { target: String },
    #[error("module source has no module for `{target}`")]
    ModuleNotFound { target: String },
    #[error(transparent)]
    Source(#[from] crate::source::SourceError),
    /// The formula source failed to lex, parse or lower. A syntax error in a
    /// rule's formula names the rule in `rule`, and the version's
    /// `effective_from` in `effective_from` when the rule has several
    /// versions. Its line and column point into that formula's text as
    /// written, whitespace around it included, not into the YAML file; a
    /// column counts Unicode scalar values from 1. An error found in the
    /// module the loader generates from every formula, such as a lowering
    /// error, names no rule. `docs/rulespec-format.md` ("Formula parse
    /// errors") gives the full rule.
    #[error(
        "failed to parse {}: {error}",
        formula_subject(rule.as_deref(), effective_from.as_ref())
    )]
    Formula {
        rule: Option<String>,
        effective_from: Option<NaiveDate>,
        #[source]
        error: crate::formula::FormulaError,
    },
    /// A version date outside the four-digit years the formula source can
    /// spell. `field` is `effective_from` or `effective_to`.
    #[error(
        "RuleSpec file `{path}` rule `{name}` has {field} {date}, outside the dates a RuleSpec version can take (0000-01-01 to 9999-12-31)"
    )]
    EffectiveDateOutOfRange {
        path: String,
        name: String,
        field: &'static str,
        date: NaiveDate,
    },
    /// `name` and `entity` are copied into the generated formula source
    /// unquoted, so each must lex as exactly one token.
    #[error("RuleSpec rule {name:?} has {field} {value:?}; it must be exactly one {expected}")]
    InvalidFormulaField {
        name: String,
        field: &'static str,
        value: String,
        expected: &'static str,
    },
    /// The generated formula source indents every formula line, which would
    /// change the value of a string literal that spans a line feed. `line`
    /// and `col` locate the literal's opening quote in the formula text
    /// before trimming; `col` counts Unicode scalar values from 1.
    #[error(
        "RuleSpec rule `{name}` has a line break inside the string literal at formula line {line}, column {col}; write it as the \\n escape"
    )]
    MultilineStringLiteral {
        name: String,
        line: usize,
        col: usize,
    },
    /// An unclosed `"""` block would hide the rest of the generated source.
    #[error("RuleSpec rule `{name}` has a formula whose `\"\"\"` block is never closed")]
    UnterminatedFormulaBlock { name: String },
    #[error("RuleSpec rule `{name}` uses unsupported kind `{kind}`")]
    UnsupportedRuleKind { name: String, kind: String },
    #[error("RuleSpec rule `{name}` must declare `kind`")]
    MissingRuleKind { name: String },
    #[error(
        "RuleSpec rule `{name}` declares `rounding` but has kind `{kind}`; output rounding applies only to `derived` currency rules"
    )]
    RoundingOnNonDerivedRule { name: String, kind: String },
    /// A bare read of a reserved name never reaches a declaration of it.
    #[error(
        "[reserved_declaration_name] `{name}` is declared in `{path}` as {kind}, but the name is reserved: {reason}; rename it"
    )]
    ReservedDeclarationName {
        kind: &'static str,
        name: String,
        path: String,
        reason: &'static str,
    },
    /// Each bare read of a name reaches one declaration, so two declarations
    /// of different kinds would give one name two meanings.
    #[error(
        "[declaration_name_clash] `{name}` is declared in `{first_path}` as {first} and in `{second_path}` as {second}; each bare `{name}` would read just one of them, so one name would mean two things; rename one"
    )]
    DeclarationNameClash {
        name: String,
        first: &'static str,
        first_path: String,
        second: &'static str,
        second_path: String,
    },
    #[error(
        "RuleSpec file `{path}` rule `{name}` declares unsupported `default`; rule-level defaults have no defined semantics, so remove it and express the fallback explicitly in the formula"
    )]
    UnsupportedDefault { path: String, name: String },
    #[error("RuleSpec rule `{name}` has no formula version")]
    MissingFormula { name: String },
    #[error("RuleSpec rule `{name}` has a formula version without effective_from")]
    MissingEffectiveFrom { name: String },
    #[error(
        "RuleSpec file `{path}` rule `{name}` declares more than one version effective from {effective_from}; give every version a unique effective_from"
    )]
    DuplicateEffectiveFrom {
        path: String,
        name: String,
        effective_from: NaiveDate,
    },
    #[error(
        "RuleSpec file `{path}` rule `{name}` has overlapping explicit version ranges: {first_from}..{first_to} overlaps the version starting {second_from}; end the first version before {second_from}"
    )]
    OverlappingVersionRanges {
        path: String,
        name: String,
        first_from: NaiveDate,
        first_to: NaiveDate,
        second_from: NaiveDate,
    },
    #[error("RuleSpec parameter table `{name}` has values but no indexed_by")]
    MissingIndexedBy { name: String },
    #[error(
        "RuleSpec files must declare runtime predicates as `rules[].kind: data_relation`, not top-level `relations`"
    )]
    TopLevelRelationsUnsupported,
    #[error(
        "RuleSpec rule `{name}` must declare runtime predicate arity under `data_relation.arity`, not top-level `arity`"
    )]
    TopLevelArityUnsupported { name: String },
    #[error("RuleSpec data relation `{name}` must declare data_relation.arity")]
    MissingDataRelationArity { name: String },
    #[error(
        "RuleSpec data relation `{name}` declares {argument_count} {argument_word}, but has arity {arity}; declare exactly one entity kind per relation slot"
    )]
    DataRelationArgumentCountMismatch {
        name: String,
        arity: usize,
        argument_count: usize,
        argument_word: &'static str,
    },
    #[error("RuleSpec derived relation `{name}` must declare derived_relation")]
    MissingDerivedRelation { name: String },
    #[error("RuleSpec derived relation `{name}` must declare derived_relation.arity")]
    MissingDerivedRelationArity { name: String },
    #[error("RuleSpec derived relation `{name}` must declare derived_relation.source_relation")]
    MissingDerivedRelationSource { name: String },
    #[error(
        "relation_path_source_conflict: RuleSpec derived relation `{name}` cannot declare both source_relation and source_path"
    )]
    RelationPathSourceConflict { name: String },
    #[error(
        "relation_path_requires_binary_declaration: RuleSpec path-sourced relation `{name}` must explicitly declare arity: 2, slot_entities and distinct current_slot and related_slot"
    )]
    RelationPathRequiresBinaryDeclaration { name: String },
    #[error(
        "relation_path_forbidden_field: RuleSpec path-sourced relation `{name}` cannot declare {field}"
    )]
    RelationPathForbiddenField { name: String, field: &'static str },
    #[error(
        "relation_path_empty: RuleSpec derived relation `{name}` must declare at least one source_path step"
    )]
    RelationPathEmpty { name: String },
    #[error(
        "RuleSpec derived relation `{name}` must declare exactly one membership formula version"
    )]
    InvalidDerivedRelationFormulaVersions { name: String },
    #[error("RuleSpec source relation `{name}` must declare source_relation")]
    MissingSourceRelation { name: String },
    #[error("RuleSpec source relation `{name}` must declare source_relation.type")]
    MissingSourceRelationType { name: String },
    #[error("RuleSpec source relation `{name}` must declare source_relation.target")]
    MissingSourceRelationTarget { name: String },
    #[error("RuleSpec source relation `{name}` has non-absolute `{field}` reference `{value}`")]
    InvalidSourceRelationReference {
        name: String,
        field: String,
        value: String,
    },
    #[error(
        "RuleSpec source relation `{name}` with type `{relation_type}` must declare source_relation.basis.delegation"
    )]
    MissingSourceRelationDelegation { name: String, relation_type: String },
    #[error(
        "RuleSpec amendment source relation `{name}` must declare source_relation.amendment.operation"
    )]
    MissingAmendmentOperation { name: String },
    #[error(
        "RuleSpec amendment source relation `{name}` must declare source_relation.amendment.effective"
    )]
    MissingAmendmentEffective { name: String },
    #[error(
        "RuleSpec source relation `{name}` cannot include executable formula, version, table, or runtime relation fields"
    )]
    SourceRelationHasExecutableBody { name: String },
    #[error(
        "RuleSpec source relation `{name}` sets target `{target}`, but the target does not resolve to a parameter in the merged program"
    )]
    SourceRelationSetTargetNotParameter { name: String, target: String },
    #[error(
        "RuleSpec source relation `{name}` sets value `{value}`, but the value does not resolve to a parameter in the merged program"
    )]
    SourceRelationSetValueNotParameter { name: String, value: String },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` to `{target}` because their indexed_by values differ"
    )]
    SourceRelationSetIndexedByMismatch {
        name: String,
        target: String,
        value: String,
    },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` to `{target}` because their units differ"
    )]
    SourceRelationSetUnitMismatch {
        name: String,
        target: String,
        value: String,
    },
    #[error(
        "RuleSpec source relation `{name}` sets target `{target}`, but the target does not resolve to an executable parameter or derived rule in the merged program"
    )]
    SourceRelationSetTargetNotExecutable { name: String, target: String },
    #[error(
        "RuleSpec source relation `{name}` sets value `{value}`, but the value does not resolve to an executable parameter or derived rule in the merged program"
    )]
    SourceRelationSetValueNotExecutable { name: String, value: String },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` ({value_kind}) to `{target}` ({target_kind})"
    )]
    SourceRelationSetKindMismatch {
        name: String,
        target: String,
        value: String,
        target_kind: String,
        value_kind: String,
    },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` to `{target}` because their columns or the types of their bounds differ"
    )]
    SourceRelationSetColumnsMismatch {
        name: String,
        target: String,
        value: String,
    },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` to `{target}` because their derived entities differ"
    )]
    SourceRelationSetEntityMismatch {
        name: String,
        target: String,
        value: String,
    },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` to `{target}` because their derived dtypes differ"
    )]
    SourceRelationSetDTypeMismatch {
        name: String,
        target: String,
        value: String,
    },
    #[error(
        "RuleSpec source relation `{name}` cannot bind `{value}` to `{target}` because their derived periods differ"
    )]
    SourceRelationSetPeriodMismatch {
        name: String,
        target: String,
        value: String,
    },
    #[error("RuleSpec relation `{name}` is declared with conflicting arities {existing} and {new}")]
    RelationArityConflict {
        name: String,
        existing: usize,
        new: usize,
    },
    #[error(
        "RuleSpec relation `{name}` is declared with conflicting slot entity kinds {existing:?} and {new:?}"
    )]
    RelationSlotEntitiesConflict {
        name: String,
        existing: Vec<String>,
        new: Vec<String>,
    },
    /// All relation references that cannot be bound in the modules that read them.
    #[error("{}", format_relation_references(references))]
    RelationReferences {
        references: Vec<RelationReferenceError>,
    },
    #[error(
        "`{citing}` aggregates relation `{relation}` from entity `{entity}`, but every slot of the relation ({slot_entities:?}) holds `{entity}`, so the aggregation direction is ambiguous. Wrap the relation in a `derived_relation` whose explicit `current_slot` and `related_slot` say which side the rule aggregates from"
    )]
    AmbiguousRelationDirection {
        relation: String,
        citing: String,
        entity: String,
        slot_entities: Vec<String>,
    },
    #[error(
        "derived relation `{relation}` omits `current_slot` or `related_slot`, and the slots its source would default to both hold the same kind ({slot_entities:?}), so its direction cannot be read from the kinds. State `current_slot` and `related_slot` explicitly"
    )]
    AmbiguousDerivedRelationSlots {
        relation: String,
        slot_entities: Vec<String>,
    },
    #[error(
        "RuleSpec program declares unit `{name}` with conflicting kinds `{first}` and `{second}`; keep one declaration or make repeated declarations identical"
    )]
    ConflictingUnitDeclarations {
        name: String,
        first: String,
        second: String,
    },
    #[error(
        "RuleSpec module `{path}` declares source_verification.source_sha256 `{value}`, which is not a 64-character hexadecimal SHA-256 digest"
    )]
    InvalidSourceSha256 { path: String, value: String },
    #[error("RuleSpec module `{path}` declares non-canonical corpus_citation_path `{value}`")]
    InvalidCorpusCitationPath { path: String, value: String },
    #[error(
        "RuleSpec module `{path}` declares removed plural `corpus_citation_paths`; every source/proof node must declare exactly one singular `corpus_citation_path`"
    )]
    PluralCorpusCitationPaths { path: String },
    #[error("RuleSpec module `{path}`: {message}")]
    InvalidKey { path: String, message: String },
    /// Lowering refused a rule that lacks something it must declare, and the
    /// rule has unknown keys, which may be why. `error` is the refusal, one of
    /// the variants that say what a rule must declare. No other error is
    /// wrapped.
    #[error("{error}\n{keys}")]
    WithUnknownKeys {
        #[source]
        error: Box<RuleSpecError>,
        keys: RuleSpecDiagnosticReport,
    },
    #[error("strict RuleSpec validation failed:\n{0}")]
    StrictDiagnostics(RuleSpecDiagnosticReport),
}

/// One refused read, with the declarations relevant to its diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RelationReferenceError {
    /// The rule or derived relation that reads the name.
    pub citing: String,
    pub relation: String,
    pub code: RelationReferenceCode,
    /// The competing targets, or those found outside the reader's scope.
    pub declarations: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RelationReferenceCode {
    Ambiguous,
    NotImported,
    InvalidId,
}

impl fmt::Display for RelationReferenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let declarations = self
            .declarations
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let citing = &self.citing;
        let relation = bounded_for_error(&self.relation);
        match self.code {
            RelationReferenceCode::Ambiguous => write!(
                formatter,
                "[ambiguous_relation_reference] `{citing}` reads relation `{relation}`. Matching relations are {declarations}. Use distinct aliases, declare `{relation}` locally, or narrow the imports."
            ),
            RelationReferenceCode::NotImported => write!(
                formatter,
                "[relation_not_imported] `{citing}` reads relation `{relation}`, which neither its module nor its imports declare. The program declares {declarations}. Import the declaring module or declare `{relation}` in the module that reads it."
            ),
            RelationReferenceCode::InvalidId => write!(
                formatter,
                "[invalid_relation_id] `{citing}` reads relation `{relation}`. Use a short name or a canonical module target followed by `#relation.` and a relation name."
            ),
        }
    }
}

fn format_relation_references(references: &[RelationReferenceError]) -> String {
    references
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// An error in the generated module names no rule.
impl From<crate::formula::FormulaError> for RuleSpecError {
    fn from(error: crate::formula::FormulaError) -> Self {
        RuleSpecError::Formula {
            rule: None,
            effective_from: None,
            error,
        }
    }
}

/// What [`RuleSpecError::Formula`] failed to parse: one rule's formula, or
/// the generated module when no rule is known.
fn formula_subject(rule: Option<&str>, effective_from: Option<&NaiveDate>) -> String {
    match (rule, effective_from) {
        (Some(rule), Some(date)) => {
            format!("the formula of RuleSpec rule `{rule}` effective from {date}")
        }
        (Some(rule), None) => format!("the formula of RuleSpec rule `{rule}`"),
        (None, _) => "RuleSpec formula".to_string(),
    }
}

/// The first and last dates whose year the formula lexer reads: four digits.
pub(crate) const FIRST_FORMULA_DATE: NaiveDate =
    NaiveDate::from_ymd_opt(0, 1, 1).expect("a valid date");
pub(crate) const LAST_FORMULA_DATE: NaiveDate =
    NaiveDate::from_ymd_opt(9999, 12, 31).expect("a valid date");

/// Parse `written`, a formula as the YAML holds it, trimmed as the loader
/// trims it, and attribute any error to `rule`. `parse` sees the trimmed
/// text; a parse error's position is moved back by the whitespace the trim
/// removed, so it counts from the formula as written. Every path that parses
/// a trimmed formula goes through here, so their positions agree.
fn parse_trimmed_formula<T>(
    written: &str,
    rule: &str,
    effective_from: Option<NaiveDate>,
    parse: impl FnOnce(&str) -> Result<T, crate::formula::FormulaError>,
) -> Result<T, RuleSpecError> {
    use crate::formula::FormulaError;

    let trimmed = written.trim();
    parse(trimmed).map_err(|error| {
        let error = match error {
            FormulaError::Parse { line, col, message } => {
                let leading = &written[..written.len() - written.trim_start().len()];
                let lines_before = leading.matches('\n').count();
                let line_start = leading.rfind('\n').map_or(0, |index| index + 1);
                let col = if line == 1 {
                    col + leading[line_start..].chars().count()
                } else {
                    col
                };
                FormulaError::Parse {
                    line: line + lines_before,
                    col,
                    message,
                }
            }
            other => other,
        };
        RuleSpecError::Formula {
            rule: Some(rule.to_string()),
            effective_from,
            error,
        }
    })
}

/// Options for RuleSpec semantic lowering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuleSpecLoweringOptions {
    /// Promote compatibility diagnostics to hard errors.
    pub strict: bool,
}

impl RuleSpecLoweringOptions {
    pub const fn strict() -> Self {
        Self { strict: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleSpecDiagnosticCode {
    UnknownKey,
    NonExhaustiveMatch,
    InvalidRelationArgumentEntityShape,
    UnknownRelationArgumentEntity,
}

impl RuleSpecDiagnosticCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownKey => "unknown_rulespec_key",
            Self::NonExhaustiveMatch => "non_exhaustive_match",
            Self::InvalidRelationArgumentEntityShape => "invalid_relation_argument_entity_shape",
            Self::UnknownRelationArgumentEntity => "unknown_relation_argument_entity",
        }
    }

    pub const fn is_relation_entity(self) -> bool {
        matches!(
            self,
            Self::InvalidRelationArgumentEntityShape | Self::UnknownRelationArgumentEntity
        )
    }
}

/// A compatibility diagnostic produced while lowering a RuleSpec module.
///
/// Diagnostics are warnings under the default options and errors under
/// [`RuleSpecLoweringOptions::strict`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleSpecDiagnostic {
    pub code: RuleSpecDiagnosticCode,
    /// Canonical module target, or `<memory>` for an in-memory document.
    pub path: String,
    pub rule: String,
    pub occurrences: usize,
    /// Human-readable detail without the path or diagnostic code. Keeping
    /// those separate lets compiler hosts preserve exact module attribution.
    pub message: String,
}

impl fmt::Display for RuleSpecDiagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "RuleSpec file `{}`: {}", self.path, self.message)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleSpecDiagnosticReport {
    pub diagnostics: Vec<RuleSpecDiagnostic>,
}

impl fmt::Display for RuleSpecDiagnosticReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 {
                formatter.write_str("\n")?;
            }
            if diagnostic.code == RuleSpecDiagnosticCode::UnknownKey {
                write!(formatter, "[{}] ", diagnostic.code.as_str())?;
            }
            write!(formatter, "{diagnostic}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct RuleSpecLoweringOutcome {
    pub program: ProgramSpec,
    pub diagnostics: Vec<RuleSpecDiagnostic>,
    /// The module texts a loader read to lower `program`. Set by the loaders
    /// below; `None` when a [`RulesDocument`] was lowered directly.
    pub source: Option<RuleSpecSourceTexts>,
    /// The names the modules declare, which tell a declared input from a name
    /// that only a formula has.
    pub names: RuleSpecNames,
}

/// The names every module of a program declares, imports included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleSpecNames {
    pub rules: BTreeSet<String>,
    /// The entries of the modules' `inputs:` blocks.
    pub inputs: BTreeSet<String>,
}

impl RuleSpecNames {
    /// The declared name that `name` is most likely a misspelling of: within
    /// one edit, or two for a name of eight bytes or more. Names of law often
    /// differ by a word, so a looser match would mostly be wrong. It is `name`
    /// itself when a rule has that name and the formula reads it as an input
    /// all the same.
    pub(crate) fn nearest(&self, name: &str) -> Option<&str> {
        if let Some(rule) = self.rules.get(name) {
            return Some(rule);
        }
        let limit = match name.len() {
            0..=3 => return None,
            4..=7 => 1,
            _ => 2,
        };
        self.rules
            .iter()
            .chain(&self.inputs)
            .filter_map(|known| Some((edit_distance(name, known, limit)?, known.as_str())))
            .min()
            .map(|(_, known)| known)
    }
}

/// Every module text a loader read to lower a program, the root included,
/// each with the SHA-256 of its exact text. A compiled artifact records it as
/// its `source_closure`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleSpecSourceTexts {
    /// The root module's canonical target; `None` for an originless root (an
    /// in-memory string or a composition file).
    pub root: Option<String>,
    /// `(target, sha256)` in the order the loader read them, with 64
    /// lowercase hex digits per digest. The originless root has no target.
    pub modules: Vec<(Option<String>, String)>,
}

fn text_sha256(text: &str) -> String {
    crate::digest::hex(&crate::digest::sha256(text.as_bytes()))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RulesDocument {
    #[serde(skip)]
    #[doc(hidden)]
    pub key_diagnostics: Vec<RuleSpecDiagnostic>,
    /// Retained for validation of only_related and selected-year reads, and
    /// for the elections it declares; every other key stays inert.
    #[serde(default)]
    pub inputs: serde_yaml::Value,
    #[serde(skip)]
    #[doc(hidden)]
    pub imported_input_declarations: Vec<(Option<String>, serde_yaml::Value)>,
    #[serde(skip)]
    #[doc(hidden)]
    pub input_origin: Option<String>,
    /// The canonical targets each loaded module imports directly, keyed by
    /// the module's origin (`None` for an originless composition root).
    /// Lowering resolves a relation short name a module does not declare in
    /// that module's own import closure. A missing entry means no imports,
    /// including in a document assembled through the Rust API.
    #[serde(skip)]
    #[doc(hidden)]
    pub module_imports: Vec<(Option<String>, Vec<String>)>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub imports: Vec<String>,
    #[serde(default)]
    pub module: Option<ModuleMetadata>,
    #[serde(default)]
    pub units: Vec<UnitSpec>,
    #[serde(default)]
    pub relations: Vec<RelationSpec>,
    #[serde(default)]
    pub rules: Vec<RuleDefinition>,
}

/// Module-level metadata block of a RuleSpec document. Every field is
/// optional; the whole block is descriptive and inert — it never affects
/// lowering output names, compilation, or execution. The lowered
/// [`ProgramSpec`] keeps the (merged) root module's metadata so tooling
/// reading a loaded module or a compiled artifact can see it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModuleMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_verification: Option<SourceVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding_provenance: Option<EncodingProvenance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation: Vec<ValidationRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::schema::interpretations_json_schema")
    )]
    pub interpretations: Vec<Interpretation>,
}

impl ModuleMetadata {
    pub(crate) fn check_names(&self) -> Result<(), crate::spec::SpecError> {
        for interpretation in &self.interpretations {
            check_name("interpretation id", &interpretation.id)?;
            for alternative in &interpretation.alternatives {
                check_name("alternative id", &alternative.id)?;
            }
        }
        Ok(())
    }

    /// Validate the shape of declared metadata. `path` names the module for
    /// error reporting: the file path for filesystem loads, the canonical
    /// target for source-backed loads, or the module id / `<memory>` for
    /// in-memory strings.
    pub(crate) fn validate(&self, path: &str) -> Result<(), RuleSpecError> {
        self.check_names()?;
        if let Some(verification) = self.source_verification.as_ref()
            && !is_canonical_corpus_citation_path(&verification.corpus_citation_path)
        {
            return Err(RuleSpecError::InvalidCorpusCitationPath {
                path: path.to_string(),
                value: bounded_for_error(&verification.corpus_citation_path),
            });
        }
        if let Some(sha) = self
            .source_verification
            .as_ref()
            .and_then(|verification| verification.source_sha256.as_deref())
            && (sha.len() != 64 || !sha.chars().all(|ch| ch.is_ascii_hexdigit()))
        {
            return Err(RuleSpecError::InvalidSourceSha256 {
                path: path.to_string(),
                value: bounded_for_error(sha),
            });
        }
        let mut ids = HashSet::new();
        for interpretation in &self.interpretations {
            interpretation.validate(path)?;
            if !ids.insert(&interpretation.id) {
                return Err(RuleSpecError::DuplicateInterpretationId {
                    path: path.to_string(),
                    id: bounded_for_error(&interpretation.id),
                });
            }
        }
        Ok(())
    }
}

/// An adopted reading of ambiguous, conflicting, or nonliteral source text.
/// Descriptive only: the encoder verifies excerpts against the corpus.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Interpretation {
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub id: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub question: String,
    pub texts: Vec<InterpretationText>,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub reading: String,
    pub alternatives: Vec<InterpretationAlternative>,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub basis: String,
    pub status: InterpretationStatus,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub ruling: Option<InterpretationRuling>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub confirmation: Option<InterpretationConfirmation>,
    #[serde(deserialize_with = "deserialize_strict_string_list")]
    pub affects: Vec<String>,
}

/// A verbatim provision in tension with another reading.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InterpretationText {
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub corpus_citation_path: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub excerpt: String,
}

/// Another reading and its optional effect on the result.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InterpretationAlternative {
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub id: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub reading: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_strict_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub effect: Option<String>,
}

/// An organisation's ruling, linked to its public record.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InterpretationRuling {
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub by: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub date: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub record: String,
}

/// The publisher organisation's words confirming or contradicting a reading.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InterpretationConfirmation {
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub by: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub date: String,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub excerpt: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_strict_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub record: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum InterpretationStatus {
    Open,
    Ruled,
    Confirmed,
    Contradicted,
}

impl<'de> Deserialize<'de> for InterpretationStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = deserialize_strict_string(deserializer)?;
        match value.as_str() {
            "open" => Ok(Self::Open),
            "ruled" => Ok(Self::Ruled),
            "confirmed" => Ok(Self::Confirmed),
            "contradicted" => Ok(Self::Contradicted),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["open", "ruled", "confirmed", "contradicted"],
            )),
        }
    }
}

fn is_interpretation_id(value: &str) -> bool {
    value.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

impl Interpretation {
    fn validate(&self, path: &str) -> Result<(), RuleSpecError> {
        if !is_interpretation_id(&self.id) {
            return Err(RuleSpecError::InvalidInterpretationId {
                path: path.to_string(),
                id: bounded_for_error(&self.id),
            });
        }
        for (field, value) in [
            ("question", &self.question),
            ("reading", &self.reading),
            ("basis", &self.basis),
        ] {
            self.validate_nonblank(path, field, value)?;
        }
        for (field, empty) in [
            ("texts", self.texts.is_empty()),
            ("alternatives", self.alternatives.is_empty()),
            ("affects", self.affects.is_empty()),
        ] {
            if empty {
                return Err(RuleSpecError::EmptyInterpretationCollection {
                    path: path.to_string(),
                    id: bounded_for_error(&self.id),
                    field,
                });
            }
        }
        for (index, text) in self.texts.iter().enumerate() {
            if !is_canonical_corpus_citation_path(&text.corpus_citation_path) {
                return Err(RuleSpecError::InvalidInterpretationCitationPath {
                    path: path.to_string(),
                    id: bounded_for_error(&self.id),
                    value: bounded_for_error(&text.corpus_citation_path),
                });
            }
            self.validate_nonblank(path, &format!("texts[{index}].excerpt"), &text.excerpt)?;
        }
        let mut alternative_ids = HashSet::new();
        for (index, alternative) in self.alternatives.iter().enumerate() {
            if !is_interpretation_id(&alternative.id) {
                return Err(RuleSpecError::InvalidInterpretationAlternativeId {
                    path: path.to_string(),
                    id: bounded_for_error(&self.id),
                    alternative_id: bounded_for_error(&alternative.id),
                });
            }
            if !alternative_ids.insert(&alternative.id) {
                return Err(RuleSpecError::DuplicateInterpretationAlternativeId {
                    path: path.to_string(),
                    id: bounded_for_error(&self.id),
                    alternative_id: bounded_for_error(&alternative.id),
                });
            }
            self.validate_nonblank(
                path,
                &format!("alternatives[{index}].reading"),
                &alternative.reading,
            )?;
        }
        for (field, present, required) in [
            (
                "ruling",
                self.ruling.is_some(),
                self.status != InterpretationStatus::Open,
            ),
            (
                "confirmation",
                self.confirmation.is_some(),
                matches!(
                    self.status,
                    InterpretationStatus::Confirmed | InterpretationStatus::Contradicted
                ),
            ),
        ] {
            if present != required {
                return Err(RuleSpecError::InvalidInterpretationStatusFields {
                    path: path.to_string(),
                    id: bounded_for_error(&self.id),
                    status: self.status,
                    field,
                    requirement: if required { "required" } else { "forbidden" },
                });
            }
        }
        if let Some(ruling) = &self.ruling {
            self.validate_nonblank(path, "ruling.by", &ruling.by)?;
            self.validate_date(path, "ruling.date", &ruling.date)?;
            self.validate_record(path, "ruling.record", &ruling.record)?;
        }
        if let Some(confirmation) = &self.confirmation {
            self.validate_nonblank(path, "confirmation.by", &confirmation.by)?;
            self.validate_nonblank(path, "confirmation.excerpt", &confirmation.excerpt)?;
            self.validate_date(path, "confirmation.date", &confirmation.date)?;
            if let Some(record) = &confirmation.record {
                self.validate_record(path, "confirmation.record", record)?;
            }
        }
        Ok(())
    }

    fn validate_nonblank(&self, path: &str, field: &str, value: &str) -> Result<(), RuleSpecError> {
        if value.trim().is_empty() {
            return Err(RuleSpecError::BlankInterpretationField {
                path: path.to_string(),
                id: bounded_for_error(&self.id),
                field: field.to_string(),
                value: bounded_for_error(value),
            });
        }
        Ok(())
    }

    fn validate_date(
        &self,
        path: &str,
        field: &'static str,
        value: &str,
    ) -> Result<(), RuleSpecError> {
        let exact_shape = value.len() == 10
            && value.bytes().enumerate().all(|(index, byte)| {
                if index == 4 || index == 7 {
                    byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }
            });
        if !exact_shape || NaiveDate::parse_from_str(value, "%Y-%m-%d").is_err() {
            return Err(RuleSpecError::InvalidInterpretationDate {
                path: path.to_string(),
                id: bounded_for_error(&self.id),
                field,
                value: bounded_for_error(value),
            });
        }
        Ok(())
    }

    fn validate_record(
        &self,
        path: &str,
        field: &'static str,
        value: &str,
    ) -> Result<(), RuleSpecError> {
        if !value.starts_with("https://") {
            return Err(RuleSpecError::InvalidInterpretationRecord {
                path: path.to_string(),
                id: bounded_for_error(&self.id),
                field,
                value: bounded_for_error(value),
            });
        }
        Ok(())
    }
}

/// Grounding of a module in legal source text. `corpus_citation_path`
/// addresses the provision in the Axiom corpus; `source_sha256` pins the
/// SHA-256 hex digest of the exact provision text the module was encoded
/// from, so tooling can detect mechanically when the published source has
/// changed out from under the encoding. `upstream_source_check` records the
/// higher-authority sources checked before using guidance or another
/// implementation source. The mapping is exact: the singular citation path
/// is required and unknown/plural fields are rejected.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SourceVerification {
    pub corpus_citation_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_source_check: Option<UpstreamSourceCheck>,
}

/// Structural record of a higher-authority source audit. The encoder owns
/// semantic policy for accepted statuses, path authority, and rationale
/// quality; the engine preserves the exact typed record in compiled artifacts.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UpstreamSourceCheck {
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub status: String,
    #[serde(deserialize_with = "deserialize_strict_string_list")]
    pub checked_paths: Vec<String>,
    #[serde(deserialize_with = "deserialize_strict_string")]
    pub rationale: String,
}

/// Who and what produced the encoding: tool (`encoder`, for example
/// `axiom-encode/0.2.645`), `model`, `run_id`, and human `reviewed_by`.
/// All fields optional; unknown subfields are rejected so typos do not
/// silently pass for provenance.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct EncodingProvenance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
}

/// One oracle-validation result for the module: which oracle, whether the
/// encoding currently matches it, and when it last ran.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ValidationRecord {
    pub oracle: String,
    pub status: ValidationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<NaiveDate>,
}

/// Outcome of an oracle validation run. Any other status string is
/// rejected at parse time.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ValidationStatus {
    Matches,
    Mismatches,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleKind {
    Parameter,
    /// Law whose rows are keyed by ranges of a number
    /// ([`crate::interval_table`]).
    IntervalTable,
    Derived,
    DataRelation,
    DerivedRelation,
    SourceRelation,
    Unsupported(String),
}

impl<'de> Deserialize<'de> for RuleKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "parameter" => Self::Parameter,
            "interval_table" => Self::IntervalTable,
            "derived" => Self::Derived,
            "data_relation" => Self::DataRelation,
            "derived_relation" => Self::DerivedRelation,
            "source_relation" => Self::SourceRelation,
            _ => Self::Unsupported(value),
        })
    }
}

impl RuleKind {
    /// The declared kind string, for error messages.
    fn as_str(&self) -> &str {
        match self {
            Self::Parameter => "parameter",
            Self::IntervalTable => "interval_table",
            Self::Derived => "derived",
            Self::DataRelation => "data_relation",
            Self::DerivedRelation => "derived_relation",
            Self::SourceRelation => "source_relation",
            Self::Unsupported(kind) => kind,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SourceRef {
    #[serde(
        default,
        alias = "source",
        deserialize_with = "deserialize_optional_string_like"
    )]
    pub citation: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum DataRelationArgumentRef {
    Entity(String),
    // Keep the fields here: a separate struct would also read a list.
    Named { entity: String },
}

fn deserialize_data_relation_arguments<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let arguments =
        Option::<Vec<DataRelationArgumentRef>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(arguments
        .into_iter()
        .map(|argument| match argument {
            DataRelationArgumentRef::Entity(entity) | DataRelationArgumentRef::Named { entity } => {
                entity
            }
        })
        .collect())
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DataRelationRef {
    #[serde(default)]
    pub arity: Option<usize>,
    /// Proposed entity kind occupying each relation slot. Arity is structural;
    /// label shape and closure membership are warning-ratcheted validation.
    /// The object form `{name: ..., entity: ...}` predates the compact string
    /// form; its descriptive name is discarded while its entity is kept.
    #[serde(default, deserialize_with = "deserialize_data_relation_arguments")]
    pub arguments: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DerivedRelationRef {
    #[serde(default)]
    pub arity: Option<usize>,
    #[serde(default, alias = "source")]
    pub source_relation: Option<String>,
    #[serde(default)]
    pub source_path: Option<Vec<RelationPathStepSpec>>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub entity: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub member_relation: Option<String>,
    #[serde(default)]
    pub slot_entities: Vec<String>,
    #[serde(default)]
    pub current_slot: Option<usize>,
    #[serde(default)]
    pub related_slot: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceRelationType {
    Defines,
    Delegates,
    Implements,
    Sets,
    Amends,
    Restates,
    Cites,
}

impl SourceRelationType {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Defines => "defines",
            Self::Delegates => "delegates",
            Self::Implements => "implements",
            Self::Sets => "sets",
            Self::Amends => "amends",
            Self::Restates => "restates",
            Self::Cites => "cites",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SourceRelationBasis {
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub delegation: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SourceRelationAmendment {
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub operation: Option<String>,
    #[serde(default)]
    pub effective: Option<serde_yaml::Value>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub superseding_rule: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SourceRelationRef {
    #[serde(default, rename = "type")]
    pub relation_type: Option<SourceRelationType>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub target: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub authority: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub value: Option<String>,
    #[serde(default)]
    pub basis: Option<SourceRelationBasis>,
    #[serde(default)]
    pub amendment: Option<SourceRelationAmendment>,
}

/// `kind: interval_table` refuses a key it does not know, where any other kind
/// warns about one (`RulesDocument::check_keys`). So deserializing also records
/// the keys the rule was written with and reads that kind strictly
/// ([`Self::read_interval_table`]).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(remote = "Self")]
pub struct RuleDefinition {
    pub name: String,
    /// Reserved for opaque tooling records.
    #[serde(default)]
    pub metadata: Option<serde::de::IgnoredAny>,
    #[serde(skip)]
    pub origin_target: Option<String>,
    /// `source_verification.corpus_citation_path` of the module the rule was
    /// declared in, stamped at load time alongside `origin_target` so the
    /// module-level join key survives import merging.
    #[serde(skip)]
    pub origin_citation_path: Option<String>,
    #[serde(default)]
    pub kind: Option<RuleKind>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub entity: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub dtype: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub period: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub unit: Option<String>,
    /// Opt-in output-rounding mode for a `derived` currency rule. Lowered onto
    /// the resulting [`crate::spec::DerivedSpec`]; `to_program` resolves it
    /// against the rule's currency unit and rejects it on a non-currency unit.
    #[serde(default)]
    pub rounding: Option<crate::spec::RoundingModeSpec>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub label: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub default: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub indexed_by: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub source: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub source_url: Option<String>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
    #[serde(default)]
    pub data_relation: Option<DataRelationRef>,
    #[serde(default)]
    pub derived_relation: Option<DerivedRelationRef>,
    #[serde(default)]
    pub source_relation: Option<SourceRelationRef>,
    #[serde(default)]
    pub verification: Option<serde_yaml::Value>,
    #[serde(default)]
    pub arity: Option<usize>,
    #[serde(default, alias = "from")]
    pub effective_from: Option<NaiveDate>,
    #[serde(default, alias = "to")]
    pub effective_to: Option<NaiveDate>,
    #[serde(default, deserialize_with = "deserialize_optional_string_like")]
    pub formula: Option<String>,
    #[serde(default, deserialize_with = "deserialize_versions")]
    pub versions: Vec<RuleVersion>,
    /// `input`, `boundary_dtype`, `rows`, `columns` and `allow_gaps` belong to
    /// `kind: interval_table`. On every other kind they are keys the reader
    /// does not know.
    #[serde(default)]
    pub input: Option<serde_yaml::Value>,
    #[serde(default)]
    pub boundary_dtype: Option<serde_yaml::Value>,
    #[serde(default)]
    pub rows: Option<serde_yaml::Value>,
    #[serde(default)]
    pub columns: Option<serde_yaml::Value>,
    #[serde(default)]
    pub allow_gaps: Option<serde_yaml::Value>,
    /// The keys the rule was written with.
    #[serde(skip)]
    pub keys: Vec<String>,
    /// The table a rule of `kind: interval_table` declares, without its id
    /// and provenance.
    #[serde(skip)]
    pub interval_table: Option<Box<IntervalTableSpec>>,
}

impl<'de> Deserialize<'de> for RuleDefinition {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut keys = Vec::new();
        // The derived reader: `remote` makes it an inherent function.
        let mut rule = Self::deserialize(RecordKeys {
            inner: deserializer,
            keys: &mut keys,
        })?;
        rule.keys = keys;
        rule.read_interval_table()
            .map_err(serde::de::Error::custom)?;
        rule.read_cells_and_exponents()
            .map_err(serde::de::Error::custom)?;
        Ok(rule)
    }
}

impl RuleDefinition {
    fn read_interval_table(&mut self) -> Result<(), String> {
        if matches!(self.kind, Some(RuleKind::IntervalTable)) {
            let table =
                crate::interval_table::from_rule(self).map_err(|error| error.to_string())?;
            self.interval_table = Some(Box::new(table));
        } else if self.versions.iter().any(|version| version.rows.is_some()) {
            return Err(format!(
                "rule `{}` has {}a list under `values`; only `kind: interval_table` lists rows there, and any other kind maps whole numbers to values",
                bounded_for_error(&self.name),
                if self.kind.is_none() {
                    "no `kind` but "
                } else {
                    ""
                }
            ));
        }
        Ok(())
    }

    /// The dtype may follow the versions. Keep YAML strings intact until here.
    fn read_cells_and_exponents(&mut self) -> Result<(), String> {
        let text = self.dtype.as_deref().and_then(dtype_named) == Some(DTypeSpec::Text);
        for version in &mut self.versions {
            if !text {
                version.infer_cells(true);
                continue;
            }
            for (key, cell) in &version.values {
                let found = match cell {
                    ScalarValueSpec::Text { .. } => continue,
                    ScalarValueSpec::Integer { value } => format!("the number {value}"),
                    ScalarValueSpec::Decimal { value } => format!("the number {value}"),
                    ScalarValueSpec::Bool { value } => format!("the boolean {value}"),
                    ScalarValueSpec::Date { value } => format!("the date {value}"),
                };
                return Err(format!(
                    "rule `{}` is `Text`, but YAML reads its cell {key} as {found}; put the cell in quotes",
                    bounded_for_error(&self.name)
                ));
            }
        }
        if !text {
            let formulas = self
                .versions
                .iter_mut()
                .map(|version| &mut version.formula)
                .chain([&mut self.formula]);
            for formula in formulas.flatten() {
                // The formula reader takes no exponent. The plain digits are
                // the same number.
                if formula.contains(['e', 'E'])
                    && let Some(number) = read_decimal(formula.trim())
                {
                    *formula = number.to_string();
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct RuleVersion {
    pub effective_from: Option<NaiveDate>,
    pub effective_to: Option<NaiveDate>,
    pub formula: Option<String>,
    pub values: BTreeMap<i64, ScalarValueSpec>,
    /// The rows an interval table lists under `values`, unread.
    pub rows: Option<Vec<serde_yaml::Value>>,
    /// The keys the version was written with.
    pub keys: Vec<String>,
}

impl RuleVersion {
    fn infer_cells(&mut self, exponents: bool) {
        for cell in self.values.values_mut() {
            if let ScalarValueSpec::Text { value } = cell
                && (exponents || !value.contains(['e', 'E']))
            {
                *cell = infer_string_cell(std::mem::take(value));
            }
        }
    }
}

// A standalone version has no enclosing dtype. Preserve its original inference.
impl<'de> Deserialize<'de> for RuleVersion {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let PendingVersion(mut version) = PendingVersion::deserialize(deserializer)?;
        version.infer_cells(false);
        Ok(version)
    }
}

fn deserialize_versions<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<RuleVersion>, D::Error> {
    Ok(Vec::<PendingVersion>::deserialize(deserializer)?
        .into_iter()
        .map(|v| v.0)
        .collect())
}

struct PendingVersion(RuleVersion);

impl<'de> Deserialize<'de> for PendingVersion {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(expecting = "struct RuleVersion")]
        struct Fields {
            #[serde(default, alias = "from")]
            effective_from: Option<NaiveDate>,
            #[serde(default, alias = "to")]
            effective_to: Option<NaiveDate>,
            #[serde(default, deserialize_with = "deserialize_optional_string_like")]
            formula: Option<String>,
            #[serde(default)]
            values: VersionValues,
        }
        let mut keys = Vec::new();
        let fields = Fields::deserialize(RecordKeys {
            inner: deserializer,
            keys: &mut keys,
        })?;
        Ok(Self(RuleVersion {
            effective_from: fields.effective_from,
            effective_to: fields.effective_to,
            formula: fields.formula,
            values: fields.values.map,
            rows: fields.values.rows,
            keys,
        }))
    }
}

/// A version's `values`: a parameter's map from whole numbers to values, or
/// an interval table's list of rows.
#[derive(Default)]
struct VersionValues {
    map: BTreeMap<i64, ScalarValueSpec>,
    rows: Option<Vec<serde_yaml::Value>>,
}

impl<'de> Deserialize<'de> for VersionValues {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct MapOrRows;

        impl<'de> serde::de::Visitor<'de> for MapOrRows {
            type Value = VersionValues;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map")
            }

            /// `values:` with nothing after it, or a written `null`: no
            /// values, as for the rule's other optional fields.
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(VersionValues::default())
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let map = deserialize_parameter_value_map(
                    serde::de::value::MapAccessDeserializer::new(map),
                )?;
                Ok(VersionValues { map, rows: None })
            }

            fn visit_seq<A>(self, rows: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let rows = Vec::deserialize(serde::de::value::SeqAccessDeserializer::new(rows))?;
                Ok(VersionValues {
                    map: BTreeMap::new(),
                    rows: Some(rows),
                })
            }
        }

        deserializer.deserialize_any(MapOrRows)
    }
}

/// Wraps a struct's deserializer, then the visitor, map and key it hands
/// over, to note each key in `keys`. It changes nothing the struct sees, so
/// values, errors and their positions stay as they are without it.
struct RecordKeys<'k, T> {
    inner: T,
    keys: &'k mut Vec<String>,
}

impl<'de, D: serde::Deserializer<'de>> serde::Deserializer<'de> for RecordKeys<'_, D> {
    type Error = D::Error;

    fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_any(visitor)
    }

    fn deserialize_struct<V: serde::de::Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_struct(
            name,
            fields,
            RecordKeys {
                inner: visitor,
                keys: self.keys,
            },
        )
    }

    fn deserialize_identifier<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.inner.deserialize_identifier(RecordKeys {
            inner: visitor,
            keys: self.keys,
        })
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map enum ignored_any
    }
}

impl<'de, V: serde::de::Visitor<'de>> serde::de::Visitor<'de> for RecordKeys<'_, V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.expecting(formatter)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        self.inner.visit_map(RecordKeys {
            inner: map,
            keys: self.keys,
        })
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        self.inner.visit_seq(seq)
    }

    /// Reached for a key only: a struct is never written as text.
    fn visit_str<E: serde::de::Error>(self, key: &str) -> Result<Self::Value, E> {
        self.keys.push(key.to_string());
        self.inner.visit_str(key)
    }
}

impl<'de, A: serde::de::MapAccess<'de>> serde::de::MapAccess<'de> for RecordKeys<'_, A> {
    type Error = A::Error;

    fn next_key_seed<K: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        self.inner.next_key_seed(RecordKeys {
            inner: seed,
            keys: self.keys,
        })
    }

    fn next_value_seed<S: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<S::Value, Self::Error> {
        self.inner.next_value_seed(seed)
    }

    fn size_hint(&self) -> Option<usize> {
        self.inner.size_hint()
    }
}

impl<'de, S: serde::de::DeserializeSeed<'de>> serde::de::DeserializeSeed<'de>
    for RecordKeys<'_, S>
{
    type Value = S::Value;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.inner.deserialize(RecordKeys {
            inner: deserializer,
            keys: self.keys,
        })
    }
}

pub fn looks_like_rulespec_yaml(source: &str) -> bool {
    // The artifact compiler uses this as a routing hint. Let the loader
    // report unreadable YAML instead of diagnosing a missing format.
    has_rulespec_format(source).unwrap_or(true)
}

fn has_rulespec_format(source: &str) -> Result<bool, serde_yaml::Error> {
    let value: serde_yaml::Value = serde_yaml::from_str(source)?;
    Ok(value.get("format").and_then(serde_yaml::Value::as_str) == Some("rulespec/v1"))
}

pub fn has_top_level_rules_key(source: &str) -> bool {
    has_top_level_key(source, "rules")
}

fn has_top_level_key(source: &str, key: &str) -> bool {
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(source) else {
        return false;
    };
    let Some(mapping) = value.as_mapping() else {
        return false;
    };
    mapping.contains_key(serde_yaml::Value::String(key.to_string()))
}

fn reject_removed_extends(source: &str, path: &str) -> Result<(), RuleSpecError> {
    if has_top_level_key(source, "extends") {
        return Err(RuleSpecError::ExtendsUnsupported {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn reject_removed_schema_discriminator(source: &str, path: &str) -> Result<(), RuleSpecError> {
    if has_top_level_key(source, "schema") {
        return Err(RuleSpecError::SchemaDiscriminatorUnsupported {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn reject_atomic_metadata_declarations(source: &str, path: &str) -> Result<(), RuleSpecError> {
    let value: serde_yaml::Value = serde_yaml::from_str(source)?;
    let Some(module) = value
        .as_mapping()
        .and_then(|mapping| mapping.get(serde_yaml::Value::String("module".to_string())))
        .and_then(serde_yaml::Value::as_mapping)
    else {
        return Ok(());
    };
    if module.contains_key(serde_yaml::Value::String("kind".to_string())) {
        return Err(RuleSpecError::ModuleKindOnAtomicSurface {
            path: path.to_string(),
        });
    }
    if module.contains_key(serde_yaml::Value::String("id".to_string())) {
        return Err(RuleSpecError::ModuleIdUnsupported {
            path: path.to_string(),
        });
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn validate_composed_dependency_metadata(source: &str, path: &str) -> Result<(), RuleSpecError> {
    let value: serde_yaml::Value = serde_yaml::from_str(source)?;
    let Some(module) = value
        .as_mapping()
        .and_then(|mapping| mapping.get(serde_yaml::Value::String("module".to_string())))
        .and_then(serde_yaml::Value::as_mapping)
    else {
        return Ok(());
    };
    let field = |name: &str| module.get(serde_yaml::Value::String(name.to_string()));
    if field("id").is_some() {
        return Err(RuleSpecError::ModuleIdUnsupported {
            path: path.to_string(),
        });
    }
    if let Some(kind) = field("kind")
        && kind.as_str() != Some("composition")
    {
        return Err(RuleSpecError::InvalidComposedProgram {
            path: path.to_string(),
            message: "imported module.kind must be exactly `composition` when present".to_string(),
        });
    }
    Ok(())
}

// Ask the derived Deserialize implementation for its accepted spellings,
// including aliases and renames, without decoding any field values.
fn field_names<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
    use serde::de::Visitor;

    #[derive(Default)]
    struct Fields(&'static [&'static str]);

    impl<'de> serde::Deserializer<'de> for &mut Fields {
        type Error = serde::de::value::Error;

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            names: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            self.0 = names;
            self.deserialize_any(visitor)
        }

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
            Err(serde::de::Error::custom("field discovery complete"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct
            map enum identifier ignored_any
        }
    }

    let mut fields = Fields::default();
    let _ = T::deserialize(&mut fields);
    assert!(!fields.0.is_empty(), "expected a named serde struct");
    fields.0
}

/// The edits (a byte added, dropped or changed) between two names, when at
/// most `limit`.
fn edit_distance(from: &str, to: &str, limit: usize) -> Option<usize> {
    if from.len().abs_diff(to.len()) > limit {
        return None;
    }
    let same = from.bytes().zip(to.bytes()).take_while(|(a, b)| a == b);
    let same = same.count();
    let (from, to) = (&from.as_bytes()[same..], &to.as_bytes()[same..]);
    // A cell further than `limit` off the diagonal is over the limit, so each
    // row computes only the band around it.
    let over = limit + 1;
    let mut row: Vec<_> = (0..=to.len()).map(|cost| cost.min(over)).collect();
    for (i, a) in from.iter().enumerate() {
        let start = i.saturating_sub(limit);
        let end = (i + limit + 1).min(to.len());
        let mut diagonal = row[start];
        row[start] = if start == 0 { (i + 1).min(over) } else { over };
        let mut least = row[start];
        for j in start..end {
            let cost = (diagonal + usize::from(*a != to[j])).min(1 + row[j].min(row[j + 1]));
            diagonal = std::mem::replace(&mut row[j + 1], cost.min(over));
            least = least.min(cost);
        }
        // No later row can be below this one's least.
        if least > limit {
            return None;
        }
    }
    row.last().copied().filter(|distance| *distance <= limit)
}

fn suggestion(key: &str, names: &[&str]) -> String {
    // The spelling does not tell which end of the period the author meant, so
    // where only the first day is read, naming it could mislead.
    if key.starts_with("effective") && names.contains(&"effective_from") {
        return if names.contains(&"effective_to") {
            "; use `effective_from` for the first day or `effective_to` for the last day"
                .to_string()
        } else {
            String::new()
        };
    }
    let closest = names
        .iter()
        .filter_map(|&name| Some((edit_distance(key, name, name.len().div_ceil(3))?, name)))
        .min();
    match closest {
        Some((_, name)) => format!("; did you mean `{name}`?"),
        None => String::new(),
    }
}

/// Whether `node` gives `key` a value. The reader takes null as absent.
fn has_value(node: &serde_yaml::Value, key: &str) -> bool {
    node.get(key).is_some_and(|value| !value.is_null())
}

fn has_merge(value: &serde_yaml::Value) -> bool {
    use serde_yaml::Value;
    match value {
        Value::Mapping(map) => map
            .iter()
            .any(|(k, v)| k.as_str() == Some("<<") || has_merge(k) || has_merge(v)),
        Value::Sequence(items) => items.iter().any(has_merge),
        Value::Tagged(tag) => has_merge(&tag.value),
        _ => false,
    }
}

/// `module` keys that tools write beside the reader's own, which it leaves to
/// them as it does a rule's `metadata`.
const MODULE_TOOL_KEYS: [&str; 2] = ["proof_validation", "deferred_outputs"];

/// Whether `rule` reads its field `key`, which its kind decides. An interval
/// table's own reader checks its fields. A missing or unsupported kind decides
/// nothing, and lowering refuses the rule for it.
fn rule_reads(rule: &RuleDefinition, key: &str) -> bool {
    use RuleKind::{DataRelation, DerivedRelation, SourceRelation, Unsupported};
    let kind = rule
        .kind
        .as_ref()
        .filter(|kind| !matches!(kind, Unsupported(_)));
    match key {
        "data_relation" => matches!(kind, None | Some(DataRelation)),
        "derived_relation" => matches!(kind, None | Some(DerivedRelation)),
        // `sets` applies whatever the kind of the rule that states it.
        "source_relation" => {
            matches!(kind, None | Some(SourceRelation))
                || rule
                    .source_relation
                    .as_ref()
                    .is_some_and(|source| source.relation_type == Some(SourceRelationType::Sets))
        }
        // Executable fields are an error on a source relation.
        "versions" | "formula" => !matches!(kind, Some(DataRelation)),
        "effective_from" | "from" => !matches!(kind, Some(DataRelation | SourceRelation)),
        "effective_to" | "to" => {
            !matches!(kind, Some(DataRelation | DerivedRelation | SourceRelation))
        }
        // These are an error on a source relation too.
        "dtype" | "period" | "unit" | "indexed_by" => {
            !matches!(kind, Some(DataRelation | DerivedRelation))
        }
        _ => true,
    }
}

/// The key warnings of one module, or of one rule in it.
struct KeyCheck<'a> {
    path: &'a str,
    rule: Option<&'a str>,
    found: &'a mut Vec<RuleSpecDiagnostic>,
}

impl KeyCheck<'_> {
    /// Report each key of the mapping `node`, written at `at`, that is not in
    /// `fields`. Anything but a mapping has no keys to report.
    fn check(&mut self, node: &serde_yaml::Value, at: &str, fields: &[&str]) {
        self.check_except(node, at, fields, &[]);
    }

    /// [`Self::check`], passing over the keys in `unread` without offering
    /// one as a correction.
    fn check_except(
        &mut self,
        node: &serde_yaml::Value,
        at: &str,
        fields: &[&str],
        unread: &[&str],
    ) {
        for key in node.as_mapping().into_iter().flat_map(|map| map.keys()) {
            let spelling = key.as_str().map(str::to_owned).unwrap_or_else(|| {
                serde_yaml::to_string(key)
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            });
            if !fields.contains(&spelling.as_str()) && !unread.contains(&spelling.as_str()) {
                self.report(&spelling, at, "unknown key", &suggestion(&spelling, fields));
            }
        }
    }

    fn report(&mut self, key: &str, at: &str, what: &str, hint: &str) {
        // Names are not checked yet, so bound and escape what is quoted.
        let owner = self.rule.map_or_else(
            || "module".to_string(),
            |rule| format!("rule {:?}", bounded_for_error(rule)),
        );
        let dot = if at.is_empty() { "" } else { "." };
        let key = format!("{at}{dot}{}", bounded_for_error(key));
        self.found.push(RuleSpecDiagnostic {
            code: RuleSpecDiagnosticCode::UnknownKey,
            path: self.path.to_string(),
            rule: self.rule.unwrap_or_default().to_string(),
            occurrences: 1,
            message: format!("{owner}: {what} {key:?}{hint}"),
        });
    }

    /// Report each key in `unread` that `node` gives a value.
    fn report_unread(
        &mut self,
        node: &serde_yaml::Value,
        at: &str,
        unread: &[&str],
        rule: &RuleDefinition,
    ) {
        let kind = rule.kind.as_ref().map_or("", RuleKind::as_str);
        for key in unread.iter().filter(|key| has_value(node, key)) {
            self.report(key, at, &format!("`kind: {kind}` does not read key"), "");
        }
    }

    /// An input entry may describe its input under any key, and lowering reads
    /// `election`. So report only a block whose key is nearly that: a line of
    /// text under `section` or `selection` is a description.
    fn check_input(&mut self, entry: &serde_yaml::Value, at: &str) {
        for (key, value) in entry.as_mapping().into_iter().flat_map(|map| map.iter()) {
            let block = value.is_mapping() || value.is_sequence();
            let Some(key) = key.as_str().filter(|key| block && *key != "election") else {
                continue;
            };
            if edit_distance(key, "election", 2).is_some() {
                self.report(key, at, "unknown key", "; did you mean `election`?");
            }
        }
    }

    fn check_each(&mut self, list: &serde_yaml::Value, at: &str, fields: &[&str]) {
        for (i, node) in list.as_sequence().into_iter().flatten().enumerate() {
            self.check(node, &format!("{at}[{i}]"), fields);
        }
    }

    /// The blocks inside a rule. `source_path` steps refuse an unknown key
    /// when they are read.
    fn check_blocks(&mut self, rule: &serde_yaml::Value, at: &str) {
        self.check_each(
            &rule["sources"],
            &format!("{at}.sources"),
            field_names::<SourceRef>(),
        );
        let data = &rule["data_relation"];
        let place = format!("{at}.data_relation");
        self.check(data, &place, field_names::<DataRelationRef>());
        // `name` describes the argument and is dropped by design.
        let arguments = format!("{place}.arguments");
        self.check_each(&data["arguments"], &arguments, &["entity", "name"]);
        self.check(
            &rule["derived_relation"],
            &format!("{at}.derived_relation"),
            field_names::<DerivedRelationRef>(),
        );
        let source = &rule["source_relation"];
        let place = format!("{at}.source_relation");
        self.check(source, &place, field_names::<SourceRelationRef>());
        self.check(
            &source["basis"],
            &format!("{place}.basis"),
            field_names::<SourceRelationBasis>(),
        );
        self.check(
            &source["amendment"],
            &format!("{place}.amendment"),
            field_names::<SourceRelationAmendment>(),
        );
    }
}

impl RulesDocument {
    /// The keys outside `rules`. The block of a typed record that denies
    /// unknown fields has refused them already.
    fn check_module_keys(&mut self, raw: &serde_yaml::Value, path: &str) {
        let mut keys = KeyCheck {
            path,
            rule: None,
            found: &mut self.key_diagnostics,
        };
        keys.check(raw, "", field_names::<RulesDocument>());
        let mut fields = field_names::<ModuleMetadata>().to_vec();
        fields.extend(MODULE_TOOL_KEYS);
        keys.check(&raw["module"], "module", &fields);
        keys.check_each(
            &raw["module"]["validation"],
            "module.validation",
            field_names::<ValidationRecord>(),
        );
        for (i, unit) in self.units.iter().enumerate() {
            // The fields depend on the unit's kind, so ask the unit itself.
            let written = serde_json::to_value(unit).unwrap_or_default();
            let fields: Vec<&str> = written
                .as_object()
                .into_iter()
                .flat_map(|unit| unit.keys().map(String::as_str))
                .collect();
            keys.check(&raw["units"][i], &format!("units[{i}]"), &fields);
        }
        let inputs = &raw["inputs"];
        for (i, (name, entry)) in input_entries(inputs).into_iter().enumerate() {
            let at = match name.and_then(serde_yaml::Value::as_str) {
                Some(name) if inputs.is_mapping() => format!("inputs.{}", bounded_for_error(name)),
                _ => format!("inputs[{i}]"),
            };
            keys.check_input(entry, &at);
        }
    }

    /// Compare every module with its source, then patch only changed numbers
    /// on the typed rules. Rebuilding from YAML values would reinterpret names
    /// such as NULL and TRUE.
    fn read_written_numbers(
        &mut self,
        source: &str,
        raw: &serde_yaml::Value,
    ) -> Result<(), RuleSpecError> {
        use serde::de::DeserializeSeed;
        let mut changes = Vec::new();
        WrittenNumbers {
            node: raw,
            place: WrittenPlace::Module,
            changes: &mut changes,
        }
        .deserialize(serde_yaml::Deserializer::from_str(source))?;
        for (place, digits) in changes {
            place.apply(&mut self.rules, digits);
        }
        Ok(())
    }

    fn check_keys(&mut self, raw: &serde_yaml::Value, path: &str) -> Result<(), RuleSpecError> {
        self.check_module_keys(raw, path);
        let Some(rules) = raw.get("rules").and_then(serde_yaml::Value::as_sequence) else {
            return Ok(());
        };
        let version_fields = field_names::<RuleVersion>();
        for (i, (rule, node)) in self.rules.iter().zip(rules).enumerate() {
            let at = format!("rules[{i}]");
            let mut keys = KeyCheck {
                path,
                rule: Some(&rule.name),
                found: &mut self.key_diagnostics,
            };
            // Reading this kind has already refused a key it does not know and
            // a version without rows (`interval_table::from_rule`).
            if matches!(rule.kind, Some(RuleKind::IntervalTable)) {
                keys.check_blocks(node, &at);
                continue;
            }
            let invalid = |message: String| RuleSpecError::InvalidKey {
                path: path.to_string(),
                message: format!("rule {:?}: {message}", bounded_for_error(&rule.name)),
            };
            let (rule_fields, unread): (Vec<&str>, Vec<&str>) = field_names::<RuleDefinition>()
                .iter()
                .filter(|key| !crate::interval_table::OWN_RULE_KEYS.contains(key))
                .partition(|key| rule_reads(rule, key));
            keys.check_except(node, &at, &rule_fields, &unread);
            keys.report_unread(node, &at, &unread, rule);
            keys.check_blocks(node, &at);
            if rule.versions.is_empty() {
                continue;
            }
            for key in ["effective_from", "from", "effective_to", "to", "formula"] {
                if has_value(node, key) {
                    return Err(invalid(format!("rules[{i}].{key} conflicts with versions")));
                }
            }
            let versions = &node["versions"];
            let table = (0..rule.versions.len()).any(|j| has_value(&versions[j], "values"));
            for (j, version) in rule.versions.iter().enumerate() {
                let prefix = format!("rules[{i}].versions[{j}]");
                if table && has_value(&versions[j], "formula") {
                    return Err(invalid(format!("{prefix}.formula conflicts with values")));
                }
                let start = keys.found.len();
                if matches!(rule.kind, Some(RuleKind::DerivedRelation)) {
                    let unread = ["effective_to", "to"];
                    let read = ["effective_from", "from", "formula", "values"];
                    keys.check_except(&versions[j], &prefix, &read, &unread);
                    keys.report_unread(&versions[j], &prefix, &unread, rule);
                } else {
                    keys.check(&versions[j], &prefix, version_fields);
                }
                if table && version.values.is_empty() {
                    let mut message = format!("{prefix} needs non-empty values");
                    for diagnostic in &keys.found[start..] {
                        message.push_str(&format!("\n[{}] {diagnostic}", diagnostic.code.as_str()));
                    }
                    return Err(invalid(message));
                }
            }
        }
        Ok(())
    }
}

fn validate_recursive_corpus_contract(
    source: &str,
    path: &str,
) -> Result<serde_yaml::Value, RuleSpecError> {
    let mut value: serde_yaml::Value = serde_yaml::from_str(source)?;
    if has_merge(&value) {
        return Err(RuleSpecError::InvalidKey {
            path: path.to_string(),
            message: "YAML merge key `<<` is unsupported".to_string(),
        });
    }
    // Interpretations have a strict typed contract, validated below before
    // import merging. Let that validator report citation failures with the
    // entry id rather than the generic recursive corpus-path error.
    if let Some(module) = value
        .get_mut("module")
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
        module.remove(serde_yaml::Value::String("interpretations".to_string()));
    }
    // A column the next check would report as a malformed citation.
    crate::interval_table::check_module_column_names(&value).map_err(|error| {
        RuleSpecError::IntervalTable {
            path: path.to_string(),
            error: Box::new(error),
        }
    })?;
    validate_recursive_corpus_value(&value, path)?;
    Ok(value)
}

/// Read the source alongside YAML's ordered maps and sequences. Only the
/// corrections leave this pass. In particular a tag cannot supply one.
struct WrittenNumbers<'a, 't> {
    node: &'t serde_yaml::Value,
    place: WrittenPlace<'t>,
    changes: &'a mut Vec<(WrittenPlace<'t>, String)>,
}

#[derive(Clone, Copy, PartialEq)]
enum WrittenPlace<'t> {
    Module,
    Rules,
    Rule(usize),
    Versions(usize),
    Version(usize, usize),
    Values(usize, usize),
    Row(usize, usize, usize),
    Columns(usize, usize, usize),
    Formula(usize, Option<usize>),
    Parameter(usize, usize, i64),
    RowValue(usize, usize, usize, RowField<'t>),
}

#[derive(Clone, Copy, PartialEq)]
enum RowField<'t> {
    Lower,
    Upper,
    Column(&'t str),
}

impl<'t> WrittenPlace<'t> {
    fn under(self, key: &'t serde_yaml::Value) -> Option<Self> {
        use WrittenPlace::*;
        Some(match (self, key.as_str()) {
            (Module, Some("rules")) => Rules,
            (Rule(r), Some("versions")) => Versions(r),
            (Rule(r), Some("formula")) => Formula(r, None),
            (Version(r, v), Some("formula")) => Formula(r, Some(v)),
            (Version(r, v), Some("values")) => Values(r, v),
            (Values(r, v), _) => Parameter(r, v, key.as_i64()?),
            (Row(r, v, i), Some("lower")) => RowValue(r, v, i, RowField::Lower),
            (Row(r, v, i), Some("upper")) => RowValue(r, v, i, RowField::Upper),
            (Row(r, v, i), Some("values")) => Columns(r, v, i),
            (Columns(r, v, i), Some(column)) => RowValue(r, v, i, RowField::Column(column)),
            _ => return None,
        })
    }

    fn element(self, i: usize) -> Option<Self> {
        use WrittenPlace::*;
        match self {
            Rules => Some(Rule(i)),
            Versions(r) => Some(Version(r, i)),
            Values(r, v) => Some(Row(r, v, i)),
            _ => None,
        }
    }

    fn apply(self, rules: &mut [RuleDefinition], digits: String) {
        use WrittenPlace::*;
        // Both readers see the same sequence order. Parameter maps, on
        // the other hand, have already been sorted by their integer keys.
        match self {
            Formula(r, None) => rules[r].formula = Some(digits),
            Formula(r, Some(v)) => rules[r].versions[v].formula = Some(digits),
            Parameter(r, v, key) => {
                rules[r].versions[v]
                    .values
                    .insert(key, ScalarValueSpec::Decimal { value: digits });
            }
            RowValue(r, v, i, field) => {
                let table = rules[r]
                    .interval_table
                    .as_mut()
                    .expect("only interval tables have rows");
                let row = &mut table.versions[v].values[i];
                match field {
                    RowField::Lower => row.lower = Some(digits),
                    RowField::Upper => row.upper = Some(digits),
                    RowField::Column(name) => {
                        let dtype = table.columns.get(name).map(|column| &column.dtype);
                        row.values.insert(
                            name.to_owned(),
                            crate::interval_table::number_cell(dtype, digits),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'de> serde::de::DeserializeSeed<'de> for WrittenNumbers<'_, '_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, text: D) -> Result<(), D::Error> {
        // The container accessors unwrap tags just as the typed reader does.
        if self.node.is_mapping() {
            text.deserialize_map(self)
        } else if self.node.is_sequence() {
            text.deserialize_seq(self)
        } else if matches!(self.node, serde_yaml::Value::Number(n) if n.is_f64()) {
            text.deserialize_str(self)
        } else {
            serde::de::IgnoredAny::deserialize(text).map(drop)
        }
    }
}

impl<'de> serde::de::Visitor<'de> for WrittenNumbers<'_, '_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the module YAML read before")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut text: A) -> Result<(), A::Error> {
        for (key, node) in self.node.as_mapping().into_iter().flatten() {
            text.next_key::<serde::de::IgnoredAny>()?;
            if let Some(place) = self.place.under(key) {
                // `rate` and `!tag rate` are one key to the typed reader, which
                // keeps the later value.
                self.changes.retain(|(earlier, _)| *earlier != place);
                text.next_value_seed(WrittenNumbers {
                    node,
                    place,
                    changes: self.changes,
                })?;
            } else {
                text.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut text: A) -> Result<(), A::Error> {
        for (i, node) in self.node.as_sequence().into_iter().flatten().enumerate() {
            if let Some(place) = self.place.element(i) {
                text.next_element_seed(WrittenNumbers {
                    node,
                    place,
                    changes: self.changes,
                })?;
            } else {
                text.next_element::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(())
    }

    fn visit_str<E>(self, text: &str) -> Result<(), E> {
        // YAML also takes `.5e3` and `1.e3`, which `read_decimal` does not, so
        // the point gets a digit on each side.
        let (mantissa, exponent) = text.split_at(text.find(['e', 'E']).unwrap_or(text.len()));
        let digits = mantissa.trim_start_matches(['+', '-']);
        let sign = &mantissa[..mantissa.len() - digits.len()];
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let fraction = if fraction.is_empty() { "0" } else { fraction };
        let Some(written) = read_decimal(&format!("{sign}0{whole}.{fraction}{exponent}")) else {
            return Ok(());
        };
        // Compare decimals using YAML's spelling, which can differ from Rust's.
        if let serde_yaml::Value::Number(number) = self.node
            && read_decimal(&number.to_string()) != Some(written)
        {
            self.changes.push((self.place, written.to_string()));
        }
        Ok(())
    }
}

#[test]
fn written_numbers_skip_labels_and_integer_nodes() {
    use serde::de::DeserializeSeed;
    use serde_yaml::Value;
    assert!(WrittenPlace::Rule(0).under(&Value::from("label")).is_none());
    // An integer deserializer cannot supply the source string requested
    // for floats. Skipping it must work without that conversion.
    let integer = Value::from(9007199254740993_i64);
    let mut changes = Vec::new();
    WrittenNumbers {
        node: &integer,
        place: WrittenPlace::Parameter(0, 0, 1),
        changes: &mut changes,
    }
    .deserialize(
        serde::de::value::I64Deserializer::<serde::de::value::Error>::new(9007199254740993),
    )
    .unwrap();
    assert!(changes.is_empty());
}

fn validate_recursive_corpus_value(
    value: &serde_yaml::Value,
    path: &str,
) -> Result<(), RuleSpecError> {
    match value {
        serde_yaml::Value::Mapping(mapping) => {
            for (key, nested) in mapping {
                if key.as_str() == Some("corpus_citation_paths") {
                    return Err(RuleSpecError::PluralCorpusCitationPaths {
                        path: path.to_string(),
                    });
                }
                if key.as_str() == Some("corpus_citation_path") {
                    let Some(citation_path) = nested.as_str() else {
                        return Err(RuleSpecError::InvalidCorpusCitationPath {
                            path: path.to_string(),
                            value: bounded_for_error(&format!("{nested:?}")),
                        });
                    };
                    if !is_canonical_corpus_citation_path(citation_path) {
                        return Err(RuleSpecError::InvalidCorpusCitationPath {
                            path: path.to_string(),
                            value: bounded_for_error(citation_path),
                        });
                    }
                }
                if key.as_str() == Some("source_sha256") {
                    let Some(digest) = nested.as_str() else {
                        return Err(RuleSpecError::InvalidSourceSha256 {
                            path: path.to_string(),
                            value: bounded_for_error(&format!("{nested:?}")),
                        });
                    };
                    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        return Err(RuleSpecError::InvalidSourceSha256 {
                            path: path.to_string(),
                            value: bounded_for_error(digest),
                        });
                    }
                }
                validate_recursive_corpus_value(nested, path)?;
            }
        }
        serde_yaml::Value::Sequence(sequence) => {
            for nested in sequence {
                validate_recursive_corpus_value(nested, path)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn is_canonical_corpus_citation_path(value: &str) -> bool {
    if value.is_empty() || value != value.trim() || value.contains(['\\', '#', '"', '\'']) {
        return false;
    }
    let segments = value.split('/').collect::<Vec<_>>();
    if segments.len() < 3
        || !is_canonical_corpus_jurisdiction(segments[0])
        || !is_canonical_corpus_document_class(segments[1])
    {
        return false;
    }
    segments[2..].iter().all(|segment| {
        *segment == segment.trim()
            && segment
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphanumeric())
            && segment.chars().all(|ch| {
                ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '.' | '-' | ':' | '\u{2013}')
            })
    })
}

fn is_canonical_corpus_document_class(value: &str) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn is_canonical_corpus_jurisdiction(value: &str) -> bool {
    let mut parts = value.split('-');
    let country = parts.next().unwrap_or_default();
    if !(2..=3).contains(&country.len()) || !country.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

/// `(origin, slot, election)`: an election some module declares.
type DeclaredElection<'a> = (Option<&'a str>, String, InputElection);

/// Both the list and mapping forms of an inputs block.
fn input_entries(
    block: &serde_yaml::Value,
) -> Vec<(Option<&serde_yaml::Value>, &serde_yaml::Value)> {
    match block {
        serde_yaml::Value::Sequence(items) => {
            items.iter().map(|item| (item.get("name"), item)).collect()
        }
        serde_yaml::Value::Mapping(entries) => entries
            .iter()
            .map(|(name, entry)| (Some(name), entry))
            .collect(),
        _ => Vec::new(),
    }
}

/// The elections one module's `inputs:` block declares.
fn declared_elections<'a>(
    origin: Option<&'a str>,
    block: &serde_yaml::Value,
) -> Result<Vec<DeclaredElection<'a>>, RuleSpecError> {
    let mut elections = Vec::new();
    for (index, (name, entry)) in input_entries(block).into_iter().enumerate() {
        let Some(election) = entry.get("election") else {
            continue;
        };
        let Some(slot) = name.and_then(serde_yaml::Value::as_str) else {
            return Err(RuleSpecError::UnnamedInputElection {
                module: module_label(origin),
                index,
            });
        };
        let fail = |message: String| RuleSpecError::InputElection {
            module: module_label(origin),
            input: slot.to_string(),
            message,
        };
        let election = serde_yaml::from_value::<InputElection>(election.clone())
            .map_err(|error| fail(format!("invalid election: {error}")))?;
        if let Some(message) = election.shape_error() {
            return Err(fail(message));
        }
        elections.push((origin, slot.to_string(), election));
    }
    Ok(elections)
}

/// A module's request name for one of its input slots.
fn request_name(origin: Option<&str>, slot: &str) -> String {
    origin.map_or_else(
        || slot.to_string(),
        |origin| format!("{origin}#input.{slot}"),
    )
}

fn module_label(origin: Option<&str>) -> String {
    origin.unwrap_or("<root>").to_string()
}

pub(crate) fn is_relation_entity_kind_label(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_uppercase())
        && bytes.all(|byte| byte.is_ascii_alphanumeric())
}

pub fn lower_rulespec_str(source: &str) -> Result<ProgramSpec, RuleSpecError> {
    // This convenience API historically treats an unreadable discriminator
    // as missing. Keep that contract here while the compiler and the options
    // API retain the original YAML diagnostic.
    let outcome = match lower_rulespec_str_with_options(source, RuleSpecLoweringOptions::default())
    {
        Err(RuleSpecError::Yaml(_)) if has_rulespec_format(source).is_err() => {
            return Err(RuleSpecError::MissingDiscriminator);
        }
        result => result?,
    };
    emit_rule_spec_diagnostics(&outcome.diagnostics);
    Ok(outcome.program)
}

pub fn lower_rulespec_str_with_options(
    source: &str,
    options: RuleSpecLoweringOptions,
) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
    if !has_rulespec_format(source)? {
        return Err(RuleSpecError::MissingDiscriminator);
    }
    reject_removed_extends(source, "<memory>")?;
    reject_removed_schema_discriminator(source, "<memory>")?;
    reject_atomic_metadata_declarations(source, "<memory>")?;
    let raw = validate_recursive_corpus_contract(source, "<memory>")?;
    let mut document: RulesDocument = serde_yaml::from_str(source)?;
    document.read_written_numbers(source, &raw)?;
    document.check_keys(&raw, "<memory>")?;
    drop(raw);
    document.validate_atomic_module_metadata("<memory>")?;
    document.assign_origin_target(None);
    let mut outcome = document.to_program_spec_with_options(options)?;
    outcome.source = Some(RuleSpecSourceTexts {
        root: None,
        modules: vec![(None, text_sha256(source))],
    });
    Ok(outcome)
}

#[cfg(feature = "fs")]
pub fn load_rulespec_file(
    path: impl AsRef<Path>,
    roots: &CanonicalRuleSpecRoots,
) -> Result<ProgramSpec, RuleSpecError> {
    let outcome = load_rulespec_file_with_options(path, roots, RuleSpecLoweringOptions::default())?;
    emit_rule_spec_diagnostics(&outcome.diagnostics);
    Ok(outcome.program)
}

#[cfg(feature = "fs")]
pub fn load_rulespec_file_with_options(
    path: impl AsRef<Path>,
    roots: &CanonicalRuleSpecRoots,
    options: RuleSpecLoweringOptions,
) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
    let target = roots.target_for_path(path.as_ref())?;
    let source = crate::source::FsModuleSource::from_validated_roots(roots.clone());
    load_rulespec_with_source_with_options(&target, &source, options)
}

/// Load an ephemeral RuleSpec program emitted by `axiom-compose`.
///
/// Unlike an atomic module, the root document is deliberately originless and
/// may live outside the RuleSpec checkout. It must be an exact composition
/// document and every dependency directive must already be a canonical module
/// target resolved exclusively through `roots`. Dependencies may themselves
/// be compositions; only this composed-program surface admits them.
#[cfg(feature = "fs")]
pub fn load_composed_rulespec_file(
    path: impl AsRef<Path>,
    roots: &CanonicalRuleSpecRoots,
) -> Result<ProgramSpec, RuleSpecError> {
    let outcome =
        load_composed_rulespec_file_with_options(path, roots, RuleSpecLoweringOptions::default())?;
    emit_rule_spec_diagnostics(&outcome.diagnostics);
    Ok(outcome.program)
}

#[cfg(feature = "fs")]
pub fn load_composed_rulespec_file_with_options(
    path: impl AsRef<Path>,
    roots: &CanonicalRuleSpecRoots,
    options: RuleSpecLoweringOptions,
) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
    let path = path.as_ref();
    validate_exact_regular_yaml(path)?;
    if roots.contains_path(path) {
        return Err(invalid_composed_program(
            path,
            "composed output must be outside every canonical RuleSpec checkout",
        ));
    }
    let source = fs::read_to_string(path).map_err(|error| RuleSpecError::ReadFile {
        path: path.display().to_string(),
        error,
    })?;
    validate_composed_program_discriminator(path, &source)?;
    let raw = validate_recursive_corpus_contract(&source, &path.display().to_string())?;

    let mut document: RulesDocument = serde_yaml::from_str(&source)?;
    document.read_written_numbers(&source, &raw)?;
    document.check_keys(&raw, &path.display().to_string())?;
    drop(raw);
    document.validate_module_metadata(&path.display().to_string())?;
    document.assign_origin_target(None);

    let module_source = crate::source::FsModuleSource::from_validated_roots(roots.clone());
    let mut context = SourceLoadContext::default();
    let mut combined = RulesDocument::default();
    let mut import_targets = Vec::with_capacity(document.imports.len());

    for import in &document.imports {
        let target = canonical_composed_dependency(path, import, "import")?;
        let imported = load_rulespec_document_from_source(
            &target,
            &module_source,
            &mut context,
            ModuleSurface::Composed,
        )?;
        combined = merge_rules_documents(combined, imported);
        import_targets.push(target);
    }
    let mut document = document.without_imports();
    document.module_imports.push((None, import_targets));
    combined = merge_rules_documents(combined, document);
    let mut outcome = combined.lower_at(options, &path.display().to_string())?;
    let mut modules = vec![(None, text_sha256(&source))];
    modules.extend(
        context
            .read
            .into_iter()
            .map(|(target, sha256)| (Some(target), sha256)),
    );
    outcome.source = Some(RuleSpecSourceTexts {
        root: None,
        modules,
    });
    Ok(outcome)
}

/// Load and lower the module at `root_target` (canonical form, for example
/// `us:statutes/7/2015/e`), resolving every import through a host-supplied
/// [`ModuleSource`]. No filesystem or environment access happens here: the
/// core treats the program as a pure function over (modules, dataset), and
/// where module text comes from is the host's concern.
///
/// Exact absolute imports are validated with [`resolve_import_target`], then
/// fetched from `source`. Module identity, deduplication, cycle detection, and
/// durable rule ids all use the canonical target.
pub fn load_rulespec_with_source(
    root_target: &str,
    source: &dyn ModuleSource,
) -> Result<ProgramSpec, RuleSpecError> {
    let outcome = load_rulespec_with_source_with_options(
        root_target,
        source,
        RuleSpecLoweringOptions::default(),
    )?;
    emit_rule_spec_diagnostics(&outcome.diagnostics);
    Ok(outcome.program)
}

pub fn load_rulespec_with_source_with_options(
    root_target: &str,
    source: &dyn ModuleSource,
    options: RuleSpecLoweringOptions,
) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
    let root_target = validate_module_target(root_target)?;
    let mut context = SourceLoadContext::default();
    let document = load_rulespec_document_from_source(
        &root_target,
        source,
        &mut context,
        ModuleSurface::Atomic,
    )?;
    let mut outcome = document.to_program_spec_with_options(options)?;
    outcome.source = Some(RuleSpecSourceTexts {
        root: Some(root_target),
        modules: context
            .read
            .into_iter()
            .map(|(target, sha256)| (Some(target), sha256))
            .collect(),
    });
    Ok(outcome)
}

fn emit_rule_spec_diagnostics(diagnostics: &[RuleSpecDiagnostic]) {
    for diagnostic in diagnostics {
        eprintln!("warning[{}]: {diagnostic}", diagnostic.code.as_str());
    }
}

#[derive(Default)]
struct SourceLoadContext {
    stack: Vec<String>,
    loaded: HashSet<String>,
    /// `(target, sha256)` of every module text read, in read order.
    read: Vec<(String, String)>,
}

#[derive(Clone, Copy)]
enum ModuleSurface {
    Atomic,
    #[cfg(feature = "fs")]
    Composed,
}

fn load_rulespec_document_from_source(
    target: &str,
    source: &dyn ModuleSource,
    context: &mut SourceLoadContext,
    surface: ModuleSurface,
) -> Result<RulesDocument, RuleSpecError> {
    if context.stack.iter().any(|loading| loading == target) {
        return Err(RuleSpecError::ImportCycle {
            path: target.to_string(),
        });
    }
    if context.loaded.contains(target) {
        return Ok(RulesDocument::default());
    }
    let text = source
        .load(target)?
        .ok_or_else(|| RuleSpecError::ModuleNotFound {
            target: target.to_string(),
        })?;
    context.read.push((target.to_string(), text_sha256(&text)));
    // Parse once up front so a syntax error names this module and keeps its
    // position, instead of surfacing as a missing discriminator.
    if let Err(error) = serde_yaml::from_str::<serde_yaml::Value>(&text) {
        return Err(RuleSpecError::ModuleYaml {
            target: target.to_string(),
            error,
        });
    }
    if !looks_like_rulespec_yaml(&text) {
        return Err(RuleSpecError::ModuleMissingDiscriminator {
            target: target.to_string(),
        });
    }
    reject_removed_extends(&text, target)?;
    reject_removed_schema_discriminator(&text, target)?;
    match surface {
        ModuleSurface::Atomic => reject_atomic_metadata_declarations(&text, target)?,
        #[cfg(feature = "fs")]
        ModuleSurface::Composed => validate_composed_dependency_metadata(&text, target)?,
    }
    let raw = validate_recursive_corpus_contract(&text, target)?;
    context.stack.push(target.to_string());
    let mut document: RulesDocument =
        serde_yaml::from_str(&text).map_err(|error| RuleSpecError::ModuleYaml {
            target: target.to_string(),
            error,
        })?;
    document.read_written_numbers(&text, &raw)?;
    document.check_keys(&raw, target)?;
    drop(raw);
    match surface {
        ModuleSurface::Atomic => document.validate_atomic_module_metadata(target)?,
        #[cfg(feature = "fs")]
        ModuleSurface::Composed => document.validate_module_metadata(target)?,
    }
    document.assign_origin_target(Some(target.to_string()));
    let mut combined = RulesDocument::default();
    let mut import_targets = Vec::with_capacity(document.imports.len());

    for import in &document.imports {
        let import_target = resolve_import_target(target, import)?;
        let imported =
            load_rulespec_document_from_source(&import_target, source, context, surface)?;
        combined = merge_rules_documents(combined, imported);
        import_targets.push(import_target);
    }

    let mut document = document.without_imports();
    document
        .module_imports
        .push((Some(target.to_string()), import_targets));
    combined = merge_rules_documents(combined, document);
    context.loaded.insert(target.to_string());
    context.stack.pop();
    Ok(combined)
}

pub(crate) fn module_target_for_error(target: &str) -> String {
    bounded_for_error(target)
}

/// Validate an exact canonical atomic module target.
///
/// Canonical targets have the form `<jurisdiction>:<atomic-root>/<path>` with
/// no extension, fragment, whitespace, quotes, backslashes, empty/dot
/// segments, or redundant separators. Its successful return is byte-for-byte
/// equal to `target`.
pub fn validate_module_target(target: &str) -> Result<String, RuleSpecError> {
    check_name("module target", target)?;
    let invalid = || RuleSpecError::InvalidModuleTarget {
        target: target.to_string(),
    };
    if target.is_empty()
        || target.chars().any(char::is_whitespace)
        || target.contains(['"', '\'', '\\', '#'])
    {
        return Err(invalid());
    }
    let Some((prefix, relative)) = target.split_once(':') else {
        return Err(invalid());
    };
    if !is_canonical_repo_prefix(prefix) || relative.contains(':') {
        return Err(invalid());
    }
    let segments = relative.split('/').collect::<Vec<_>>();
    if segments.len() < 2
        || segments.iter().any(|segment| {
            segment.is_empty()
                || matches!(*segment, "." | "..")
                || !segment.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'~')
                })
        })
        || !RULESPEC_ATOMIC_ROOTS.contains(&segments[0])
    {
        return Err(invalid());
    }
    let filename = segments.last().expect("validated target has path segments");
    let filename_lower = filename.to_ascii_lowercase();
    if filename_lower.ends_with(".yaml")
        || filename_lower.ends_with(".yml")
        || filename_lower.ends_with(".test")
    {
        return Err(invalid());
    }
    Ok(target.to_string())
}

/// Validate an exact absolute atomic import and return its module target.
///
/// Imports may append one exact `#fragment` for symbol-level dependency
/// resolution. The fragment is validated and removed only for module lookup.
/// Relative paths and every compatibility spelling are rejected.
pub fn resolve_import_target(importer_target: &str, import: &str) -> Result<String, RuleSpecError> {
    let unresolved = || RuleSpecError::UnresolvedImport {
        path: importer_target.to_string(),
        target: module_target_for_error(import),
    };
    validate_module_target(importer_target)?;
    check_name("import", import).map_err(|_| unresolved())?;
    let mut parts = import.split('#');
    let module_target = parts.next().expect("split always yields one part");
    if let Some(fragment) = parts.next()
        && (fragment.is_empty()
            || !fragment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')))
    {
        return Err(unresolved());
    }
    if parts.next().is_some() {
        return Err(unresolved());
    }
    validate_module_target(module_target).map_err(|_| unresolved())
}

fn merge_rules_documents(mut base: RulesDocument, extension: RulesDocument) -> RulesDocument {
    if extension.format.is_some() {
        base.format = extension.format;
    }
    if extension.module.is_some() {
        base.module = extension.module;
    }
    base.imported_input_declarations
        .push((extension.input_origin, extension.inputs));
    base.imported_input_declarations
        .extend(extension.imported_input_declarations);
    base.module_imports.extend(extension.module_imports);
    base.units.extend(extension.units);
    base.relations.extend(extension.relations);
    base.key_diagnostics.extend(extension.key_diagnostics);
    base.rules.extend(extension.rules);
    base
}

pub(crate) fn is_canonical_repo_prefix(prefix: &str) -> bool {
    let mut parts = prefix.split('-');
    let Some(country) = parts.next() else {
        return false;
    };
    if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

fn is_absolute_rulespec_ref(value: &str) -> bool {
    let value = value.trim();
    let Some((prefix, relative)) = value.split_once(':') else {
        return false;
    };
    is_canonical_repo_prefix(prefix)
        && !relative.trim_matches('/').is_empty()
        && !value.chars().any(char::is_whitespace)
}

#[cfg(feature = "fs")]
#[derive(Clone, Debug)]
struct CanonicalCountryRoot {
    path: PathBuf,
    country: String,
}

/// Validated, explicit country-monorepo roots for filesystem module loading.
///
/// Every root is an absolute, real, unaliased directory named exactly
/// `rulespec-<two-letter-country>`. There is no environment, cwd, ancestor,
/// sibling-checkout, or legacy standalone-repository fallback.
///
/// Roots are a deterministic authority boundary, not a sandbox against a
/// concurrently hostile filesystem. Callers must keep them trusted and
/// quiescent for construction and compilation; validation followed by reads
/// cannot exclude TOCTOU replacement or hard-link mutation.
#[cfg(feature = "fs")]
#[derive(Clone, Debug)]
pub struct CanonicalRuleSpecRoots {
    roots: Vec<CanonicalCountryRoot>,
    /// Exact regular files present during validation. This construction-time
    /// scan is the authoritative file set for this capability; later additions
    /// are not discoverable during the same compile run.
    validated_files: HashSet<PathBuf>,
}

#[cfg(feature = "fs")]
impl CanonicalRuleSpecRoots {
    pub fn new<I, P>(roots: I) -> Result<Self, RuleSpecError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let raw_roots = roots
            .into_iter()
            .map(|root| root.as_ref().to_path_buf())
            .collect::<Vec<_>>();
        if raw_roots.is_empty() {
            return Err(repository_root_error(
                "at least one explicit rulespec-<country> root is required",
            ));
        }

        let mut validated = Vec::with_capacity(raw_roots.len());
        let mut validated_files = HashSet::new();
        let mut seen_paths = HashSet::new();
        let mut seen_countries = HashSet::new();
        for root in raw_roots {
            let country = validate_country_root(&root)?;
            if !seen_paths.insert(root.clone()) {
                return Err(repository_root_error(format!(
                    "duplicate root `{}`",
                    root.display()
                )));
            }
            if let Some(existing) = validated.iter().find(|existing: &&CanonicalCountryRoot| {
                root.starts_with(&existing.path) || existing.path.starts_with(&root)
            }) {
                return Err(repository_root_error(format!(
                    "overlapping roots `{}` and `{}` are forbidden",
                    existing.path.display(),
                    root.display()
                )));
            }
            if !seen_countries.insert(country.clone()) {
                return Err(repository_root_error(format!(
                    "duplicate country `{country}`; configure exactly one rulespec-{country} root"
                )));
            }
            validated.push(CanonicalCountryRoot {
                path: root.clone(),
                country,
            });
            collect_regular_files(&root, &mut validated_files)?;
        }
        Ok(Self {
            roots: validated,
            validated_files,
        })
    }

    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.roots.iter().map(|root| root.path.as_path())
    }

    fn contains_path(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(&root.path))
    }

    pub fn target_for_path(&self, path: &Path) -> Result<String, RuleSpecError> {
        validate_exact_regular_yaml(path)?;
        for root in &self.roots {
            let Ok(relative) = path.strip_prefix(&root.path) else {
                continue;
            };
            if !self.validated_files.contains(path) {
                return Err(invalid_path(
                    path,
                    "file was not present in the construction-time root scan",
                ));
            }
            let components = relative
                .components()
                .map(|component| component.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| invalid_path(path, "path components must be UTF-8"))?;
            if components.len() < 3 {
                return Err(invalid_path(
                    path,
                    "module must be below <jurisdiction>/<atomic-root>/",
                ));
            }
            let jurisdiction = components[0];
            if !jurisdiction_matches_country(jurisdiction, &root.country) {
                return Err(invalid_path(
                    path,
                    format!(
                        "jurisdiction `{jurisdiction}` does not match country `{}`",
                        root.country
                    ),
                ));
            }
            if !RULESPEC_ATOMIC_ROOTS.contains(&components[1]) {
                return Err(invalid_path(
                    path,
                    format!(
                        "`{}` is not an atomic RuleSpec root; expected one of {}",
                        components[1],
                        RULESPEC_ATOMIC_ROOTS.join(", ")
                    ),
                ));
            }
            let relative = relative.with_extension("");
            let relative = relative
                .to_str()
                .ok_or_else(|| invalid_path(path, "path components must be UTF-8"))?
                .replace('\\', "/");
            let target = format!(
                "{jurisdiction}:{}",
                relative_without_jurisdiction(&relative)
            );
            let normalized = validate_module_target(&target).map_err(|_| {
                invalid_path(
                    path,
                    "path does not map injectively to an exact canonical module target",
                )
            })?;
            if normalized != target {
                return Err(invalid_path(
                    path,
                    format!(
                        "path maps to non-canonical target `{target}` instead of exact `{normalized}`"
                    ),
                ));
            }
            return Ok(target);
        }
        Err(invalid_path(
            path,
            "path is outside every explicitly configured RuleSpec root",
        ))
    }

    pub(crate) fn read_target(&self, target: &str) -> Result<Option<String>, RuleSpecError> {
        let target = validate_module_target(target)?;
        let (jurisdiction, relative) = target
            .split_once(':')
            .expect("normalized targets contain a jurisdiction");
        let country = jurisdiction
            .split_once('-')
            .map(|(country, _)| country)
            .unwrap_or(jurisdiction);
        let Some(root) = self.roots.iter().find(|root| root.country == country) else {
            return Ok(None);
        };
        let path = root
            .path
            .join(jurisdiction)
            .join(format!("{relative}.yaml"));
        if !self.validated_files.contains(&path) {
            return Ok(None);
        }
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(RuleSpecError::ReadFile {
                    path: path.display().to_string(),
                    error,
                });
            }
        }
        validate_exact_regular_yaml(&path)?;
        fs::read_to_string(&path)
            .map(Some)
            .map_err(|error| RuleSpecError::ReadFile {
                path: path.display().to_string(),
                error,
            })
    }
}

#[cfg(feature = "fs")]
fn collect_regular_files(root: &Path, files: &mut HashSet<PathBuf>) -> Result<(), RuleSpecError> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).map_err(|error| {
            repository_root_error(format!("cannot read `{}`: {error}", directory.display()))
        })? {
            let entry = entry.map_err(|error| {
                repository_root_error(format!("cannot read `{}`: {error}", directory.display()))
            })?;
            let file_type = entry.file_type().map_err(|error| {
                repository_root_error(format!(
                    "cannot inspect `{}`: {error}",
                    entry.path().display()
                ))
            })?;
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() {
                files.insert(entry.path());
            }
        }
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn validate_country_root(root: &Path) -> Result<String, RuleSpecError> {
    if !root.is_absolute() {
        return Err(repository_root_error(format!(
            "root `{}` must be absolute",
            root.display()
        )));
    }
    validate_exact_component_spelling(root).map_err(repository_root_error)?;
    let metadata = fs::symlink_metadata(root).map_err(|error| {
        repository_root_error(format!("cannot inspect root `{}`: {error}", root.display()))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(repository_root_error(format!(
            "root `{}` must be a real directory, not a symlink or special path",
            root.display()
        )));
    }
    let resolved = root.canonicalize().map_err(|error| {
        repository_root_error(format!("cannot resolve root `{}`: {error}", root.display()))
    })?;
    if resolved.as_os_str() != root.as_os_str() {
        return Err(repository_root_error(format!(
            "root `{}` is an alias; pass its exact canonical path `{}`",
            root.display(),
            resolved.display()
        )));
    }
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| repository_root_error("root name must be UTF-8"))?;
    let country = name.strip_prefix("rulespec-").ok_or_else(|| {
        repository_root_error(format!(
            "root `{}` must be named exactly rulespec-<country>",
            root.display()
        ))
    })?;
    if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return Err(repository_root_error(format!(
            "root `{}` must use a two-letter lowercase country code",
            root.display()
        )));
    }
    // Declarative ProgramSpecs intentionally live at
    // `programs/<jurisdiction>/...` in canonical country repositories and are
    // consumed by `axiom-compose`, not by the atomic RuleSpec loader. Keep
    // rejecting atomic module roots at the checkout root, but permit that
    // separate declarative program inventory; the directory-entry checks
    // below still reject aliases and symlinks, and it is never searched as an
    // atomic module root.
    for content_root in RULESPEC_ATOMIC_ROOTS {
        if root.join(content_root).exists() {
            return Err(repository_root_error(format!(
                "root-level `{content_root}/` is forbidden in `{}`; content belongs below a direct jurisdiction directory",
                root.display()
            )));
        }
    }
    let declarative_programs = root.join("programs");
    match fs::symlink_metadata(&declarative_programs) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(repository_root_error(format!(
                    "declarative program root `{}` must be a real directory",
                    declarative_programs.display()
                )));
            }
            validate_exact_component_spelling(&declarative_programs)
                .map_err(repository_root_error)?;
            validate_content_tree(&declarative_programs)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(repository_root_error(format!(
                "cannot inspect `{}`: {error}",
                declarative_programs.display()
            )));
        }
    }

    let mut jurisdiction_count = 0usize;
    let mut content_root_count = 0usize;
    for entry in fs::read_dir(root).map_err(|error| {
        repository_root_error(format!("cannot read root `{}`: {error}", root.display()))
    })? {
        let entry = entry.map_err(|error| {
            repository_root_error(format!("cannot read root `{}`: {error}", root.display()))
        })?;
        let path = entry.path();
        let name = entry
            .file_name()
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| {
                repository_root_error(format!("non-UTF-8 path `{}` is forbidden", path.display()))
            })?;
        let lowercase_name = name.to_ascii_lowercase();
        if name != lowercase_name
            && (RULESPEC_FILESYSTEM_ROOTS.contains(&lowercase_name.as_str())
                || is_canonical_repo_prefix(&lowercase_name))
        {
            return Err(repository_root_error(format!(
                "case-aliased reserved path `{name}` is forbidden in `{}`",
                root.display()
            )));
        }
        let file_type = entry.file_type().map_err(|error| {
            repository_root_error(format!("cannot inspect `{}`: {error}", path.display()))
        })?;
        if file_type.is_symlink() {
            return Err(repository_root_error(format!(
                "symlink `{}` is forbidden",
                path.display()
            )));
        }
        if !file_type.is_dir() {
            continue;
        }
        if !is_canonical_repo_prefix(&name) {
            continue;
        }
        if !jurisdiction_matches_country(&name, country) {
            return Err(repository_root_error(format!(
                "jurisdiction `{name}` does not match country `{country}` in `{}`",
                root.display()
            )));
        }
        jurisdiction_count += 1;
        for content_entry in fs::read_dir(&path).map_err(|error| {
            repository_root_error(format!("cannot read `{}`: {error}", path.display()))
        })? {
            let content_entry = content_entry.map_err(|error| {
                repository_root_error(format!("cannot read `{}`: {error}", path.display()))
            })?;
            let content_name = content_entry.file_name();
            let content_name = content_name.to_str().ok_or_else(|| {
                repository_root_error(format!(
                    "non-UTF-8 path `{}` is forbidden",
                    content_entry.path().display()
                ))
            })?;
            let lowercase_content_name = content_name.to_ascii_lowercase();
            if content_name != lowercase_content_name
                && RULESPEC_FILESYSTEM_ROOTS.contains(&lowercase_content_name.as_str())
            {
                return Err(repository_root_error(format!(
                    "case-aliased content root `{}` is forbidden",
                    content_entry.path().display()
                )));
            }
        }
        for content_root in RULESPEC_FILESYSTEM_ROOTS {
            let content_path = path.join(content_root);
            let content_metadata = match fs::symlink_metadata(&content_path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(repository_root_error(format!(
                        "cannot inspect `{}`: {error}",
                        content_path.display()
                    )));
                }
            };
            if content_metadata.file_type().is_symlink() || !content_metadata.is_dir() {
                return Err(repository_root_error(format!(
                    "content root `{}` must be a real directory",
                    content_path.display()
                )));
            }
            validate_exact_component_spelling(&content_path).map_err(repository_root_error)?;
            content_root_count += 1;
            validate_content_tree(&content_path)?;
        }
    }
    if jurisdiction_count == 0 || content_root_count == 0 {
        return Err(repository_root_error(format!(
            "root `{}` is empty: it must contain a direct matching jurisdiction with at least one canonical content root",
            root.display()
        )));
    }
    Ok(country.to_string())
}

#[cfg(feature = "fs")]
fn validate_content_tree(root: &Path) -> Result<(), RuleSpecError> {
    // A country checkout can retain frozen pre-canonical modules while they
    // are migrated in place. They are not addressable by canonical module
    // targets, so repository admission only needs to prove that the ambient
    // tree contains real directories and regular files and no symlink or
    // special-path indirection. `validate_exact_regular_yaml` still applies
    // the strict filename/extension contract to every module that is actually
    // loaded, preventing a legacy sibling from becoming executable authority.
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).map_err(|error| {
            repository_root_error(format!("cannot read `{}`: {error}", directory.display()))
        })? {
            let entry = entry.map_err(|error| {
                repository_root_error(format!("cannot read `{}`: {error}", directory.display()))
            })?;
            let path = entry.path();
            let name = entry.file_name();
            name.to_str().ok_or_else(|| {
                repository_root_error(format!(
                    "non-UTF-8 path component `{}` is forbidden",
                    path.display()
                ))
            })?;
            let file_type = entry.file_type().map_err(|error| {
                repository_root_error(format!("cannot inspect `{}`: {error}", path.display()))
            })?;
            if file_type.is_symlink() {
                return Err(repository_root_error(format!(
                    "symlink `{}` is forbidden",
                    path.display()
                )));
            }
            if file_type.is_dir() {
                pending.push(path);
            } else if !file_type.is_file() {
                return Err(repository_root_error(format!(
                    "special path `{}` is forbidden",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn validate_exact_regular_yaml(path: &Path) -> Result<(), RuleSpecError> {
    if !path.is_absolute() {
        return Err(invalid_path(path, "path must be absolute"));
    }
    validate_exact_component_spelling(path).map_err(|message| invalid_path(path, message))?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("yaml") {
        return Err(invalid_path(
            path,
            "module files must use the `.yaml` extension",
        ));
    }
    if has_yaml_like_stem(path) {
        return Err(invalid_path(
            path,
            "module files must not use a YAML-like double extension",
        ));
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid_path(path, "module filename must be valid UTF-8"))?;
    if file_name.chars().any(char::is_whitespace)
        || file_name
            .chars()
            .any(|ch| matches!(ch, '#' | ':' | '"' | '\'' | '\\'))
    {
        return Err(invalid_path(path, "module filename is not canonical"));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| invalid_path(path, format!("cannot inspect path: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(invalid_path(
            path,
            "module must be a real regular file, not a symlink or special path",
        ));
    }
    let resolved = path
        .canonicalize()
        .map_err(|error| invalid_path(path, format!("cannot resolve path: {error}")))?;
    if resolved.as_os_str() != path.as_os_str() {
        return Err(invalid_path(
            path,
            format!(
                "path is an alias; pass its exact canonical path `{}`",
                resolved.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn has_yaml_like_stem(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| {
            let stem = stem.to_ascii_lowercase();
            stem.ends_with(".yaml") || stem.ends_with(".yml")
        })
}

#[cfg(feature = "fs")]
fn validate_exact_component_spelling(path: &Path) -> Result<(), String> {
    use std::path::Component;

    let mut cursor = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => cursor.push(component.as_os_str()),
            Component::Normal(expected) => {
                let entries = fs::read_dir(&cursor).map_err(|error| {
                    format!(
                        "cannot inspect parent `{}` for exact path spelling: {error}",
                        cursor.display()
                    )
                })?;
                let mut exact = false;
                for entry in entries {
                    let entry = entry.map_err(|error| {
                        format!(
                            "cannot inspect parent `{}` for exact path spelling: {error}",
                            cursor.display()
                        )
                    })?;
                    if entry.file_name() == expected {
                        exact = true;
                        break;
                    }
                }
                if !exact {
                    return Err(format!(
                        "path component `{}` is a spelling alias under `{}`",
                        expected.to_string_lossy(),
                        cursor.display()
                    ));
                }
                cursor.push(expected);
            }
            Component::CurDir | Component::ParentDir => {
                return Err(format!(
                    "path `{}` contains a dot alias component",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn jurisdiction_matches_country(jurisdiction: &str, country: &str) -> bool {
    jurisdiction == country
        || jurisdiction
            .strip_prefix(country)
            .is_some_and(|suffix| suffix.starts_with('-') && is_canonical_repo_prefix(jurisdiction))
}

#[cfg(feature = "fs")]
fn relative_without_jurisdiction(relative: &str) -> &str {
    relative
        .split_once('/')
        .map(|(_, rest)| rest)
        .expect("validated paths include a jurisdiction and content root")
}

#[cfg(feature = "fs")]
fn repository_root_error(message: impl Into<String>) -> RuleSpecError {
    RuleSpecError::RepositoryRootConfiguration {
        message: message.into(),
    }
}

#[cfg(feature = "fs")]
fn invalid_path(path: &Path, message: impl Into<String>) -> RuleSpecError {
    RuleSpecError::InvalidFilesystemPath {
        path: path.display().to_string(),
        message: message.into(),
    }
}

#[cfg(feature = "fs")]
fn invalid_composed_program(path: &Path, message: impl Into<String>) -> RuleSpecError {
    RuleSpecError::InvalidComposedProgram {
        path: path.display().to_string(),
        message: message.into(),
    }
}

#[cfg(feature = "fs")]
fn validate_composed_program_discriminator(path: &Path, source: &str) -> Result<(), RuleSpecError> {
    let value: serde_yaml::Value = serde_yaml::from_str(source)?;
    let mapping = value
        .as_mapping()
        .ok_or_else(|| invalid_composed_program(path, "root must be a mapping"))?;
    let field = |name: &str| mapping.get(serde_yaml::Value::String(name.to_string()));
    if field("format").and_then(serde_yaml::Value::as_str) != Some("rulespec/v1") {
        return Err(invalid_composed_program(
            path,
            "format must be exactly `rulespec/v1`",
        ));
    }
    if field("extends").is_some() {
        return Err(invalid_composed_program(
            path,
            "top-level `extends` was removed; use `imports` for atomic dependencies",
        ));
    }
    if field("schema").is_some() {
        return Err(invalid_composed_program(
            path,
            "top-level `schema` was removed; use only exact `format: rulespec/v1`",
        ));
    }
    let module = field("module")
        .and_then(serde_yaml::Value::as_mapping)
        .ok_or_else(|| invalid_composed_program(path, "module must be a mapping"))?;
    let module_field = |name: &str| module.get(serde_yaml::Value::String(name.to_string()));
    if module_field("kind").and_then(serde_yaml::Value::as_str) != Some("composition") {
        return Err(invalid_composed_program(
            path,
            "module.kind must be exactly `composition`",
        ));
    }
    if module_field("id").is_some() {
        return Err(invalid_composed_program(
            path,
            "module.id is forbidden because composed root rules are originless",
        ));
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn canonical_composed_dependency(
    path: &Path,
    dependency: &str,
    field: &str,
) -> Result<String, RuleSpecError> {
    let shown = || module_target_for_error(dependency);
    let normalized = validate_module_target(dependency).map_err(|_| {
        invalid_composed_program(
            path,
            format!(
                "{field} `{}` must be a canonical atomic module target; relative and programs/ targets are forbidden",
                shown()
            ),
        )
    })?;
    if dependency != normalized {
        return Err(invalid_composed_program(
            path,
            format!(
                "{field} `{}` is not exact canonical form `{normalized}`",
                shown()
            ),
        ));
    }
    Ok(normalized)
}

impl RulesDocument {
    fn validate_module_metadata(&self, path: &str) -> Result<(), RuleSpecError> {
        if let Some(module) = &self.module {
            module.validate(path)?;
            // Resolve against this document before imports are merged or
            // lowering assigns runtime names. Imported and deferred-only
            // names are not definitions in this module.
            let names: HashSet<&str> = self.rules.iter().map(|rule| rule.name.as_str()).collect();
            for interpretation in &module.interpretations {
                let unresolved: Vec<String> = interpretation
                    .affects
                    .iter()
                    .filter(|name| !names.contains(name.as_str()))
                    .map(|name| bounded_for_error(name))
                    .collect();
                if !unresolved.is_empty() {
                    return Err(RuleSpecError::UnresolvedInterpretationAffects {
                        path: path.to_string(),
                        id: bounded_for_error(&interpretation.id),
                        names: unresolved,
                    });
                }
            }
        }
        Ok(())
    }

    fn validate_atomic_module_metadata(&self, path: &str) -> Result<(), RuleSpecError> {
        self.validate_module_metadata(path)?;
        let Some(module) = self.module.as_ref() else {
            return Ok(());
        };
        if module.kind.is_some() {
            return Err(RuleSpecError::ModuleKindOnAtomicSurface {
                path: path.to_string(),
            });
        }
        Ok(())
    }

    fn assign_origin_target(&mut self, origin_target: Option<String>) {
        self.input_origin = origin_target.clone();
        // The module-level corpus citation path rides onto every rule here,
        // because `merge_rules_documents` keeps only the root module's
        // metadata: without stamping, an imported module's join key would be
        // lost with its `module:` block.
        let citation_path = self
            .module
            .as_ref()
            .and_then(|module| module.source_verification.as_ref())
            .map(|verification| verification.corpus_citation_path.clone());
        for rule in &mut self.rules {
            rule.origin_target = origin_target.clone();
            rule.origin_citation_path = citation_path.clone();
        }
    }

    /// The elections every module's `inputs:` block declares, sorted by
    /// request name. Each is checked against the inputs its own module's
    /// rules and derived-relation predicates read: an atomic module's request
    /// names are its own `<module>#input.<slot>`, so the expression-read
    /// catalog says which module reads what.
    fn input_declarations(
        &self,
        program: &ProgramSpec,
    ) -> Result<Vec<InputDeclarationSpec>, RuleSpecError> {
        let mut declared = Vec::new();
        for (origin, block) in std::iter::once((self.input_origin.as_deref(), &self.inputs)).chain(
            self.imported_input_declarations
                .iter()
                .map(|(origin, block)| (origin.as_deref(), block)),
        ) {
            declared.extend(declared_elections(origin, block)?);
        }
        if declared.is_empty() {
            return Ok(Vec::new());
        }
        // A program that does not build fails compilation with its own
        // error, before any interface is derived from these declarations.
        let catalog = program
            .to_program()
            .ok()
            .map(|model| model.input_read_catalog());
        let mut by_input = BTreeMap::<String, InputElection>::new();
        for (origin, slot, election) in declared {
            let fail = |message: String| RuleSpecError::InputElection {
                module: module_label(origin),
                input: slot.clone(),
                message,
            };
            let input = request_name(origin, &slot);
            if catalog.as_ref().is_some_and(|catalog| {
                !catalog
                    .get(&slot)
                    .is_some_and(|request_names| request_names.contains(&input))
            }) {
                return Err(fail(
                    "carries an election, but no rule or derived-relation predicate of this module reads an input of that name".to_string(),
                ));
            }
            match by_input.get(&input) {
                None => {
                    by_input.insert(input, election);
                }
                Some(previous) if *previous == election => {}
                Some(_) => {
                    return Err(fail("is declared with two different elections".to_string()));
                }
            }
        }
        Ok(by_input
            .into_iter()
            .map(|(input, election)| InputDeclarationSpec { input, election })
            .collect())
    }

    fn names(&self) -> RuleSpecNames {
        let blocks = std::iter::once(&self.inputs).chain(
            self.imported_input_declarations
                .iter()
                .map(|(_, block)| block),
        );
        RuleSpecNames {
            rules: self.rules.iter().map(|rule| rule.name.clone()).collect(),
            inputs: blocks
                .flat_map(input_entries)
                .filter_map(|(name, _)| Some(name?.as_str()?.to_string()))
                .collect(),
        }
    }

    fn without_imports(mut self) -> Self {
        self.imports.clear();
        self
    }

    pub fn to_program_spec(&self) -> Result<ProgramSpec, RuleSpecError> {
        let outcome = self.to_program_spec_with_options(RuleSpecLoweringOptions::default())?;
        emit_rule_spec_diagnostics(&outcome.diagnostics);
        Ok(outcome.program)
    }

    /// How lowering reads each rule, in `self.rules` order: `Some(true)` for
    /// a parameter or derived rule that `lower_module` reads as a parameter
    /// (a parameter table, or no entity and every version a literal),
    /// `Some(false)` for one it reads as a derived rule, and `None` for any
    /// other kind or a definition that does not write or parse (the module's
    /// lowering refuses it where it meets it, so errors keep their order).
    /// Each definition is classified on its own, as `lower_module` classifies
    /// it.
    fn parameter_classes(&self) -> Vec<Option<bool>> {
        self.rules
            .iter()
            .map(|rule| match rule.kind {
                Some(RuleKind::Parameter | RuleKind::Derived) => rule.lowers_to_parameter(),
                _ => None,
            })
            .collect()
    }

    /// The names rule lowering reads as parameters in this module, which
    /// derived-relation predicates read the same way (relation roles,
    /// section 3.3). A module without derived relations needs none of this.
    fn predicate_parameter_names(&self, classes: &[Option<bool>]) -> HashSet<String> {
        if !self
            .rules
            .iter()
            .any(|rule| matches!(rule.kind, Some(RuleKind::DerivedRelation)))
        {
            return HashSet::new();
        }
        self.rules
            .iter()
            .zip(classes)
            .filter(|(_, class)| **class == Some(true))
            .map(|(rule, _)| rule.name.clone())
            .collect()
    }

    /// Refuse a declaration that a bare name cannot read unambiguously
    /// (docs/rulespec.md, "Declaration names"): one that takes a reserved
    /// name, or one that shares its name with a declaration of another kind.
    /// This runs over the import-merged closure, before anything is lowered.
    ///
    /// Parameters and derived rules are classed as lowering reads them, so an
    /// entity-free rule with a literal value is a parameter here. Later checks
    /// merge compatible parameters and reject duplicate rules. Relation
    /// declarations with the same ID merge, keeping the first derivation.
    /// Arity must match, and any supplied slot kinds must agree in
    /// tuple order. A source relation is a provenance record that no
    /// formula reads by name, so it is not checked. Nor is an `inputs:`
    /// entry: inputs are inferred from reads, the entry only describes one,
    /// and `input_declarations` refuses an election on a slot no formula of
    /// its module reads. A rule whose kind or definition is invalid is
    /// skipped here; lowering refuses it.
    fn validate_declaration_names(&self, classes: &[Option<bool>]) -> Result<(), RuleSpecError> {
        let rules = self.rules.iter().zip(classes).filter_map(|(rule, class)| {
            let (role, label) = match rule.kind.as_ref()? {
                RuleKind::Parameter | RuleKind::Derived => {
                    let parameter = (*class)?;
                    let declared_parameter = matches!(rule.kind, Some(RuleKind::Parameter));
                    match (parameter, declared_parameter) {
                        (true, true) => (DeclaredAs::Parameter, "a parameter"),
                        (true, false) => (
                            DeclaredAs::Parameter,
                            "a derived rule with no entity and a literal value (a parameter once lowered)",
                        ),
                        (false, false) => (DeclaredAs::Rule, "a derived rule"),
                        (false, true) => (
                            DeclaredAs::Rule,
                            "a parameter with an entity or a computed formula (a derived rule once lowered)",
                        ),
                    }
                }
                RuleKind::IntervalTable => (DeclaredAs::IntervalTable, "an interval table"),
                RuleKind::DataRelation => (DeclaredAs::Relation, "a data relation"),
                RuleKind::DerivedRelation => (DeclaredAs::Relation, "a derived relation"),
                RuleKind::SourceRelation | RuleKind::Unsupported(_) => return None,
            };
            Some(Declaration {
                name: &rule.name,
                role,
                label,
                path: rule.source_path(),
            })
        });

        let mut first = HashMap::<&str, Declaration>::new();
        for declaration in rules {
            if let Some(reason) = reserved_name_reason(declaration.name) {
                return Err(RuleSpecError::ReservedDeclarationName {
                    kind: declaration.label,
                    name: declaration.name.to_string(),
                    path: declaration.path,
                    reason,
                });
            }
            match first.get(declaration.name) {
                Some(earlier) if earlier.role != declaration.role => {
                    return Err(RuleSpecError::DeclarationNameClash {
                        name: declaration.name.to_string(),
                        first: earlier.label,
                        first_path: earlier.path.clone(),
                        second: declaration.label,
                        second_path: declaration.path,
                    });
                }
                Some(_) => {}
                None => {
                    first.insert(declaration.name, declaration);
                }
            }
        }
        Ok(())
    }

    // Check the merged declarations before lowering or substituting names.
    fn check_names(&self) -> Result<(), RuleSpecError> {
        if let Some(module) = &self.module {
            module.check_names()?;
        }
        for unit in &self.units {
            check_name("unit", &unit.name)?;
        }
        for rule in &self.rules {
            let (kind, id_kind) = match rule.kind {
                Some(RuleKind::Parameter) => ("parameter", "parameter id"),
                Some(RuleKind::IntervalTable) => ("interval table", "interval table id"),
                Some(
                    RuleKind::DataRelation | RuleKind::DerivedRelation | RuleKind::SourceRelation,
                ) => ("relation", "relation id"),
                _ => ("rule", "rule id"),
            };
            check_name(kind, &rule.name)?;
            if matches!(
                rule.kind,
                Some(RuleKind::DataRelation | RuleKind::DerivedRelation)
            ) {
                check_name(id_kind, &rule.canonical_relation_id())?;
            } else if let Some(id) = rule.canonical_rule_id() {
                check_name(id_kind, &id)?;
            }
            check_name("entity", rule.entity.as_deref().unwrap_or_default())?;
            check_name("unit", rule.unit.as_deref().unwrap_or_default())?;
            if let Some(slot) = &rule.indexed_by {
                check_input_slot(rule.origin_target.as_deref(), slot)?;
            }
            if let Some(data) = &rule.data_relation {
                for entity in &data.arguments {
                    check_name("entity", entity)?;
                }
            }
            if let Some(d) = &rule.derived_relation {
                check_name(
                    "source relation",
                    d.source_relation.as_deref().unwrap_or_default(),
                )?;
                for step in d.source_path.iter().flatten() {
                    check_name("source relation", &step.relation)?;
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
        for (origin, block) in std::iter::once((&self.input_origin, &self.inputs)).chain(
            self.imported_input_declarations
                .iter()
                .map(|(origin, block)| (origin, block)),
        ) {
            for (name, entry) in input_entries(block) {
                if let Some(slot) = name.and_then(serde_yaml::Value::as_str) {
                    check_input_slot(origin.as_deref(), slot)?;
                }
                for field in ["entity", "unit"] {
                    if let Some(value) = entry.get(field).and_then(serde_yaml::Value::as_str) {
                        check_name(field, value)?;
                    }
                }
                if let Some(actor) = entry
                    .get("election")
                    .and_then(|e| e.get("actor"))
                    .and_then(serde_yaml::Value::as_str)
                {
                    check_name("entity", actor)?;
                }
            }
        }
        Ok(())
    }

    pub fn to_program_spec_with_options(
        &self,
        options: RuleSpecLoweringOptions,
    ) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
        self.lower_at(options, "<memory>")
    }

    fn lower_at(
        &self,
        options: RuleSpecLoweringOptions,
        root_path: &str,
    ) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
        let mut current = None;
        self.lower(options, &mut current).map_err(|error| {
            if self.key_diagnostics.is_empty()
                || matches!(error, RuleSpecError::StrictDiagnostics(_))
            {
                return error;
            }
            // Module-wide failures (including generated formulas and sets)
            // can involve several declarations, even across imports.
            let Some(rule) = current else {
                emit_rule_spec_diagnostics(&self.key_diagnostics);
                return error;
            };
            let path = rule.origin_target.as_deref().unwrap_or(root_path);
            // A module's own keys, such as a misspelt `imports`, may be why.
            for found in &self.key_diagnostics {
                if found.path == path && found.rule.is_empty() {
                    emit_rule_spec_diagnostics(std::slice::from_ref(found));
                }
            }
            let diagnostics: Vec<_> = self
                .key_diagnostics
                .iter()
                .filter(|d| d.path == path && d.rule == rule.name)
                .cloned()
                .collect();
            // Preserve the existing public variants and source chains. Only
            // missing declarations already returned WithUnknownKeys.
            if !diagnostics.is_empty()
                && matches!(
                    error,
                    RuleSpecError::MissingRuleKind { .. }
                        | RuleSpecError::MissingFormula { .. }
                        | RuleSpecError::MissingEffectiveFrom { .. }
                        | RuleSpecError::MissingIndexedBy { .. }
                        | RuleSpecError::MissingDataRelationArity { .. }
                        | RuleSpecError::MissingDerivedRelation { .. }
                        | RuleSpecError::MissingDerivedRelationArity { .. }
                        | RuleSpecError::MissingDerivedRelationSource { .. }
                        | RuleSpecError::RelationPathRequiresBinaryDeclaration { .. }
                        | RuleSpecError::InvalidDerivedRelationFormulaVersions { .. }
                        | RuleSpecError::MissingSourceRelation { .. }
                        | RuleSpecError::MissingSourceRelationType { .. }
                        | RuleSpecError::MissingSourceRelationTarget { .. }
                        | RuleSpecError::MissingSourceRelationDelegation { .. }
                        | RuleSpecError::MissingAmendmentOperation { .. }
                        | RuleSpecError::MissingAmendmentEffective { .. }
                )
            {
                return RuleSpecError::WithUnknownKeys {
                    error: Box::new(error),
                    keys: RuleSpecDiagnosticReport { diagnostics },
                };
            }
            emit_rule_spec_diagnostics(&diagnostics);
            error
        })
    }

    fn lower<'a>(
        &'a self,
        options: RuleSpecLoweringOptions,
        current: &mut Option<&'a RuleDefinition>,
    ) -> Result<RuleSpecLoweringOutcome, RuleSpecError> {
        self.check_names()?;
        let mut diagnostics = self.compatibility_diagnostics(current)?;
        if !self.relations.is_empty() {
            return Err(RuleSpecError::TopLevelRelationsUnsupported);
        }
        self.validate_unit_declarations()?;
        let parameter_classes = self.parameter_classes();
        self.validate_declaration_names(&parameter_classes)?;
        let mut formula_source = String::new();
        self.write_header(&mut formula_source);

        // Keep each declaration's origin for binding its own reads.
        let mut explicit_relations = Vec::new();
        // One entry per rule lowered into `program.parameters` in declaration
        // order: `Some(spec)` replaces that rule's stub in place, while `None`
        // keeps the lowered scalar parameter untouched.
        let mut parameter_table_replacements: Vec<Option<IndexedParameterSpec>> = Vec::new();
        let mut interval_tables = Vec::new();
        // The names a predicate reads as rules, as rule lowering does: every
        // derived rule, and a parameter that lowers to a rule (one with an
        // entity, or a computed formula). `lower_judgment_formula` drops the
        // names that lower to parameters.
        let derived_rule_names = self
            .rules
            .iter()
            .zip(&parameter_classes)
            .filter(|(rule, class)| match rule.kind {
                Some(RuleKind::Derived) => true,
                Some(RuleKind::Parameter) => **class == Some(false),
                _ => false,
            })
            .map(|(rule, _)| rule.name.clone())
            .collect::<HashSet<String>>();
        let relation_predicate_names = self
            .rules
            .iter()
            .filter_map(|rule| match rule.kind.as_ref() {
                Some(RuleKind::DataRelation | RuleKind::DerivedRelation) => Some(rule.name.clone()),
                _ => None,
            })
            .collect::<HashSet<String>>();
        let predicate_parameter_names = self.predicate_parameter_names(&parameter_classes);
        for (rule, class) in self.rules.iter().zip(&parameter_classes) {
            *current = Some(rule);
            let kind = match rule.declared_kind() {
                Ok(kind) => kind,
                Err(RuleSpecError::MissingRuleKind { .. }) if rule.arity.is_some() => {
                    return Err(RuleSpecError::TopLevelArityUnsupported {
                        name: rule.name.clone(),
                    });
                }
                Err(error) => return Err(error),
            };
            // Before the rule's formula source is written, so a date the
            // source cannot spell is never reported as a formula error. The
            // module is parsed only after this loop. A rule of a kind the
            // loader cannot read reports its kind first.
            if !matches!(kind, RuleKind::Unsupported(_)) {
                rule.validate_effective_dates()?;
            }
            rule.validate_version_ranges()?;
            rule.reject_unsupported_default()?;
            // Rounding is an output-rule concern; reject it on any non-derived
            // kind up front (a parameter/relation with `rounding:` would
            // otherwise be silently dropped by the name-match that attaches it).
            if rule.rounding.is_some() && !matches!(kind, RuleKind::Derived) {
                return Err(RuleSpecError::RoundingOnNonDerivedRule {
                    name: rule.name.clone(),
                    kind: kind.as_str().to_string(),
                });
            }
            match kind {
                RuleKind::Unsupported(kind) => {
                    return Err(RuleSpecError::UnsupportedRuleKind {
                        name: rule.name.clone(),
                        kind,
                    });
                }
                RuleKind::Parameter | RuleKind::Derived => {
                    rule.reject_top_level_arity()?;
                    if rule.is_parameter_table() {
                        rule.write_formula_stub_definition(&mut formula_source)?;
                        assert_eq!(*class, Some(true));
                        parameter_table_replacements.push(Some(rule.to_indexed_parameter_spec()?));
                    } else {
                        rule.write_formula_definition(&mut formula_source)?;
                        if *class == Some(true) {
                            parameter_table_replacements.push(None);
                        }
                    }
                }
                RuleKind::IntervalTable => {
                    interval_tables.push(rule.to_interval_table_spec()?);
                }
                RuleKind::DataRelation => {
                    rule.reject_top_level_arity()?;
                    let relation = rule.to_data_relation_spec()?;
                    explicit_relations.push((rule, relation));
                }
                RuleKind::DerivedRelation => {
                    rule.reject_top_level_arity()?;
                    let relation = rule.to_derived_relation_spec(
                        &derived_rule_names,
                        &relation_predicate_names,
                        &predicate_parameter_names,
                    )?;
                    explicit_relations.push((rule, relation));
                }
                RuleKind::SourceRelation => {
                    rule.reject_top_level_arity()?;
                    rule.validate_source_relation()?;
                }
            }
        }

        *current = None;

        let mut program = if formula_source.trim().is_empty() {
            ProgramSpec::default()
        } else {
            crate::formula::lower_source(&formula_source)?
        };
        let parameter_is_table: Vec<bool> = parameter_table_replacements
            .iter()
            .map(Option::is_some)
            .collect();
        assert_eq!(program.parameters.len(), parameter_table_replacements.len());
        for (parameter, replacement) in program
            .parameters
            .iter_mut()
            .zip(parameter_table_replacements)
        {
            if let Some(table_parameter) = replacement {
                *parameter = table_parameter;
            }
        }
        program.interval_tables = interval_tables;
        diagnostics
            .extend(self.validate_data_relation_arguments(&mut explicit_relations, &program)?);
        self.apply_rule_ids(&mut program, &parameter_classes, &parameter_is_table);
        // Bind reads before an inferred short name can merge with a bare
        // declaration at the root and take its arity or its tuples.
        let scope = RelationScope::new(self, &explicit_relations);
        rewrite_relation_references(&mut program, &scope, &mut explicit_relations)?;
        append_missing_units(&mut program, &self.units);
        apply_source_relation_sets(&mut program, &self.rules)?;
        // Sets already checks selected-year reads under the target's id
        // before copying. This backstop also checks names without any sets.
        program.check_expressions()?;
        // Only inferred relations are present so far. Keep the ones still
        // read under their short names, then add every declaration.
        if !explicit_relations.is_empty() {
            let used = used_relation_names(&program);
            program
                .relations
                .retain(|relation| used.contains(&relation.name));
            append_missing_relations(&mut program, &explicit_relations)?;
        }
        crate::relation_direction::resolve(
            &mut program,
            &scope.defaulted_slots,
            &self.inputs,
            self.input_origin.as_deref(),
            &self.imported_input_declarations,
        )
        .map_err(|error| match error {
            crate::relation_direction::DirectionError::OnlyRelatedInput {
                citing,
                input,
                message,
            } => RuleSpecError::OnlyRelatedInput {
                citing,
                input,
                message,
            },
            crate::relation_direction::DirectionError::Aggregate {
                relation,
                citing,
                entity,
                slot_entities,
            } => RuleSpecError::AmbiguousRelationDirection {
                relation,
                citing,
                entity,
                slot_entities,
            },
            crate::relation_direction::DirectionError::DerivedSlots {
                relation,
                slot_entities,
            } => RuleSpecError::AmbiguousDerivedRelationSlots {
                relation,
                slot_entities,
            },
        })?;
        crate::selected_year::bind(
            &mut program,
            &self.inputs,
            self.input_origin.as_deref(),
            &self.imported_input_declarations,
        )
        .map_err(RuleSpecError::SelectedYearInput)?;
        program.input_declarations = self.input_declarations(&program)?;
        // Carried for tooling and artifact pass-through only; nothing in
        // compilation or execution reads it.
        program.module = self.module.clone();
        if options.strict && !diagnostics.is_empty() {
            return Err(RuleSpecError::StrictDiagnostics(RuleSpecDiagnosticReport {
                diagnostics,
            }));
        }
        Ok(RuleSpecLoweringOutcome {
            program,
            diagnostics,
            source: None,
            names: self.names(),
        })
    }

    fn compatibility_diagnostics<'a>(
        &'a self,
        current: &mut Option<&'a RuleDefinition>,
    ) -> Result<Vec<RuleSpecDiagnostic>, RuleSpecError> {
        let mut diagnostics = self.key_diagnostics.clone();
        for rule in &self.rules {
            *current = Some(rule);
            let mut occurrences = 0;
            let versions = rule.effective_versions();
            for version in &versions {
                if let Some(formula) = version
                    .formula
                    .as_deref()
                    .filter(|formula| !formula.trim().is_empty())
                {
                    occurrences += parse_trimmed_formula(
                        formula,
                        &rule.name,
                        version.effective_from.filter(|_| versions.len() > 1),
                        crate::formula::non_exhaustive_match_count,
                    )?;
                }
            }
            if occurrences > 0 {
                let expression = if occurrences == 1 {
                    "expression"
                } else {
                    "expressions"
                };
                diagnostics.push(RuleSpecDiagnostic {
                    code: RuleSpecDiagnosticCode::NonExhaustiveMatch,
                    path: rule
                        .origin_target
                        .clone()
                        .unwrap_or_else(|| "<memory>".to_string()),
                    rule: rule.name.clone(),
                    occurrences,
                    message: format!(
                        "RuleSpec rule `{}` has {occurrences} non-exhaustive `match` {expression}; a subject no arm covers fails evaluation, so add a final `_ => <fallback>` arm to each match",
                        rule.name
                    ),
                });
            }
        }
        *current = None;
        Ok(diagnostics)
    }

    fn validate_unit_declarations(&self) -> Result<(), RuleSpecError> {
        let mut declarations: HashMap<&str, &crate::spec::UnitKindSpec> = HashMap::new();
        for unit in &self.units {
            if let Some(first) = declarations.get(unit.name.as_str())
                && !unit_kinds_equal(first, &unit.kind)
            {
                return Err(RuleSpecError::ConflictingUnitDeclarations {
                    name: unit.name.clone(),
                    first: unit_kind_label(first),
                    second: unit_kind_label(&unit.kind),
                });
            }
            declarations.entry(&unit.name).or_insert(&unit.kind);
        }
        Ok(())
    }

    fn validate_data_relation_arguments(
        &self,
        relations: &mut [(&RuleDefinition, RelationSpec)],
        lowered_program: &ProgramSpec,
    ) -> Result<Vec<RuleSpecDiagnostic>, RuleSpecError> {
        // The engine deliberately has no global entity-kind registry. The
        // authority here is the import-merged RuleSpec closure: every
        // top-level `entity:` field survives in `self.rules`, including kinds
        // on declarations whose later IR omits the field. We union those with
        // the actually lowered derived entities. Absence from this authority
        // is advisory because published modules legitimately use relation-only
        // kinds; arity remains the sole structural argument error.
        let mut known = self
            .rules
            .iter()
            .filter_map(|rule| rule.entity.as_deref())
            .filter(|entity| !entity.is_empty())
            .map(str::to_string)
            .collect::<BTreeSet<_>>();
        known.extend(
            lowered_program
                .derived
                .iter()
                .map(|derived| derived.entity.clone()),
        );
        let known_label = if known.is_empty() {
            "<none>".to_string()
        } else {
            known.iter().cloned().collect::<Vec<_>>().join(", ")
        };
        let mut diagnostics = Vec::new();

        // Keep each declaration's kinds on its own schema until the merge
        // checks declarations with the same canonical ID for conflicts.
        for (rule, relation) in relations {
            if !matches!(rule.kind, Some(RuleKind::DataRelation)) {
                continue;
            }
            let Some(data_relation) = rule.data_relation.as_ref() else {
                continue;
            };
            if data_relation.arguments.is_empty() {
                // Empty is the explicit legacy/undeclared representation.
                continue;
            }
            let arity =
                data_relation
                    .arity
                    .ok_or_else(|| RuleSpecError::MissingDataRelationArity {
                        name: rule.name.clone(),
                    })?;
            if data_relation.arguments.len() != arity {
                let argument_count = data_relation.arguments.len();
                return Err(RuleSpecError::DataRelationArgumentCountMismatch {
                    name: rule.name.clone(),
                    arity,
                    argument_count,
                    argument_word: if argument_count == 1 {
                        "argument"
                    } else {
                        "arguments"
                    },
                });
            }

            let invalid_labels = data_relation
                .arguments
                .iter()
                .filter(|argument| !is_relation_entity_kind_label(argument))
                .cloned()
                .collect::<Vec<_>>();
            if !invalid_labels.is_empty() {
                diagnostics.push(RuleSpecDiagnostic {
                    code: RuleSpecDiagnosticCode::InvalidRelationArgumentEntityShape,
                    path: rule.source_path(),
                    rule: rule.name.clone(),
                    occurrences: invalid_labels.len(),
                    message: format!(
                        "RuleSpec data relation `{}` declares argument labels {:?}, which are not usable UpperCamelCase entity kinds; the declaration is treated as undeclared and `slot_entities` is left empty. Strict relation entity mode treats this warning as an error",
                        rule.name, invalid_labels
                    ),
                });
                continue;
            }

            let unknown_labels = data_relation
                .arguments
                .iter()
                .filter(|argument| !known.contains(*argument))
                .cloned()
                .collect::<Vec<_>>();
            if !unknown_labels.is_empty() {
                diagnostics.push(RuleSpecDiagnostic {
                    code: RuleSpecDiagnosticCode::UnknownRelationArgumentEntity,
                    path: rule.source_path(),
                    rule: rule.name.clone(),
                    occurrences: unknown_labels.len(),
                    message: format!(
                        "RuleSpec data relation `{}` declares entity kinds {:?} that do not occur in the import-merged program closure (known: {known_label}); the exact declaration is retained. Strict relation entity mode treats this warning as an error",
                        rule.name, unknown_labels
                    ),
                });
            }

            relation.slot_entities = data_relation.arguments.clone();
        }
        Ok(diagnostics)
    }

    fn apply_rule_ids(
        &self,
        program: &mut ProgramSpec,
        classes: &[Option<bool>],
        parameter_is_table: &[bool],
    ) {
        assert_eq!(program.parameters.len(), parameter_is_table.len());
        let parameter_has_id: Vec<bool> = self
            .rules
            .iter()
            .zip(classes)
            .filter_map(|(rule, class)| {
                (*class == Some(true)).then(|| rule.origin_target.is_some())
            })
            .collect();
        assert_eq!(program.parameters.len(), parameter_has_id.len());
        let mut parameter_index = 0usize;
        for (rule, class) in self.rules.iter().zip(classes) {
            // validate_declaration_names already separates parameters and
            // derived rules by lowered kind. Provenance records may share
            // either name, but have no executable to label.
            let Some(is_parameter) = *class else {
                continue;
            };
            if is_parameter {
                let slot = parameter_index;
                parameter_index += 1;
                let rule_is_table = rule.is_parameter_table();
                // Attach corpus_citation_path 1-to-1 by lowered slot so an
                // unverified or differently cited parameter never inherits
                // another declaration's legal provenance.
                program.parameters[slot].corpus_citation_path = rule.origin_citation_path.clone();
                if let Some(rule_id) = rule.canonical_rule_id() {
                    // Match name, table/scalar shape, index slot, and presence
                    // of a module origin so table/scalar and differing-index
                    // collisions keep their own ids while compatible imported
                    // same-shape duplicates remain eligible for the default
                    // normalization ratchet.
                    for ((parameter, &is_table), &has_id) in program
                        .parameters
                        .iter_mut()
                        .zip(parameter_is_table)
                        .zip(&parameter_has_id)
                    {
                        if parameter.name == rule.name
                            && is_table == rule_is_table
                            && parameter.indexed_by == rule.indexed_by
                            && has_id
                        {
                            parameter.id = Some(rule_id.clone());
                        }
                    }
                }
                continue;
            }
            // A rule's declared `rounding:` mode rides onto the lowered derived
            // spec here (after the formula round-trip), mirroring how ids are
            // reattached by name. The mode is validated against the unit later
            // in `to_program`. Only `derived` rules carry rounding.
            if rule.rounding.is_some() {
                for derived in &mut program.derived {
                    if derived.name == rule.name {
                        derived.rounding = rule.rounding;
                    }
                }
            }
            if let Some(citation_path) = rule.origin_citation_path.as_ref() {
                for derived in &mut program.derived {
                    if derived.name == rule.name {
                        derived.corpus_citation_path = Some(citation_path.clone());
                    }
                }
            }
            if let Some(rule_id) = rule.canonical_rule_id() {
                for derived in &mut program.derived {
                    if derived.name == rule.name {
                        derived.id = Some(rule_id.clone());
                    }
                }
            }
        }
        assert_eq!(parameter_index, program.parameters.len());
    }

    fn write_header(&self, out: &mut String) {
        let Some(module) = &self.module else {
            return;
        };
        // A `#` comment ends at a line feed and the text after it would be
        // lexed as formula source, so every line of a header field goes behind
        // its own prefix. A value without a line feed is written as before.
        if let Some(title) = &module.title {
            for line in title.split('\n') {
                out.push_str("# title: ");
                out.push_str(line);
                out.push('\n');
            }
        }
        if let Some(status) = &module.status {
            for line in status.split('\n') {
                out.push_str("# status: ");
                out.push_str(line);
                out.push('\n');
            }
        }
        if let Some(summary) = &module.summary {
            for line in summary.lines() {
                out.push_str("# ");
                out.push_str(line);
                out.push('\n');
            }
        }
        if !out.is_empty() {
            out.push('\n');
        }
    }
}

impl RuleDefinition {
    /// `name` and `entity` are written into the formula source unquoted, so
    /// the lexer must read each as exactly one token: more tokens could
    /// declare other rules, and a comment or `"""` block would silently drop
    /// the rest of the value. A name must also match exactly, because later
    /// stages find each rule's parameter or output by its YAML name.
    fn validate_source_name(&self) -> Result<(), RuleSpecError> {
        if is_single_formula_token(&self.name, true) {
            return Ok(());
        }
        Err(RuleSpecError::InvalidFormulaField {
            name: self.name.clone(),
            field: "name",
            value: self.name.clone(),
            expected: "identifier or path",
        })
    }

    /// Surrounding whitespace in an entity lexes to nothing and has always
    /// been accepted, so only the text inside it must be one identifier.
    fn validate_source_entity(&self, entity: &str) -> Result<(), RuleSpecError> {
        if is_single_formula_token(
            entity.trim_matches(|c: char| c.is_ascii_whitespace()),
            false,
        ) {
            return Ok(());
        }
        Err(RuleSpecError::InvalidFormulaField {
            name: self.name.clone(),
            field: "entity",
            value: entity.to_string(),
            expected: "identifier",
        })
    }

    /// `write_formula_definition` splits each formula at line feeds, indents
    /// every line and trims its trailing whitespace. Between tokens that
    /// changes only whitespace. Reject the two cases where it changes the
    /// program: a string literal containing a line feed, whose value the
    /// rewrite would change, and an unclosed `"""` block, which ends at the end
    /// of the formula's own parse but would hide every later rule in the
    /// generated source. `written` is the formula as written; it is trimmed
    /// here as the writer trims it, and error positions refer to `written`.
    /// `effective_from` is the version's, when the rule has several.
    fn validate_formula_source(
        &self,
        written: &str,
        effective_from: Option<NaiveDate>,
    ) -> Result<(), RuleSpecError> {
        use crate::formula::{Lexer, TokType};

        let formula = written.trim();
        if !formula.contains('\n') && !formula.contains("\"\"\"") {
            return Ok(());
        }
        // Lex with a sentinel on a line of its own after the formula. It is
        // only read as a token at that line, column 1 if every `"""` block in
        // the formula was closed.
        const END: &str = "__rulespec_formula_end__";
        let mut line_offsets = vec![0];
        line_offsets.extend(formula.match_indices('\n').map(|(offset, _)| offset + 1));
        let tokens = parse_trimmed_formula(written, &self.name, effective_from, |formula| {
            Lexer::new(&format!("{formula}\n{END}")).tokenise()
        })?;
        if !tokens.iter().any(|token| {
            token.ty == TokType::Ident
                && token.value == END
                && token.line == line_offsets.len() + 1
                && token.col == 1
        }) {
            return Err(RuleSpecError::UnterminatedFormulaBlock {
                name: self.name.clone(),
            });
        }
        // Token columns count characters, so find the byte offset of each
        // string's opening quote on its line, then scan its raw bytes to the
        // closing quote.
        let bytes = formula.as_bytes();
        for token in tokens.iter().filter(|token| token.ty == TokType::String) {
            let line_start = line_offsets[token.line - 1];
            let (in_line, _) = formula[line_start..]
                .char_indices()
                .nth(token.col - 1)
                .expect("a string token starts at a character of its line");
            let start = line_start + in_line;
            let quote = bytes[start];
            let mut offset = start + 1;
            while offset < bytes.len() && bytes[offset] != quote {
                // Check before skipping an escape: a backslash followed by a
                // raw line feed is also changed by the rewrite.
                if bytes[offset] == b'\n'
                    || (bytes[offset] == b'\\' && bytes.get(offset + 1) == Some(&b'\n'))
                {
                    // Point at the opening quote in the formula as written,
                    // counting characters.
                    let at = written.len() - written.trim_start().len() + start;
                    let line_start = written[..at].rfind('\n').map_or(0, |index| index + 1);
                    return Err(RuleSpecError::MultilineStringLiteral {
                        name: self.name.clone(),
                        line: written[..at].matches('\n').count() + 1,
                        col: written[line_start..at].chars().count() + 1,
                    });
                }
                offset += if bytes[offset] == b'\\' { 2 } else { 1 };
            }
        }
        Ok(())
    }

    fn source_path(&self) -> String {
        self.origin_target
            .clone()
            .unwrap_or_else(|| "<memory>".to_string())
    }

    fn canonical_rule_id(&self) -> Option<String> {
        self.origin_target
            .as_ref()
            .map(|target| format!("{target}#{}", self.name))
    }

    fn canonical_relation_id(&self) -> String {
        self.origin_target
            .as_ref()
            .map(|target| format!("{target}#relation.{}", self.name))
            .unwrap_or_else(|| self.name.clone())
    }

    fn declared_kind(&self) -> Result<RuleKind, RuleSpecError> {
        self.kind
            .clone()
            .ok_or_else(|| RuleSpecError::MissingRuleKind {
                name: self.name.clone(),
            })
    }

    fn reject_top_level_arity(&self) -> Result<(), RuleSpecError> {
        if self.arity.is_some() {
            return Err(RuleSpecError::TopLevelArityUnsupported {
                name: self.name.clone(),
            });
        }
        Ok(())
    }

    fn effective_versions(&self) -> Vec<RuleVersion> {
        if !self.versions.is_empty() {
            return self.versions.clone();
        }
        if self.formula.is_some() || self.effective_from.is_some() {
            return vec![RuleVersion {
                effective_from: self.effective_from,
                effective_to: self.effective_to,
                formula: self.formula.clone(),
                ..RuleVersion::default()
            }];
        }
        Vec::new()
    }

    /// Refuse a version date the formula source cannot spell. The writers
    /// put each date into the generated source unquoted, and the lexer reads
    /// a date as a four-digit year, so `NaiveDate`'s spelling of any other
    /// year (`+10000-01-01`, `-0001-01-01`) would lex as a sign and fail as a
    /// formula parse error at a position in source the user never sees. Every
    /// date the rule declares is checked, whether or not its writer emits
    /// it, so one rule holds for every kind.
    fn validate_effective_dates(&self) -> Result<(), RuleSpecError> {
        let dates = [
            ("effective_from", self.effective_from),
            ("effective_to", self.effective_to),
        ]
        .into_iter()
        .chain(self.versions.iter().flat_map(|version| {
            [
                ("effective_from", version.effective_from),
                ("effective_to", version.effective_to),
            ]
        }));
        for (field, date) in dates {
            if let Some(date) = date
                && !(FIRST_FORMULA_DATE..=LAST_FORMULA_DATE).contains(&date)
            {
                return Err(RuleSpecError::EffectiveDateOutOfRange {
                    path: self.source_path(),
                    name: self.name.clone(),
                    field,
                    date,
                });
            }
        }
        Ok(())
    }

    fn validate_version_ranges(&self) -> Result<(), RuleSpecError> {
        let mut ranges = self
            .effective_versions()
            .into_iter()
            .filter_map(|version| {
                version
                    .effective_from
                    .map(|effective_from| (effective_from, version.effective_to))
            })
            .collect::<Vec<_>>();
        ranges.sort_by_key(|(effective_from, _)| *effective_from);

        for window in ranges.windows(2) {
            let (first_from, first_to) = window[0];
            let (second_from, _) = window[1];
            if first_from == second_from {
                return Err(RuleSpecError::DuplicateEffectiveFrom {
                    path: self.source_path(),
                    name: self.name.clone(),
                    effective_from: first_from,
                });
            }
            // An absent upper bound is intentionally superseded by the next
            // later-starting version. Only an explicit inclusive upper bound
            // can contradict the next version's commencement.
            if let Some(first_to) = first_to
                && first_to >= second_from
            {
                return Err(RuleSpecError::OverlappingVersionRanges {
                    path: self.source_path(),
                    name: self.name.clone(),
                    first_from,
                    first_to,
                    second_from,
                });
            }
        }
        Ok(())
    }

    fn reject_unsupported_default(&self) -> Result<(), RuleSpecError> {
        if self.default.is_some() {
            return Err(RuleSpecError::UnsupportedDefault {
                path: self.source_path(),
                name: self.name.clone(),
            });
        }
        Ok(())
    }

    fn is_parameter_table(&self) -> bool {
        self.versions
            .iter()
            .any(|version| !version.values.is_empty())
    }

    /// Whether lowering reads this parameter or derived rule as a parameter:
    /// a parameter table, or a definition `lower_module` classifies as one
    /// (no entity, and every version a literal). `None` when the definition
    /// does not write or parse, or a table's name is not one formula token;
    /// the module's lowering refuses it where it meets it, so its error comes
    /// first.
    fn lowers_to_parameter(&self) -> Option<bool> {
        if self.is_parameter_table() {
            return self.validate_source_name().is_ok().then_some(true);
        }
        let mut definition = String::new();
        self.write_formula_definition(&mut definition).ok()?;
        crate::formula::parameter_names(&definition)
            .ok()
            .map(|names| names.contains(&self.name))
    }

    fn to_indexed_parameter_spec(&self) -> Result<IndexedParameterSpec, RuleSpecError> {
        let indexed_by =
            self.indexed_by
                .clone()
                .ok_or_else(|| RuleSpecError::MissingIndexedBy {
                    name: self.name.clone(),
                })?;
        let mut versions = Vec::new();
        for version in &self.versions {
            if version.values.is_empty() {
                continue;
            }
            let effective_from =
                version
                    .effective_from
                    .ok_or_else(|| RuleSpecError::MissingEffectiveFrom {
                        name: self.name.clone(),
                    })?;
            versions.push(ParameterVersionSpec {
                effective_from,
                effective_to: version.effective_to,
                values: version.values.clone(),
            });
        }
        if versions.is_empty() {
            return Err(RuleSpecError::MissingFormula {
                name: self.name.clone(),
            });
        }
        let (source, source_url) = self.effective_source();
        Ok(IndexedParameterSpec {
            id: self.canonical_rule_id(),
            name: self.name.clone(),
            unit: self.unit.clone(),
            indexed_by: Some(indexed_by),
            source,
            source_url,
            // Reattached by name in `apply_rule_ids`, like the scalar
            // parameters lowered through the formula layer.
            corpus_citation_path: None,
            versions,
        })
    }

    /// The table read with the rule, with the id and provenance a parameter
    /// carries. It is checked here as declared, before a `sets` of another
    /// module can replace its rows, and again with the whole program.
    fn to_interval_table_spec(&self) -> Result<IntervalTableSpec, RuleSpecError> {
        // A formula calls the table by this name, so it is one identifier.
        if !is_single_formula_token(&self.name, false) {
            return Err(RuleSpecError::InvalidFormulaField {
                name: self.name.clone(),
                field: "name",
                value: self.name.clone(),
                expected: "identifier",
            });
        }
        let table = match &self.interval_table {
            Some(table) => (**table).clone(),
            // Only a rule built in Rust is still unread.
            None => crate::interval_table::from_rule(self).map_err(crate::spec::SpecError::from)?,
        };
        let (source, source_url) = self.effective_source();
        let table = IntervalTableSpec {
            id: self.canonical_rule_id(),
            source,
            source_url,
            corpus_citation_path: self.origin_citation_path.clone(),
            ..table
        };
        table
            .to_model()
            .map_err(|error| RuleSpecError::IntervalTable {
                path: self.source_path(),
                error: Box::new(error),
            })?;
        Ok(table)
    }

    // Check the literal spelling before canonicalization. Otherwise a root
    // can give its own declaration the id (and owner) of an imported one.
    fn validate_relation_name(&self, name: &str, kind: &'static str) -> Result<(), RuleSpecError> {
        if name.contains("#relation.") {
            return Err(RuleSpecError::ReservedDeclarationName {
                kind,
                name: name.to_string(),
                path: self.source_path(),
                reason: "only references can use `#relation.` and declarations must use a short name",
            });
        }
        Ok(())
    }

    fn to_data_relation_spec(&self) -> Result<RelationSpec, RuleSpecError> {
        self.validate_relation_name(&self.name, "a data relation")?;
        let data_relation =
            self.data_relation
                .as_ref()
                .ok_or_else(|| RuleSpecError::MissingDataRelationArity {
                    name: self.name.clone(),
                })?;
        let arity = data_relation
            .arity
            .ok_or_else(|| RuleSpecError::MissingDataRelationArity {
                name: self.name.clone(),
            })?;
        Ok(RelationSpec {
            name: self.canonical_relation_id(),
            arity,
            // Filled only after arity and label-shape validation. In
            // particular, legacy role labels must not leak into artifacts.
            slot_entities: Vec::new(),
            derivation: None,
        })
    }

    fn to_derived_relation_spec(
        &self,
        derived_names: &HashSet<String>,
        relation_predicate_names: &HashSet<String>,
        parameter_names: &HashSet<String>,
    ) -> Result<RelationSpec, RuleSpecError> {
        self.validate_relation_name(&self.name, "a derived relation")?;
        let derived_relation = self.derived_relation.as_ref().ok_or_else(|| {
            RuleSpecError::MissingDerivedRelation {
                name: self.name.clone(),
            }
        })?;
        if let Some(alias) = &derived_relation.member_relation {
            self.validate_relation_name(alias, "a `member_relation` alias")?;
        }
        // Keep the legacy missing-arity refusal and its ordering unchanged.
        if derived_relation.source_path.is_none() && derived_relation.arity.is_none() {
            return Err(RuleSpecError::MissingDerivedRelationArity {
                name: self.name.clone(),
            });
        }
        let source_relation = derived_relation
            .source_relation
            .as_deref()
            // Scope resolution validates full IDs verbatim, like path steps.
            .map(|source| {
                if source.contains("#relation.") {
                    source
                } else {
                    source.trim()
                }
            })
            .filter(|source| !source.is_empty())
            .map(str::to_string);
        if derived_relation.source_relation.is_some() && derived_relation.source_path.is_some() {
            return Err(RuleSpecError::RelationPathSourceConflict {
                name: self.name.clone(),
            });
        }
        if let Some(path) = &derived_relation.source_path {
            if derived_relation.arity != Some(2)
                || derived_relation.slot_entities.len() != 2
                || !matches!(
                    (derived_relation.current_slot, derived_relation.related_slot),
                    (Some(0), Some(1)) | (Some(1), Some(0))
                )
            {
                return Err(RuleSpecError::RelationPathRequiresBinaryDeclaration {
                    name: self.name.clone(),
                });
            }
            for (field, value) in [
                ("entity", &derived_relation.entity),
                ("member_relation", &derived_relation.member_relation),
            ] {
                if value.is_some() {
                    return Err(RuleSpecError::RelationPathForbiddenField {
                        name: self.name.clone(),
                        field,
                    });
                }
            }
            if path.is_empty() {
                return Err(RuleSpecError::RelationPathEmpty {
                    name: self.name.clone(),
                });
            }
        } else if source_relation.is_none() {
            return Err(RuleSpecError::MissingDerivedRelationSource {
                name: self.name.clone(),
            });
        }
        let arity =
            derived_relation
                .arity
                .ok_or_else(|| RuleSpecError::MissingDerivedRelationArity {
                    name: self.name.clone(),
                })?;
        let versions = self.effective_versions();
        if versions.len() != 1 {
            return Err(RuleSpecError::InvalidDerivedRelationFormulaVersions {
                name: self.name.clone(),
            });
        }
        let formula = versions[0]
            .formula
            .as_deref()
            .filter(|formula| !formula.trim().is_empty())
            .ok_or_else(|| RuleSpecError::MissingFormula {
                name: self.name.clone(),
            })?;
        // One version, so the error names the rule alone.
        let predicate = parse_trimmed_formula(formula, &self.name, None, |formula| {
            crate::formula::lower_judgment_formula(
                &self.name,
                formula,
                derived_names.clone(),
                relation_predicate_names.clone(),
                parameter_names.clone(),
            )
        })?;
        let (inferred_current_slot, inferred_related_slot) = source_relation
            .as_deref()
            .map(crate::formula::infer_relation_slots_for_rulespec)
            .unwrap_or((0, 1));
        Ok(RelationSpec {
            name: self.canonical_relation_id(),
            arity,
            slot_entities: derived_relation.slot_entities.clone(),
            derivation: Some(RelationDerivationSpec {
                source_relation,
                source_path: derived_relation.source_path.clone(),
                current_slot: derived_relation
                    .current_slot
                    .unwrap_or(inferred_current_slot),
                related_slot: derived_relation
                    .related_slot
                    .unwrap_or(inferred_related_slot),
                entity: derived_relation.entity.clone(),
                member_relation: derived_relation.member_relation.clone(),
                slot_entities: derived_relation.slot_entities.clone(),
                predicate,
            }),
        })
    }

    fn validate_source_relation(&self) -> Result<(), RuleSpecError> {
        if self.has_executable_body() {
            return Err(RuleSpecError::SourceRelationHasExecutableBody {
                name: self.name.clone(),
            });
        }

        let source_relation =
            self.source_relation
                .as_ref()
                .ok_or_else(|| RuleSpecError::MissingSourceRelation {
                    name: self.name.clone(),
                })?;
        let relation_type = source_relation.relation_type.as_ref().ok_or_else(|| {
            RuleSpecError::MissingSourceRelationType {
                name: self.name.clone(),
            }
        })?;
        let target = source_relation
            .target
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .ok_or_else(|| RuleSpecError::MissingSourceRelationTarget {
                name: self.name.clone(),
            })?;
        self.validate_absolute_source_relation_ref("target", target)?;

        if let Some(value) = source_relation.value.as_deref() {
            self.validate_absolute_source_relation_ref("value", value)?;
            self.validate_source_relation_fragment_ref("value", value)?;
        }
        if let Some(delegation) = source_relation
            .basis
            .as_ref()
            .and_then(|basis| basis.delegation.as_deref())
        {
            self.validate_absolute_source_relation_ref("basis.delegation", delegation)?;
            self.validate_source_relation_fragment_ref("basis.delegation", delegation)?;
        }
        if let Some(superseding_rule) = source_relation
            .amendment
            .as_ref()
            .and_then(|amendment| amendment.superseding_rule.as_deref())
        {
            self.validate_absolute_source_relation_ref(
                "amendment.superseding_rule",
                superseding_rule,
            )?;
            self.validate_source_relation_fragment_ref(
                "amendment.superseding_rule",
                superseding_rule,
            )?;
        }

        if matches!(
            relation_type,
            SourceRelationType::Implements | SourceRelationType::Sets
        ) && source_relation
            .basis
            .as_ref()
            .and_then(|basis| basis.delegation.as_deref())
            .map(str::trim)
            .filter(|delegation| !delegation.is_empty())
            .is_none()
        {
            return Err(RuleSpecError::MissingSourceRelationDelegation {
                name: self.name.clone(),
                relation_type: relation_type.as_str().to_string(),
            });
        }

        if *relation_type == SourceRelationType::Amends {
            let amendment = source_relation.amendment.as_ref();
            if amendment
                .and_then(|amendment| amendment.operation.as_deref())
                .map(str::trim)
                .filter(|operation| !operation.is_empty())
                .is_none()
            {
                return Err(RuleSpecError::MissingAmendmentOperation {
                    name: self.name.clone(),
                });
            }
            if amendment
                .and_then(|amendment| amendment.effective.as_ref())
                .is_none()
            {
                return Err(RuleSpecError::MissingAmendmentEffective {
                    name: self.name.clone(),
                });
            }
        }
        Ok(())
    }

    fn has_executable_body(&self) -> bool {
        self.formula
            .as_deref()
            .map(str::trim)
            .is_some_and(|formula| !formula.is_empty())
            || !self.versions.is_empty()
            || self.arity.is_some()
            || self.indexed_by.is_some()
            || self.entity.is_some()
            || self.dtype.is_some()
            || self.period.is_some()
            || self.unit.is_some()
            || self.default.is_some()
    }

    fn validate_absolute_source_relation_ref(
        &self,
        field: &str,
        value: &str,
    ) -> Result<(), RuleSpecError> {
        check_name("source relation reference", value)?;
        if is_absolute_rulespec_ref(value) {
            return Ok(());
        }
        Err(RuleSpecError::InvalidSourceRelationReference {
            name: self.name.clone(),
            field: field.to_string(),
            value: value.to_string(),
        })
    }

    fn validate_source_relation_fragment_ref(
        &self,
        field: &str,
        value: &str,
    ) -> Result<(), RuleSpecError> {
        check_name("source relation reference", value)?;
        if value.trim().split_once('#').is_some() {
            return Ok(());
        }
        Err(RuleSpecError::InvalidSourceRelationReference {
            name: self.name.clone(),
            field: field.to_string(),
            value: value.to_string(),
        })
    }

    fn write_formula_definition(&self, out: &mut String) -> Result<(), RuleSpecError> {
        self.validate_source_name()?;
        self.validate_effective_dates()?;
        if let Some(entity) = self.entity.as_deref().filter(|value| !value.is_empty()) {
            self.validate_source_entity(entity)?;
        }
        let versions = self.effective_versions();
        if versions.is_empty() {
            return Err(RuleSpecError::MissingFormula {
                name: self.name.clone(),
            });
        }

        out.push_str(&self.name);
        out.push_str(":\n");
        write_metadata_raw(out, "entity", self.entity.as_deref());
        write_metadata(out, "dtype", self.dtype.as_deref());
        write_metadata(out, "period", self.period.as_deref());
        write_metadata(out, "unit", self.unit.as_deref());
        write_metadata(out, "label", self.label.as_deref());
        write_metadata(out, "description", self.description.as_deref());
        write_metadata(out, "indexed_by", self.indexed_by.as_deref());
        write_metadata(out, "status", self.status.as_deref());
        let (source, source_url) = self.effective_source();
        write_metadata(out, "source", source.as_deref());
        write_metadata(out, "source_url", source_url.as_deref());

        let several = versions.len() > 1;
        for version in versions {
            let start =
                version
                    .effective_from
                    .ok_or_else(|| RuleSpecError::MissingEffectiveFrom {
                        name: self.name.clone(),
                    })?;
            let formula = version
                .formula
                .as_deref()
                .map(str::trim)
                .filter(|formula| !formula.is_empty())
                .ok_or_else(|| RuleSpecError::MissingFormula {
                    name: self.name.clone(),
                })?;
            self.validate_formula_source(
                version.formula.as_deref().unwrap_or(formula),
                Some(start).filter(|_| several),
            )?;
            out.push_str("    from ");
            out.push_str(&start.to_string());
            if let Some(end) = version.effective_to {
                out.push_str(" to ");
                out.push_str(&end.to_string());
            }
            out.push_str(":\n");
            for line in formula.lines() {
                out.push_str("        ");
                out.push_str(line.trim_end());
                out.push('\n');
            }
        }
        out.push('\n');
        Ok(())
    }

    fn write_formula_stub_definition(&self, out: &mut String) -> Result<(), RuleSpecError> {
        self.validate_source_name()?;
        self.validate_effective_dates()?;
        let effective_from = self
            .versions
            .iter()
            .find(|version| !version.values.is_empty())
            .and_then(|version| version.effective_from)
            .ok_or_else(|| RuleSpecError::MissingEffectiveFrom {
                name: self.name.clone(),
            })?;

        out.push_str(&self.name);
        out.push_str(":\n");
        write_metadata(out, "dtype", self.dtype.as_deref());
        write_metadata(out, "unit", self.unit.as_deref());
        write_metadata(out, "indexed_by", self.indexed_by.as_deref());
        let (source, source_url) = self.effective_source();
        write_metadata(out, "source", source.as_deref());
        write_metadata(out, "source_url", source_url.as_deref());
        out.push_str("    from ");
        out.push_str(&effective_from.to_string());
        out.push_str(":\n        0\n\n");
        Ok(())
    }

    fn effective_source(&self) -> (Option<String>, Option<String>) {
        let citation = self.source.clone().or_else(|| {
            self.sources
                .iter()
                .find_map(|source| source.citation.clone())
        });
        let url = self
            .source_url
            .clone()
            .or_else(|| self.sources.iter().find_map(|source| source.url.clone()));
        (citation, url)
    }
}

/// What a bare name reads when a declaration takes it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclaredAs {
    Parameter,
    IntervalTable,
    Rule,
    Relation,
}

/// One name a module declares, for [`RulesDocument::validate_declaration_names`].
struct Declaration<'a> {
    name: &'a str,
    role: DeclaredAs,
    label: &'static str,
    path: String,
}

/// Why a declaration may not take `name`, when a bare read of it always means
/// something else. Formula lowering reads `period_start` and `period_end` as
/// the period's dates before any declaration (`lower_to_scalar`), and reserves
/// `anchor` and `candidate` as terms inside a derived relation's predicate
/// (`term_named`). The lexer reads a keyword (`true`, `and`, `if`, ...) as a
/// literal or syntax, never as a name; a parameter or rule cannot take one
/// (`validate_source_name`), but a relation could.
fn reserved_name_reason(name: &str) -> Option<&'static str> {
    if crate::formula::keyword(name).is_some() {
        return Some(
            "it is a formula keyword, which a formula reads as a literal or as syntax, never as a declaration",
        );
    }
    Some(match name {
        "period_start" => {
            "a bare `period_start` means the start date of the period being computed, never a declaration"
        }
        "period_end" => {
            "a bare `period_end` means the end date of the period being computed, never a declaration"
        }
        "anchor" => {
            "in a derived relation's predicate, `anchor` names the term for the id the relation is read from, never a declaration"
        }
        "candidate" => {
            "in a derived relation's predicate, `candidate` names the term for the id being tested, never a declaration"
        }
        _ => return None,
    })
}

fn unit_kinds_equal(left: &crate::spec::UnitKindSpec, right: &crate::spec::UnitKindSpec) -> bool {
    use crate::spec::UnitKindSpec;

    match (left, right) {
        (
            UnitKindSpec::Currency { minor_units: left },
            UnitKindSpec::Currency { minor_units: right },
        ) => left == right,
        (UnitKindSpec::Count, UnitKindSpec::Count)
        | (UnitKindSpec::Ratio, UnitKindSpec::Ratio)
        | (UnitKindSpec::Duration, UnitKindSpec::Duration) => true,
        (UnitKindSpec::Custom { label: left }, UnitKindSpec::Custom { label: right }) => {
            left == right
        }
        _ => false,
    }
}

fn unit_kind_label(kind: &crate::spec::UnitKindSpec) -> String {
    use crate::spec::UnitKindSpec;

    match kind {
        UnitKindSpec::Currency { minor_units } => {
            format!("currency(minor_units: {minor_units})")
        }
        UnitKindSpec::Count => "count".to_string(),
        UnitKindSpec::Ratio => "ratio".to_string(),
        UnitKindSpec::Duration => "duration".to_string(),
        UnitKindSpec::Custom { label } => format!("custom(label: {label})"),
    }
}

/// Merge the RuleSpec module's explicitly-declared `units:` into the program.
/// A declaration for a name the formula layer already seeded (its currency
/// defaults — GBP/USD/EUR at `minor_units: 2`, etc.) **overrides** that default
/// rather than being dropped, so an encoder can declare e.g. whole-dollar
/// `USD { minor_units: 0 }` for a program that rounds to dollars. New names are
/// appended. This is what "RuleSpec modules may override their own units" in the
/// formula-default seeding means; the rounding contract depends on the declared
/// `minor_units` actually taking effect.
fn append_missing_units(program: &mut ProgramSpec, units: &[UnitSpec]) {
    for unit in units {
        if let Some(existing) = program.units.iter_mut().find(|u| u.name == unit.name) {
            existing.kind = unit.kind.clone();
        } else {
            program.units.push(unit.clone());
        }
    }
}

fn append_missing_relations(
    program: &mut ProgramSpec,
    relations: &[(&RuleDefinition, RelationSpec)],
) -> Result<(), RuleSpecError> {
    for (_, relation) in relations {
        if let Some(existing) = program
            .relations
            .iter_mut()
            .find(|existing| existing.name == relation.name)
        {
            if existing.arity != relation.arity {
                return Err(RuleSpecError::RelationArityConflict {
                    name: relation.name.clone(),
                    existing: existing.arity,
                    new: relation.arity,
                });
            }
            if !relation.slot_entities.is_empty() {
                if existing.slot_entities.is_empty() {
                    existing.slot_entities = relation.slot_entities.clone();
                } else if existing.slot_entities != relation.slot_entities {
                    return Err(RuleSpecError::RelationSlotEntitiesConflict {
                        name: relation.name.clone(),
                        existing: existing.slot_entities.clone(),
                        new: relation.slot_entities.clone(),
                    });
                }
            }
            if existing.derivation.is_none() && relation.derivation.is_some() {
                existing.derivation = relation.derivation.clone();
            }
            continue;
        }
        program.relations.push(relation.clone());
    }
    Ok(())
}

fn apply_source_relation_sets(
    program: &mut ProgramSpec,
    rules: &[RuleDefinition],
) -> Result<(), RuleSpecError> {
    let sets = rules
        .iter()
        .filter_map(|rule| {
            let source = rule.source_relation.as_ref()?;
            (source.relation_type == Some(SourceRelationType::Sets)).then_some((rule, source))
        })
        .collect::<Vec<_>>();
    if sets.is_empty() {
        return Ok(());
    }
    for (_, source_relation) in &sets {
        for reference in [&source_relation.target, &source_relation.value] {
            check_name(
                "source relation reference",
                reference.as_deref().unwrap_or_default().trim(),
            )?;
        }
    }
    // Relations are bound. Check all sources, including selected-year
    // reads at their qualified ids, before copying even the first one.
    program.check_expressions()?;
    // Only semantics and versions change. Validate against the original
    // metadata and track the source of each target through ordered sets.
    let mut assignments = Vec::new();
    let mut sources = BTreeMap::new();
    for (rule, source_relation) in sets {
        let Some(target_ref) = source_relation
            .target
            .as_deref()
            .map(str::trim)
            .filter(|target| target.contains('#'))
        else {
            continue;
        };
        let Some(value_ref) = source_relation
            .value
            .as_deref()
            .map(str::trim)
            .filter(|value| value.contains('#'))
        else {
            continue;
        };
        if target_ref == value_ref {
            continue;
        }

        let value_binding = find_set_binding(program, value_ref);
        let target_binding = find_set_binding(program, target_ref);

        let (Some(value_binding), Some(target_binding)) = (value_binding, target_binding) else {
            if value_binding.is_none() && target_binding.is_none() {
                continue;
            }
            if value_binding.is_none() {
                return match target_binding
                    .expect("target binding is present when value is absent")
                    .kind
                {
                    SetBindingKind::Parameter => {
                        Err(RuleSpecError::SourceRelationSetValueNotParameter {
                            name: rule.name.clone(),
                            value: value_ref.to_string(),
                        })
                    }
                    SetBindingKind::IntervalTable | SetBindingKind::Derived => {
                        Err(RuleSpecError::SourceRelationSetValueNotExecutable {
                            name: rule.name.clone(),
                            value: value_ref.to_string(),
                        })
                    }
                };
            }
            return match value_binding
                .expect("value binding is present when target is absent")
                .kind
            {
                SetBindingKind::Parameter => {
                    Err(RuleSpecError::SourceRelationSetTargetNotParameter {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                    })
                }
                SetBindingKind::IntervalTable | SetBindingKind::Derived => {
                    Err(RuleSpecError::SourceRelationSetTargetNotExecutable {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                    })
                }
            };
        };

        if value_binding.kind != target_binding.kind {
            return Err(RuleSpecError::SourceRelationSetKindMismatch {
                name: rule.name.clone(),
                target: target_ref.to_string(),
                value: value_ref.to_string(),
                target_kind: target_binding.kind.as_str().to_string(),
                value_kind: value_binding.kind.as_str().to_string(),
            });
        }

        match value_binding.kind {
            SetBindingKind::Parameter => {
                let value_parameter = &program.parameters[value_binding.index];
                let target_parameter = &program.parameters[target_binding.index];

                if target_parameter.indexed_by != value_parameter.indexed_by {
                    return Err(RuleSpecError::SourceRelationSetIndexedByMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }
                if target_parameter.unit.is_some()
                    && value_parameter.unit.is_some()
                    && target_parameter.unit != value_parameter.unit
                {
                    return Err(RuleSpecError::SourceRelationSetUnitMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }
            }
            SetBindingKind::IntervalTable => {
                let value = &program.interval_tables[value_binding.index];
                let target = &program.interval_tables[target_binding.index];
                if target.columns != value.columns || target.boundary_dtype != value.boundary_dtype
                {
                    return Err(RuleSpecError::SourceRelationSetColumnsMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }
            }
            SetBindingKind::Derived => {
                let value_derived = &program.derived[value_binding.index];
                let target_derived = &program.derived[target_binding.index];

                if target_derived.entity != value_derived.entity {
                    return Err(RuleSpecError::SourceRelationSetEntityMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }
                if target_derived.dtype != value_derived.dtype {
                    return Err(RuleSpecError::SourceRelationSetDTypeMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }
                if target_derived.unit.is_some()
                    && value_derived.unit.is_some()
                    && target_derived.unit != value_derived.unit
                {
                    return Err(RuleSpecError::SourceRelationSetUnitMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }
                if target_derived.period.is_some()
                    && value_derived.period.is_some()
                    && target_derived.period != value_derived.period
                {
                    return Err(RuleSpecError::SourceRelationSetPeriodMismatch {
                        name: rule.name.clone(),
                        target: target_ref.to_string(),
                        value: value_ref.to_string(),
                    });
                }

                let source = sources
                    .get(&value_binding.index)
                    .copied()
                    .unwrap_or(value_binding.index);
                sources.insert(target_binding.index, source);
            }
        }
        assignments.push((target_binding, value_binding.index));
    }

    // Selected-year reads acquire the final target's module prefix. An
    // intermediate assignment that is overwritten never acquires it.
    for (target, source) in sources {
        let target = &program.derived[target];
        let source = &program.derived[source];
        if target
            .id
            .as_deref()
            .and_then(crate::model::public_rule_target)
            != source
                .id
                .as_deref()
                .and_then(crate::model::public_rule_target)
        {
            for semantics in source.all_semantics() {
                Expression::Semantics(semantics).check_size(
                    &target.name,
                    target.id.as_deref(),
                    None,
                )?;
            }
        }
    }
    for (target, source) in assignments {
        match target.kind {
            SetBindingKind::Parameter => {
                program.parameters[target.index].versions =
                    program.parameters[source].versions.clone();
            }
            SetBindingKind::IntervalTable => {
                // The rows mean what they say only under the settings they
                // were written with.
                let value = program.interval_tables[source].clone();
                let target = &mut program.interval_tables[target.index];
                target.rows = value.rows;
                target.allow_gaps = value.allow_gaps;
                target.versions = value.versions;
            }
            SetBindingKind::Derived => {
                let value = program.derived[source].clone();
                let target = &mut program.derived[target.index];
                target.semantics = value.semantics;
                target.versions = value.versions;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SetBindingKind {
    Parameter,
    IntervalTable,
    Derived,
}

impl SetBindingKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Parameter => "parameter",
            Self::IntervalTable => "interval_table",
            Self::Derived => "derived",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SetBinding {
    kind: SetBindingKind,
    index: usize,
}

fn find_set_binding(program: &ProgramSpec, reference: &str) -> Option<SetBinding> {
    if let Some(index) = program
        .parameters
        .iter()
        .position(|parameter| parameter.id.as_deref() == Some(reference))
    {
        return Some(SetBinding {
            kind: SetBindingKind::Parameter,
            index,
        });
    }
    if let Some(index) = program
        .interval_tables
        .iter()
        .position(|table| table.id.as_deref() == Some(reference))
    {
        return Some(SetBinding {
            kind: SetBindingKind::IntervalTable,
            index,
        });
    }
    program
        .derived
        .iter()
        .position(|derived| derived.id.as_deref() == Some(reference))
        .map(|index| SetBinding {
            kind: SetBindingKind::Derived,
            index,
        })
}

/// A declaration can supply its own name and an alias restricted to
/// formulas on one filtered entity.
struct RelationBinding<'a> {
    rule: &'a RuleDefinition,
    alias_for: Option<&'a str>,
}

struct RelationScope<'a> {
    names: HashMap<&'a str, Vec<RelationBinding<'a>>>,
    closures: HashMap<Option<&'a str>, BTreeSet<&'a str>>,
    defaulted_slots: HashSet<String>,
}

enum RelationResolution {
    Keep,
    Bind(String),
    Alias(String),
    Refuse(RelationReferenceCode, Vec<String>),
}

impl<'a> RelationScope<'a> {
    fn new(document: &'a RulesDocument, relations: &[(&'a RuleDefinition, RelationSpec)]) -> Self {
        let mut names = HashMap::<&str, Vec<RelationBinding<'_>>>::new();
        let mut derivations = HashSet::new();
        let mut defaulted_slots = HashSet::new();
        for &(rule, ref relation) in relations {
            // append_missing_relations keeps the first derivation for each
            // canonical id, even when that derivation has no member alias.
            if relation.derivation.is_some() && !derivations.insert(relation.name.as_str()) {
                continue;
            }
            names.entry(&rule.name).or_default().push(RelationBinding {
                rule,
                alias_for: None,
            });
            if matches!(rule.kind, Some(RuleKind::DerivedRelation))
                && let Some(filter) = &rule.derived_relation
            {
                if filter.current_slot.is_none() || filter.related_slot.is_none() {
                    defaulted_slots.insert(relation.name.clone());
                }
                if let (Some(entity), Some(alias)) = (&filter.entity, &filter.member_relation) {
                    names.entry(alias).or_default().push(RelationBinding {
                        rule,
                        alias_for: Some(entity),
                    });
                }
            }
        }
        let mut direct = HashMap::<Option<&str>, BTreeSet<&str>>::new();
        for (module, imports) in &document.module_imports {
            direct
                .entry(module.as_deref())
                .or_default()
                .extend(imports.iter().map(String::as_str));
        }
        let mut closures = HashMap::new();
        for (module, imports) in &direct {
            let mut closure = BTreeSet::new();
            let mut pending = imports.iter().copied().collect::<Vec<_>>();
            while let Some(import) = pending.pop() {
                if closure.insert(import)
                    && let Some(next) = direct.get(&Some(import))
                {
                    pending.extend(next.iter().copied());
                }
            }
            closures.insert(*module, closure);
        }
        Self {
            names,
            closures,
            defaulted_slots,
        }
    }

    /// Derived relation bodies have no rule entity and cannot see aliases.
    fn resolve(
        &self,
        module: Option<&str>,
        entity: Option<&str>,
        relation: &str,
    ) -> RelationResolution {
        use RelationResolution::*;
        if let Some((target, name)) = relation.split_once("#relation.") {
            // Relation names can be paths or contain hyphens, even when
            // they cannot be written as formula identifiers.
            if validate_module_target(target).is_err()
                || name.is_empty()
                || name.contains('#')
                || name.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Refuse(RelationReferenceCode::InvalidId, Vec::new());
            }
            return Keep;
        }
        let Some(bindings) = self.names.get(relation) else {
            return Keep;
        };
        let imports = self.closures.get(&module);
        let mut local_aliases = BTreeSet::new();
        let mut imported_aliases = BTreeSet::new();
        let mut imported = BTreeSet::new();
        let mut outside = BTreeSet::new();
        for binding in bindings {
            if binding.alias_for.is_some() && binding.alias_for != entity {
                continue;
            }
            let owner = binding.rule.origin_target.as_deref();
            let name = binding.rule.canonical_relation_id();
            if owner == module {
                if binding.alias_for.is_none() {
                    return Bind(name);
                }
                local_aliases.insert(name);
            } else if owner.is_some_and(|m| imports.is_some_and(|set| set.contains(m))) {
                if binding.alias_for.is_some() {
                    imported_aliases.insert(name);
                } else {
                    imported.insert(name);
                }
            } else {
                outside.insert(name);
            }
        }
        // Only the first nonempty group matters. A diamond or a repeated
        // declaration of the same target is still a single choice.
        for (mut targets, via_alias) in [
            (local_aliases, true),
            (imported_aliases, true),
            (imported, false),
        ] {
            if targets.len() > 1 {
                return Refuse(
                    RelationReferenceCode::Ambiguous,
                    targets.into_iter().collect(),
                );
            }
            if let Some(target) = targets.pop_first() {
                return if via_alias {
                    Alias(target)
                } else {
                    Bind(target)
                };
            }
        }
        if !outside.is_empty() {
            Refuse(
                RelationReferenceCode::NotImported,
                outside.into_iter().collect(),
            )
        } else {
            Keep
        }
    }
}

/// Which kind of node reads a relation name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RelationSite {
    /// A related aggregation (`len`, `count_where`, `sum`, `min`, `only`, …).
    /// In a rule's formula, lowering also synthesizes a two-slot relation of
    /// the name it reads.
    Aggregation,
    /// A membership test, atom, `exists` generator, derived relation source
    /// or path step.
    Other,
}

/// Rewrite every relation short name a rule or derived relation reads to
/// the relation it resolves to in its module ([`RelationScope`]).
fn rewrite_relation_references(
    program: &mut ProgramSpec,
    scope: &RelationScope<'_>,
    explicit_relations: &mut [(&RuleDefinition, RelationSpec)],
) -> Result<(), RuleSpecError> {
    if scope.names.is_empty() {
        return Ok(program.check_expressions()?);
    }
    let declared = explicit_relations
        .iter()
        .map(|(_, relation)| (relation.name.clone(), relation.arity))
        .collect::<HashMap<_, _>>();
    // Check the inferred arity only for reads of a declaration by name.
    let synthesized = program
        .relations
        .iter()
        .map(|relation| (relation.name.clone(), relation.arity))
        .collect::<HashMap<_, _>>();
    let mut refused = BTreeSet::new();
    let mut arity_conflict = None;
    let mut resolve = |bindings: &mut HashMap<String, String>,
                       relation: &str,
                       site: RelationSite,
                       module: Option<&str>,
                       citing: &str,
                       entity: Option<&str>| {
        match scope.resolve(module, entity, relation) {
            RelationResolution::Keep => {}
            // The two-slot placeholder describes the alias. The filter
            // supplies its own arity and traversal slots.
            RelationResolution::Alias(name) => {
                bindings.insert(relation.to_owned(), name);
            }
            RelationResolution::Bind(name) => {
                if entity.is_some()
                    && site == RelationSite::Aggregation
                    && let (Some(inferred), Some(declared)) =
                        (synthesized.get(relation), declared.get(&name))
                    && inferred != declared
                    && arity_conflict.is_none()
                {
                    arity_conflict = Some(RuleSpecError::RelationArityConflict {
                        name: name.clone(),
                        existing: *inferred,
                        new: *declared,
                    });
                }
                bindings.insert(relation.to_owned(), name);
            }
            RelationResolution::Refuse(code, declarations) => {
                refused.insert(RelationReferenceError {
                    citing: citing.to_string(),
                    relation: relation.to_owned(),
                    code,
                    declarations,
                });
            }
        }
    };

    // Resolve once per read. Keep one replacement per distinct spelling,
    // and use the very same map to measure and then rewrite the expression.
    // Even a late refusal must leave all earlier reads untouched.
    let mut rules = Vec::new();
    for derived in &mut program.derived {
        let citing = derived.id.as_deref().unwrap_or(&derived.name);
        let module = citing.split_once('#').map(|(target, _)| target);
        for semantics in std::iter::once(&mut derived.semantics).chain(
            derived
                .versions
                .iter_mut()
                .map(|version| &mut version.semantics),
        ) {
            Expression::Semantics(semantics).check_depth(&derived.name)?;
            let mut bindings = HashMap::new();
            visit_semantics_relations(semantics, &mut |name, site| {
                resolve(
                    &mut bindings,
                    name,
                    site,
                    module,
                    citing,
                    Some(&derived.entity),
                );
            });
            Expression::Semantics(semantics).check_size(
                &derived.name,
                derived.id.as_deref(),
                Some(&bindings),
            )?;
            if !bindings.is_empty() {
                rules.push((semantics, bindings));
            }
        }
    }
    // Like the alias index, resolve only the first derivation per id.
    // append_missing_relations still checks every declaration's schema.
    let mut seen = HashSet::new();
    let mut bodies = Vec::new();
    for (rule, relation) in explicit_relations {
        let Some(derivation) = &mut relation.derivation else {
            continue;
        };
        let citing = &relation.name;
        if !seen.insert(citing) {
            continue;
        }
        let module = rule.origin_target.as_deref();
        Expression::Judgment(&derivation.predicate).check_depth(citing)?;
        let mut bindings = HashMap::new();
        visit_derivation_relations(derivation, &mut |name, site| {
            resolve(&mut bindings, name, site, module, citing, None);
        });
        Expression::Judgment(&derivation.predicate).check_size(
            citing,
            Some(citing),
            Some(&bindings),
        )?;
        if !bindings.is_empty() {
            bodies.push((derivation, bindings));
        }
    }
    if !refused.is_empty() {
        return Err(RuleSpecError::RelationReferences {
            references: refused.into_iter().collect(),
        });
    }
    if let Some(error) = arity_conflict {
        return Err(error);
    }
    for (semantics, bindings) in rules {
        visit_semantics_relations(semantics, &mut |name, _| bind_relation(name, &bindings));
    }
    for (derivation, bindings) in bodies {
        visit_derivation_relations(derivation, &mut |name, _| bind_relation(name, &bindings));
    }
    // Direct reads have passed their arity checks. A placeholder from a
    // different module's read must not constrain a filter reached by alias.
    program
        .relations
        .retain(|relation| !declared.contains_key(&relation.name));
    Ok(())
}

fn bind_relation(name: &mut String, bindings: &HashMap<String, String>) {
    if let Some(id) = bindings.get(name) {
        name.clone_from(id);
    }
}

fn visit_semantics_relations(
    semantics: &mut DerivedSemanticsSpec,
    visit: &mut dyn FnMut(&mut String, RelationSite),
) {
    match semantics {
        DerivedSemanticsSpec::Scalar { expr } => visit_scalar_relations(expr, visit),
        DerivedSemanticsSpec::Judgment { expr } => visit_judgment_relations(expr, visit),
    }
}

fn visit_derivation_relations(
    derivation: &mut RelationDerivationSpec,
    visit: &mut dyn FnMut(&mut String, RelationSite),
) {
    if let Some(source) = &mut derivation.source_relation {
        visit(source, RelationSite::Other);
    }
    for step in derivation.source_path.iter_mut().flatten() {
        visit(&mut step.relation, RelationSite::Other);
    }
    visit_judgment_relations(&mut derivation.predicate, visit);
}

fn used_relation_names(program: &ProgramSpec) -> HashSet<String> {
    let mut names = HashSet::new();
    for derived in &program.derived {
        match &derived.semantics {
            DerivedSemanticsSpec::Scalar { expr } => {
                collect_scalar_relation_names(expr, &mut names);
            }
            DerivedSemanticsSpec::Judgment { expr } => {
                collect_judgment_relation_names(expr, &mut names);
            }
        }
        for version in &derived.versions {
            match &version.semantics {
                DerivedSemanticsSpec::Scalar { expr } => {
                    collect_scalar_relation_names(expr, &mut names);
                }
                DerivedSemanticsSpec::Judgment { expr } => {
                    collect_judgment_relation_names(expr, &mut names);
                }
            }
        }
    }
    for relation in &program.relations {
        if let Some(derivation) = &relation.derivation {
            names.extend(derivation.source_relations().map(str::to_string));
            collect_judgment_relation_names(&derivation.predicate, &mut names);
        }
    }
    names
}

fn collect_scalar_relation_names(expr: &ScalarExprSpec, names: &mut HashSet<String>) {
    match expr {
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::InputForYear { .. }
        | ScalarExprSpec::Input { .. }
        | ScalarExprSpec::Derived { .. }
        | ScalarExprSpec::RoleInput { .. }
        | ScalarExprSpec::RoleDerived { .. }
        | ScalarExprSpec::PeriodStart
        | ScalarExprSpec::PeriodEnd => {}
        ScalarExprSpec::InputOrElse { default: _, .. } => {}
        ScalarExprSpec::ParameterLookup { index, .. }
        | ScalarExprSpec::IntervalTable { input: index, .. }
        | ScalarExprSpec::Ceil { value: index }
        | ScalarExprSpec::Floor { value: index }
        | ScalarExprSpec::CalendarYearsToMonths { years: index } => {
            collect_scalar_relation_names(index, names);
        }
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => {
            for item in items {
                collect_scalar_relation_names(item, names);
            }
        }
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right } => {
            collect_scalar_relation_names(left, names);
            collect_scalar_relation_names(right, names);
        }
        ScalarExprSpec::DateAddDays { date, days } => {
            collect_scalar_relation_names(date, names);
            collect_scalar_relation_names(days, names);
        }
        ScalarExprSpec::DateAddMonths { date, months } => {
            collect_scalar_relation_names(date, names);
            collect_scalar_relation_names(months, names);
        }
        ScalarExprSpec::DateAddYears { date, years } => {
            collect_scalar_relation_names(date, names);
            collect_scalar_relation_names(years, names);
        }
        ScalarExprSpec::DaysBetween { from, to } => {
            collect_scalar_relation_names(from, names);
            collect_scalar_relation_names(to, names);
        }
        ScalarExprSpec::OnlyRelated { relation, .. } => {
            names.insert(relation.clone());
        }
        ScalarExprSpec::CountRelated {
            relation,
            where_clause,
            ..
        } => {
            names.insert(relation.clone());
            if let Some(where_clause) = where_clause {
                collect_judgment_relation_names(where_clause, names);
            }
        }
        ScalarExprSpec::SumRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::ExtremeRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::SingleRelated {
            relation,
            where_clause,
            ..
        } => {
            names.insert(relation.clone());
            if let Some(where_clause) = where_clause {
                collect_judgment_relation_names(where_clause, names);
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_judgment_relation_names(condition, names);
            collect_scalar_relation_names(then_expr, names);
            collect_scalar_relation_names(else_expr, names);
        }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            collect_scalar_relation_names(subject, names);
            for pattern in patterns {
                collect_scalar_relation_names(pattern, names);
            }
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            collect_scalar_relation_names(value, names);
            if let Some(n) = n {
                collect_scalar_relation_names(n, names);
            }
        }
    }
}

fn collect_judgment_relation_names(expr: &JudgmentExprSpec, names: &mut HashSet<String>) {
    match expr {
        JudgmentExprSpec::Derived { .. }
        | JudgmentExprSpec::RoleDerived { .. }
        | JudgmentExprSpec::SameEntity { .. } => {}
        JudgmentExprSpec::RelationMember { relation, .. }
        | JudgmentExprSpec::RelationAtom { relation, .. } => {
            names.insert(relation.clone());
        }
        JudgmentExprSpec::Exists { relation, body, .. } => {
            names.insert(relation.clone());
            collect_judgment_relation_names(body, names);
        }
        JudgmentExprSpec::Comparison { left, right, .. } => {
            collect_scalar_relation_names(left, names);
            collect_scalar_relation_names(right, names);
        }
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            for item in items {
                collect_judgment_relation_names(item, names);
            }
        }
        JudgmentExprSpec::Not { item } => {
            collect_judgment_relation_names(item, names);
        }
    }
}

/// Call `visit` on every relation name `expr` reads, with the kind of node
/// that reads it.
fn visit_scalar_relations(
    expr: &mut ScalarExprSpec,
    visit: &mut dyn FnMut(&mut String, RelationSite),
) {
    match expr {
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::Input { .. }
        | ScalarExprSpec::InputForYear { .. }
        | ScalarExprSpec::InputOrElse { .. }
        | ScalarExprSpec::Derived { .. }
        | ScalarExprSpec::RoleInput { .. }
        | ScalarExprSpec::RoleDerived { .. }
        | ScalarExprSpec::PeriodStart
        | ScalarExprSpec::PeriodEnd => {}
        ScalarExprSpec::ParameterLookup { index: value, .. }
        | ScalarExprSpec::IntervalTable { input: value, .. }
        | ScalarExprSpec::Ceil { value }
        | ScalarExprSpec::Floor { value }
        | ScalarExprSpec::CalendarYearsToMonths { years: value } => {
            visit_scalar_relations(value, visit)
        }
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => {
            for item in items {
                visit_scalar_relations(item, visit);
            }
        }
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right }
        | ScalarExprSpec::DateAddDays {
            date: left,
            days: right,
        }
        | ScalarExprSpec::DateAddMonths {
            date: left,
            months: right,
        }
        | ScalarExprSpec::DateAddYears {
            date: left,
            years: right,
        }
        | ScalarExprSpec::DaysBetween {
            from: left,
            to: right,
        } => {
            visit_scalar_relations(left, visit);
            visit_scalar_relations(right, visit);
        }
        ScalarExprSpec::OnlyRelated { relation, .. } => visit(relation, RelationSite::Aggregation),
        ScalarExprSpec::CountRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::SumRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::ExtremeRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::SingleRelated {
            relation,
            where_clause,
            ..
        } => {
            visit(relation, RelationSite::Aggregation);
            if let Some(where_clause) = where_clause {
                visit_judgment_relations(where_clause, visit);
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            visit_judgment_relations(condition, visit);
            visit_scalar_relations(then_expr, visit);
            visit_scalar_relations(else_expr, visit);
        }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            visit_scalar_relations(subject, visit);
            for pattern in patterns {
                visit_scalar_relations(pattern, visit);
            }
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            visit_scalar_relations(value, visit);
            if let Some(n) = n {
                visit_scalar_relations(n, visit);
            }
        }
    }
}

/// [`visit_scalar_relations`] for a judgment.
fn visit_judgment_relations(
    expr: &mut JudgmentExprSpec,
    visit: &mut dyn FnMut(&mut String, RelationSite),
) {
    match expr {
        JudgmentExprSpec::Comparison { left, right, .. } => {
            visit_scalar_relations(left, visit);
            visit_scalar_relations(right, visit);
        }
        JudgmentExprSpec::Derived { .. }
        | JudgmentExprSpec::RoleDerived { .. }
        | JudgmentExprSpec::SameEntity { .. } => {}
        JudgmentExprSpec::RelationMember { relation, .. }
        | JudgmentExprSpec::RelationAtom { relation, .. } => visit(relation, RelationSite::Other),
        JudgmentExprSpec::Exists { relation, body, .. } => {
            visit(relation, RelationSite::Other);
            visit_judgment_relations(body, visit);
        }
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            for item in items {
                visit_judgment_relations(item, visit);
            }
        }
        JudgmentExprSpec::Not { item } => visit_judgment_relations(item, visit),
    }
}

fn write_metadata(out: &mut String, key: &str, value: Option<&str>) {
    let Some(value) = value else {
        return;
    };
    if value.is_empty() {
        return;
    }
    out.push_str("    ");
    out.push_str(key);
    out.push_str(": ");
    out.push_str(&quote_formula_string(value));
    out.push('\n');
}

fn write_metadata_raw(out: &mut String, key: &str, value: Option<&str>) {
    let Some(value) = value else {
        return;
    };
    if value.is_empty() {
        return;
    }
    out.push_str("    ");
    out.push_str(key);
    out.push_str(": ");
    out.push_str(value);
    out.push('\n');
}

/// Whether the formula lexer reads `text` as exactly one identifier (or path,
/// when allowed) spelled exactly `text`. Only identifier bytes reach the
/// lexer, so quotes and backslashes in a malformed value are never lexed.
fn is_single_formula_token(text: &str, allow_path: bool) -> bool {
    use crate::formula::{Lexer, TokType};

    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'/'))
        && Lexer::new(text).tokenise().is_ok_and(|tokens| {
            matches!(
                tokens.as_slice(),
                [token, end] if (token.ty == TokType::Ident
                    || (allow_path && token.ty == TokType::Path))
                    && token.value == text
                    && end.ty == TokType::Eof
            )
        })
}

fn quote_formula_string(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

fn deserialize_optional_string_like<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let Some(value) = Option::<serde_yaml::Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    match value {
        serde_yaml::Value::Null => Ok(None),
        serde_yaml::Value::String(value) => Ok(Some(value)),
        serde_yaml::Value::Bool(value) => Ok(Some(value.to_string())),
        serde_yaml::Value::Number(value) => Ok(Some(value.to_string())),
        other => Err(serde::de::Error::custom(format!(
            "expected scalar string-like value, got {other:?}"
        ))),
    }
}

fn deserialize_strict_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match serde_yaml::Value::deserialize(deserializer)? {
        serde_yaml::Value::String(value) => Ok(value),
        other => Err(serde::de::Error::custom(format!(
            "expected string, got {other:?}"
        ))),
    }
}

// A supplied optional field must contain its declared type. Serde's default
// handles absence; explicit null must not stand in for a forbidden block.
fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn deserialize_optional_strict_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_strict_string(deserializer).map(Some)
}

fn deserialize_strict_string_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = Vec::<serde_yaml::Value>::deserialize(deserializer)?;
    values
        .into_iter()
        .map(|value| match value {
            serde_yaml::Value::String(value) => Ok(value),
            other => Err(serde::de::Error::custom(format!(
                "expected string in list, got {other:?}"
            ))),
        })
        .collect()
}

fn deserialize_parameter_value_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<i64, ScalarValueSpec>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = BTreeMap::<i64, serde_yaml::Value>::deserialize(deserializer)?;
    raw.into_iter()
        .map(|(key, value)| Ok((key, scalar_value_from_yaml(key, value)?)))
        .collect()
}

fn scalar_value_from_yaml<E: serde::de::Error>(
    key: i64,
    value: serde_yaml::Value,
) -> Result<ScalarValueSpec, E> {
    match value {
        serde_yaml::Value::Bool(value) => Ok(ScalarValueSpec::Bool { value }),
        serde_yaml::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(ScalarValueSpec::Integer { value })
            } else {
                Ok(ScalarValueSpec::Decimal {
                    value: value.to_string(),
                })
            }
        }
        serde_yaml::Value::String(value) => Ok(ScalarValueSpec::Text { value }),
        other => Err(serde::de::Error::custom(format!(
            "expected scalar parameter value in cell {key}, got {other:?}; put text in quotes"
        ))),
    }
}

fn infer_string_cell(value: String) -> ScalarValueSpec {
    if let Ok(parsed) = value.parse::<i64>() {
        ScalarValueSpec::Integer { value: parsed }
    } else if read_decimal(&value).is_some() {
        ScalarValueSpec::Decimal { value }
    } else if let Ok(parsed) = NaiveDate::parse_from_str(&value, "%Y-%m-%d") {
        ScalarValueSpec::Date { value: parsed }
    } else {
        ScalarValueSpec::Text { value }
    }
}

#[cfg(test)]
mod set_tests {
    use super::*;
    use crate::interval_table::IntervalTableOp;
    use crate::spec::{
        ComparisonOpSpec, DerivedVersionSpec, ExtremeSpec, MAX_EXPRESSION_BYTES,
        OverPeriodsKindSpec, RelatedValueRefSpec, SpecError, TermSpec,
    };
    use proptest::prelude::*;

    /// One value of each variant of an enum. The patterns and the values come
    /// from one list, so a list without some variant or field fails to compile.
    macro_rules! every_variant {
        ($kind:ident: $($variant:ident $fields:tt),* $(,)?) => {{
            let _ = |value: &$kind| match value {
                $($kind::$variant { .. } => (),)*
            };
            vec![$($kind::$variant $fields),*]
        }};
    }

    // The lowered form of four nested ten-arm matches over len(r), with
    // the resolved relation id in each of the 10,000 subject reads.
    fn nested_matches(relation: String) -> ScalarExprSpec {
        let integer = |value| ScalarExprSpec::Literal {
            value: ScalarValueSpec::Integer { value },
        };
        let mut expr = ScalarExprSpec::CountRelated {
            relation,
            current_slot: 1,
            related_slot: 0,
            where_clause: None,
        };
        for _ in 0..4 {
            let subject = expr;
            expr = integer(0);
            for n in (1..=10).rev() {
                expr = ScalarExprSpec::If {
                    condition: Box::new(JudgmentExprSpec::Comparison {
                        left: Box::new(subject.clone()),
                        op: ComparisonOpSpec::Eq,
                        right: Box::new(integer(n)),
                    }),
                    then_expr: Box::new(integer(n)),
                    else_expr: Box::new(expr),
                };
            }
        }
        expr
    }

    fn set_program(origin: &str, initial: i64) -> ProgramSpec {
        let rule = |name: &str, value: i64| {
            serde_json::json!({
                "id": format!("{origin}#{name}"), "name": name, "entity": "Household",
                "dtype": "integer", "semantics": "scalar",
                "expr": {"kind":"literal", "value":{"kind":"integer", "value":value}}
            })
        };
        serde_json::from_value(serde_json::json!({
            "derived": [rule("first", initial), rule("second", 0), rule("large", 0)]
        }))
        .unwrap()
    }

    fn set(origin: &str, target: &str, value: &str) -> RuleDefinition {
        RuleDefinition {
            source_relation: Some(SourceRelationRef {
                relation_type: Some(SourceRelationType::Sets),
                target: Some(format!("{origin}#{target}")),
                value: Some(format!("{origin}#{value}")),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn filter(origin: &str, name: &str, entity: &str, alias: &str) -> RuleDefinition {
        RuleDefinition {
            name: name.into(),
            origin_target: Some(origin.into()),
            kind: Some(RuleKind::DerivedRelation),
            derived_relation: Some(DerivedRelationRef {
                entity: Some(entity.into()),
                member_relation: Some(alias.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn declaration(rule: &RuleDefinition) -> (&RuleDefinition, RelationSpec) {
        let derivation = rule
            .derived_relation
            .as_ref()
            .map(|filter| RelationDerivationSpec {
                source_relation: Some("members".into()),
                source_path: None,
                current_slot: 1,
                related_slot: 0,
                entity: filter.entity.clone(),
                member_relation: filter.member_relation.clone(),
                slot_entities: vec![],
                predicate: JudgmentExprSpec::Derived {
                    name: "eligible".into(),
                },
            });
        (
            rule,
            RelationSpec {
                name: rule.canonical_relation_id(),
                arity: 2,
                slot_entities: vec![],
                derivation,
            },
        )
    }

    fn member(name: &str) -> JudgmentExprSpec {
        JudgmentExprSpec::RelationMember {
            relation: name.into(),
            current_slot: 1,
            related_slot: 0,
        }
    }

    fn sum_where(predicate: JudgmentExprSpec) -> ScalarExprSpec {
        ScalarExprSpec::SumRelated {
            relation: "s".into(),
            current_slot: 1,
            related_slot: 0,
            value: RelatedValueRefSpec::Input { name: "x".into() },
            where_clause: Some(Box::new(predicate)),
        }
    }

    /// Give rule `large` `expr`, as its own semantics and a dated version.
    fn with_large(program: &mut ProgramSpec, expr: ScalarExprSpec) {
        let source = &mut program.derived[2];
        source.semantics = DerivedSemanticsSpec::Scalar { expr };
        source.versions.push(DerivedVersionSpec {
            effective_from: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            effective_to: None,
            semantics: source.semantics.clone(),
        });
    }

    /// Set `first` and `second` to `large`. A refusal at `refused` payload
    /// bytes leaves both targets as they were.
    fn assert_sets(program: &mut ProgramSpec, origin: &str, refused: Option<u64>) {
        let sets = [
            set(origin, "first", "large"),
            set(origin, "second", "large"),
        ];
        let before = serde_json::to_value(&program.derived[..2]).unwrap();
        let result = apply_source_relation_sets(program, &sets);
        match refused {
            Some(bytes) => {
                assert!(
                    matches!(&result, Err(RuleSpecError::Spec(SpecError::ExpressionPayloadTooLarge {
                        measured, ..
                    })) if *measured == bytes),
                    "{result:?}"
                );
                assert_eq!(serde_json::to_value(&program.derived[..2]).unwrap(), before);
            }
            None => {
                result.unwrap();
                assert_eq!(program.derived[0].versions.len(), 1);
                assert_eq!(program.derived[1].versions.len(), 1);
            }
        }
    }

    // Exactly 6,400,000 payload bytes. Adding any read forces the checker to report its size.
    fn full_payload() -> JudgmentExprSpec {
        JudgmentExprSpec::ExactlyOne {
            items: vec![
                JudgmentExprSpec::Derived {
                    name: "x".repeat(640)
                };
                10_000
            ],
        }
    }

    fn assert_binding_refused(
        program: &mut ProgramSpec,
        scope: &RelationScope<'_>,
        declarations: &mut [(&RuleDefinition, RelationSpec)],
        bytes: u64,
    ) {
        let snapshot = |program: &ProgramSpec, declarations: &[(&RuleDefinition, RelationSpec)]| {
            let relations = declarations.iter().map(|(_, r)| r).collect::<Vec<_>>();
            serde_json::to_vec(&(program, relations)).unwrap()
        };
        let before = snapshot(program, declarations);
        let result = rewrite_relation_references(program, scope, declarations);
        assert!(
            matches!(&result, Err(RuleSpecError::Spec(SpecError::ExpressionPayloadTooLarge {
            measured, ..
        })) if *measured == bytes),
            "{result:?}"
        );
        assert_eq!(snapshot(program, declarations), before);
    }

    #[test]
    fn alias_is_charged_at_its_filter_id_before_either_assignment() {
        let origin = "us:policies/root";
        let other = filter(origin, &"y".repeat(900), "Person", "r");
        for bytes in [640, 641] {
            let name = "x".repeat(bytes - origin.len() - "#relation.".len());
            let rule = filter(origin, &name, "Household", "r");
            let mut declarations = [declaration(&other), declaration(&rule)];
            let doc = RulesDocument::default();
            let scope = RelationScope::new(&doc, &declarations);
            let mut program = set_program(origin, 1);
            with_large(&mut program, nested_matches("r".into()));
            if bytes == 641 {
                assert_binding_refused(&mut program, &scope, &mut declarations, 6_410_000);
            } else {
                rewrite_relation_references(&mut program, &scope, &mut declarations).unwrap();
                assert_sets(&mut program, origin, None);
                for rule in &program.derived {
                    let DerivedSemanticsSpec::Scalar { expr } = &rule.versions[0].semantics else {
                        panic!("expected scalar version")
                    };
                    assert_eq!(expr.runtime_size().bytes, MAX_EXPRESSION_BYTES);
                }
            }
        }
    }

    #[test]
    fn imported_reads_in_sum_and_relation_predicates_are_charged_before_binding() {
        let root = "us:policies/root";
        let module = format!(
            "us:policies/{}",
            "x".repeat(640 - "us:policies/#relation.r".len())
        );
        let doc = RulesDocument {
            module_imports: vec![(Some(root.into()), vec![module.clone()])],
            ..Default::default()
        };
        let imported = RuleDefinition {
            name: "r".into(),
            origin_target: Some(module),
            kind: Some(RuleKind::DataRelation),
            ..Default::default()
        };
        let local = filter(root, "local", "Person", "r");
        let mut declarations = [declaration(&imported), declaration(&local)];
        let scope = RelationScope::new(&doc, &declarations);
        let mut program = set_program(root, 1);
        // Ten thousand reads at 640 bytes each.
        let full = JudgmentExprSpec::ExactlyOne {
            items: vec![member("r"); 10_000],
        };
        with_large(&mut program, sum_where(member("r")));
        let small = program.derived[2].semantics.clone();
        program.derived[2].versions[0].semantics = DerivedSemanticsSpec::Scalar {
            expr: sum_where(full.clone()),
        };
        // The sum itself holds "s" and "x". Only the dated version is over.
        assert_binding_refused(
            &mut program,
            &scope,
            &mut declarations,
            MAX_EXPRESSION_BYTES + 2,
        );
        program.derived[2].versions[0].semantics = small;
        let derived = declarations[1].1.derivation.as_mut().unwrap();
        derived.source_relation = Some("r".into());
        derived.predicate = JudgmentExprSpec::And {
            items: vec![full.clone(), JudgmentExprSpec::Derived { name: "x".into() }],
        };
        // The derived relation cannot read its own member alias.
        assert_binding_refused(
            &mut program,
            &scope,
            &mut declarations,
            MAX_EXPRESSION_BYTES + 1,
        );
        declarations[1].1.derivation.as_mut().unwrap().predicate = full;
        rewrite_relation_references(&mut program, &scope, &mut declarations).unwrap();
        let derived = declarations[1].1.derivation.as_ref().unwrap();
        assert_eq!(derived.predicate.runtime_size().bytes, MAX_EXPRESSION_BYTES);
        assert_eq!(
            derived.source_relation.as_deref(),
            Some(declarations[0].1.name.as_str())
        );
        let DerivedSemanticsSpec::Scalar { expr } = &program.derived[2].semantics else {
            panic!("expected sum")
        };
        assert_eq!(expr.runtime_size().bytes, 642);
    }

    #[test]
    fn refused_read_keeps_its_spelling_and_diagnostic() {
        let root = "us:policies/root";
        let first = filter(root, "first_filter", "Household", "a");
        let second = filter(root, "second_filter", "Household", "a");
        let mut declarations = [declaration(&first), declaration(&second)];
        let doc = RulesDocument::default();
        let scope = RelationScope::new(&doc, &declarations);
        let mut program = set_program(root, 1);
        program.derived[0].semantics = DerivedSemanticsSpec::Judgment {
            expr: JudgmentExprSpec::And {
                items: vec![full_payload(), member("a")],
            },
        };
        assert_binding_refused(
            &mut program,
            &scope,
            &mut declarations,
            MAX_EXPRESSION_BYTES + 1,
        );
        let mut items = vec![member("first_filter"), member("a")];
        items.push(member(&format!("invalid#relation.{}", "x".repeat(120_000))));
        program.derived[0].semantics = DerivedSemanticsSpec::Judgment {
            expr: JudgmentExprSpec::And { items },
        };
        let before = serde_json::to_vec(&program).unwrap();
        let error =
            rewrite_relation_references(&mut program, &scope, &mut declarations).unwrap_err();
        let RuleSpecError::RelationReferences { references } = error else {
            panic!("expected relation diagnostics")
        };
        assert_eq!(references.len(), 2);
        assert_eq!(references[0].code, RelationReferenceCode::Ambiguous);
        assert_eq!(references[1].code, RelationReferenceCode::InvalidId);
        assert!(references[1].to_string().len() < 300);
        assert_eq!(serde_json::to_vec(&program).unwrap(), before);
    }

    /// `max` of 10,000 `input_for_year(…, 2025)` reads of `input`.
    fn year_reads(input: &str) -> ScalarExprSpec {
        ScalarExprSpec::Max {
            items: vec![
                ScalarExprSpec::InputForYear {
                    input: input.into(),
                    year: 2025,
                };
                10_000
            ],
        }
    }

    /// Binding turns each read of `x` into `<module>#input.x`. Both the final
    /// check, which runs before binding, and `sets` charge that id, and an id
    /// already in that form counts once.
    #[test]
    fn selected_year_reads_are_charged_their_qualified_id() {
        for bytes in [640, 641] {
            let origin = format!(
                "us:policies/{}",
                "x".repeat(bytes - "us:policies/#input.x".len())
            );
            let charged = bytes as u64 * 10_000;
            let refused = (charged > MAX_EXPRESSION_BYTES).then_some(charged);
            for input in ["x".to_string(), format!("{origin}#input.x")] {
                let mut program = set_program(&origin, 1);
                with_large(&mut program, year_reads(&input));
                match program.check_expressions() {
                    Ok(()) => assert_eq!(refused, None),
                    Err(error) => assert!(
                        matches!(error, SpecError::ExpressionPayloadTooLarge { measured, .. }
                            if Some(measured) == refused)
                    ),
                }
                assert_sets(&mut program, &origin, refused);
            }
        }
    }

    #[test]
    fn sets_charge_selected_year_reads_in_the_final_target_module() {
        let root = "us:policies/root";
        let target = format!(
            "us:policies/{}#second",
            "x".repeat(641 - "us:policies/#input.x".len())
        );
        let mut program = set_program(root, 1);
        program.derived[1].id = Some(target.clone());
        with_large(&mut program, year_reads("x"));
        let assign = |value| {
            let mut rule = set(root, "second", value);
            rule.source_relation.as_mut().unwrap().target = Some(target.clone());
            rule
        };
        // The second assignment reads the result of the first. Its module
        // alone pushes the qualified input id past the byte budget.
        let before = serde_json::to_vec(&program).unwrap();
        let sets = [set(root, "first", "large"), assign("first")];
        let error = apply_source_relation_sets(&mut program, &sets).unwrap_err();
        assert!(matches!(
            error,
            RuleSpecError::Spec(SpecError::ExpressionPayloadTooLarge {
                measured: 6_410_000,
                ..
            })
        ));
        assert_eq!(serde_json::to_vec(&program).unwrap(), before);

        // Only the final value will be qualified in the target module.
        apply_source_relation_sets(&mut program, &[assign("large"), assign("first")]).unwrap();
        program.check_expressions().unwrap();
        assert!(program.derived[1].versions.is_empty());
    }

    #[test]
    fn oversized_set_references_are_refused_before_use() {
        let origin = "us:policies/root";
        let mut program = set_program(origin, 1);
        let long = "x".repeat(120_000);
        let before = serde_json::to_value(&program).unwrap();
        for sets in [
            [set(origin, "first", "large"), set(origin, &long, "large")],
            [set(origin, "first", "large"), set(origin, "second", &long)],
        ] {
            let messages = [
                apply_source_relation_sets(&mut program, &sets).unwrap_err(),
                sets[1].validate_source_relation().unwrap_err(),
            ]
            .map(|error| error.to_string());
            for message in messages {
                assert!(message.contains("source relation reference") && message.len() < 200);
            }
            assert_eq!(serde_json::to_value(&program).unwrap(), before);
        }
    }

    fn json(value: &impl Serialize) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    /// `value` as JSON after each relation name in it changes from `read` to
    /// `id`, and how many there are. It finds them by their field's name, not
    /// by the lists that the binder and the size count keep.
    fn with_ids(value: &impl Serialize, read: &str, id: &str) -> (serde_json::Value, i64) {
        fn rename(value: &mut serde_json::Value, read: &str, id: &str) -> i64 {
            match value {
                serde_json::Value::Array(items) => {
                    items.iter_mut().map(|item| rename(item, read, id)).sum()
                }
                serde_json::Value::Object(fields) => fields
                    .iter_mut()
                    .map(|(key, field)| {
                        if key.ends_with("relation") {
                            assert_eq!(*field, read, "`{key}` must hold the read under test");
                            *field = id.into();
                            1
                        } else {
                            rename(field, read, id)
                        }
                    })
                    .sum(),
                _ => 0,
            }
        }
        let mut value = json(value);
        let count = rename(&mut value, read, id);
        (value, count)
    }

    /// Each expression variant, by name, as a judgment. Every relation field
    /// holds `read`, and every operand reads it too. Lists of expressions hold
    /// `reads` items; the lists of terms always hold two.
    fn every_expression(
        read: &str,
        reads: usize,
        value: &RelatedValueRefSpec,
    ) -> Vec<(String, JudgmentExprSpec)> {
        let relation = || read.to_string();
        let name = || "x".to_string();
        let operand = || {
            Box::new(ScalarExprSpec::CountRelated {
                relation: relation(),
                current_slot: 1,
                related_slot: 0,
                where_clause: None,
            })
        };
        let clause = || Box::new(member(read));
        let terms = || vec![TermSpec::Anchor, TermSpec::Candidate];
        let scalars = every_variant!(ScalarExprSpec:
            Literal { value: ScalarValueSpec::Bool { value: true } },
            Input { name: name() },
            // Binding leaves a full input id as it is.
            InputForYear { input: "us:policies/a#input.x".into(), year: 2025 },
            InputOrElse { name: name(), default: ScalarValueSpec::Bool { value: true } },
            Derived { name: name() },
            ParameterLookup { parameter: name(), index: operand() },
            IntervalTable { table: name(), op: IntervalTableOp::Lower {}, input: operand() },
            Add { items: vec![*operand(); reads] },
            Sub { left: operand(), right: operand() },
            Mul { left: operand(), right: operand() },
            Div { left: operand(), right: operand() },
            Max { items: vec![*operand(); reads] },
            Min { items: vec![*operand(); reads] },
            Ceil { value: operand() },
            Floor { value: operand() },
            CalendarYearsToMonths { years: operand() },
            PeriodStart {},
            PeriodEnd {},
            DateAddDays { date: operand(), days: operand() },
            DateAddMonths { date: operand(), months: operand() },
            DateAddYears { date: operand(), years: operand() },
            DaysBetween { from: operand(), to: operand() },
            OnlyRelated {
                relation: relation(), current_slot: 1, related_slot: 0, value: value.clone(),
            },
            CountRelated {
                relation: relation(), current_slot: 1, related_slot: 0,
                where_clause: Some(clause()),
            },
            SumRelated {
                relation: relation(), current_slot: 1, related_slot: 0, value: value.clone(),
                where_clause: Some(clause()),
            },
            ExtremeRelated {
                extreme: ExtremeSpec::Min,
                relation: relation(), current_slot: 1, related_slot: 0, value: value.clone(),
                where_clause: Some(clause()),
            },
            SingleRelated {
                relation: relation(), current_slot: 1, related_slot: 0, value: value.clone(),
                where_clause: Some(clause()),
            },
            If { condition: clause(), then_expr: operand(), else_expr: operand() },
            NoMatch { subject: operand(), patterns: vec![*operand(); reads] },
            OverPeriods {
                over: OverPeriodsKindSpec::SumTopN, value: operand(), n: Some(operand()),
            },
            RoleInput { term: TermSpec::Candidate, name: name() },
            RoleDerived { term: TermSpec::Candidate, name: name() },
        );
        let judgments = every_variant!(JudgmentExprSpec:
            Comparison { left: operand(), op: ComparisonOpSpec::Eq, right: operand() },
            Derived { name: name() },
            RelationMember { relation: relation(), current_slot: 1, related_slot: 0 },
            RelationAtom { relation: relation(), terms: terms() },
            Exists { relation: relation(), terms: terms(), variable_slot: 0, body: clause() },
            SameEntity { left: TermSpec::Anchor, right: TermSpec::Candidate, negated: false },
            And { items: vec![member(read); reads] },
            Or { items: vec![member(read); reads] },
            Not { item: clause() },
            ExactlyOne { items: vec![member(read); reads] },
            RoleDerived { term: TermSpec::Candidate, name: name() },
        );
        let scalars = scalars.into_iter().map(|expr| {
            let kind = json(&expr)["kind"].to_string();
            let equal = JudgmentExprSpec::Comparison {
                left: Box::new(expr),
                op: ComparisonOpSpec::Eq,
                right: operand(),
            };
            (format!("scalar {kind}"), equal)
        });
        let judgments = judgments.into_iter().map(|expr| {
            let kind = json(&expr)["kind"].to_string();
            (format!("judgment {kind}"), expr)
        });
        scalars.chain(judgments).collect()
    }

    /// A rule with the payload bytes of `condition`. It has three nodes more.
    fn when(condition: JudgmentExprSpec) -> DerivedSemanticsSpec {
        DerivedSemanticsSpec::Scalar {
            expr: ScalarExprSpec::If {
                condition: Box::new(condition),
                then_expr: Box::new(ScalarExprSpec::PeriodStart),
                else_expr: Box::new(ScalarExprSpec::PeriodEnd),
            },
        }
    }

    /// `expr` beside a name one byte longer than the payload limit.
    fn over_limit(expr: JudgmentExprSpec) -> JudgmentExprSpec {
        let bytes = usize::try_from(MAX_EXPRESSION_BYTES).unwrap() + 1;
        let long = JudgmentExprSpec::Derived {
            name: "x".repeat(bytes),
        };
        JudgmentExprSpec::And {
            items: vec![expr, long],
        }
    }

    /// The bytes that the size error reports for the expression in
    /// [`over_limit`], without the long name.
    fn refused_charge(
        program: &mut ProgramSpec,
        scope: &RelationScope<'_>,
        declarations: &mut [(&RuleDefinition, RelationSpec)],
    ) -> i64 {
        let error = rewrite_relation_references(program, scope, declarations).unwrap_err();
        let RuleSpecError::Spec(SpecError::ExpressionPayloadTooLarge { measured, .. }) = error
        else {
            panic!("expected size error")
        };
        i64::try_from(measured - MAX_EXPRESSION_BYTES - 1).unwrap()
    }

    /// An `exists` and its body can read two relations. The size error charges
    /// each name once, at its own id, whichever of the two is outside.
    #[test]
    fn exists_and_its_body_are_charged_their_own_relations() {
        let root = "us:policies/root";
        let rules = ["r", "longer"].map(|name| RuleDefinition {
            name: name.into(),
            origin_target: Some(root.into()),
            kind: Some(RuleKind::DataRelation),
            ..Default::default()
        });
        let mut declarations = [declaration(&rules[0]), declaration(&rules[1])];
        let doc = RulesDocument::default();
        let scope = RelationScope::new(&doc, &declarations);
        let mut program = set_program(root, 0);
        for (outer, inner) in [("r", "longer"), ("longer", "r")] {
            program.derived[2].semantics = when(over_limit(JudgmentExprSpec::Exists {
                relation: outer.into(),
                terms: vec![TermSpec::Anchor, TermSpec::Candidate],
                variable_slot: 0,
                body: Box::new(member(inner)),
            }));
            let charge = refused_charge(&mut program, &scope, &mut declarations);
            // The ids have 27 and 32 bytes, and each of the two terms counts 16.
            assert_eq!(charge, 27 + 32 + 2 * 16, "`{outer}` is outside");
        }
    }

    #[cfg(feature = "fs")]
    #[test]
    fn composed_dependency_errors_quote_a_bounded_target() {
        let target = format!("us:policies/{}", "x".repeat(120_000 - "us:policies/".len()));
        let message =
            canonical_composed_dependency(Path::new("composition.yaml"), &target, "import")
                .unwrap_err()
                .to_string();
        assert!(
            message.len() < 300 && message.contains("120000 bytes"),
            "{message}"
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 4, failure_persistence: None, ..Default::default() })]

        #[test]
        fn oversized_resolved_source_leaves_all_set_targets_unchanged(
            initial in 1i64..100, dated_only in any::<bool>(),
        ) {
            let origin = format!("us:policies/{}", "x".repeat(641 - "us:policies/#relation.r".len()));
            let mut program = set_program(&origin, initial);
            let expr = nested_matches(format!("{origin}#relation.r"));
            prop_assert_eq!(expr.runtime_size().nodes, 55_551);
            let source = &mut program.derived[2];
            if !dated_only {
                source.semantics = DerivedSemanticsSpec::Scalar { expr: expr.clone() };
            }
            source.versions.push(DerivedVersionSpec {
                effective_from: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                effective_to: None,
                semantics: DerivedSemanticsSpec::Scalar { expr },
            });
            // Even the earlier, small assignment must not happen.
            let sets = [set(&origin, "first", "second"), set(&origin, "second", "large")];
            let before = serde_json::to_value(&program.derived[..2]).unwrap();
            let error = apply_source_relation_sets(&mut program, &sets).unwrap_err();
            assert!(matches!(error, RuleSpecError::Spec(crate::spec::SpecError::ExpressionPayloadTooLarge {
                measured: 6_410_000, ..
            })));
            prop_assert_eq!(serde_json::to_value(&program.derived[..2]).unwrap(), before);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 16, failure_persistence: None, ..Default::default() })]

        /// Put each expression variant in a rule and in a derived relation's
        /// predicate, and bind both. Every relation name in them must become
        /// its id, and so must the derived relation's source and path steps.
        /// Then add a name that alone breaks the limit, and compare the charge
        /// in the size error with the bound tree and with the names counted.
        #[test]
        fn relation_charges_match_the_bound_expression(
            root_len in 1usize..48, import_len in 1usize..100,
            alias_len in 1usize..128, filter_len in 1usize..48,
            local in any::<bool>(), transitive in any::<bool>(),
            person in any::<bool>(), alias_person in any::<bool>(), reads in 2usize..12,
            value in prop::sample::select(every_variant!(RelatedValueRefSpec:
                Input { name: "x".into() }, Derived { name: "x".into() })),
        ) {
            let root = format!("us:policies/{}", "a".repeat(root_len));
            let module = format!("us:policies/{}", "b".repeat(import_len));
            let via = "us:policies/via".to_string();
            let imports = if transitive {
                vec![(Some(root.clone()), vec![via.clone()]), (Some(via), vec![module.clone()])]
            } else {
                vec![(Some(root.clone()), vec![module.clone()])]
            };
            let doc = RulesDocument { module_imports: imports, ..Default::default() };
            let entity = |person| if person { "Person" } else { "Household" };
            let read = "r".repeat(alias_len);
            let alias = filter(
                if local { &root } else { &module },
                &"c".repeat(filter_len),
                entity(alias_person),
                &read,
            );
            let direct = RuleDefinition {
                name: read.clone(), origin_target: Some(module), kind: Some(RuleKind::DataRelation),
                ..Default::default()
            };
            let mut declarations = [declaration(&alias), declaration(&direct)];
            let scope = RelationScope::new(&doc, &declarations);
            let mut program = set_program(&root, 0);
            program.derived[2].entity = entity(person).into();
            // A rule on the alias's entity reads the filter through it. A
            // derived relation's body skips the alias.
            let target = if person == alias_person { &alias } else { &direct };
            let ids = [target.canonical_relation_id(), direct.canonical_relation_id()];

            // Programs give a source or a path, never both. Binding takes both.
            let relation = RelationDerivationSpec {
                source_relation: Some(read.clone()),
                source_path: Some(vec![
                    RelationPathStepSpec { relation: read.clone(), from_slot: 0, to_slot: 1 };
                    reads
                ]),
                current_slot: 1,
                related_slot: 0,
                entity: None,
                member_relation: None,
                slot_entities: vec![],
                predicate: member(&read),
            };
            declarations[0].1.derivation = Some(relation.clone());
            rewrite_relation_references(&mut program, &scope, &mut declarations).unwrap();
            let mut wrong = Vec::new();
            if json(&declarations[0].1.derivation) != with_ids(&relation, &read, &ids[1]).0 {
                wrong.push("a source or path step is not bound".to_string());
            }

            for (name, expr) in every_expression(&read, reads, &value) {
                program.derived[2].semantics = when(expr.clone());
                declarations[0].1.derivation.as_mut().unwrap().predicate = expr.clone();
                rewrite_relation_references(&mut program, &scope, &mut declarations).unwrap();
                let DerivedSemanticsSpec::Scalar { expr: ScalarExprSpec::If { condition, .. } } =
                    &program.derived[2].semantics
                else {
                    panic!("expected the rule's condition")
                };
                let bound = [
                    (**condition).clone(),
                    declarations[0].1.derivation.as_ref().unwrap().predicate.clone(),
                ];

                program.derived[2].semantics = when(over_limit(expr.clone()));
                let in_rule = refused_charge(&mut program, &scope, &mut declarations);
                program.derived[2].semantics = when(expr.clone());
                declarations[0].1.derivation.as_mut().unwrap().predicate = over_limit(expr.clone());
                let in_body = refused_charge(&mut program, &scope, &mut declarations);

                let bytes = |expr: &JudgmentExprSpec| expr.runtime_size().bytes as i64;
                for (place, id, bound, charge) in [
                    ("rule", &ids[0], &bound[0], in_rule),
                    ("predicate", &ids[1], &bound[1], in_body),
                ] {
                    let (renamed, count) = with_ids(&expr, &read, id);
                    let counted = bytes(&expr) + count * (id.len() as i64 - read.len() as i64);
                    if json(bound) != renamed {
                        wrong.push(format!("{name} in the {place} is not bound"));
                    }
                    if [bytes(bound), counted] != [charge; 2] {
                        wrong.push(format!(
                            "{name} in the {place} is charged {charge}, holds {}, counted {counted}",
                            bytes(bound)
                        ));
                    }
                }
            }
            prop_assert!(wrong.is_empty(), "{wrong:?}");
        }
    }
}

#[cfg(test)]
mod source_integrity_properties {
    use super::{ModuleMetadata, RulesDocument};
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

    #[test]
    fn single_line_title_and_status_keep_the_historical_header_bytes() {
        let value = || {
            proptest::collection::vec(
                any::<char>().prop_filter("no line feed", |character| *character != '\n'),
                0..64,
            )
            .prop_map(|characters| characters.into_iter().collect::<String>())
        };
        let mut runner = TestRunner::new_with_rng(
            Config {
                cases: 256,
                failure_persistence: None,
                ..Config::default()
            },
            TestRng::from_seed(RngAlgorithm::ChaCha, &[247; 32]),
        );
        runner
            .run(&(value(), value()), |(title, status)| {
                let document = RulesDocument {
                    module: Some(ModuleMetadata {
                        title: Some(title.clone()),
                        status: Some(status.clone()),
                        ..ModuleMetadata::default()
                    }),
                    ..RulesDocument::default()
                };
                let mut actual = String::new();
                document.write_header(&mut actual);
                prop_assert_eq!(actual, format!("# title: {title}\n# status: {status}\n\n"));
                Ok(())
            })
            .expect("a header value without a line feed must keep its exact bytes");
    }
}

#[cfg(test)]
#[test]
fn edit_distance_matches_the_full_table() {
    let full = |a: &[u8], b: &[u8]| {
        let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in 0..=a.len() {
            for j in 0..=b.len() {
                table[i][j] = if i == 0 || j == 0 {
                    i + j
                } else {
                    let change = usize::from(a[i - 1] != b[j - 1]);
                    (table[i - 1][j - 1] + change).min(1 + table[i - 1][j].min(table[i][j - 1]))
                };
            }
        }
        table[a.len()][b.len()]
    };
    // Every word of up to five letters from {a, b}, against every other.
    let mut words = vec![String::new()];
    for start in 0..31 {
        for letter in ["a", "b"] {
            words.push(format!("{}{letter}", words[start]));
        }
    }
    for a in &words {
        for b in &words {
            let distance = full(a.as_bytes(), b.as_bytes());
            for limit in 0..5 {
                let expected = (distance <= limit).then_some(distance);
                assert_eq!(edit_distance(a, b, limit), expected, "{a} {b} {limit}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn fixture_key_mutations() {
    use crate::compile::CompiledProgramArtifact as Artifact;
    use std::path::PathBuf;

    let mut pending = vec![PathBuf::from("tests/fixtures")];
    let mut seed = 0x5137_u64;
    let mut checked = 0;
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            let mut children: Vec<_> = std::fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            children.sort();
            pending.extend(children);
            continue;
        }
        let extension = path.extension().and_then(|s| s.to_str());
        if !matches!(extension, Some("yaml" | "yml")) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        if !looks_like_rulespec_yaml(&text) {
            continue;
        }
        // Bypass the new checks for the baseline, retaining the original lowerer.
        let mut doc: RulesDocument = serde_yaml::from_str(&text).unwrap();
        doc.assign_origin_target(None);
        let baseline = doc
            .to_program_spec()
            .ok()
            .and_then(|p| Artifact::compile(p).ok());
        let mut raw: serde_yaml::Value = serde_yaml::from_str(&text).unwrap();
        let mut expected = Vec::new();
        let mut inject = |node: &mut serde_yaml::Value, prefix: String| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let key = format!("probe_{seed:x}");
            node[key.as_str()] = true.into();
            expected.push(format!("\"{prefix}.{key}\""));
        };
        let rules = raw["rules"].as_sequence_mut().unwrap();
        for (i, rule) in rules.iter_mut().enumerate() {
            inject(rule, format!("rules[{i}]"));
            if let Some(versions) = rule.get_mut("versions").and_then(|v| v.as_sequence_mut()) {
                for (j, version) in versions.iter_mut().enumerate() {
                    inject(version, format!("rules[{i}].versions[{j}]"));
                }
            }
        }
        // Also exercise the reader on fixtures rejected later in compilation.
        doc.check_keys(&raw, "<memory>").unwrap();
        assert_eq!(doc.key_diagnostics.len(), expected.len());
        for (d, key) in doc.key_diagnostics.iter().zip(&expected) {
            assert!(d.message.contains(key), "{path:?}: {d}");
        }
        checked += expected.len();
        if let Some(original) = baseline {
            let changed = serde_yaml::to_string(&raw).unwrap();
            for (yaml, count) in [(&text, 0), (&changed, expected.len())] {
                let mut artifact = Artifact::from_rulespec_str(yaml).unwrap();
                let warnings = artifact
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == "unknown_rulespec_key");
                assert_eq!(warnings.count(), count, "{path:?}");
                // Exact input text hashes necessarily change with injected keys.
                artifact.source_closure = None;
                let bytes = serde_json::to_vec(&artifact).unwrap();
                assert_eq!(bytes, serde_json::to_vec(&original).unwrap(), "{path:?}");
            }
        }
    }
    assert!(checked >= 529);
}

#[cfg(all(test, feature = "schema"))]
#[test]
fn module_properties_match_serde() {
    use crate::spec::UnitKindSpec;
    use serde_json::Value;

    fn keys(node: &Value) -> BTreeSet<&str> {
        node.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn check<T: serde::de::DeserializeOwned>(node: &Value) {
        let expected = field_names::<T>().iter().copied().collect::<BTreeSet<_>>();
        let name = std::any::type_name::<T>();
        assert_eq!(keys(&node["properties"]), expected, "{name}");
    }

    let schema = crate::schema::rulespec_module_schema();
    check::<RulesDocument>(&schema);
    let root = &schema["properties"];
    let module = &root["module"];
    check::<ModuleMetadata>(module);
    let m = &module["properties"];
    check::<EncodingProvenance>(&m["encoding_provenance"]);
    check::<ValidationRecord>(&m["validation"]["items"]);
    check::<SourceVerification>(&m["source_verification"]);
    check::<UpstreamSourceCheck>(&m["source_verification"]["properties"]["upstream_source_check"]);
    let reading = &m["interpretations"]["items"];
    check::<Interpretation>(reading);
    let fields = &reading["properties"];
    check::<InterpretationText>(&fields["texts"]["items"]);
    check::<InterpretationAlternative>(&fields["alternatives"]["items"]);
    check::<InterpretationRuling>(&fields["ruling"]);
    check::<InterpretationConfirmation>(&fields["confirmation"]);
    for form in ["items", "additionalProperties"] {
        check::<InputElection>(&root["inputs"][form]["then"]["properties"]["election"]);
    }
    let rule = &root["rules"]["items"];
    let r = &rule["properties"];
    // `kind: interval_table` has keys of its own and reads `versions` another
    // way, so its keys are under `then` and every other kind's `versions` is
    // under `else`.
    assert_eq!(
        keys(&rule["then"]["properties"]),
        BTreeSet::from(crate::interval_table::RULE_KEYS)
    );
    let others = &rule["else"]["properties"];
    assert_eq!(keys(others), BTreeSet::from(["versions"]));
    let mut published = keys(r);
    for key in crate::interval_table::OWN_RULE_KEYS
        .into_iter()
        .chain(["versions"])
    {
        assert!(published.insert(key), "`{key}` is listed for every kind");
    }
    let expected = field_names::<RuleDefinition>()
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    assert_eq!(published, expected);
    check::<RuleVersion>(&others["versions"]["items"]);
    check::<SourceRef>(&r["sources"]["items"]);
    check::<DataRelationRef>(&r["data_relation"]);
    // An untagged variant has no field list to ask for, so name the keys here.
    let argument = &r["data_relation"]["properties"]["arguments"]["items"]["oneOf"][1];
    assert_eq!(
        keys(&argument["properties"]),
        BTreeSet::from(["entity", "name"])
    );
    check::<DerivedRelationRef>(&r["derived_relation"]);
    check::<RelationPathStepSpec>(&r["derived_relation"]["properties"]["source_path"]["items"]);
    check::<SourceRelationRef>(&r["source_relation"]);
    let source = &r["source_relation"]["properties"];
    check::<SourceRelationBasis>(&source["basis"]);
    check::<SourceRelationAmendment>(&source["amendment"]);

    // UnitSpec flattens an internally tagged enum, so serde requests a map.
    let mut units = BTreeSet::new();
    for kind in [
        UnitKindSpec::Currency { minor_units: 2 },
        UnitKindSpec::Count,
        UnitKindSpec::Ratio,
        UnitKindSpec::Duration,
        UnitKindSpec::Custom { label: "x".into() },
    ] {
        let unit = UnitSpec {
            name: "u".into(),
            kind,
        };
        let value = serde_json::to_value(unit).unwrap();
        units.extend(keys(&value).into_iter().map(str::to_string));
    }
    let published = keys(&root["units"]["items"]["properties"]);
    assert_eq!(published, units.iter().map(String::as_str).collect());
}
