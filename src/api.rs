use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::compile::CompiledProgramArtifact;
use crate::engine::{CacheKey, Engine, EvalError};
use crate::interval_table::{
    IntervalRowSpec, IntervalTableOp, IntervalTableOverride, apply_overrides,
};
use crate::model::{DerivedSemantics, Interval, JudgmentOutcome, Spans};
use crate::spec::{
    ComparisonOpSpec, DTypeSpec, DatasetBindingOptions, DatasetSpec, DerivedSemanticsSpec,
    JudgmentExprSpec, JudgmentOutcomeSpec, PeriodSpec, ProgramSpec, RoundingModeSpec,
    ScalarExprSpec, ScalarValueSpec,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ExecutionRequest {
    /// How to handle known relation tuple entity-kind mismatches.
    #[serde(default)]
    pub relation_binding: RelationBinding,
    pub mode: ExecutionMode,
    pub program: ProgramSpec,
    pub dataset: DatasetSpec,
    pub queries: Vec<ExecutionQuery>,
}

impl ExecutionRequest {
    /// Read a request from JSON. Its inline program may nest as deep as a
    /// compiled artifact's, up to [`crate::compile::MAX_JSON_DEPTH`] levels
    /// of JSON, where `serde_json::from_str` stops at 128.
    pub fn from_json_str(source: &str) -> Result<Self, serde_json::Error> {
        crate::json::from_str(source)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CompiledExecutionRequest {
    /// How to handle known relation tuple entity-kind mismatches.
    #[serde(default)]
    pub relation_binding: RelationBinding,
    pub mode: ExecutionMode,
    pub dataset: DatasetSpec,
    pub queries: Vec<ExecutionQuery>,
    /// Caller-supplied rule pins: each named derived rule evaluates to the
    /// given literal for this request, on every date the rule exists. The
    /// engine rewrites the program before execution — the rule's semantics
    /// and every version's semantics become the literal, keeping effective
    /// ranges — so all execution modes honour the pin identically and the
    /// caller never has to edit an artifact. Naming a rule the program does
    /// not contain is an error, not a no-op: a pin that silently fails to
    /// bind would hand the caller baseline results labelled as a
    /// counterfactual. A rule named more than once takes its last pin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<RulePin>,
    /// Changes to the program's interval tables for this request, applied in
    /// order before the pins and checked as a module's tables are. Naming a
    /// table, version, row or column the program does not have is an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interval_table_overrides: Vec<IntervalTableOverride>,
}

/// One rule pin: `rule` is the derived rule's name, `value` the literal it
/// evaluates to for this request. Judgment rules are not pinnable.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RulePin {
    pub rule: String,
    pub value: ScalarValueSpec,
}

/// Relation tuple validation at the wire-dataset boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RelationBinding {
    #[default]
    Strict,
    /// Retain mismatched tuples without reordering, and read a relation that no
    /// record names as empty even when the tuple is under another relation of
    /// the same short name. Results may be incomplete. Unavailable with
    /// relation atoms, exists or path sources.
    Lenient,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    Explain,
    Fast,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ExecutionQuery {
    pub entity_id: String,
    pub period: PeriodSpec,
    /// Rules and parameters to answer at `entity_id`. A member output is a
    /// rule whose entity differs from the one kind the input records give
    /// `entity_id` (a `Person` rule asked at a `Household` id with household
    /// records). Explain evaluates it at every id in the dataset that an input
    /// record or relation of any part of the query period gives the rule's
    /// kind. A record of an input that a rule reads by a named year counts in
    /// every period. Member values are in `instance_trace`, not in `outputs`.
    /// A member missing an input or a related entity is in
    /// `undetermined_instances`, and any other error fails the request. If a
    /// member answers, the rule is not evaluated at `entity_id`. If nobody
    /// answers and somebody lacks a related entity, the request fails. If
    /// nobody answers for want of an input, or there is nobody, the output keeps
    /// its ordinary meaning: it is evaluated at `entity_id`, and what the members
    /// lack stands beside the answer. An id with no record in the period is asked
    /// only when no member answers. If it answers, `outputs` has no value either.
    pub outputs: Vec<String>,
    /// Decision/assessment time: the date the determination is made, as
    /// opposed to `period`, which is valid time — the benefit period the law
    /// governs. Reserved for the bitemporal version-selection semantics in
    /// `docs/bitemporal.md`.
    ///
    /// Today this field is parsed and validated only: when present it must be
    /// on or after `period.start`, and it has NO effect on evaluation yet.
    /// Version selection still considers every version, exactly as if the
    /// assessment had full knowledge of all enactments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment_date: Option<NaiveDate>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ExecutionResponse {
    pub metadata: ExecutionMetadata,
    pub results: Vec<QueryResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ExecutionMetadata {
    /// Echo of the binding policy used at the wire-dataset boundary.
    /// Absent for historical responses and lower-level execution without binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation_binding: Option<RelationBinding>,
    pub requested_mode: ExecutionMode,
    pub actual_mode: ExecutionMode,
    pub fallback_reason: Option<String>,
    /// Dataset relations that no formula reachable from the requested outputs
    /// reads in any branch or version. Records may still identify members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread_relations: Vec<String>,
    /// Empty reads mapped to reachable relations with the same short name
    /// and matching records. Each relation keeps its own result.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub empty_relation_matches: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct QueryResult {
    pub entity_id: String,
    pub period: PeriodSpec,
    /// Echo of the query's `assessment_date`, so callers can tie a result to
    /// the assessment it was requested under. See `docs/bitemporal.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment_date: Option<NaiveDate>,
    pub outputs: BTreeMap<String, OutputValue>,
    #[serde(default)]
    pub trace: BTreeMap<String, DerivedTraceNode>,
    /// Rule values at entity instances other than the query's own: public
    /// rule key -> entity id -> node. It holds the member instances `trace`
    /// reached (each also in `trace`, under its `@entity:` key) and the
    /// instances a member output was evaluated at (see the query's
    /// `outputs`). Explain mode only; omitted when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instance_trace: BTreeMap<String, BTreeMap<String, DerivedTraceNode>>,
    /// The members a member output cannot be decided for, because its
    /// evaluation there reached a fact the dataset does not give: public rule
    /// key -> entity id -> that fact. A judgment lists such a member in
    /// `instance_trace` too, as `undetermined`. These facts remain when no
    /// member answers and the ordinary output succeeds. Omitted when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub undetermined_instances: BTreeMap<String, BTreeMap<String, MissingFact>>,
}

/// The first fact an evaluation reached that no record gives: an `input`, or
/// a tuple of the `relation` in which the rule needs exactly one entity.
/// Exactly one of the two is set. The evaluation stops there, so others can be
/// missing too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(transform = input_or_relation))]
pub struct MissingFact {
    /// The name a dataset gives the input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The relation of which no record gives the entity a tuple.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    /// The entity the fact is about, which can be another than the member.
    pub entity_id: String,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

/// Let the schema refuse a [`MissingFact`] with both names or with neither. A
/// null counts as no name, as it does for a client that writes every field.
#[cfg(feature = "schema")]
fn input_or_relation(schema: &mut schemars::Schema) {
    let only = |set: &str, other: &str| {
        serde_json::json!({
            "properties": { set: { "type": "string" }, other: { "type": "null" } },
            "required": [set],
        })
    };
    schema.insert(
        "oneOf".to_string(),
        serde_json::json!([only("input", "relation"), only("relation", "input")]),
    );
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutputValue {
    Scalar {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        dtype: DTypeSpec,
        unit: Option<String>,
        value: ScalarValueSpec,
    },
    Judgment {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        unit: Option<String>,
        outcome: JudgmentOutcomeSpec,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TraceAdmissionRule {
    pub rule: String,
    pub entity_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corpus_citation_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TraceRelationMember {
    pub relation: String,
    pub anchor_id: String,
    pub member_id: String,
    /// Named rules that admitted the member, by holding or by being read for a
    /// value. Empty when no named rule did. Rules read under `not` or inside an
    /// aggregate are only in the ordinary dependencies.
    pub rules: Vec<TraceAdmissionRule>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TraceSelectedYearRead {
    pub input: String,
    pub entity_id: String,
    pub selected_start: chrono::NaiveDate,
    pub selected_end: chrono::NaiveDate,
    pub value: ScalarValueSpec,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DerivedTraceNode {
    Scalar {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Entity instance on which this rule was evaluated. Query-entity
        /// instances retain the historical map key; related instances receive
        /// an opaque suffixed key so dependency edges remain closed.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        entity_id: String,
        dtype: DTypeSpec,
        unit: Option<String>,
        /// The rule's output value. When the rule applied currency rounding,
        /// this is the rounded (post-rounding) value.
        value: ScalarValueSpec,
        /// The output-rounding mode the rule applied, if any. Present whenever
        /// the rule declares `rounding:`, so an auditor sees the rounding step
        /// was part of the determination even when the value was already whole.
        #[serde(skip_serializing_if = "Option::is_none")]
        rounding: Option<crate::spec::RoundingModeSpec>,
        /// The value before rounding, present only when rounding actually
        /// changed it. Together with `value` and `rounding` this shows the
        /// rounding step (pre-value → mode → rounded value) for auditable law.
        #[serde(skip_serializing_if = "Option::is_none")]
        pre_rounding_value: Option<ScalarValueSpec>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        /// Canonical projection of the exact expression selected and executed
        /// for this period. Unlike `source`, this is generated from executable
        /// IR and cannot drift into a contradictory arithmetic narrative.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        executed_expression: String,
        /// Exact temporal parameter cells read while executing this node.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parameter_reads: Vec<TraceParameterRead>,
        /// Interval table rows read while executing this node.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        interval_table_reads: Vec<TraceIntervalTableRead>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        selected_year_reads: Vec<TraceSelectedYearRead>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relation_members: Vec<TraceRelationMember>,
        /// Derived edges actually traversed. Every key resolves in this trace.
        dependencies: Vec<String>,
        /// Parent-specific edges that were present in the selected expression
        /// but not traversed because execution short-circuited or chose another
        /// branch.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        not_evaluated_dependencies: Vec<NotEvaluatedDependency>,
    },
    Judgment {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        entity_id: String,
        unit: Option<String>,
        outcome: JudgmentOutcomeSpec,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        executed_expression: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parameter_reads: Vec<TraceParameterRead>,
        /// Interval table rows read while executing this node.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        interval_table_reads: Vec<TraceIntervalTableRead>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        selected_year_reads: Vec<TraceSelectedYearRead>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relation_members: Vec<TraceRelationMember>,
        dependencies: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        not_evaluated_dependencies: Vec<NotEvaluatedDependency>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct NotEvaluatedDependency {
    pub dependency: String,
    pub reason: NotEvaluatedReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum NotEvaluatedReason {
    ShortCircuit,
    BranchNotSelected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TraceParameterRead {
    /// Public parameter identity (durable `id` when present, otherwise name).
    pub parameter: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub index: i64,
    pub value: ScalarValueSpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub effective_from: NaiveDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
}

/// One interval table operation and the rows it used.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TraceIntervalTableRead {
    /// Public table identity (durable `id` when present, otherwise name).
    pub table: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub op: IntervalTableOp,
    /// The value looked up, written as a decimal. Its exact value picked the row.
    pub input: String,
    /// The key of the row that covers the exact value looked up.
    #[cfg_attr(feature = "schema", schemars(range(min = i64::MIN, max = i64::MAX)))]
    pub key: i64,
    /// That row, after every row below it when the operation is `marginal`,
    /// which charges those rows too.
    pub rows: Vec<IntervalRowSpec>,
    pub value: ScalarValueSpec,
    pub effective_from: NaiveDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error(transparent)]
    Eval(#[from] EvalError),
    #[error(transparent)]
    Spec(#[from] crate::spec::SpecError),
    #[error("relation entity typing failed:\n{0}")]
    RelationTyping(crate::relation_typing::RelationTypingReport),
    #[error(
        "assessment_date {assessment_date} is before the query period start {period_start}; a determination cannot be assessed before the period it covers begins (see docs/bitemporal.md)"
    )]
    AssessmentDateBeforePeriodStart {
        assessment_date: NaiveDate,
        period_start: NaiveDate,
    },
    /// The program's dependency graph is not executable: a cycle (including
    /// one routed through derived relations), a reference to an undefined
    /// rule or relation, or a duplicate rule.
    /// Boxed so the error keeps `ApiError` small.
    #[error(transparent)]
    InvalidProgram(Box<crate::compile::CompileError>),
    #[error("pinned rule `{rule}` does not exist in the program")]
    UnknownPinnedRule { rule: String },
    #[error("rule `{rule}` is a judgment and cannot be pinned to a scalar value")]
    JudgmentRuleNotPinnable { rule: String },
}

/// Reject queries whose `assessment_date` predates the period they assess.
/// Assessing a period before it starts would be a projection, not a
/// determination; projection semantics are explicitly out of scope for now
/// (see docs/bitemporal.md).
fn validate_assessment_dates(queries: &[ExecutionQuery]) -> Result<(), ApiError> {
    for query in queries {
        if let Some(assessment_date) = query.assessment_date {
            if assessment_date < query.period.start {
                return Err(ApiError::AssessmentDateBeforePeriodStart {
                    assessment_date,
                    period_start: query.period.start,
                });
            }
        }
    }
    Ok(())
}

fn validate_before_conversion(
    program: &ProgramSpec,
    queries: &[ExecutionQuery],
) -> Result<(), ApiError> {
    program.check_expressions()?;
    validate_assessment_dates(queries)?;
    // Compiled artifacts are checked when loaded; a raw ProgramSpec is checked
    // here, before any evaluator recurses through its dependency graph.
    crate::compile::validate_dependency_graph(program)
        .map_err(|error| ApiError::InvalidProgram(Box::new(error)))
}

pub fn execute_request(request: ExecutionRequest) -> Result<ExecutionResponse, ApiError> {
    validate_before_conversion(&request.program, &request.queries)?;
    let requested_mode = request.mode.clone();
    let program = request.program.to_program()?;
    // A request can carry a raw program that never went through the compiler
    // or the artifact loader, so it faces the same mandatory relation typing.
    crate::relation_typing::check_program(&program).map_err(ApiError::RelationTyping)?;
    let members = MemberOutputs::find(&program, &request.dataset, &request.queries);
    let query_entities = query_entity_kinds(&program, &request.queries, &members);
    let relation_binding = request.relation_binding;
    let outcome = request.dataset.to_dataset_for_queries_with_options(
        &program,
        &query_entities,
        DatasetBindingOptions {
            strict_relation_entities: relation_binding == RelationBinding::Strict,
        },
    )?;
    crate::spec::emit_dataset_binding_diagnostics(&outcome.diagnostics);
    let dataset = outcome.dataset;
    // Binding maps every input record to its slot in order, so record `i`
    // of the request is record `i` of the dataset. The ambiguity error names
    // the records as the request spelled them (#289).
    let request_names = request
        .dataset
        .inputs
        .iter()
        .map(|input| input.name.as_str())
        .collect::<Vec<_>>();
    crate::engine::validate_input_spells(&dataset, &request_names)?;
    let outputs = request.queries.iter().flat_map(|query| &query.outputs);
    let rules = outputs.filter_map(|output| program.resolve_derived_name(output));
    let read = crate::compile::relations_reached(&request.program, rules.collect());
    let unread = unread_relations(&read, &program, &request.dataset);

    let result = match requested_mode {
        ExecutionMode::Explain => execute_explain(
            &program,
            &dataset,
            request.queries,
            &members,
            &read,
            ExecutionMetadata {
                relation_binding: Some(relation_binding),
                requested_mode: ExecutionMode::Explain,
                actual_mode: ExecutionMode::Explain,
                fallback_reason: None,
                unread_relations: Vec::new(),
                empty_relation_matches: BTreeMap::new(),
            },
        ),
        ExecutionMode::Fast => {
            // Fast accepts one shared query period. Resolve every covering
            // input once under the same latest-start rule used by Explain
            // before handing the dataset to the order-overwriting bulk
            // evaluator. If periods differ, leave the full dataset intact:
            // bulk will report Unsupported and the ordinary Explain path will
            // select independently for each query period.
            let resolved_dataset;
            let fast_dataset = if let Some(first_query) = request.queries.first()
                && request
                    .queries
                    .iter()
                    .all(|query| query.period == first_query.period)
            {
                let period = first_query.period.to_model()?;
                resolved_dataset = crate::engine::resolve_inputs_for_period(&dataset, &period);
                &resolved_dataset
            } else {
                &dataset
            };

            // Bulk answers each output at its query's id only; a member
            // output is answered at other ids, which only Explain does.
            let fast = match members.first_member_output() {
                Some(output) => crate::bulk::FastPathResult::Unsupported {
                    reason: format!(
                        "output `{output}` is a member rule, evaluated at each member instance, which only explain mode does"
                    ),
                },
                None => {
                    let queries = &request.queries;
                    crate::bulk::try_execute(
                        &program,
                        fast_dataset,
                        queries,
                        relation_binding,
                        Some(&read),
                    )?
                }
            };
            match fast {
                crate::bulk::FastPathResult::Executed(mut response) => {
                    response.metadata.relation_binding = Some(relation_binding);
                    Ok(response)
                }
                crate::bulk::FastPathResult::Unsupported { reason } => execute_explain(
                    &program,
                    // Explain performs its own period selection. Preserve facts
                    // outside the bulk query period for temporal expressions.
                    &dataset,
                    request.queries,
                    &members,
                    &read,
                    ExecutionMetadata {
                        relation_binding: Some(relation_binding),
                        requested_mode: ExecutionMode::Fast,
                        actual_mode: ExecutionMode::Explain,
                        fallback_reason: Some(reason),
                        unread_relations: Vec::new(),
                        empty_relation_matches: BTreeMap::new(),
                    },
                ),
            }
        }
    };
    let mut response = result.map_err(|error| with_request_input_name(error, &program))?;
    for relation in &unread {
        eprintln!(
            "warning[unread_relation_records]: the dataset has records of relation `{relation}`, but no formula reachable from the requested outputs reads it"
        );
    }
    for (empty, matches) in &response.metadata.empty_relation_matches {
        for supplied in matches {
            eprintln!(
                "warning[empty_relation_match]: a read of `{empty}` was empty while `{supplied}`, a separate relation with the same short name, held matching records"
            );
        }
    }
    response.metadata.unread_relations = unread;
    Ok(response)
}

fn unread_relations(
    read: &HashSet<String>,
    program: &crate::model::Program,
    dataset: &DatasetSpec,
) -> Vec<String> {
    let records = dataset.relations.iter().map(|record| &record.name);
    let mut names = records.collect::<BTreeSet<_>>();
    names.retain(|name| {
        let relation = program.resolve_relation_name(name);
        relation.is_some_and(|relation| !read.contains(&relation))
    });
    names.into_iter().cloned().collect()
}

/// Name a missing input the way a dataset must spell it (#120). Evaluators
/// report the rule-local slot (`amount`), but a program with public ids binds
/// only the qualified request name (`us:...#input.amount`), so the bare slot
/// pasted back into the dataset is refused. The slot becomes the input
/// catalog's canonical request name, which the dataset binder accepts; a
/// program without public ids keeps the bare slot, which is its request name.
fn with_request_input_name(error: ApiError, program: &crate::model::Program) -> ApiError {
    let ApiError::Eval(EvalError::MissingInput {
        name,
        entity_id,
        period_start,
        period_end,
    }) = error
    else {
        return error;
    };
    ApiError::Eval(EvalError::MissingInput {
        name: request_input_name(name, &program.input_catalog()),
        entity_id,
        period_start,
        period_end,
    })
}

fn request_input_name(slot: String, catalog: &BTreeMap<String, Vec<String>>) -> String {
    match catalog.get(&slot) {
        Some(names) => crate::compile::canonical_request_name(&slot, names).to_string(),
        None => slot,
    }
}

/// What `error` says the dataset lacks, or none for an error of another sort.
fn missing_fact(error: &EvalError, catalog: &BTreeMap<String, Vec<String>>) -> Option<MissingFact> {
    let (input, relation, entity_id, start, end) = match error {
        EvalError::MissingInput {
            name,
            entity_id,
            period_start,
            period_end,
        } => {
            let input = request_input_name(name.clone(), catalog);
            (Some(input), None, entity_id, period_start, period_end)
        }
        EvalError::MissingRelation {
            relation,
            entity_id,
            period_start,
            period_end,
            ..
        } => {
            let relation = Some(relation.clone());
            (None, relation, entity_id, period_start, period_end)
        }
        _ => return None,
    };
    Some(MissingFact {
        input,
        relation,
        entity_id: entity_id.clone(),
        start: *start,
        end: *end,
    })
}

/// Each query evaluates its output rules on its `entity_id`, so that id has
/// each rule's entity kind. Entity-free (`Scalar`) rules and parameters say
/// nothing about the id, and neither does a member output, which is
/// evaluated at other ids.
fn query_entity_kinds(
    program: &crate::model::Program,
    queries: &[ExecutionQuery],
    members: &MemberOutputs,
) -> Vec<(String, String)> {
    let mut kinds = std::collections::BTreeSet::new();
    for (position, query) in queries.iter().enumerate() {
        for output in &query.outputs {
            if members.entity_of(position, output).is_some() {
                continue;
            }
            let Some(derived) = program
                .resolve_derived_name(output)
                .and_then(|name| program.derived.get(&name))
            else {
                continue;
            };
            if derived.entity != crate::model::SCALAR_ENTITY {
                kinds.insert((query.entity_id.clone(), derived.entity.clone()));
            }
        }
    }
    kinds.into_iter().collect()
}

/// The member outputs of a request (see [`ExecutionQuery::outputs`]) and the
/// ids each is evaluated at.
///
/// A query id's kind comes from its input records only, the evidence that
/// binding also trusts (`relation_slot_entity_diagnostics`): a filtered
/// entity (a derived relation's `entity`, such as `SnapUnit`) counts as its
/// source kind, and an id given two kinds has none. Relation tuples are what
/// binding checks against that evidence, so they never type a query's id:
/// a tuple in the wrong order is still refused, because the member output
/// takes no evidence away that binding would use. An output is a member
/// output only when its query's id has one kind and the rule's kind is
/// another; a rule of the id's own kind, an id with no input records and an
/// ambiguous id all keep the ordinary meaning, so the rule is evaluated at
/// the query's id.
///
/// A member output is evaluated at every id of its kind, from the input
/// records and relation slots that overlap the query period, so a member who
/// joins or leaves during it is found, and one of another year is not. A rule
/// reads an annual fact by the year it names (`input_for_year`), so a record
/// of one is evidence in every period. A record that ends before it starts
/// holds no day and is evidence in none: no lookup finds it either. A member
/// with no facts is still found (and undetermined when its rule needs one). An
/// id used for two kinds is a member of each. When nobody answers and nobody
/// lacks a related entity, `execute_explain` evaluates the output at the
/// query's id after all, so a request that fails without member outputs still
/// fails.
struct MemberOutputs {
    /// Per query position: output reference -> the rule's canonical kind.
    by_query: Vec<BTreeMap<String, String>>,
    /// Canonical kind -> id -> the days its records give it that kind.
    ids_by_kind: BTreeMap<String, BTreeMap<String, Spans>>,
}

/// Record that the dataset gives `entity_id` the kind `entity`; an id given
/// two kinds has none.
fn note_kind(kinds: &mut BTreeMap<String, Option<String>>, entity_id: &str, entity: String) {
    kinds
        .entry(entity_id.to_string())
        .and_modify(|known| {
            if known.as_deref() != Some(entity.as_str()) {
                *known = None;
            }
        })
        .or_insert(Some(entity));
}

impl MemberOutputs {
    fn find(
        program: &crate::model::Program,
        dataset: &DatasetSpec,
        queries: &[ExecutionQuery],
    ) -> Self {
        let slot_kinds = crate::relation_typing::EffectiveSlotEntities::new(program);
        let filtered_kinds =
            crate::relation_typing::filtered_entity_kinds_with(program, &slot_kinds);
        let canonical = |entity: &str| {
            filtered_kinds
                .get(entity)
                .cloned()
                .unwrap_or_else(|| entity.to_string())
        };

        let mut input_kinds = BTreeMap::<String, Option<String>>::new();
        let mut ids_by_kind = BTreeMap::<String, BTreeMap<String, Vec<Interval>>>::new();
        for input in &dataset.inputs {
            let kind = canonical(&input.entity);
            let ids = ids_by_kind.entry(kind.clone()).or_default();
            let (mut start, mut end) = (input.interval.start, input.interval.end);
            if start <= end && program.selected_year_inputs.contains_key(&input.name) {
                (start, end) = (NaiveDate::MIN, NaiveDate::MAX);
            }
            ids.entry(input.entity_id.clone())
                .or_default()
                .push(Interval { start, end });
            note_kind(&mut input_kinds, &input.entity_id, kind);
        }
        for record in &dataset.relations {
            let Some(slots) = program
                .resolve_relation_name(&record.name)
                .and_then(|name| slot_kinds.get(&name))
            else {
                continue;
            };
            for (entity_id, entity) in record.tuple.iter().zip(slots) {
                let kind = canonical(entity);
                // Lenient binding keeps a tuple that contradicts an id's
                // inputs. It gives the id no second kind.
                if matches!(input_kinds.get(entity_id), Some(Some(known)) if *known != kind) {
                    continue;
                }
                let ids = ids_by_kind.entry(kind).or_default();
                ids.entry(entity_id.clone()).or_default().push(Interval {
                    start: record.interval.start,
                    end: record.interval.end,
                });
            }
        }

        let by_query = queries
            .iter()
            .map(|query| {
                let Some(Some(id_kind)) = input_kinds.get(&query.entity_id) else {
                    return BTreeMap::new();
                };
                query
                    .outputs
                    .iter()
                    .filter_map(|output| {
                        let derived = program
                            .resolve_derived_name(output)
                            .and_then(|name| program.derived.get(&name))?;
                        if derived.entity == crate::model::SCALAR_ENTITY {
                            return None;
                        }
                        let rule_kind = canonical(&derived.entity);
                        (rule_kind != *id_kind).then(|| (output.clone(), rule_kind))
                    })
                    .collect()
            })
            .collect();

        let spans = |ids: BTreeMap<_, _>| {
            ids.into_iter()
                .map(|(id, intervals)| (id, Spans::new(intervals)))
                .collect()
        };
        Self {
            by_query,
            ids_by_kind: ids_by_kind
                .into_iter()
                .map(|(kind, ids)| (kind, spans(ids)))
                .collect(),
        }
    }

    /// The canonical kind of `output` when it is a member output of the
    /// query at `position`.
    fn entity_of(&self, position: usize, output: &str) -> Option<&str> {
        self.by_query
            .get(position)
            .and_then(|outputs| outputs.get(output))
            .map(String::as_str)
    }

    /// The ids a member output of `kind` is evaluated at in `period`. The query
    /// id is none of them: its inputs give it another kind.
    fn ids_of<'a>(
        &'a self,
        kind: &str,
        period: &'a crate::model::Period,
    ) -> impl Iterator<Item = &'a String> {
        let ids = self.ids_by_kind.get(kind).into_iter().flatten();
        ids.filter(|(_, spans)| spans.overlap(period))
            .map(|(id, _)| id)
    }

    /// The ids that `kind` alone has and that no record gives it in `period`.
    fn ids_outside<'a>(
        &'a self,
        kind: &'a str,
        period: &'a crate::model::Period,
    ) -> impl Iterator<Item = &'a String> {
        let ids = self.ids_by_kind.get(kind).into_iter().flatten();
        let others = move |id| {
            let mut kinds = self.ids_by_kind.iter();
            kinds.any(|(other, ids)| other != kind && ids.contains_key(id))
        };
        ids.filter(move |(id, spans)| !spans.overlap(period) && !others(*id))
            .map(|(id, _)| id)
    }

    fn first_member_output(&self) -> Option<&str> {
        self.by_query
            .iter()
            .flat_map(|outputs| outputs.keys())
            .next()
            .map(String::as_str)
    }
}

pub fn execute_compiled_request(
    artifact: CompiledProgramArtifact,
    request: CompiledExecutionRequest,
) -> Result<ExecutionResponse, ApiError> {
    let mut program = artifact.program;
    // Check caller-built artifacts before pinning copies an expression.
    program.check_expressions()?;
    apply_overrides(&mut program, &request.interval_table_overrides)?;
    match apply_pins(&mut program, &request.pins) {
        Ok(()) => {}
        Err(ApiError::Spec(error @ crate::spec::SpecError::InvalidDecimal { .. })) => {
            // Report it where converting every pin used to: after dates and
            // dependencies, and after an earlier rule's own conversion
            // error. `apply_pins` built it for the first rule in program
            // order with an invalid pin, which conversion reaches first. The
            // refused pins left the program untouched.
            validate_before_conversion(&program, &request.queries)?;
            let invalid: HashSet<&str> = request
                .pins
                .iter()
                .filter(|pin| !pin.value.converts())
                .map(|pin| pin.rule.as_str())
                .collect();
            // Stop at that rule with an empty placeholder, not a second copy.
            let mut reached = false;
            let converted = program.to_program_with(|rule| {
                reached = invalid.contains(rule);
                if reached {
                    Err(crate::spec::SpecError::InvalidDecimal {
                        literal: String::new(),
                    })
                } else {
                    Ok(())
                }
            });
            return Err(match converted {
                Err(earlier) if !reached => earlier.into(),
                _ => error.into(),
            });
        }
        Err(error) => return Err(error),
    }
    execute_request(ExecutionRequest {
        relation_binding: request.relation_binding,
        mode: request.mode,
        program,
        dataset: request.dataset,
        queries: request.queries,
    })
}

/// Rewrite each pinned rule so it evaluates to the caller's literal.
///
/// A pin is a VALUE override, not a program edit: it must leave the
/// program's static surface — input catalog, dependency references,
/// effective ranges — exactly as published, because everything else in the
/// system reasons against that surface (dataset inputs are validated as
/// references into it, derived metadata is a function of it). So the pin
/// wraps rather than substitutes: each expression becomes
/// `if <trivially-true> then <literal> else <original>`. Evaluation always
/// takes the literal; the original expression survives as a never-taken
/// branch whose references keep the static surface intact. Both the rule's
/// own semantics and every version's semantics are wrapped, with effective
/// ranges untouched, so the pin holds on every date the rule exists.
///
/// Runs on the program the engine is about to execute, so every execution
/// mode sees the same pinned program.
///
/// A rule pinned more than once is wrapped once, with its last pin. Each pin
/// used to wrap the one before it, so the last was already the one evaluated,
/// but a request with many pins on one rule built an expression as deep as
/// the pins were many, from flat JSON, and overflowed the stack. Every pin
/// still names a scalar rule the program has, checked here in request order,
/// and every pin's literal is checked before any rewrite. A refusal leaves
/// the program unchanged.
fn apply_pins(program: &mut ProgramSpec, pins: &[RulePin]) -> Result<(), ApiError> {
    if pins.is_empty() {
        return Ok(());
    }
    // Each pinned name's first rule, found in one pass over the program
    // rather than one pass per pin. Rule names are unique in a validated
    // program; keeping the first leaves an unvalidated one pinning the rule a
    // linear search would find.
    let mut positions = pins
        .iter()
        .map(|pin| (pin.rule.as_str(), None))
        .collect::<HashMap<&str, Option<usize>>>();
    for (position, derived) in program.derived.iter().enumerate() {
        if let Some(first) = positions.get_mut(derived.name.as_str()) {
            first.get_or_insert(position);
        }
    }
    // Each pinned name's last pin: the only one applied.
    let last_pin: HashMap<&str, usize> = pins
        .iter()
        .enumerate()
        .map(|(index, pin)| (pin.rule.as_str(), index))
        .collect();
    // Every check precedes the first rewrite. The first unknown or judgment
    // rule in request order reports first, as when each pin applied in turn.
    let mut pending = Vec::new();
    for (index, pin) in pins.iter().enumerate() {
        let Some(position) = positions[pin.rule.as_str()] else {
            return Err(ApiError::UnknownPinnedRule {
                rule: pin.rule.clone(),
            });
        };
        let rule = &program.derived[position];
        let judgment = matches!(rule.semantics, DerivedSemanticsSpec::Judgment { .. })
            || rule
                .versions
                .iter()
                .any(|version| matches!(version.semantics, DerivedSemanticsSpec::Judgment { .. }));
        if judgment {
            return Err(ApiError::JudgmentRuleNotPinnable {
                rule: pin.rule.clone(),
            });
        }
        if last_pin[pin.rule.as_str()] == index {
            pending.push((position, pin));
        }
    }
    // The depth check after wrapping walked the program in order, so the
    // first rule in program order too deep to wrap reports. Sizes follow.
    pending.sort_unstable_by_key(|&(position, _)| position);
    for &(position, _) in &pending {
        program.derived[position].check_pin_depth()?;
    }
    for &(position, pin) in &pending {
        program.derived[position].check_pin_size(&pin.value)?;
    }
    // Superseded literals must convert too. Conversion reported the first
    // rule in program order with an invalid pin, its latest pin first.
    // Check without copying, and build that one error.
    if let Some((_, pin)) = pins
        .iter()
        .enumerate()
        .filter(|(_, pin)| !pin.value.converts())
        .min_by_key(|&(index, pin)| (positions[pin.rule.as_str()], std::cmp::Reverse(index)))
    {
        pin.value.check_literal()?;
    }
    for (position, pin) in pending {
        let rule = &mut program.derived[position];
        let pin_expr = |original: ScalarExprSpec| DerivedSemanticsSpec::Scalar {
            expr: ScalarExprSpec::If {
                condition: Box::new(JudgmentExprSpec::Comparison {
                    left: Box::new(ScalarExprSpec::Literal {
                        value: ScalarValueSpec::Integer { value: 0 },
                    }),
                    op: ComparisonOpSpec::Eq,
                    right: Box::new(ScalarExprSpec::Literal {
                        value: ScalarValueSpec::Integer { value: 0 },
                    }),
                }),
                then_expr: Box::new(ScalarExprSpec::Literal {
                    value: pin.value.clone(),
                }),
                else_expr: Box::new(original),
            },
        };
        if let DerivedSemanticsSpec::Scalar { expr } = rule.semantics.clone() {
            rule.semantics = pin_expr(expr);
        }
        for version in &mut rule.versions {
            if let DerivedSemanticsSpec::Scalar { expr } = version.semantics.clone() {
                version.semantics = pin_expr(expr);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod pin_tests;
#[cfg(test)]
mod trace_tests;

fn execute_explain(
    program: &crate::model::Program,
    dataset: &crate::model::DataSet,
    queries: Vec<ExecutionQuery>,
    members: &MemberOutputs,
    read: &HashSet<String>,
    mut metadata: ExecutionMetadata,
) -> Result<ExecutionResponse, ApiError> {
    let binding = metadata.relation_binding.unwrap_or_default();
    let mut engine = Engine::new(&program, &dataset).with_relation_binding(binding);
    engine.reached_relations = Some(read);
    let mut results = Vec::with_capacity(queries.len());
    let input_catalog = std::cell::LazyCell::new(|| program.input_catalog());

    for (position, query) in queries.into_iter().enumerate() {
        let period = query.period.to_model()?;
        let mut outputs = BTreeMap::new();
        let mut undetermined = BTreeMap::new();
        let mut without_members = Vec::new();
        let mut trace_roots = Vec::new();
        let mut member_instances = Vec::new();

        for output_reference in &query.outputs {
            let Some(output_name) = program.resolve_derived_name(output_reference) else {
                // A non-indexed parameter is a first-class statutory fact
                // (for example a bare amount provision), so it is queryable
                // directly; anything else stays an unknown output.
                let parameter_name = program
                    .resolve_parameter_name(output_reference)
                    .ok_or_else(|| EvalError::UnknownDerived(output_reference.clone()))?;
                let parameter = program
                    .parameters
                    .get(&parameter_name)
                    .ok_or_else(|| EvalError::UnknownDerived(output_reference.clone()))?;
                let output_key = parameter
                    .id
                    .clone()
                    .unwrap_or_else(|| parameter_name.clone());
                let name = parameter.name.clone();
                let id = parameter.id.clone();
                let unit = parameter.unit.clone();
                let value = engine.evaluate_parameter(&parameter_name, &period)?;
                outputs.insert(
                    output_key,
                    OutputValue::Scalar {
                        name,
                        id,
                        dtype: DTypeSpec::from_scalar_value(&value),
                        unit,
                        value: ScalarValueSpec::from_model(value),
                    },
                );
                continue;
            };
            let derived = program
                .derived
                .get(&output_name)
                .ok_or_else(|| EvalError::UnknownDerived(output_reference.clone()))?;
            let output_key = derived
                .id
                .clone()
                .unwrap_or_else(|| output_name.to_string());

            let semantics = derived.semantics_at(&period).ok_or_else(|| {
                EvalError::MissingDerivedFormulaVersion {
                    derived: output_name.clone(),
                    at: period.start,
                }
            })?;
            let key = |entity_id: &str| CacheKey {
                derived: output_name.clone(),
                entity_id: entity_id.to_string(),
                period: period.clone(),
            };
            if let Some(kind) = members.entity_of(position, output_reference) {
                let evaluate = |engine: &mut Engine<'_>, entity_id: &str| match semantics {
                    DerivedSemantics::Scalar(_) => engine
                        .evaluate_scalar(&output_name, entity_id, &period)
                        .map(|_| ()),
                    DerivedSemantics::Judgment(_) => engine
                        .evaluate_judgment(&output_name, entity_id, &period)
                        .map(|_| ()),
                };
                let mut answered = false;
                let mut missing = BTreeMap::new();
                let mut unrelated = None;
                for entity_id in members.ids_of(kind, &period) {
                    // Even an attempt that lacks an input can finish a rule
                    // at the query id before it fails.
                    member_instances.push(key(entity_id));
                    let Err(error) = evaluate(&mut engine, entity_id) else {
                        answered = true;
                        continue;
                    };
                    // A member without the facts its rule reads has no
                    // value, and the response says so; the other members
                    // still answer. A filter that leaves the rule nobody is
                    // no missing fact.
                    let fact = missing_fact(&error, &input_catalog).filter(|_| match &error {
                        EvalError::MissingRelation {
                            relation,
                            current_slot,
                            entity_id,
                            ..
                        } => engine.lacks_tuples(relation, *current_slot, entity_id, &period),
                        _ => true,
                    });
                    let Some(fact) = fact else {
                        return Err(error.into());
                    };
                    if fact.relation.is_some() {
                        unrelated.get_or_insert(error);
                    }
                    missing.insert(entity_id.clone(), fact);
                }
                if !missing.is_empty() {
                    undetermined.insert(output_key.clone(), (derived, semantics, missing));
                }
                // The query's id takes a member's place only when nobody has
                // an answer, not when all who have one lie outside the period.
                for entity_id in members.ids_outside(kind, &period) {
                    if answered {
                        break;
                    }
                    match evaluate(&mut engine, entity_id) {
                        Ok(()) => {
                            answered = true;
                            without_members.push(output_key.clone());
                        }
                        Err(EvalError::MissingInput { .. }) => {}
                        Err(error) => _ = unrelated.get_or_insert(error),
                    }
                }
                if answered {
                    continue;
                }
                if let Some(error) = unrelated {
                    return Err(error.into());
                }
                // No member answered, so the output keeps its ordinary
                // meaning below: a request that member reading cannot answer
                // (an input record naming the wrong entity, say) fails as it
                // did before, rather than succeeding with no value.
            }
            trace_roots.push(key(&query.entity_id));
            match semantics {
                DerivedSemantics::Scalar(_) => {
                    let value = engine.evaluate_scalar(&output_name, &query.entity_id, &period)?;
                    outputs.insert(
                        output_key,
                        OutputValue::Scalar {
                            name: derived.name.clone(),
                            id: derived.id.clone(),
                            dtype: DTypeSpec::from_model(&derived.dtype),
                            unit: derived.unit.clone(),
                            value: ScalarValueSpec::from_model(value),
                        },
                    );
                }
                DerivedSemantics::Judgment(_) => {
                    let outcome =
                        engine.evaluate_judgment(&output_name, &query.entity_id, &period)?;
                    outputs.insert(
                        output_key,
                        OutputValue::Judgment {
                            name: derived.name.clone(),
                            id: derived.id.clone(),
                            unit: derived.unit.clone(),
                            outcome: match outcome {
                                JudgmentOutcome::Holds => JudgmentOutcomeSpec::Holds,
                                JudgmentOutcome::NotHolds => JudgmentOutcomeSpec::NotHolds,
                                JudgmentOutcome::Undetermined => JudgmentOutcomeSpec::Undetermined,
                            },
                        },
                    );
                }
            }
        }

        let (trace, mut instance_trace) = collect_trace(
            program,
            &engine,
            &query.entity_id,
            &period,
            trace_roots,
            &member_instances,
        );
        for rule in without_members {
            instance_trace.entry(rule).or_default();
        }
        let mut undetermined_instances = BTreeMap::new();
        for (rule, (derived, semantics, missing)) in undetermined {
            if matches!(semantics, DerivedSemantics::Judgment(_)) {
                let nodes = instance_trace.entry(rule.clone()).or_default();
                for entity_id in missing.keys() {
                    nodes.insert(entity_id.clone(), undetermined_node(derived, entity_id));
                }
            }
            undetermined_instances.insert(rule, missing);
        }

        results.push(QueryResult {
            entity_id: query.entity_id,
            period: query.period,
            assessment_date: query.assessment_date,
            outputs,
            trace,
            instance_trace,
            undetermined_instances,
        });
    }

    metadata.empty_relation_matches = engine.empty_relation_matches;
    Ok(ExecutionResponse { metadata, results })
}

/// A judgment that a missing fact left without an outcome. Its evaluation did
/// not finish, so the node holds nothing it read.
fn undetermined_node(derived: &crate::model::Derived, entity_id: &str) -> DerivedTraceNode {
    DerivedTraceNode::Judgment {
        name: derived.name.clone(),
        id: derived.id.clone(),
        entity_id: entity_id.to_string(),
        unit: derived.unit.clone(),
        outcome: JudgmentOutcomeSpec::Undetermined,
        source: derived.source.clone(),
        source_url: derived.source_url.clone(),
        executed_expression: String::new(),
        parameter_reads: Vec::new(),
        interval_table_reads: Vec::new(),
        selected_year_reads: Vec::new(),
        relation_members: Vec::new(),
        dependencies: Vec::new(),
        not_evaluated_dependencies: Vec::new(),
    }
}

type InstanceTrace = BTreeMap<String, BTreeMap<String, DerivedTraceNode>>;

/// Keep the same roots a fresh engine would have at the query id, including
/// rules reached through member outputs. Only completed evaluations have
/// values to put in either trace.
fn collect_trace(
    program: &crate::model::Program,
    engine: &Engine,
    entity_id: &str,
    period: &crate::model::Period,
    mut roots: Vec<CacheKey>,
    member_instances: &[CacheKey],
) -> (BTreeMap<String, DerivedTraceNode>, InstanceTrace) {
    let mut trace = BTreeMap::new();
    let mut instance_trace = InstanceTrace::new();
    if !member_instances.is_empty() {
        let requested = member_instances.iter().collect::<HashSet<_>>();
        for instance in engine.evaluated_trace_instances_from(period, member_instances) {
            if instance.key.entity_id == entity_id {
                roots.push(instance.key);
            } else if requested.contains(&instance.key)
                && let Some(node) = trace_node(program, engine, &instance, entity_id, period)
            {
                instance_trace
                    .entry(program.public_derived_key(&instance.key.derived))
                    .or_default()
                    .insert(instance.key.entity_id, node);
            }
        }
    }
    let mut instances = engine.evaluated_trace_instances_from(period, &roots);
    instances.sort_by(|left, right| {
        (&left.key.derived, &left.key.entity_id).cmp(&(&right.key.derived, &right.key.entity_id))
    });

    for instance in &instances {
        let Some(node) = trace_node(program, engine, instance, entity_id, period) else {
            continue;
        };
        if instance.key.entity_id != entity_id {
            instance_trace
                .entry(program.public_derived_key(&instance.key.derived))
                .or_default()
                .insert(instance.key.entity_id.clone(), node.clone());
        }
        trace.insert(trace_instance_key(program, &instance.key, entity_id), node);
    }

    (trace, instance_trace)
}

/// One evaluated instance as a trace node, its dependencies keyed the way
/// the trace of the query at `entity_id` keys them.
fn trace_node(
    program: &crate::model::Program,
    engine: &Engine,
    instance: &crate::engine::EvaluatedTraceInstance,
    entity_id: &str,
    period: &crate::model::Period,
) -> Option<DerivedTraceNode> {
    let derived = program.derived.get(&instance.key.derived)?;
    let semantics = derived.semantics_at(period)?;
    let dependencies = instance
        .execution
        .dependencies
        .iter()
        .map(|dependency| trace_instance_key(program, dependency, entity_id))
        .collect();
    let not_evaluated_dependencies = instance
        .execution
        .not_evaluated_dependencies
        .iter()
        .map(|dependency| match dependency {
            crate::engine::SkippedTraceDependency::Derived { key, reason } => {
                NotEvaluatedDependency {
                    dependency: trace_instance_key(program, key, entity_id),
                    reason: trace_skip_reason(*reason),
                }
            }
            crate::engine::SkippedTraceDependency::Parameter { parameter, reason } => {
                NotEvaluatedDependency {
                    dependency: public_parameter_key(program, parameter),
                    reason: trace_skip_reason(*reason),
                }
            }
        })
        .collect();
    let parameter_reads = instance
        .execution
        .parameter_reads
        .iter()
        .map(|read| {
            let parameter = program
                .parameters
                .get(&read.parameter)
                .expect("an evaluated parameter remains in the program");
            TraceParameterRead {
                parameter: public_parameter_key(program, &read.parameter),
                name: parameter.name.clone(),
                id: parameter.id.clone(),
                index: read.index,
                value: ScalarValueSpec::from_model(read.value.clone()),
                unit: parameter.unit.clone(),
                effective_from: read.effective_from,
                effective_to: read.effective_to,
                source: parameter.source.clone(),
                source_url: parameter.source_url.clone(),
            }
        })
        .collect();

    let interval_table_reads = instance
        .execution
        .interval_table_reads
        .iter()
        .map(|read| trace_interval_table_read(program, read))
        .collect();
    let selected_year_reads = instance
        .execution
        .selected_year_reads
        .iter()
        .map(|read| TraceSelectedYearRead {
            input: read.input.clone(),
            entity_id: read.entity_id.clone(),
            selected_start: read.selected_period.start,
            selected_end: read.selected_period.end,
            value: ScalarValueSpec::from_model(read.value.clone()),
        })
        .collect();
    let relation_members = engine
        .relation_members(&instance.key)
        .map(|member| TraceRelationMember {
            relation: member.relation.clone(),
            anchor_id: member.anchor_id.clone(),
            member_id: member.member_id.clone(),
            rules: member
                .rules
                .iter()
                .map(|key| {
                    let rule = &program.derived[&key.derived];
                    TraceAdmissionRule {
                        rule: program.public_derived_key(&key.derived),
                        entity_id: key.entity_id.clone(),
                        source: rule.source.clone(),
                        source_url: rule.source_url.clone(),
                        corpus_citation_path: rule.corpus_citation_path.clone(),
                    }
                })
                .collect(),
        })
        .collect();
    let node = match (&instance.value, semantics) {
        (
            crate::engine::EvaluatedTraceValue::Scalar {
                value,
                pre_rounding_value,
            },
            DerivedSemantics::Scalar(expr),
        ) => DerivedTraceNode::Scalar {
            name: derived.name.clone(),
            id: derived.id.clone(),
            entity_id: instance.key.entity_id.clone(),
            dtype: DTypeSpec::from_model(&derived.dtype),
            unit: derived.unit.clone(),
            value: ScalarValueSpec::from_model(value.clone()),
            rounding: derived
                .rounding
                .map(|rounding| RoundingModeSpec::from_model(rounding.mode)),
            pre_rounding_value: pre_rounding_value.clone().map(ScalarValueSpec::from_model),
            source: derived.source.clone(),
            source_url: derived.source_url.clone(),
            executed_expression: format_scalar_expression(program, expr),
            parameter_reads,
            interval_table_reads,
            selected_year_reads,
            relation_members,
            dependencies,
            not_evaluated_dependencies,
        },
        (
            crate::engine::EvaluatedTraceValue::Judgment(outcome),
            DerivedSemantics::Judgment(expr),
        ) => DerivedTraceNode::Judgment {
            name: derived.name.clone(),
            id: derived.id.clone(),
            entity_id: instance.key.entity_id.clone(),
            unit: derived.unit.clone(),
            outcome: match outcome {
                JudgmentOutcome::Holds => JudgmentOutcomeSpec::Holds,
                JudgmentOutcome::NotHolds => JudgmentOutcomeSpec::NotHolds,
                JudgmentOutcome::Undetermined => JudgmentOutcomeSpec::Undetermined,
            },
            source: derived.source.clone(),
            source_url: derived.source_url.clone(),
            executed_expression: format_judgment_expression(program, expr),
            parameter_reads,
            interval_table_reads,
            selected_year_reads,
            relation_members,
            dependencies,
            not_evaluated_dependencies,
        },
        // A cache entry and its selected semantics are created together;
        // a type mismatch here would indicate internal corruption.
        _ => return None,
    };
    Some(node)
}

fn trace_interval_table_read(
    program: &crate::model::Program,
    read: &crate::engine::IntervalTableTraceRead,
) -> TraceIntervalTableRead {
    let table = program
        .interval_tables
        .get(&read.table)
        .expect("an evaluated interval table remains in the program");
    let version = table
        .versions
        .iter()
        .find(|version| version.effective_from == read.effective_from)
        .expect("an evaluated version remains in its table");
    let last = version
        .rows
        .iter()
        .position(|row| row.key == read.key)
        .expect("an evaluated row remains in its version");
    let first = match read.op {
        IntervalTableOp::Marginal { .. } => 0,
        _ => last,
    };
    TraceIntervalTableRead {
        table: public_parameter_key(program, &read.table),
        name: table.name.clone(),
        id: table.id.clone(),
        op: read.op.clone(),
        input: read.input.written().normalize().to_string(),
        key: read.key,
        rows: version.rows[first..=last]
            .iter()
            .map(IntervalRowSpec::from_model)
            .collect(),
        value: ScalarValueSpec::from_model(read.value.clone()),
        effective_from: version.effective_from,
        effective_to: version.effective_to,
        source: table.source.clone(),
        source_url: table.source_url.clone(),
    }
}

fn trace_skip_reason(reason: crate::engine::TraceSkipReason) -> NotEvaluatedReason {
    match reason {
        crate::engine::TraceSkipReason::ShortCircuit => NotEvaluatedReason::ShortCircuit,
        crate::engine::TraceSkipReason::BranchNotSelected => NotEvaluatedReason::BranchNotSelected,
    }
}

fn trace_instance_key(
    program: &crate::model::Program,
    key: &crate::engine::CacheKey,
    query_entity_id: &str,
) -> String {
    let public = program.public_derived_key(&key.derived);
    if key.entity_id == query_entity_id {
        return public;
    }
    let mut encoded_entity = String::with_capacity(key.entity_id.len() * 2);
    for byte in key.entity_id.as_bytes() {
        use std::fmt::Write as _;
        write!(&mut encoded_entity, "{byte:02x}").expect("writing to a String cannot fail");
    }
    format!("{public}@entity:{encoded_entity}")
}

/// The public id of the parameter or interval table `name`. No two share a
/// name.
fn public_parameter_key(program: &crate::model::Program, name: &str) -> String {
    let parameter = program.parameters.get(name).map(|parameter| &parameter.id);
    let table = || program.interval_tables.get(name).map(|table| &table.id);
    parameter
        .or_else(table)
        .and_then(Clone::clone)
        .unwrap_or_else(|| name.to_string())
}

fn format_scalar_expression(
    program: &crate::model::Program,
    expr: &crate::model::ScalarExpr,
) -> String {
    use crate::model::{Extreme, RelatedValueRef, ScalarExpr};
    match expr {
        ScalarExpr::OnlyRelated {
            relation,
            current_slot,
            related_slot,
            value,
        } => format!(
            "only_related({}, {current_slot}, {related_slot}, {value:?})",
            json_string(relation)
        ),
        ScalarExpr::Literal(value) => format_scalar_value(value),
        ScalarExpr::InputForYear { input, year } => {
            format!("input_for_year({}, {year})", json_string(input))
        }
        ScalarExpr::Input(name) => format!("input({})", json_string(name)),
        ScalarExpr::InputOrElse { name, default } => {
            format!(
                "input_or_else({}, {})",
                json_string(name),
                format_scalar_value(default)
            )
        }
        ScalarExpr::Derived(name) => program.public_derived_key(name),
        ScalarExpr::RoleInput { term, name } => {
            format!("{}.input({})", term.as_str(), json_string(name))
        }
        ScalarExpr::RoleDerived { term, name } => {
            format!("{}.{}", term.as_str(), program.public_derived_key(name))
        }
        ScalarExpr::ParameterLookup { parameter, index } => format!(
            "{}[{}]",
            public_parameter_key(program, parameter),
            format_scalar_expression(program, index)
        ),
        ScalarExpr::IntervalTable { table, op, input } => op.describe(
            &public_parameter_key(program, table),
            &format_scalar_expression(program, input),
        ),
        ScalarExpr::Add(items) | ScalarExpr::Max(items) | ScalarExpr::Min(items) => {
            let (name, separator) = match expr {
                ScalarExpr::Add(_) => ("", " + "),
                ScalarExpr::Max(_) => ("max", ", "),
                ScalarExpr::Min(_) => ("min", ", "),
                _ => unreachable!(),
            };
            let body = items
                .iter()
                .map(|item| format_scalar_expression(program, item))
                .collect::<Vec<_>>()
                .join(separator);
            if name.is_empty() {
                format!("({body})")
            } else {
                format!("{name}({body})")
            }
        }
        ScalarExpr::Sub(left, right)
        | ScalarExpr::Mul(left, right)
        | ScalarExpr::Div(left, right) => {
            let operator = match expr {
                ScalarExpr::Sub(_, _) => "-",
                ScalarExpr::Mul(_, _) => "*",
                ScalarExpr::Div(_, _) => "/",
                _ => unreachable!(),
            };
            format!(
                "({} {operator} {})",
                format_scalar_expression(program, left),
                format_scalar_expression(program, right)
            )
        }
        ScalarExpr::Ceil(value) | ScalarExpr::Floor(value) => {
            let function = if matches!(expr, ScalarExpr::Ceil(_)) {
                "ceil"
            } else {
                "floor"
            };
            format!("{function}({})", format_scalar_expression(program, value))
        }
        ScalarExpr::CalendarYearsToMonths { years } => format!(
            "calendar_years_to_months({})",
            format_scalar_expression(program, years)
        ),
        ScalarExpr::PeriodStart => "period_start".to_string(),
        ScalarExpr::PeriodEnd => "period_end".to_string(),
        ScalarExpr::DateAddDays { date, days } => {
            format!(
                "date_add_days({}, {})",
                format_scalar_expression(program, date),
                format_scalar_expression(program, days)
            )
        }
        ScalarExpr::DateAddMonths { date, months } => {
            format!(
                "date_add_months({}, {})",
                format_scalar_expression(program, date),
                format_scalar_expression(program, months)
            )
        }
        ScalarExpr::DateAddYears { date, years } => {
            format!(
                "date_add_years({}, {})",
                format_scalar_expression(program, date),
                format_scalar_expression(program, years)
            )
        }
        ScalarExpr::DaysBetween { from, to } => {
            format!(
                "days_between({}, {})",
                format_scalar_expression(program, from),
                format_scalar_expression(program, to)
            )
        }
        ScalarExpr::CountRelated {
            relation,
            current_slot,
            related_slot,
            where_clause,
        } => format!(
            "count_related({}, {current_slot}, {related_slot}{})",
            json_string(relation),
            where_clause
                .as_ref()
                .map(|predicate| format!(
                    ", where: {}",
                    format_judgment_expression(program, predicate)
                ))
                .unwrap_or_default()
        ),
        ScalarExpr::SumRelated {
            relation,
            current_slot,
            related_slot,
            value,
            where_clause,
        }
        | ScalarExpr::ExtremeRelated {
            relation,
            current_slot,
            related_slot,
            value,
            where_clause,
            ..
        }
        | ScalarExpr::SingleRelated {
            relation,
            current_slot,
            related_slot,
            value,
            where_clause,
        } => format!(
            "{}({}, {current_slot}, {related_slot}, {}{})",
            match expr {
                ScalarExpr::ExtremeRelated {
                    extreme: Extreme::Min,
                    ..
                } => "min_related",
                ScalarExpr::ExtremeRelated {
                    extreme: Extreme::Max,
                    ..
                } => "max_related",
                ScalarExpr::SingleRelated { .. } => "single_related",
                _ => "sum_related",
            },
            json_string(relation),
            match value {
                RelatedValueRef::Input(name) => format!("input({})", json_string(name)),
                RelatedValueRef::Derived(name) => program.public_derived_key(name),
            },
            where_clause
                .as_ref()
                .map(|predicate| format!(
                    ", where: {}",
                    format_judgment_expression(program, predicate)
                ))
                .unwrap_or_default()
        ),
        ScalarExpr::If {
            condition,
            then_expr,
            else_expr,
        } => format!(
            "(if {} then {} else {})",
            format_judgment_expression(program, condition),
            format_scalar_expression(program, then_expr),
            format_scalar_expression(program, else_expr)
        ),
        ScalarExpr::NoMatch { subject, patterns } => format!(
            "(no match arm for {} among [{}])",
            format_scalar_expression(program, subject),
            patterns
                .iter()
                .map(|pattern| format_scalar_expression(program, pattern))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ScalarExpr::OverPeriods { kind, value, n } => format!(
            "{}({}{})",
            kind.as_call_name(),
            format_scalar_expression(program, value),
            n.as_ref()
                .map(|n| format!(", {}", format_scalar_expression(program, n)))
                .unwrap_or_default()
        ),
    }
}

fn format_judgment_expression(
    program: &crate::model::Program,
    expr: &crate::model::JudgmentExpr,
) -> String {
    use crate::model::{ComparisonOp, JudgmentExpr};
    match expr {
        JudgmentExpr::Comparison { left, op, right } => format!(
            "({} {} {})",
            format_scalar_expression(program, left),
            match op {
                ComparisonOp::Lt => "<",
                ComparisonOp::Lte => "<=",
                ComparisonOp::Gt => ">",
                ComparisonOp::Gte => ">=",
                ComparisonOp::Eq => "==",
                ComparisonOp::Ne => "!=",
            },
            format_scalar_expression(program, right)
        ),
        JudgmentExpr::Derived(name) => program.public_derived_key(name),
        JudgmentExpr::RoleDerived { term, name } => {
            format!("{}.{}", term.as_str(), program.public_derived_key(name))
        }
        JudgmentExpr::RelationAtom { relation, terms } => format!(
            "{relation}({})",
            terms
                .iter()
                .map(|term| term.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        JudgmentExpr::Exists {
            relation,
            terms,
            body,
            ..
        } => format!(
            "exists({relation}({}), {})",
            terms
                .iter()
                .map(|term| term.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            format_judgment_expression(program, body)
        ),
        JudgmentExpr::SameEntity {
            left,
            right,
            negated,
        } => format!(
            "({} {} {})",
            left.as_str(),
            if *negated { "!=" } else { "==" },
            right.as_str()
        ),
        JudgmentExpr::RelationMember {
            relation,
            current_slot,
            related_slot,
        } => format!(
            "relation_member({}, {current_slot}, {related_slot})",
            json_string(relation)
        ),
        JudgmentExpr::And(items) | JudgmentExpr::Or(items) => {
            let separator = if matches!(expr, JudgmentExpr::And(_)) {
                " and "
            } else {
                " or "
            };
            format!(
                "({})",
                items
                    .iter()
                    .map(|item| format_judgment_expression(program, item))
                    .collect::<Vec<_>>()
                    .join(separator)
            )
        }
        JudgmentExpr::ExactlyOne(items) => format!(
            "exactly_one({})",
            items
                .iter()
                .map(|item| format_judgment_expression(program, item))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        JudgmentExpr::Not(item) => {
            format!("not ({})", format_judgment_expression(program, item))
        }
    }
}

fn format_scalar_value(value: &crate::model::ScalarValue) -> String {
    use crate::model::ScalarValue;
    match value {
        ScalarValue::Bool(value) => value.to_string(),
        ScalarValue::Integer(value) => value.to_string(),
        ScalarValue::Decimal(value) => value.to_string(),
        ScalarValue::Fraction(value) => value.to_string(),
        ScalarValue::Text(value) => json_string(value),
        ScalarValue::Date(value) => format!("date({})", json_string(&value.to_string())),
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).expect("a Rust string always serialises as JSON")
}

impl ExecutionResponse {
    pub fn with_metadata(mut self, metadata: ExecutionMetadata) -> Self {
        self.metadata = metadata;
        self
    }
}
