//! Differential parity suite for the three evaluators.
//!
//! `docs/execution-semantics.md` is the contract under test. Explain
//! (`src/engine.rs`) is the reference: `if`/`match` are lazy, `and`/`or`
//! short-circuit, division evaluates its divisor first, and an error counts only
//! for the (query, output) whose evaluation reaches it. Fast (`src/bulk.rs`,
//! reached through `execute_request` in `fast` mode) must return exactly what
//! explain returns, value kinds and errors included, or decline and fall back to
//! explain. Dense (`src/dense.rs`) must hold explain's value on every row and
//! fail exactly when explain fails for some row, within its documented
//! representation limits. Dense compiled for a case's requested outputs alone
//! (#266) must give the whole-root program's exact outcome wherever the whole
//! root compiles, explain's wherever it compiles itself, and the same outcome
//! when the program also holds a rule the outputs do not reach that reads
//! another entity's rule directly.
//!
//! The file has two halves.
//!
//! * **Random properties.** A seeded proptest runner generates small, well-typed
//!   programs (a DAG of one to four household rules plus optional person rules)
//!   over integer and decimal inputs, flags, text, literals that include zero,
//!   negatives and fractions, `if` nesting, `and`/`or`/`not`, comparisons,
//!   arithmetic with divisors that are often zero, `max`/`min`/`ceil`/`floor`,
//!   indexed parameter lookups with missing and fractional keys, `count`/`sum`
//!   over a members relation (and over a derived relation filtering it) with
//!   `where` clauses, `relation_member` judgments both inside that derived
//!   relation's predicate and where explain rejects them, `count`/`sum` over a
//!   household-to-household relation whose `where` clauses and summed values
//!   read household rules for the linked household (dense profile), currency
//!   output rounding, and `input_or_else`. Datasets
//!   drop input records per row (or per column for dense), rows request
//!   different outputs, and person rows can share the batch. Every case runs
//!   through explain, fast and (for the dense-compatible profile) dense, and the
//!   normalized outcomes must agree. Failures are shrunk by proptest and printed
//!   as a formula-level rendering plus the exact request JSON, ready to paste
//!   into a regression test.
//! * **Named regression tests** for every divergence found in the 2026-09-24
//!   review and for the real `rulespec-us` shapes that hit them. They are not
//!   `#[ignore]`d: they are the acceptance tests for active-row masking.
//!
//! Environment knobs (all optional):
//!
//! * `AXIOM_PARITY_CASES=<n>`: cases per property (default [`DEFAULT_CASES`]).
//! * `AXIOM_PARITY_SEED=<u64>`: base seed for the runners (default fixed, so CI
//!   is deterministic).
//! * `AXIOM_PARITY_REPORT_ONLY=1`: do not fail; run every case, print how many
//!   diverged and the first few (unshrunk) divergences. Useful for measuring a
//!   partial fix.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;

use axiom_rules_engine::api::{
    ApiError, CompiledExecutionRequest, ExecutionMode, ExecutionQuery, ExecutionRequest,
    ExecutionResponse, OutputValue, RulePin, execute_compiled_request, execute_request,
};
use axiom_rules_engine::compile::{CompileError, CompiledProgramArtifact, FastPathMetadata};
use axiom_rules_engine::dense::{
    DenseBatchSpec, DenseColumn, DenseCompileError, DenseCompiledProgram, DenseExecutionResult,
    DenseOutputValue, DenseRelationBatchSpec, DenseRelationKey,
};
use axiom_rules_engine::engine::EvalError;
use axiom_rules_engine::model::{DType, Period, PeriodKind, Program};
use axiom_rules_engine::spec::{
    ComparisonOpSpec, DTypeSpec, DatasetSpec, DerivedSemanticsSpec, DerivedSpec, ExtremeSpec,
    IndexedParameterSpec, InputRecordSpec, IntervalSpec, JudgmentExprSpec, JudgmentOutcomeSpec,
    ParameterVersionSpec, PeriodKindSpec, PeriodSpec, ProgramSpec, RelatedValueRefSpec,
    RelationDerivationSpec, RelationRecordSpec, RelationSpec, RoundingModeSpec, ScalarExprSpec,
    ScalarValueSpec, UnitKindSpec, UnitSpec,
};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::strategy::Union;
use proptest::test_runner::{Config, RngAlgorithm, TestCaseError, TestError, TestRng, TestRunner};
use rust_decimal::Decimal;

// ===========================================================================
// Fixed vocabulary
// ===========================================================================

const HOUSEHOLD: &str = "Household";
const PERSON: &str = "Person";
/// `member_of_household(person, household)`; aggregations read it from the
/// household side (current slot 1) to the person side (related slot 0).
const MEMBERS: &str = "member_of_household";
/// A derived relation over [`MEMBERS`] whose generated predicate filters the
/// members, read from the same slots.
const FILTERED: &str = "filtered_members";
/// `head_of_household(person, household)`: each household's first member.
/// Declared alongside [`FILTERED`] so a membership test in its predicate can
/// fail for some members.
const HEADS: &str = "head_of_household";
/// `linked_household(household, household)`: households of the batch each
/// household is linked to, read from slot 0 to slot 1. A relation between two
/// entities of the root's kind: explain evaluates the household rules its
/// `where` clauses and summed values read for the linked household.
const LINKED: &str = "linked_household";
const INT_TABLE: &str = "int_table";
const DEC_TABLE: &str = "dec_table";
const CURRENCY: &str = "USD";

/// Literal pool. Integer-looking entries keep integer kind only in profiles
/// that exercise kinds; elsewhere they lower to decimal literals.
const NUM_LITERALS: [&str; 9] = ["0", "1", "2", "-1", "3", "10", "0.5", "2.5", "-1.5"];
/// Input value pools. Zero appears twice so divisors are often zero.
const INT_VALUES: [i64; 7] = [0, 0, 1, 2, 3, -1, 10];
const DEC_VALUES: [&str; 7] = ["0", "0", "0.5", "1", "2.5", "-1.5", "10"];
const TEXT_VALUES: [&str; 2] = ["a", "b"];

const HH_NUM_INPUTS: u8 = 3; // x0, x1, x2
const HH_FLAG_INPUTS: u8 = 2; // f0, f1
const P_NUM_INPUTS: u8 = 2; // px0, px1
const MAX_RULES: u8 = 4;
const MAX_PERSON_RULES: u8 = 2;

/// Cases per property when `AXIOM_PARITY_CASES` is unset. Chosen so the whole
/// file stays well under a minute in a debug `cargo test` on a laptop; run
/// with `AXIOM_PARITY_CASES=5000` or more for a deeper local search.
const DEFAULT_CASES: u32 = 500;
const DEFAULT_SEED: u64 = 0x5eed_a110_c0de_2026;

// ===========================================================================
// Generator IR
//
// Strategies generate this context-free IR; `lower` resolves it against the
// rules declared so far. References to earlier rules are indices taken modulo
// the rules of the right type that exist (falling back to a literal or a flag
// when none do), so every generated program is a well-typed DAG and shrinking
// never produces a dangling reference.
// ===========================================================================

#[derive(Clone, Debug)]
enum NumG {
    Lit(u8),
    Input(u8),
    InputOrElse(u8, u8),
    Rule(u8),
    /// `count`/`sum` over [`MEMBERS`], or over [`FILTERED`] when the flag is
    /// set and the program declares it.
    Count(bool, Option<PBoolG>),
    Sum(bool, PValG, Option<PBoolG>),
    /// `max` (first flag) or `min` over [`MEMBERS`], or over [`FILTERED`]
    /// when the second flag is set and the program declares it. With the last
    /// flag, guarded by a count of the same members: `if count > 0`.
    Extreme(bool, bool, PValG, Option<PBoolG>, bool),
    /// `only` over [`MEMBERS`] or [`FILTERED`] as for [`NumG::Extreme`]; with
    /// the last flag, guarded by `if count == 1`.
    Only(bool, PValG, Option<PBoolG>, bool),
    /// `count` over [`LINKED`], or with a value a `sum` of an earlier numeric
    /// household rule (a `count` when there is none).
    Linked(Option<u8>, Option<LinkedPredG>),
    Param(bool, Box<NumG>),
    Add(Vec<NumG>),
    Sub(Box<NumG>, Box<NumG>),
    Mul(Box<NumG>, Box<NumG>),
    Div(Box<NumG>, Box<NumG>),
    Max(Vec<NumG>),
    Min(Vec<NumG>),
    Ceil(Box<NumG>),
    Floor(Box<NumG>),
    If(Box<BoolG>, Box<NumG>, Box<NumG>),
    /// `match subject: p => v ...`, with a `_` arm when the default is
    /// present; without one, a subject no pattern covers fails the row.
    Match(Box<NumG>, Vec<(u8, NumG)>, Option<Box<NumG>>),
}

#[derive(Clone, Debug)]
enum BoolG {
    /// `f{i} == b`
    Flag(u8, bool),
    Cmp(Box<NumG>, ComparisonOpSpec, Box<NumG>),
    /// `t0 == TEXT[i]` (or `!=`)
    Text(u8, bool),
    /// An earlier judgment rule.
    Rule(u8),
    /// `bool_rule == b` for an earlier Bool scalar rule.
    BoolRule(u8, bool),
    /// `text_rule == TEXT[i]` (or `!=`) for an earlier Text scalar rule.
    TextRule(u8, u8, bool),
    /// `f{i} <op> true` with an ordering operator: a type error in explain.
    IllTyped(u8, ComparisonOpSpec),
    And(Vec<BoolG>),
    Or(Vec<BoolG>),
    Not(Box<BoolG>),
}

#[derive(Clone, Debug)]
enum BoolValG {
    Lit(bool),
    Flag(u8),
    Rule(u8),
    If(Box<BoolG>, Box<BoolValG>, Box<BoolValG>),
}

#[derive(Clone, Debug)]
enum TextValG {
    Lit(u8),
    Input,
    Rule(u8),
    If(Box<BoolG>, Box<TextValG>, Box<TextValG>),
}

/// Person-level scalar expression (relation `where` clauses, summed values and
/// person rules).
#[derive(Clone, Debug)]
enum PNumG {
    Lit(u8),
    Input(u8),
    InputOrElse(u8, u8),
    Rule(u8),
    Add(Vec<PNumG>),
    Sub(Box<PNumG>, Box<PNumG>),
    Mul(Box<PNumG>, Box<PNumG>),
    Div(Box<PNumG>, Box<PNumG>),
    Max(Vec<PNumG>),
    If(Box<PBoolG>, Box<PNumG>, Box<PNumG>),
    /// See [`NumG::Match`].
    Match(Box<PNumG>, Vec<(u8, PNumG)>, Option<Box<PNumG>>),
}

#[derive(Clone, Debug)]
enum PBoolG {
    Flag(bool),
    Cmp(Box<PNumG>, ComparisonOpSpec, Box<PNumG>),
    Rule(u8),
    /// `relation_member` over [`MEMBERS`], or for an odd selector over
    /// [`HEADS`] inside [`FILTERED`]'s predicate and over [`FILTERED`], when
    /// the program declares it, elsewhere. Explain evaluates it only inside a
    /// derived relation's predicate; in a `where` clause or a rule it is an
    /// error for every row that reaches it.
    RelationMember(u8),
    And(Vec<PBoolG>),
    Or(Vec<PBoolG>),
    Not(Box<PBoolG>),
}

/// A `where` clause over [`LINKED`]. Its leaves are earlier household rules
/// that aggregate nothing ([`Cx::plain`]), so evaluating them for the
/// aggregating household instead of the linked one can change an answer only
/// through the inputs those rules read.
#[derive(Clone, Debug)]
enum LinkedPredG {
    /// An earlier judgment rule.
    Rule(u8),
    /// An earlier numeric rule compared with a literal.
    NumRule(u8, ComparisonOpSpec, u8),
    And(Vec<LinkedPredG>),
    Or(Vec<LinkedPredG>),
    Not(Box<LinkedPredG>),
}

#[derive(Clone, Debug)]
enum PValG {
    Input(u8),
    Rule(u8),
}

#[derive(Clone, Debug)]
enum RuleG {
    Num {
        expr: NumG,
        integer_dtype: bool,
        rounding: Option<RoundingModeSpec>,
    },
    Judg(BoolG),
    Bool(BoolValG),
    Text(TextValG),
}

#[derive(Clone, Debug)]
enum PersonRuleG {
    Num {
        expr: PNumG,
        rounding: Option<RoundingModeSpec>,
    },
    Judg(PBoolG),
}

#[derive(Clone, Debug)]
struct ProgramG {
    /// Household rules drawn without `count` or `sum`, declared before
    /// `rules` (as `q0`, `q1`): rules a [`LINKED`] `where` clause or summed
    /// value can read with dense still running (see [`Cx::plain`]).
    plain_rules: Vec<RuleG>,
    rules: Vec<RuleG>,
    person_rules: Vec<PersonRuleG>,
    /// The predicate of the derived relation [`FILTERED`], when the program
    /// declares one.
    filter: Option<PBoolG>,
    /// Per household numeric input: integer kind (true) or decimal kind.
    integer_inputs: [bool; 3],
}

#[derive(Clone, Debug)]
struct PersonG {
    nums: [u8; 2],
    num_present: [bool; 2],
    flag: bool,
    flag_present: bool,
}

#[derive(Clone, Debug)]
struct RowG {
    nums: [u8; 3],
    num_present: [bool; 3],
    flags: [bool; 2],
    flag_present: [bool; 2],
    text: u8,
    text_present: bool,
    members: Vec<PersonG>,
    /// [`LINKED`] tuples from this household: batch rows, taken modulo the
    /// row count.
    links: Vec<u8>,
}

/// Whole-column presence, used instead of per-row presence by dense profiles.
#[derive(Clone, Debug)]
struct ColumnsG {
    nums: [bool; 3],
    flags: [bool; 2],
    text: bool,
    person_nums: [bool; 2],
    person_flag: bool,
}

#[derive(Clone, Debug)]
struct RequestsG {
    /// Outputs every row requests (uniform profiles).
    shared: Vec<u8>,
    /// Outputs per row (mixed-request profiles); indexed by row.
    per_row: Vec<Vec<u8>>,
    /// `(row, member, person rules)` person queries appended to the batch.
    person_queries: Vec<(u8, u8, Vec<u8>)>,
    /// Sort keys for the metamorphic permutation check.
    order_keys: Vec<u8>,
}

#[derive(Clone, Debug)]
struct CaseG {
    program: ProgramG,
    rows: Vec<RowG>,
    columns: ColumnsG,
    requests: RequestsG,
    /// `(rule, literal)` pin for the pin property.
    pin: (u8, u8),
}

// ===========================================================================
// Profiles
// ===========================================================================

#[derive(Clone, Copy, Debug)]
struct Profile {
    name: &'static str,
    /// Integer literals, inputs, table values and counts keep integer kind and
    /// numeric rules declare `integer` or `decimal` at random. Off: every
    /// numeric leaf is a decimal, so kind drift cannot mask evaluation-order
    /// divergences.
    integer_kinds: bool,
    relations: bool,
    parameters: bool,
    text_and_bool_rules: bool,
    /// Ordering comparisons on flags (a type error in explain).
    ill_typed_comparisons: bool,
    /// Rows request different outputs and person rows can join the batch.
    mixed_requests: bool,
    /// Drop input records per row. Off: drop whole columns (dense datasets).
    row_missing_inputs: bool,
    /// Weight of a `relation_member` leaf among the judgments over persons
    /// (`where` clauses, person rules), whose other leaves then weigh 21 in
    /// total; 0 generates none. The derived relation's predicate draws its own
    /// membership tests.
    relation_member_weight: u32,
    /// A derived relation ([`FILTERED`]) that counts and sums can aggregate
    /// over.
    derived_relation: bool,
    /// Weight of each of the `count` and `sum` leaves among numeric leaves
    /// whose others weigh 14 (with `relations` on).
    aggregation_weight: u32,
    /// Above 1, each membership test [`filter_strategy`] adds to
    /// [`FILTERED`]'s predicate is this many times likelier to test
    /// [`MEMBERS`], its source, than [`HEADS`]; tests inside the generated
    /// predicate it combines them with are unaffected. At 1 the tests are drawn
    /// as [`filter_strategy`] describes. Dense declines a program whose
    /// aggregated filter tests [`HEADS`] (issue #202).
    source_membership_weight: u32,
    /// Counts and sums over [`LINKED`], each leaf with twice the aggregation
    /// weight, rows linked to one or two rows of the batch, and one or two
    /// aggregation-free rules ([`ProgramG::plain_rules`]) for them to read.
    linked_relation: bool,
    /// Weight of each of the `min`/`max` and `only` leaves over the members
    /// relation (with `relations` on); 0 generates none, so the profiles that
    /// predate them generate the same cases.
    related_extremes_weight: u32,
}

/// Evaluation order in isolation: lazy `if`, short-circuit `and`/`or`, divisor
/// first, derived rules reached only through dead branches, per-row missing
/// inputs. Every numeric value is a decimal and every row requests the same
/// outputs.
const EVAL_ORDER: Profile = Profile {
    name: "eval-order",
    integer_kinds: false,
    relations: false,
    parameters: false,
    text_and_bool_rules: true,
    ill_typed_comparisons: false,
    mixed_requests: false,
    row_missing_inputs: true,
    relation_member_weight: 0,
    derived_relation: false,
    aggregation_weight: 1,
    source_membership_weight: 1,
    linked_relation: false,
    related_extremes_weight: 0,
};

/// Everything the generator knows.
const FULL: Profile = Profile {
    name: "full",
    integer_kinds: true,
    relations: true,
    parameters: true,
    text_and_bool_rules: true,
    ill_typed_comparisons: true,
    mixed_requests: true,
    row_missing_inputs: true,
    // A `relation_member` outside a derived relation fails every row that
    // reaches it, which would mask the other checks this profile feeds (the
    // full-generator parity, pins and batch properties); RELATIONS covers it. Membership tests inside the
    // derived relation's predicate, where explain evaluates them, stay on.
    relation_member_weight: 0,
    derived_relation: true,
    aggregation_weight: 1,
    source_membership_weight: 1,
    linked_relation: false,
    related_extremes_weight: 0,
};

/// Relation aggregation in depth, the shapes behind the two divergences the
/// PR #195 review found: counts and sums over the members relation and over a
/// derived relation filtering it, `relation_member` both where explain rejects
/// it and inside that relation's predicate, where it evaluates, and integer
/// and decimal values under both numeric dtypes, with mixed per-row requests.
/// Parameter tables, text and bool rules and ill-typed comparisons are left
/// out: their errors would mask the relation errors under test.
const RELATIONS: Profile = Profile {
    name: "relations",
    integer_kinds: true,
    relations: true,
    parameters: false,
    text_and_bool_rules: false,
    ill_typed_comparisons: false,
    mixed_requests: true,
    row_missing_inputs: true,
    relation_member_weight: 1,
    derived_relation: true,
    aggregation_weight: 3,
    source_membership_weight: 1,
    linked_relation: false,
    related_extremes_weight: 0,
};

/// The dense-compatible subset: every row requests every household rule,
/// inputs are present or absent as whole columns, no parameter outputs.
const DENSE: Profile = Profile {
    name: "dense",
    integer_kinds: true,
    relations: true,
    parameters: true,
    text_and_bool_rules: true,
    ill_typed_comparisons: true,
    mixed_requests: false,
    row_missing_inputs: false,
    // A `relation_member` outside [`FILTERED`]'s predicate fails the rows
    // that reach it, as in explain. Inside it, a test of [`MEMBERS`], its
    // source, holds for every tuple; a test of [`HEADS`] needs tuples a dense
    // batch does not carry, so dense declines that program (issue #202). The
    // filter mostly tests [`MEMBERS`] so dense still runs most cases, and
    // counts and sums are likelier so those tests often decide an answer.
    relation_member_weight: 2,
    derived_relation: true,
    aggregation_weight: 2,
    source_membership_weight: 4,
    linked_relation: false,
    related_extremes_weight: 0,
};

/// [`DENSE`] with counts and sums over [`LINKED`], a relation between two
/// households, whose `where` clauses and summed values read household rules:
/// explain evaluates them for the linked household, and dense evaluated them
/// for the aggregating one, the root row. `relation_member` stays inside
/// [`FILTERED`]'s predicate, where it evaluates, so its errors elsewhere do not
/// mask the linked reads; [`DENSE`] covers them.
const LINKED_DENSE: Profile = Profile {
    name: "linked-dense",
    relation_member_weight: 0,
    linked_relation: true,
    ..DENSE
};

/// [`RELATIONS`] with `min`/`max` and `only` over the members relation and
/// over [`FILTERED`], bare (failing a household with no member, or with
/// other than one for `only`) or guarded by a count of the same members. A
/// `relation_member` outside [`FILTERED`]'s predicate, which [`RELATIONS`]
/// covers, is left out: its errors would mask the aggregates' own.
const RELATED_EXTREMES: Profile = Profile {
    name: "related-extremes",
    relation_member_weight: 0,
    aggregation_weight: 1,
    related_extremes_weight: 2,
    ..RELATIONS
};

/// [`DENSE`] with the [`RELATED_EXTREMES`] leaves: dense reduces them per row
/// over the relation's offsets and must hold explain's values and errors.
const DENSE_EXTREMES: Profile = Profile {
    name: "dense-extremes",
    related_extremes_weight: 2,
    ..DENSE
};

// ===========================================================================
// Strategies
// ===========================================================================

fn weighted<T: std::fmt::Debug + 'static>(
    alternatives: Vec<(u32, BoxedStrategy<T>)>,
) -> BoxedStrategy<T> {
    Union::new_weighted(alternatives).boxed()
}

fn any_op() -> BoxedStrategy<ComparisonOpSpec> {
    prop_oneof![
        Just(ComparisonOpSpec::Eq),
        Just(ComparisonOpSpec::Ne),
        Just(ComparisonOpSpec::Lt),
        Just(ComparisonOpSpec::Lte),
        Just(ComparisonOpSpec::Gt),
        Just(ComparisonOpSpec::Gte),
    ]
    .boxed()
}

fn ordering_op() -> BoxedStrategy<ComparisonOpSpec> {
    prop_oneof![
        Just(ComparisonOpSpec::Lt),
        Just(ComparisonOpSpec::Lte),
        Just(ComparisonOpSpec::Gt),
        Just(ComparisonOpSpec::Gte),
    ]
    .boxed()
}

fn literal_index() -> BoxedStrategy<u8> {
    (0..NUM_LITERALS.len() as u8).boxed()
}

fn pnum_strategy(profile: Profile) -> BoxedStrategy<PNumG> {
    let leaf = weighted(vec![
        (3, literal_index().prop_map(PNumG::Lit).boxed()),
        (5, (0..P_NUM_INPUTS).prop_map(PNumG::Input).boxed()),
        (
            1,
            (0..P_NUM_INPUTS, literal_index())
                .prop_map(|(input, default)| PNumG::InputOrElse(input, default))
                .boxed(),
        ),
        (2, (0..MAX_PERSON_RULES).prop_map(PNumG::Rule).boxed()),
    ]);
    let subject = leaf.clone();
    leaf.prop_recursive(2, 8, 2, move |inner| {
        let condition = pbool_over(profile, inner.clone());
        weighted(vec![
            (2, vec(inner.clone(), 1..=2).prop_map(PNumG::Add).boxed()),
            (
                1,
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| PNumG::Sub(Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (
                1,
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| PNumG::Mul(Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (
                3,
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| PNumG::Div(Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (1, vec(inner.clone(), 1..=2).prop_map(PNumG::Max).boxed()),
            (
                2,
                (condition, inner.clone(), inner.clone())
                    .prop_map(|(c, a, b)| PNumG::If(Box::new(c), Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (
                1,
                (
                    subject.clone(),
                    vec((literal_index(), inner.clone()), 1..=2),
                    proptest::option::weighted(0.75, inner),
                )
                    .prop_map(|(subject, arms, default)| {
                        PNumG::Match(Box::new(subject), arms, default.map(Box::new))
                    })
                    .boxed(),
            ),
        ])
    })
    .boxed()
}

fn pbool_over(profile: Profile, pnum: BoxedStrategy<PNumG>) -> BoxedStrategy<PBoolG> {
    // A membership test outside a derived relation fails every row that
    // reaches it, so it stays a minority leaf: frequent enough to reach, rare
    // enough that most `where` clauses still evaluate. `filter_strategy` draws
    // membership tests for the one predicate that can evaluate them. Profiles
    // without it keep their original weights, and so their generated cases.
    let scale = if profile.relation_member_weight > 0 {
        3
    } else {
        1
    };
    let mut leaves = vec![
        (2 * scale, any::<bool>().prop_map(PBoolG::Flag).boxed()),
        (
            4 * scale,
            (pnum.clone(), any_op(), pnum)
                .prop_map(|(a, op, b)| PBoolG::Cmp(Box::new(a), op, Box::new(b)))
                .boxed(),
        ),
        (scale, (0..MAX_PERSON_RULES).prop_map(PBoolG::Rule).boxed()),
    ];
    if profile.relation_member_weight > 0 {
        leaves.push((
            profile.relation_member_weight,
            (0..2_u8).prop_map(PBoolG::RelationMember).boxed(),
        ));
    }
    weighted(leaves)
        .prop_recursive(1, 4, 2, |inner| {
            weighted(vec![
                (2, vec(inner.clone(), 1..=2).prop_map(PBoolG::And).boxed()),
                (2, vec(inner.clone(), 1..=2).prop_map(PBoolG::Or).boxed()),
                (
                    1,
                    inner.prop_map(|item| PBoolG::Not(Box::new(item))).boxed(),
                ),
            ])
        })
        .boxed()
}

fn pbool_strategy(profile: Profile) -> BoxedStrategy<PBoolG> {
    pbool_over(profile, pnum_strategy(profile))
}

/// [`FILTERED`]'s predicate. Half the draws are a membership test of [`HEADS`],
/// which only first members pass, alone or negated, so it decides which
/// members count; three in eight combine a membership test (of [`HEADS`] or of
/// [`MEMBERS`], which every source tuple passes) with a generated predicate;
/// one in eight is a generated predicate alone.
fn filter_strategy(profile: Profile) -> BoxedStrategy<PBoolG> {
    let predicate = pbool_strategy(profile);
    // With a source weight above 1 every test is drawn from both relations,
    // mostly [`MEMBERS`]; otherwise exactly as described above, so those
    // profiles generate the same cases as before.
    let test = |heads_only: bool| -> BoxedStrategy<PBoolG> {
        if profile.source_membership_weight > 1 {
            weighted(vec![
                (
                    profile.source_membership_weight,
                    Just(PBoolG::RelationMember(0)).boxed(),
                ),
                (1, Just(PBoolG::RelationMember(1)).boxed()),
            ])
        } else if heads_only {
            Just(PBoolG::RelationMember(1)).boxed()
        } else {
            (0..2_u8).prop_map(PBoolG::RelationMember).boxed()
        }
    };
    let heads = || test(true);
    let member = || test(false);
    prop_oneof![
        3 => heads(),
        1 => heads().prop_map(|member| PBoolG::Not(Box::new(member))),
        2 => (member(), predicate.clone())
            .prop_map(|(member, rest)| PBoolG::And(vec![member, rest])),
        1 => (member(), predicate.clone())
            .prop_map(|(member, rest)| PBoolG::Or(vec![PBoolG::Not(Box::new(member)), rest])),
        1 => predicate,
    ]
    .boxed()
}

fn linked_pred_strategy() -> BoxedStrategy<LinkedPredG> {
    prop_oneof![
        (0..MAX_RULES).prop_map(LinkedPredG::Rule),
        (0..MAX_RULES, any_op(), literal_index())
            .prop_map(|(rule, op, literal)| LinkedPredG::NumRule(rule, op, literal)),
    ]
    .prop_recursive(1, 4, 2, |inner| {
        prop_oneof![
            vec(inner.clone(), 1..=2).prop_map(LinkedPredG::And),
            vec(inner.clone(), 1..=2).prop_map(LinkedPredG::Or),
            inner.prop_map(|item| LinkedPredG::Not(Box::new(item))),
        ]
    })
    .boxed()
}

fn pval_strategy() -> BoxedStrategy<PValG> {
    prop_oneof![
        (0..P_NUM_INPUTS).prop_map(PValG::Input),
        (0..MAX_PERSON_RULES).prop_map(PValG::Rule),
    ]
    .boxed()
}

fn num_strategy(profile: Profile) -> BoxedStrategy<NumG> {
    let mut leaves = vec![
        (4, literal_index().prop_map(NumG::Lit).boxed()),
        (6, (0..HH_NUM_INPUTS).prop_map(NumG::Input).boxed()),
        (
            1,
            (0..HH_NUM_INPUTS, literal_index())
                .prop_map(|(input, default)| NumG::InputOrElse(input, default))
                .boxed(),
        ),
        (3, (0..MAX_RULES).prop_map(NumG::Rule).boxed()),
    ];
    if profile.relations {
        let predicate = || proptest::option::of(pbool_strategy(profile));
        // Draw the relation choice only where it can matter, so profiles
        // without a derived relation generate exactly what they did before.
        let (count, sum) = if profile.derived_relation {
            (
                (any::<bool>(), predicate())
                    .prop_map(|(filtered, predicate)| NumG::Count(filtered, predicate))
                    .boxed(),
                (any::<bool>(), pval_strategy(), predicate())
                    .prop_map(|(filtered, value, predicate)| NumG::Sum(filtered, value, predicate))
                    .boxed(),
            )
        } else {
            (
                predicate()
                    .prop_map(|predicate| NumG::Count(false, predicate))
                    .boxed(),
                (pval_strategy(), predicate())
                    .prop_map(|(value, predicate)| NumG::Sum(false, value, predicate))
                    .boxed(),
            )
        };
        leaves.push((profile.aggregation_weight, count));
        leaves.push((profile.aggregation_weight, sum));
        if profile.related_extremes_weight > 0 {
            // A bare aggregate fails every household with no member (or, for
            // `only`, with other than one), which fails the whole request, so
            // most are guarded and most cases still answer.
            let guarded = || proptest::bool::weighted(0.9);
            let filtered = || {
                if profile.derived_relation {
                    any::<bool>().boxed()
                } else {
                    Just(false).boxed()
                }
            };
            leaves.push((
                profile.related_extremes_weight,
                (
                    any::<bool>(),
                    filtered(),
                    pval_strategy(),
                    predicate(),
                    guarded(),
                )
                    .prop_map(|(max, filtered, value, predicate, guarded)| {
                        NumG::Extreme(max, filtered, value, predicate, guarded)
                    })
                    .boxed(),
            ));
            leaves.push((
                profile.related_extremes_weight,
                (filtered(), pval_strategy(), predicate(), guarded())
                    .prop_map(|(filtered, value, predicate, guarded)| {
                        NumG::Only(filtered, value, predicate, guarded)
                    })
                    .boxed(),
            ));
        }
    }
    if profile.linked_relation {
        let predicate = || proptest::option::weighted(0.8, linked_pred_strategy());
        leaves.push((
            2 * profile.aggregation_weight,
            predicate()
                .prop_map(|predicate| NumG::Linked(None, predicate))
                .boxed(),
        ));
        leaves.push((
            2 * profile.aggregation_weight,
            (0..MAX_RULES, predicate())
                .prop_map(|(value, predicate)| NumG::Linked(Some(value), predicate))
                .boxed(),
        ));
    }
    // A `match` subject is a leaf, as in real rules (a filing status, a
    // rule's code), which keeps generated trees shallow.
    let leaf = weighted(leaves);
    let subject = leaf.clone();
    leaf.prop_recursive(3, 24, 3, move |inner| {
        let condition = bool_over(profile, inner.clone());
        let pair = || (inner.clone(), inner.clone());
        let mut branches = vec![
            (2, vec(inner.clone(), 1..=3).prop_map(NumG::Add).boxed()),
            (
                1,
                pair()
                    .prop_map(|(a, b)| NumG::Sub(Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (
                1,
                pair()
                    .prop_map(|(a, b)| NumG::Mul(Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (
                4,
                pair()
                    .prop_map(|(a, b)| NumG::Div(Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (1, vec(inner.clone(), 1..=3).prop_map(NumG::Max).boxed()),
            (1, vec(inner.clone(), 1..=3).prop_map(NumG::Min).boxed()),
            (
                1,
                inner
                    .clone()
                    .prop_map(|value| NumG::Ceil(Box::new(value)))
                    .boxed(),
            ),
            (
                1,
                inner
                    .clone()
                    .prop_map(|value| NumG::Floor(Box::new(value)))
                    .boxed(),
            ),
            (
                5,
                (condition, inner.clone(), inner.clone())
                    .prop_map(|(c, a, b)| NumG::If(Box::new(c), Box::new(a), Box::new(b)))
                    .boxed(),
            ),
            (
                1,
                (
                    subject.clone(),
                    vec((literal_index(), inner.clone()), 1..=2),
                    proptest::option::weighted(0.75, inner.clone()),
                )
                    .prop_map(|(subject, arms, default)| {
                        NumG::Match(Box::new(subject), arms, default.map(Box::new))
                    })
                    .boxed(),
            ),
        ];
        if profile.parameters {
            branches.push((
                1,
                (any::<bool>(), inner.clone())
                    .prop_map(|(integer_table, index)| NumG::Param(integer_table, Box::new(index)))
                    .boxed(),
            ));
        }
        weighted(branches)
    })
    .boxed()
}

fn bool_over(profile: Profile, num: BoxedStrategy<NumG>) -> BoxedStrategy<BoolG> {
    let mut leaves = vec![
        (
            3,
            (0..HH_FLAG_INPUTS, any::<bool>())
                .prop_map(|(flag, value)| BoolG::Flag(flag, value))
                .boxed(),
        ),
        (
            6,
            (num.clone(), any_op(), num)
                .prop_map(|(a, op, b)| BoolG::Cmp(Box::new(a), op, Box::new(b)))
                .boxed(),
        ),
        (2, (0..MAX_RULES).prop_map(BoolG::Rule).boxed()),
    ];
    if profile.text_and_bool_rules {
        leaves.push((
            1,
            (0..TEXT_VALUES.len() as u8, any::<bool>())
                .prop_map(|(text, eq)| BoolG::Text(text, eq))
                .boxed(),
        ));
        leaves.push((
            1,
            (0..MAX_RULES, any::<bool>())
                .prop_map(|(rule, value)| BoolG::BoolRule(rule, value))
                .boxed(),
        ));
        leaves.push((
            1,
            (0..MAX_RULES, 0..TEXT_VALUES.len() as u8, any::<bool>())
                .prop_map(|(rule, text, eq)| BoolG::TextRule(rule, text, eq))
                .boxed(),
        ));
    }
    if profile.ill_typed_comparisons {
        leaves.push((
            1,
            (0..HH_FLAG_INPUTS, ordering_op())
                .prop_map(|(flag, op)| BoolG::IllTyped(flag, op))
                .boxed(),
        ));
    }
    weighted(leaves)
        .prop_recursive(2, 6, 2, |inner| {
            weighted(vec![
                (2, vec(inner.clone(), 1..=3).prop_map(BoolG::And).boxed()),
                (2, vec(inner.clone(), 1..=3).prop_map(BoolG::Or).boxed()),
                (1, inner.prop_map(|item| BoolG::Not(Box::new(item))).boxed()),
            ])
        })
        .boxed()
}

fn bool_value_strategy(profile: Profile, num: BoxedStrategy<NumG>) -> BoxedStrategy<BoolValG> {
    let leaf = weighted(vec![
        (2, any::<bool>().prop_map(BoolValG::Lit).boxed()),
        (3, (0..HH_FLAG_INPUTS).prop_map(BoolValG::Flag).boxed()),
        (1, (0..MAX_RULES).prop_map(BoolValG::Rule).boxed()),
    ]);
    leaf.prop_recursive(2, 6, 2, move |inner| {
        (bool_over(profile, num.clone()), inner.clone(), inner)
            .prop_map(|(c, a, b)| BoolValG::If(Box::new(c), Box::new(a), Box::new(b)))
    })
    .boxed()
}

fn text_value_strategy(profile: Profile, num: BoxedStrategy<NumG>) -> BoxedStrategy<TextValG> {
    let leaf = weighted(vec![
        (
            2,
            (0..TEXT_VALUES.len() as u8).prop_map(TextValG::Lit).boxed(),
        ),
        (3, Just(TextValG::Input).boxed()),
        (1, (0..MAX_RULES).prop_map(TextValG::Rule).boxed()),
    ]);
    leaf.prop_recursive(2, 6, 2, move |inner| {
        (bool_over(profile, num.clone()), inner.clone(), inner)
            .prop_map(|(c, a, b)| TextValG::If(Box::new(c), Box::new(a), Box::new(b)))
    })
    .boxed()
}

fn rounding_strategy() -> BoxedStrategy<Option<RoundingModeSpec>> {
    prop_oneof![
        2 => Just(None),
        1 => prop_oneof![
            Just(RoundingModeSpec::HalfUp),
            Just(RoundingModeSpec::HalfEven),
            Just(RoundingModeSpec::Floor),
            Just(RoundingModeSpec::Ceil),
        ].prop_map(Some),
    ]
    .boxed()
}

fn rule_strategy(profile: Profile) -> BoxedStrategy<RuleG> {
    let num = num_strategy(profile);
    let mut alternatives = vec![
        (
            6,
            (num.clone(), any::<bool>(), rounding_strategy())
                .prop_map(|(expr, integer_dtype, rounding)| RuleG::Num {
                    expr,
                    integer_dtype,
                    rounding,
                })
                .boxed(),
        ),
        (
            3,
            bool_over(profile, num.clone())
                .prop_map(RuleG::Judg)
                .boxed(),
        ),
    ];
    if profile.text_and_bool_rules {
        alternatives.push((
            1,
            bool_value_strategy(profile, num.clone())
                .prop_map(RuleG::Bool)
                .boxed(),
        ));
        alternatives.push((
            1,
            text_value_strategy(profile, num)
                .prop_map(RuleG::Text)
                .boxed(),
        ));
    }
    weighted(alternatives)
}

fn person_rule_strategy(profile: Profile) -> BoxedStrategy<PersonRuleG> {
    prop_oneof![
        2 => (pnum_strategy(profile), rounding_strategy())
            .prop_map(|(expr, rounding)| PersonRuleG::Num { expr, rounding }),
        1 => pbool_strategy(profile).prop_map(PersonRuleG::Judg),
    ]
    .boxed()
}

fn program_strategy(profile: Profile) -> BoxedStrategy<ProgramG> {
    let person_rules = if profile.relations {
        vec(person_rule_strategy(profile), 0..=MAX_PERSON_RULES as usize).boxed()
    } else {
        Just(Vec::new()).boxed()
    };
    let filter = if profile.derived_relation {
        proptest::option::weighted(0.75, filter_strategy(profile)).boxed()
    } else {
        Just(None).boxed()
    };
    let plain_rules = if profile.linked_relation {
        vec(
            rule_strategy(Profile {
                relations: false,
                derived_relation: false,
                linked_relation: false,
                ..profile
            }),
            1..=2,
        )
        .boxed()
    } else {
        Just(Vec::new()).boxed()
    };
    (
        vec(rule_strategy(profile), 1..=MAX_RULES as usize),
        person_rules,
        proptest::array::uniform3(any::<bool>()),
        filter,
        plain_rules,
    )
        .prop_map(
            |(rules, person_rules, integer_inputs, filter, plain_rules)| ProgramG {
                plain_rules,
                rules,
                person_rules,
                filter,
                integer_inputs,
            },
        )
        .boxed()
}

fn value_index() -> BoxedStrategy<u8> {
    (0..INT_VALUES.len() as u8).boxed()
}

fn present() -> BoxedStrategy<bool> {
    proptest::bool::weighted(0.95).boxed()
}

fn person_strategy() -> BoxedStrategy<PersonG> {
    (
        proptest::array::uniform2(value_index()),
        proptest::array::uniform2(present()),
        any::<bool>(),
        present(),
    )
        .prop_map(|(nums, num_present, flag, flag_present)| PersonG {
            nums,
            num_present,
            flag,
            flag_present,
        })
        .boxed()
}

fn row_strategy(profile: Profile) -> BoxedStrategy<RowG> {
    let members = if profile.relations {
        vec(person_strategy(), 0..=3).boxed()
    } else {
        Just(Vec::new()).boxed()
    };
    // Drawn only where the profile aggregates over LINKED, so other profiles
    // generate exactly the cases they did before.
    let links = if profile.linked_relation {
        vec(any::<u8>(), 1..=2).boxed()
    } else {
        Just(Vec::new()).boxed()
    };
    (
        proptest::array::uniform3(value_index()),
        proptest::array::uniform3(present()),
        proptest::array::uniform2(any::<bool>()),
        proptest::array::uniform2(present()),
        0..TEXT_VALUES.len() as u8,
        present(),
        members,
        links,
    )
        .prop_map(
            |(nums, num_present, flags, flag_present, text, text_present, members, links)| RowG {
                nums,
                num_present,
                flags,
                flag_present,
                text,
                text_present,
                members,
                links,
            },
        )
        .boxed()
}

fn columns_strategy() -> BoxedStrategy<ColumnsG> {
    (
        proptest::array::uniform3(present()),
        proptest::array::uniform2(present()),
        present(),
        proptest::array::uniform2(present()),
        present(),
    )
        .prop_map(|(nums, flags, text, person_nums, person_flag)| ColumnsG {
            nums,
            flags,
            text,
            person_nums,
            person_flag,
        })
        .boxed()
}

fn requests_strategy() -> BoxedStrategy<RequestsG> {
    let outputs = || vec(0..MAX_RULES, 1..=3);
    (
        outputs(),
        vec(outputs(), 6),
        vec((0..6u8, 0..3u8, vec(0..MAX_PERSON_RULES, 1..=2)), 0..=2),
        vec(any::<u8>(), 12),
    )
        .prop_map(|(shared, per_row, person_queries, order_keys)| RequestsG {
            shared,
            per_row,
            person_queries,
            order_keys,
        })
        .boxed()
}

fn case_strategy(profile: Profile) -> BoxedStrategy<CaseG> {
    (
        program_strategy(profile),
        vec(row_strategy(profile), 1..=4),
        columns_strategy(),
        requests_strategy(),
        (any::<u8>(), literal_index()),
    )
        .prop_map(|(program, rows, columns, requests, pin)| CaseG {
            program,
            rows,
            columns,
            requests,
            pin,
        })
        .boxed()
}

// ===========================================================================
// Lowering IR -> ProgramSpec / DatasetSpec / queries / dense batch
// ===========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuleTag {
    Num,
    Judg,
    Bool,
    Text,
}

struct Cx<'a> {
    profile: Profile,
    /// Household rules declared before the rule being lowered.
    earlier: &'a [(String, RuleTag)],
    /// Person rules visible from here.
    person: &'a [(String, RuleTag)],
    /// The rules of `earlier` that aggregate nothing, themselves or through
    /// the rules they read. [`LINKED`] `where` clauses and summed values read
    /// only these: dense inlines them on the linked rows, and declines a
    /// nested aggregate there.
    plain: &'a [(String, RuleTag)],
    /// Rewrite every lazy construct so explain evaluates all of its operands
    /// (used only to measure how often a case hides an error in a dead branch).
    force: bool,
    /// The program declares the derived relation [`FILTERED`].
    filtered: bool,
    /// Lower each [`LINKED`] aggregate as dense computed it before it read a
    /// `where` clause's or summed value's rules for the linked household: on
    /// the aggregating household's own row (used only by [`links_decide`]).
    root_reads: bool,
    /// Lowering [`FILTERED`]'s own predicate, the one place explain gives a
    /// `relation_member` its context.
    in_relation_predicate: bool,
}

impl Cx<'_> {
    fn pick(rules: &[(String, RuleTag)], tag: RuleTag, index: u8) -> Option<&str> {
        let candidates = rules
            .iter()
            .filter(|(_, rule_tag)| *rule_tag == tag)
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            None
        } else {
            Some(candidates[index as usize % candidates.len()])
        }
    }
}

fn num_literal(index: u8, integer_kinds: bool) -> ScalarValueSpec {
    let text = NUM_LITERALS[index as usize % NUM_LITERALS.len()];
    if integer_kinds && !text.contains('.') {
        ScalarValueSpec::Integer {
            value: text.parse().expect("integer literal"),
        }
    } else {
        ScalarValueSpec::Decimal {
            value: text.to_string(),
        }
    }
}

fn lit(value: ScalarValueSpec) -> ScalarExprSpec {
    ScalarExprSpec::Literal { value }
}

fn dec_lit(value: &str) -> ScalarExprSpec {
    lit(ScalarValueSpec::Decimal {
        value: value.to_string(),
    })
}

fn int_lit(value: i64) -> ScalarExprSpec {
    lit(ScalarValueSpec::Integer { value })
}

fn bool_lit(value: bool) -> ScalarExprSpec {
    lit(ScalarValueSpec::Bool { value })
}

fn text_lit(value: &str) -> ScalarExprSpec {
    lit(ScalarValueSpec::Text {
        value: value.to_string(),
    })
}

fn input(name: &str) -> ScalarExprSpec {
    ScalarExprSpec::Input {
        name: name.to_string(),
    }
}

fn derived(name: &str) -> ScalarExprSpec {
    ScalarExprSpec::Derived {
        name: name.to_string(),
    }
}

fn cmp(left: ScalarExprSpec, op: ComparisonOpSpec, right: ScalarExprSpec) -> JudgmentExprSpec {
    JudgmentExprSpec::Comparison {
        left: Box::new(left),
        op,
        right: Box::new(right),
    }
}

fn if_expr(
    condition: JudgmentExprSpec,
    then_expr: ScalarExprSpec,
    else_expr: ScalarExprSpec,
) -> ScalarExprSpec {
    ScalarExprSpec::If {
        condition: Box::new(condition),
        then_expr: Box::new(then_expr),
        else_expr: Box::new(else_expr),
    }
}

/// A `match` as the formula lowering writes it: an `if subject == pattern`
/// chain, ending in the `_` value or, without one, in `no_match`. When
/// `force`d, every arm's `if` evaluates both of its branches, so the fallback
/// is always reached.
fn match_chain(
    subject: ScalarExprSpec,
    arms: Vec<(ScalarExprSpec, ScalarExprSpec)>,
    default: Option<ScalarExprSpec>,
    force: bool,
) -> ScalarExprSpec {
    let mut chain = default.unwrap_or_else(|| ScalarExprSpec::NoMatch {
        subject: Box::new(subject.clone()),
        patterns: arms.iter().map(|(pattern, _)| pattern.clone()).collect(),
    });
    for (pattern, value) in arms.into_iter().rev() {
        let condition = cmp(subject.clone(), ComparisonOpSpec::Eq, pattern);
        chain = if force {
            if_expr(
                condition,
                force_numeric_pair(value.clone(), chain.clone()),
                force_numeric_pair(chain, value),
            )
        } else {
            if_expr(condition, value, chain)
        };
    }
    chain
}

fn div(left: ScalarExprSpec, right: ScalarExprSpec) -> ScalarExprSpec {
    ScalarExprSpec::Div {
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn always() -> JudgmentExprSpec {
    cmp(int_lit(0), ComparisonOpSpec::Eq, int_lit(0))
}

/// `and(or(x1, T), ..., or(xn, T), inner)`: evaluates every item, then yields
/// `inner`'s outcome.
fn force_all(items: &[JudgmentExprSpec], inner: JudgmentExprSpec) -> JudgmentExprSpec {
    let mut forced = items
        .iter()
        .map(|item| JudgmentExprSpec::Or {
            items: vec![item.clone(), always()],
        })
        .collect::<Vec<_>>();
    forced.push(inner);
    JudgmentExprSpec::And { items: forced }
}

/// `num` evaluated for its errors only: `a + 0 * b`.
fn force_numeric_pair(keep: ScalarExprSpec, also: ScalarExprSpec) -> ScalarExprSpec {
    ScalarExprSpec::Add {
        items: vec![
            keep,
            ScalarExprSpec::Mul {
                left: Box::new(dec_lit("0")),
                right: Box::new(also),
            },
        ],
    }
}

fn hh_num_input(index: u8) -> String {
    format!("x{}", index % HH_NUM_INPUTS)
}

fn hh_flag_input(index: u8) -> String {
    format!("f{}", index % HH_FLAG_INPUTS)
}

fn person_num_input(index: u8) -> String {
    format!("px{}", index % P_NUM_INPUTS)
}

const TEXT_INPUT: &str = "t0";
const PERSON_FLAG_INPUT: &str = "pf0";

/// The relation a `count`/`sum` reads: [`FILTERED`] when asked for and
/// declared, otherwise [`MEMBERS`].
fn aggregated_relation(filtered: bool, cx: &Cx<'_>) -> &'static str {
    if filtered && cx.filtered {
        FILTERED
    } else {
        MEMBERS
    }
}

/// The person value a `sum`, `min`/`max` or `only` reads: a person input, or
/// an earlier numeric person rule (the input when there is none).
fn lower_pval(value: &PValG, cx: &Cx<'_>) -> RelatedValueRefSpec {
    match value {
        PValG::Input(index) => RelatedValueRefSpec::Input {
            name: person_num_input(*index),
        },
        PValG::Rule(index) => match Cx::pick(cx.person, RuleTag::Num, *index) {
            Some(name) => RelatedValueRefSpec::Derived {
                name: name.to_string(),
            },
            None => RelatedValueRefSpec::Input {
                name: person_num_input(*index),
            },
        },
    }
}

fn lower_num(expr: &NumG, cx: &Cx<'_>) -> ScalarExprSpec {
    let integer_kinds = cx.profile.integer_kinds;
    match expr {
        NumG::Lit(index) => lit(num_literal(*index, integer_kinds)),
        NumG::Input(index) => input(&hh_num_input(*index)),
        NumG::InputOrElse(index, default) => ScalarExprSpec::InputOrElse {
            name: hh_num_input(*index),
            default: num_literal(*default, integer_kinds),
        },
        NumG::Rule(index) => match Cx::pick(cx.earlier, RuleTag::Num, *index) {
            Some(name) => derived(name),
            None => lit(num_literal(*index, integer_kinds)),
        },
        NumG::Count(filtered, predicate) => {
            let count = ScalarExprSpec::CountRelated {
                relation: aggregated_relation(*filtered, cx).to_string(),
                current_slot: 1,
                related_slot: 0,
                where_clause: predicate
                    .as_ref()
                    .map(|predicate| Box::new(lower_pbool(predicate, cx))),
            };
            if integer_kinds {
                count
            } else {
                ScalarExprSpec::Add { items: vec![count] }
            }
        }
        NumG::Sum(filtered, value, predicate) => ScalarExprSpec::SumRelated {
            relation: aggregated_relation(*filtered, cx).to_string(),
            current_slot: 1,
            related_slot: 0,
            value: lower_pval(value, cx),
            where_clause: predicate
                .as_ref()
                .map(|predicate| Box::new(lower_pbool(predicate, cx))),
        },
        NumG::Extreme(max, filtered, value, predicate, guarded) => {
            let relation = aggregated_relation(*filtered, cx).to_string();
            let where_clause = predicate
                .as_ref()
                .map(|predicate| Box::new(lower_pbool(predicate, cx)));
            let extreme = ScalarExprSpec::ExtremeRelated {
                extreme: if *max {
                    ExtremeSpec::Max
                } else {
                    ExtremeSpec::Min
                },
                relation: relation.clone(),
                current_slot: 1,
                related_slot: 0,
                value: lower_pval(value, cx),
                where_clause: where_clause.clone(),
            };
            if !*guarded {
                return extreme;
            }
            let count = ScalarExprSpec::CountRelated {
                relation,
                current_slot: 1,
                related_slot: 0,
                where_clause,
            };
            if_expr(
                cmp(count, ComparisonOpSpec::Gt, int_lit(0)),
                extreme,
                lit(num_literal(0, integer_kinds)),
            )
        }
        NumG::Only(filtered, value, predicate, guarded) => {
            let relation = aggregated_relation(*filtered, cx).to_string();
            let where_clause = predicate
                .as_ref()
                .map(|predicate| Box::new(lower_pbool(predicate, cx)));
            let only = ScalarExprSpec::SingleRelated {
                relation: relation.clone(),
                current_slot: 1,
                related_slot: 0,
                value: lower_pval(value, cx),
                where_clause: where_clause.clone(),
            };
            if !*guarded {
                return only;
            }
            let count = ScalarExprSpec::CountRelated {
                relation,
                current_slot: 1,
                related_slot: 0,
                where_clause,
            };
            if_expr(
                cmp(count, ComparisonOpSpec::Eq, int_lit(1)),
                only,
                lit(num_literal(0, integer_kinds)),
            )
        }
        NumG::Linked(value, predicate) => {
            let where_clause = predicate
                .as_ref()
                .map(|predicate| lower_linked_pred(predicate, cx));
            // Without an earlier numeric rule a sum is a count, so every value
            // the aggregate reads is a rule's.
            let value = value.and_then(|index| Cx::pick(cx.plain, RuleTag::Num, index));
            let count = |where_clause: Option<JudgmentExprSpec>| {
                let count = ScalarExprSpec::CountRelated {
                    relation: LINKED.to_string(),
                    current_slot: 0,
                    related_slot: 1,
                    where_clause: where_clause.map(Box::new),
                };
                if integer_kinds {
                    count
                } else {
                    ScalarExprSpec::Add { items: vec![count] }
                }
            };
            if cx.root_reads {
                // Every rule read once, for the aggregating household, and only
                // when it has a linked household to reach them.
                let zero = if value.is_some() {
                    dec_lit("0")
                } else {
                    lit(num_literal(0, integer_kinds))
                };
                let all = count(None);
                let total = match value {
                    Some(name) => ScalarExprSpec::Mul {
                        left: Box::new(all.clone()),
                        right: Box::new(derived(name)),
                    },
                    None => all.clone(),
                };
                let selected = match where_clause {
                    Some(predicate) => if_expr(predicate, total, zero.clone()),
                    None => total,
                };
                return if_expr(cmp(all, ComparisonOpSpec::Eq, zero.clone()), zero, selected);
            }
            match value {
                Some(name) => ScalarExprSpec::SumRelated {
                    relation: LINKED.to_string(),
                    current_slot: 0,
                    related_slot: 1,
                    value: RelatedValueRefSpec::Derived {
                        name: name.to_string(),
                    },
                    where_clause: where_clause.map(Box::new),
                },
                None => count(where_clause),
            }
        }
        NumG::Param(integer_table, index) => ScalarExprSpec::ParameterLookup {
            parameter: if *integer_table && integer_kinds {
                INT_TABLE
            } else {
                DEC_TABLE
            }
            .to_string(),
            index: Box::new(lower_num(index, cx)),
        },
        NumG::Add(items) => ScalarExprSpec::Add {
            items: items.iter().map(|item| lower_num(item, cx)).collect(),
        },
        NumG::Sub(a, b) => ScalarExprSpec::Sub {
            left: Box::new(lower_num(a, cx)),
            right: Box::new(lower_num(b, cx)),
        },
        NumG::Mul(a, b) => ScalarExprSpec::Mul {
            left: Box::new(lower_num(a, cx)),
            right: Box::new(lower_num(b, cx)),
        },
        NumG::Div(a, b) => div(lower_num(a, cx), lower_num(b, cx)),
        NumG::Max(items) => ScalarExprSpec::Max {
            items: items.iter().map(|item| lower_num(item, cx)).collect(),
        },
        NumG::Min(items) => ScalarExprSpec::Min {
            items: items.iter().map(|item| lower_num(item, cx)).collect(),
        },
        NumG::Ceil(value) => ScalarExprSpec::Ceil {
            value: Box::new(lower_num(value, cx)),
        },
        NumG::Floor(value) => ScalarExprSpec::Floor {
            value: Box::new(lower_num(value, cx)),
        },
        NumG::If(condition, a, b) => {
            let condition = lower_bool(condition, cx);
            let a = lower_num(a, cx);
            let b = lower_num(b, cx);
            if cx.force {
                if_expr(
                    condition,
                    force_numeric_pair(a.clone(), b.clone()),
                    force_numeric_pair(b, a),
                )
            } else {
                if_expr(condition, a, b)
            }
        }
        NumG::Match(subject, arms, default) => match_chain(
            lower_num(subject, cx),
            arms.iter()
                .map(|(pattern, value)| {
                    (
                        lit(num_literal(*pattern, integer_kinds)),
                        lower_num(value, cx),
                    )
                })
                .collect(),
            default.as_ref().map(|default| lower_num(default, cx)),
            cx.force,
        ),
    }
}

fn flag_is(flag: u8, value: bool) -> JudgmentExprSpec {
    cmp(
        input(&hh_flag_input(flag)),
        ComparisonOpSpec::Eq,
        bool_lit(value),
    )
}

fn text_op(eq: bool) -> ComparisonOpSpec {
    if eq {
        ComparisonOpSpec::Eq
    } else {
        ComparisonOpSpec::Ne
    }
}

fn lower_bool(expr: &BoolG, cx: &Cx<'_>) -> JudgmentExprSpec {
    match expr {
        BoolG::Flag(flag, value) => flag_is(*flag, *value),
        BoolG::Cmp(a, op, b) => cmp(lower_num(a, cx), *op, lower_num(b, cx)),
        BoolG::Text(text, eq) => cmp(
            input(TEXT_INPUT),
            text_op(*eq),
            text_lit(TEXT_VALUES[*text as usize % TEXT_VALUES.len()]),
        ),
        BoolG::Rule(index) => match Cx::pick(cx.earlier, RuleTag::Judg, *index) {
            Some(name) => JudgmentExprSpec::Derived {
                name: name.to_string(),
            },
            None => flag_is(*index, true),
        },
        BoolG::BoolRule(index, value) => match Cx::pick(cx.earlier, RuleTag::Bool, *index) {
            Some(name) => cmp(derived(name), ComparisonOpSpec::Eq, bool_lit(*value)),
            None => flag_is(*index, *value),
        },
        BoolG::TextRule(index, text, eq) => {
            let text = text_lit(TEXT_VALUES[*text as usize % TEXT_VALUES.len()]);
            match Cx::pick(cx.earlier, RuleTag::Text, *index) {
                Some(name) => cmp(derived(name), text_op(*eq), text),
                None => cmp(input(TEXT_INPUT), text_op(*eq), text),
            }
        }
        BoolG::IllTyped(flag, op) => cmp(input(&hh_flag_input(*flag)), *op, bool_lit(true)),
        BoolG::And(items) => {
            let items = items
                .iter()
                .map(|item| lower_bool(item, cx))
                .collect::<Vec<_>>();
            if cx.force {
                force_all(
                    &items,
                    JudgmentExprSpec::And {
                        items: items.clone(),
                    },
                )
            } else {
                JudgmentExprSpec::And { items }
            }
        }
        BoolG::Or(items) => {
            let items = items
                .iter()
                .map(|item| lower_bool(item, cx))
                .collect::<Vec<_>>();
            if cx.force {
                force_all(
                    &items,
                    JudgmentExprSpec::Or {
                        items: items.clone(),
                    },
                )
            } else {
                JudgmentExprSpec::Or { items }
            }
        }
        BoolG::Not(item) => JudgmentExprSpec::Not {
            item: Box::new(lower_bool(item, cx)),
        },
    }
}

/// A [`LINKED`] `where` clause. Without an earlier rule of the right kind a
/// leaf is a literal comparison, which reads nothing.
fn lower_linked_pred(expr: &LinkedPredG, cx: &Cx<'_>) -> JudgmentExprSpec {
    let integer_kinds = cx.profile.integer_kinds;
    let items = |items: &[LinkedPredG]| {
        items
            .iter()
            .map(|item| lower_linked_pred(item, cx))
            .collect::<Vec<_>>()
    };
    match expr {
        // Each leaf falls back to a rule of the other kind, and to a literal
        // comparison only when no plain rule precedes it.
        LinkedPredG::Rule(index) => match (
            Cx::pick(cx.plain, RuleTag::Judg, *index),
            Cx::pick(cx.plain, RuleTag::Num, *index),
        ) {
            (Some(name), _) => JudgmentExprSpec::Derived {
                name: name.to_string(),
            },
            (None, Some(name)) => cmp(
                derived(name),
                ComparisonOpSpec::Ne,
                lit(num_literal(0, integer_kinds)),
            ),
            (None, None) => always(),
        },
        LinkedPredG::NumRule(index, op, literal) => match (
            Cx::pick(cx.plain, RuleTag::Num, *index),
            Cx::pick(cx.plain, RuleTag::Judg, *index),
        ) {
            (Some(name), _) => cmp(
                derived(name),
                *op,
                lit(num_literal(*literal, integer_kinds)),
            ),
            (None, Some(name)) => JudgmentExprSpec::Derived {
                name: name.to_string(),
            },
            (None, None) => cmp(
                lit(num_literal(*index, integer_kinds)),
                *op,
                lit(num_literal(*literal, integer_kinds)),
            ),
        },
        LinkedPredG::And(inner) => {
            let items = items(inner);
            if cx.force {
                force_all(
                    &items,
                    JudgmentExprSpec::And {
                        items: items.clone(),
                    },
                )
            } else {
                JudgmentExprSpec::And { items }
            }
        }
        LinkedPredG::Or(inner) => {
            let items = items(inner);
            if cx.force {
                force_all(
                    &items,
                    JudgmentExprSpec::Or {
                        items: items.clone(),
                    },
                )
            } else {
                JudgmentExprSpec::Or { items }
            }
        }
        LinkedPredG::Not(item) => JudgmentExprSpec::Not {
            item: Box::new(lower_linked_pred(item, cx)),
        },
    }
}

fn lower_bool_value(expr: &BoolValG, cx: &Cx<'_>) -> ScalarExprSpec {
    match expr {
        BoolValG::Lit(value) => bool_lit(*value),
        BoolValG::Flag(flag) => input(&hh_flag_input(*flag)),
        BoolValG::Rule(index) => match Cx::pick(cx.earlier, RuleTag::Bool, *index) {
            Some(name) => derived(name),
            None => bool_lit(index % 2 == 0),
        },
        BoolValG::If(condition, a, b) => {
            let condition = lower_bool(condition, cx);
            let a = lower_bool_value(a, cx);
            let b = lower_bool_value(b, cx);
            let condition = if cx.force {
                force_all(
                    &[
                        cmp(a.clone(), ComparisonOpSpec::Eq, bool_lit(true)),
                        cmp(b.clone(), ComparisonOpSpec::Eq, bool_lit(true)),
                    ],
                    condition,
                )
            } else {
                condition
            };
            if_expr(condition, a, b)
        }
    }
}

fn lower_text_value(expr: &TextValG, cx: &Cx<'_>) -> ScalarExprSpec {
    match expr {
        TextValG::Lit(index) => text_lit(TEXT_VALUES[*index as usize % TEXT_VALUES.len()]),
        TextValG::Input => input(TEXT_INPUT),
        TextValG::Rule(index) => match Cx::pick(cx.earlier, RuleTag::Text, *index) {
            Some(name) => derived(name),
            None => text_lit(TEXT_VALUES[*index as usize % TEXT_VALUES.len()]),
        },
        TextValG::If(condition, a, b) => {
            let condition = lower_bool(condition, cx);
            let a = lower_text_value(a, cx);
            let b = lower_text_value(b, cx);
            let condition = if cx.force {
                force_all(
                    &[
                        cmp(a.clone(), ComparisonOpSpec::Eq, text_lit("a")),
                        cmp(b.clone(), ComparisonOpSpec::Eq, text_lit("a")),
                    ],
                    condition,
                )
            } else {
                condition
            };
            if_expr(condition, a, b)
        }
    }
}

fn lower_pnum(expr: &PNumG, cx: &Cx<'_>) -> ScalarExprSpec {
    let integer_kinds = cx.profile.integer_kinds;
    match expr {
        PNumG::Lit(index) => lit(num_literal(*index, integer_kinds)),
        PNumG::Input(index) => input(&person_num_input(*index)),
        PNumG::InputOrElse(index, default) => ScalarExprSpec::InputOrElse {
            name: person_num_input(*index),
            default: num_literal(*default, integer_kinds),
        },
        PNumG::Rule(index) => match Cx::pick(cx.person, RuleTag::Num, *index) {
            Some(name) => derived(name),
            None => lit(num_literal(*index, integer_kinds)),
        },
        PNumG::Add(items) => ScalarExprSpec::Add {
            items: items.iter().map(|item| lower_pnum(item, cx)).collect(),
        },
        PNumG::Sub(a, b) => ScalarExprSpec::Sub {
            left: Box::new(lower_pnum(a, cx)),
            right: Box::new(lower_pnum(b, cx)),
        },
        PNumG::Mul(a, b) => ScalarExprSpec::Mul {
            left: Box::new(lower_pnum(a, cx)),
            right: Box::new(lower_pnum(b, cx)),
        },
        PNumG::Div(a, b) => div(lower_pnum(a, cx), lower_pnum(b, cx)),
        PNumG::Max(items) => ScalarExprSpec::Max {
            items: items.iter().map(|item| lower_pnum(item, cx)).collect(),
        },
        PNumG::If(condition, a, b) => {
            let condition = lower_pbool(condition, cx);
            let a = lower_pnum(a, cx);
            let b = lower_pnum(b, cx);
            if cx.force {
                if_expr(
                    condition,
                    force_numeric_pair(a.clone(), b.clone()),
                    force_numeric_pair(b, a),
                )
            } else {
                if_expr(condition, a, b)
            }
        }
        PNumG::Match(subject, arms, default) => match_chain(
            lower_pnum(subject, cx),
            arms.iter()
                .map(|(pattern, value)| {
                    (
                        lit(num_literal(*pattern, integer_kinds)),
                        lower_pnum(value, cx),
                    )
                })
                .collect(),
            default.as_ref().map(|default| lower_pnum(default, cx)),
            cx.force,
        ),
    }
}

fn lower_pbool(expr: &PBoolG, cx: &Cx<'_>) -> JudgmentExprSpec {
    match expr {
        PBoolG::Flag(value) => cmp(
            input(PERSON_FLAG_INPUT),
            ComparisonOpSpec::Eq,
            bool_lit(*value),
        ),
        PBoolG::Cmp(a, op, b) => cmp(lower_pnum(a, cx), *op, lower_pnum(b, cx)),
        PBoolG::Rule(index) => match Cx::pick(cx.person, RuleTag::Judg, *index) {
            Some(name) => JudgmentExprSpec::Derived {
                name: name.to_string(),
            },
            None => cmp(
                input(PERSON_FLAG_INPUT),
                ComparisonOpSpec::Eq,
                bool_lit(true),
            ),
        },
        PBoolG::And(items) => {
            let items = items
                .iter()
                .map(|item| lower_pbool(item, cx))
                .collect::<Vec<_>>();
            if cx.force {
                force_all(
                    &items,
                    JudgmentExprSpec::And {
                        items: items.clone(),
                    },
                )
            } else {
                JudgmentExprSpec::And { items }
            }
        }
        PBoolG::Or(items) => {
            let items = items
                .iter()
                .map(|item| lower_pbool(item, cx))
                .collect::<Vec<_>>();
            if cx.force {
                force_all(
                    &items,
                    JudgmentExprSpec::Or {
                        items: items.clone(),
                    },
                )
            } else {
                JudgmentExprSpec::Or { items }
            }
        }
        PBoolG::Not(item) => JudgmentExprSpec::Not {
            item: Box::new(lower_pbool(item, cx)),
        },
        // Inside FILTERED's predicate a membership test of FILTERED itself
        // would be a relation cycle, which both modes reject before
        // evaluating; test a base relation there instead.
        PBoolG::RelationMember(selector) => JudgmentExprSpec::RelationMember {
            relation: match (selector % 2 == 1, cx.in_relation_predicate) {
                (true, true) => HEADS,
                (true, false) if cx.filtered => FILTERED,
                _ => MEMBERS,
            }
            .to_string(),
            current_slot: 1,
            related_slot: 0,
        },
    }
}

fn derived_spec(
    name: &str,
    entity: &str,
    dtype: DTypeSpec,
    semantics: DerivedSemanticsSpec,
) -> DerivedSpec {
    DerivedSpec {
        id: None,
        name: name.to_string(),
        entity: entity.to_string(),
        dtype,
        unit: None,
        period: None,
        rounding: None,
        source: None,
        source_url: None,
        corpus_citation_path: None,
        semantics,
        versions: Vec::new(),
    }
}

fn with_rounding(mut spec: DerivedSpec, rounding: Option<RoundingModeSpec>) -> DerivedSpec {
    if let Some(mode) = rounding {
        spec.unit = Some(CURRENCY.to_string());
        spec.rounding = Some(mode);
        spec.dtype = DTypeSpec::Decimal;
        // Explain leaves integer values unchanged under output rounding. Keep
        // rounded formulas decimal-valued so this exercises value rounding
        // without introducing a separate dense integer-kind divergence.
        if let DerivedSemanticsSpec::Scalar { expr } = spec.semantics {
            spec.semantics = DerivedSemanticsSpec::Scalar {
                expr: ScalarExprSpec::Add {
                    items: vec![
                        expr,
                        lit(ScalarValueSpec::Decimal {
                            value: "0".to_string(),
                        }),
                    ],
                },
            };
        }
    }
    spec
}

fn parameter_tables() -> Vec<IndexedParameterSpec> {
    let table = |name: &str, values: Vec<(i64, ScalarValueSpec)>| IndexedParameterSpec {
        id: None,
        name: name.to_string(),
        unit: None,
        indexed_by: Some("bracket".to_string()),
        source: None,
        source_url: None,
        corpus_citation_path: None,
        versions: vec![ParameterVersionSpec {
            effective_from: date(2020, 1, 1),
            effective_to: None,
            values: values.into_iter().collect(),
        }],
    };
    let int = |value: i64| ScalarValueSpec::Integer { value };
    let dec = |value: &str| ScalarValueSpec::Decimal {
        value: value.to_string(),
    };
    vec![
        // Keys 3, 5+ and negatives are missing.
        table(
            INT_TABLE,
            vec![(0, int(10)), (1, int(20)), (2, int(35)), (4, int(50))],
        ),
        // Key 2 holds a zero (a divisor hazard); keys 4+ and negatives are missing.
        table(
            DEC_TABLE,
            vec![
                (0, dec("0.5")),
                (1, dec("1.25")),
                (2, dec("0")),
                (3, dec("7.5")),
            ],
        ),
    ]
}

fn members_relation() -> RelationSpec {
    RelationSpec {
        name: MEMBERS.to_string(),
        arity: 2,
        slot_entities: vec![PERSON.to_string(), HOUSEHOLD.to_string()],
        derivation: None,
    }
}

struct LoweredProgram {
    program: ProgramSpec,
    rules: Vec<(String, RuleTag)>,
    person_rules: Vec<(String, RuleTag)>,
}

fn lower_program(program: &ProgramG, profile: Profile, force: bool) -> LoweredProgram {
    lower_program_reading(program, profile, force, false)
}

fn lower_program_reading(
    program: &ProgramG,
    profile: Profile,
    force: bool,
    root_reads: bool,
) -> LoweredProgram {
    let filter = program.filter.as_ref().filter(|_| profile.derived_relation);
    let filtered = filter.is_some();
    let mut person_rules: Vec<(String, RuleTag)> = Vec::new();
    let mut derived_specs = Vec::new();
    for (index, rule) in program.person_rules.iter().enumerate() {
        let name = format!("pr{index}");
        let cx = Cx {
            profile,
            earlier: &[],
            person: &person_rules,
            plain: &[],
            force,
            filtered,
            root_reads,
            in_relation_predicate: false,
        };
        let (tag, spec) = match rule {
            PersonRuleG::Num { expr, rounding } => (
                RuleTag::Num,
                with_rounding(
                    derived_spec(
                        &name,
                        PERSON,
                        DTypeSpec::Decimal,
                        DerivedSemanticsSpec::Scalar {
                            expr: lower_pnum(expr, &cx),
                        },
                    ),
                    *rounding,
                ),
            ),
            PersonRuleG::Judg(expr) => (
                RuleTag::Judg,
                derived_spec(
                    &name,
                    PERSON,
                    DTypeSpec::Judgment,
                    DerivedSemanticsSpec::Judgment {
                        expr: lower_pbool(expr, &cx),
                    },
                ),
            ),
        };
        derived_specs.push(spec);
        person_rules.push((name, tag));
    }

    let mut rules: Vec<(String, RuleTag)> = Vec::new();
    let mut plain: Vec<(String, RuleTag)> = Vec::new();
    let named = program
        .plain_rules
        .iter()
        .enumerate()
        .map(|(index, rule)| (format!("q{index}"), rule))
        .chain(
            program
                .rules
                .iter()
                .enumerate()
                .map(|(index, rule)| (format!("r{index}"), rule)),
        );
    for (name, rule) in named {
        let cx = Cx {
            profile,
            earlier: &rules,
            person: &person_rules,
            plain: &plain,
            force,
            filtered,
            root_reads,
            in_relation_predicate: false,
        };
        let (tag, spec) = match rule {
            RuleG::Num {
                expr,
                integer_dtype,
                rounding,
            } => (
                RuleTag::Num,
                with_rounding(
                    derived_spec(
                        &name,
                        HOUSEHOLD,
                        if *integer_dtype && profile.integer_kinds {
                            DTypeSpec::Integer
                        } else {
                            DTypeSpec::Decimal
                        },
                        DerivedSemanticsSpec::Scalar {
                            expr: lower_num(expr, &cx),
                        },
                    ),
                    *rounding,
                ),
            ),
            RuleG::Judg(expr) => (
                RuleTag::Judg,
                derived_spec(
                    &name,
                    HOUSEHOLD,
                    DTypeSpec::Judgment,
                    DerivedSemanticsSpec::Judgment {
                        expr: lower_bool(expr, &cx),
                    },
                ),
            ),
            RuleG::Bool(expr) => (
                RuleTag::Bool,
                derived_spec(
                    &name,
                    HOUSEHOLD,
                    DTypeSpec::Bool,
                    DerivedSemanticsSpec::Scalar {
                        expr: lower_bool_value(expr, &cx),
                    },
                ),
            ),
            RuleG::Text(expr) => (
                RuleTag::Text,
                derived_spec(
                    &name,
                    HOUSEHOLD,
                    DTypeSpec::Text,
                    DerivedSemanticsSpec::Scalar {
                        expr: lower_text_value(expr, &cx),
                    },
                ),
            ),
        };
        let mut aggregates = false;
        walk_semantics(&spec.semantics, &mut |reference| match reference {
            Ref::Aggregate => aggregates = true,
            Ref::Derived(name) if !plain.iter().any(|(plain, _)| plain == name) => {
                aggregates = true
            }
            _ => {}
        });
        if !aggregates {
            plain.push((name.clone(), tag));
        }
        derived_specs.push(spec);
        rules.push((name, tag));
    }

    let mut relations = vec![members_relation()];
    if profile.linked_relation {
        relations.push(RelationSpec {
            name: LINKED.to_string(),
            arity: 2,
            slot_entities: vec![HOUSEHOLD.to_string(), HOUSEHOLD.to_string()],
            derivation: None,
        });
    }
    if filtered {
        relations.push(RelationSpec {
            name: HEADS.to_string(),
            ..members_relation()
        });
    }
    if let Some(filter) = filter {
        // The predicate routes a person rule to the related member and may
        // test membership of the source relation, both of which need the
        // relation context explain supplies only here.
        let cx = Cx {
            profile,
            earlier: &[],
            person: &person_rules,
            plain: &[],
            force,
            filtered,
            root_reads,
            in_relation_predicate: true,
        };
        relations.push(RelationSpec {
            name: FILTERED.to_string(),
            arity: 2,
            slot_entities: vec![PERSON.to_string(), HOUSEHOLD.to_string()],
            derivation: Some(RelationDerivationSpec {
                source_relation: Some(MEMBERS.to_string()),
                source_path: None,
                current_slot: 1,
                related_slot: 0,
                entity: None,
                member_relation: None,
                slot_entities: vec![PERSON.to_string(), HOUSEHOLD.to_string()],
                predicate: lower_pbool(filter, &cx),
            }),
        });
    }
    let mut spec = ProgramSpec {
        units: if derived_specs.iter().any(|rule| rule.rounding.is_some()) {
            vec![UnitSpec {
                name: CURRENCY.to_string(),
                kind: UnitKindSpec::Currency { minor_units: 0 },
            }]
        } else {
            Vec::new()
        },
        relations,
        derived: derived_specs,
        ..ProgramSpec::default()
    };
    let used_parameters = referenced_parameters(&spec);
    spec.parameters = parameter_tables()
        .into_iter()
        .filter(|table| used_parameters.contains(&table.name))
        .collect();
    LoweredProgram {
        program: spec,
        rules,
        person_rules,
    }
}

// ---------------------------------------------------------------------------
// Static walks over lowered programs
// ---------------------------------------------------------------------------

fn walk_scalar(expr: &ScalarExprSpec, visit: &mut dyn FnMut(Ref<'_>)) {
    match expr {
        ScalarExprSpec::OnlyRelated { value, .. } => match value {
            RelatedValueRefSpec::Input { name } => visit(Ref::Input(name)),
            RelatedValueRefSpec::Derived { name } => visit(Ref::Derived(name)),
        },
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::PeriodStart
        | ScalarExprSpec::PeriodEnd => {}
        ScalarExprSpec::InputForYear { input, .. } => visit(Ref::Input(input)),
        ScalarExprSpec::Input { name } | ScalarExprSpec::InputOrElse { name, .. } => {
            visit(Ref::Input(name))
        }
        ScalarExprSpec::Derived { name } => visit(Ref::Derived(name)),
        ScalarExprSpec::RoleInput { name, .. } => visit(Ref::Input(name)),
        ScalarExprSpec::RoleDerived { name, .. } => visit(Ref::Derived(name)),
        ScalarExprSpec::ParameterLookup { parameter, index } => {
            visit(Ref::Parameter(parameter));
            walk_scalar(index, visit);
        }
        ScalarExprSpec::IntervalTable { input, .. } => walk_scalar(input, visit),
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => {
            for item in items {
                walk_scalar(item, visit);
            }
        }
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right } => {
            walk_scalar(left, visit);
            walk_scalar(right, visit);
        }
        ScalarExprSpec::Ceil { value }
        | ScalarExprSpec::Floor { value }
        | ScalarExprSpec::CalendarYearsToMonths { years: value } => walk_scalar(value, visit),
        ScalarExprSpec::Match {
            subject,
            arms,
            default,
        } => {
            walk_scalar(subject, visit);
            for arm in arms {
                walk_scalar(&arm.pattern, visit);
                walk_scalar(&arm.value, visit);
            }
            if let Some(default) = default {
                walk_scalar(default, visit);
            }
        }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            walk_scalar(subject, visit);
            for pattern in patterns {
                walk_scalar(pattern, visit);
            }
        }
        ScalarExprSpec::DateAddDays { date, days: other }
        | ScalarExprSpec::DateAddMonths {
            date,
            months: other,
        }
        | ScalarExprSpec::DateAddYears { date, years: other } => {
            walk_scalar(date, visit);
            walk_scalar(other, visit);
        }
        ScalarExprSpec::DaysBetween { from, to } => {
            walk_scalar(from, visit);
            walk_scalar(to, visit);
        }
        ScalarExprSpec::CountRelated { where_clause, .. } => {
            visit(Ref::Aggregate);
            if let Some(predicate) = where_clause {
                walk_judgment(predicate, visit);
            }
        }
        ScalarExprSpec::SumRelated {
            value,
            where_clause,
            ..
        }
        | ScalarExprSpec::ExtremeRelated {
            value,
            where_clause,
            ..
        }
        | ScalarExprSpec::SingleRelated {
            value,
            where_clause,
            ..
        } => {
            visit(Ref::Aggregate);
            match value {
                RelatedValueRefSpec::Input { name } => visit(Ref::Input(name)),
                RelatedValueRefSpec::Derived { name } => visit(Ref::Derived(name)),
            }
            if let Some(predicate) = where_clause {
                walk_judgment(predicate, visit);
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            walk_judgment(condition, visit);
            walk_scalar(then_expr, visit);
            walk_scalar(else_expr, visit);
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            walk_scalar(value, visit);
            if let Some(n) = n {
                walk_scalar(n, visit);
            }
        }
    }
}

fn walk_judgment(expr: &JudgmentExprSpec, visit: &mut dyn FnMut(Ref<'_>)) {
    match expr {
        JudgmentExprSpec::Comparison { left, right, .. } => {
            walk_scalar(left, visit);
            walk_scalar(right, visit);
        }
        JudgmentExprSpec::Derived { name } | JudgmentExprSpec::RoleDerived { name, .. } => {
            visit(Ref::Derived(name))
        }
        JudgmentExprSpec::RelationMember { .. } => {}
        // This walk collects scalar inputs, rules, parameters and
        // aggregations. An atom names only a relation and bound ids.
        JudgmentExprSpec::RelationAtom { .. } => {}
        // Comparing bound ids reads no input or rule.
        JudgmentExprSpec::SameEntity { .. } => {}
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            for item in items {
                walk_judgment(item, visit);
            }
        }
        JudgmentExprSpec::Not { item } | JudgmentExprSpec::Exists { body: item, .. } => {
            walk_judgment(item, visit)
        }
    }
}

enum Ref<'a> {
    Input(&'a str),
    Derived(&'a str),
    Parameter(&'a str),
    /// A `count` or `sum`.
    Aggregate,
}

fn walk_semantics(semantics: &DerivedSemanticsSpec, visit: &mut dyn FnMut(Ref<'_>)) {
    match semantics {
        DerivedSemanticsSpec::Scalar { expr } => walk_scalar(expr, visit),
        DerivedSemanticsSpec::Judgment { expr } => walk_judgment(expr, visit),
    }
}

fn rule_inputs(rule: &DerivedSpec) -> BTreeSet<String> {
    let mut inputs = BTreeSet::new();
    walk_semantics(&rule.semantics, &mut |reference| {
        if let Ref::Input(name) = reference {
            inputs.insert(name.to_string());
        }
    });
    inputs
}

/// The inputs the program's derived relations' predicates read.
fn relation_predicate_inputs(program: &ProgramSpec) -> BTreeSet<String> {
    let mut inputs = BTreeSet::new();
    for derivation in program
        .relations
        .iter()
        .filter_map(|relation| relation.derivation.as_ref())
    {
        walk_judgment(&derivation.predicate, &mut |reference| {
            if let Ref::Input(name) = reference {
                inputs.insert(name.to_string());
            }
        });
    }
    inputs
}

/// The inputs a program reads: its rules' and its derived relations'
/// predicates'.
fn referenced_inputs(program: &ProgramSpec) -> BTreeSet<String> {
    let mut inputs = relation_predicate_inputs(program);
    inputs.extend(program.derived.iter().flat_map(rule_inputs));
    inputs
}

/// The program with every `relation_member` in [`FILTERED`]'s predicate
/// replaced by a judgment that always holds (`holds`) or never does, or `None`
/// when that predicate tests no membership. Explain disagreeing between the
/// original and either replacement shows a membership test was evaluated, in
/// the one place explain can evaluate one, and its outcome decided an answer.
fn with_membership_tests_fixed(program: &ProgramSpec, holds: bool) -> Option<ProgramSpec> {
    fn replace(
        value: &mut serde_json::Value,
        replacement: &serde_json::Value,
        replaced: &mut bool,
    ) {
        if value["kind"] == "relation_member" {
            *value = replacement.clone();
            *replaced = true;
            return;
        }
        match value {
            serde_json::Value::Object(object) => object
                .values_mut()
                .for_each(|value| replace(value, replacement, replaced)),
            serde_json::Value::Array(items) => items
                .iter_mut()
                .for_each(|value| replace(value, replacement, replaced)),
            _ => {}
        }
    }
    let mut json = serde_json::to_value(program).expect("program serialises");
    let fixed = if holds {
        always()
    } else {
        cmp(int_lit(0), ComparisonOpSpec::Eq, int_lit(1))
    };
    let replacement = serde_json::to_value(fixed).expect("judgment serialises");
    let mut replaced = false;
    for relation in json["relations"].as_array_mut()? {
        if relation["name"] == FILTERED {
            replace(
                &mut relation["derivation"]["predicate"],
                &replacement,
                &mut replaced,
            );
        }
    }
    replaced.then(|| serde_json::from_value(json).expect("program deserialises"))
}

/// Some scalar output's value kind differs from its rule's declared numeric
/// dtype (an integer under `decimal`, or a decimal under `integer`); explain
/// reports the value its expression computed, never a converted one.
fn crosses_numeric_kinds(results: &[serde_json::Value]) -> bool {
    results.iter().any(|result| {
        result["outputs"].as_object().is_some_and(|outputs| {
            outputs.values().any(|output| {
                matches!(
                    (output["dtype"].as_str(), output["value"]["kind"].as_str()),
                    (Some("decimal"), Some("integer")) | (Some("integer"), Some("decimal"))
                )
            })
        })
    })
}

fn referenced_parameters(program: &ProgramSpec) -> BTreeSet<String> {
    let mut parameters = BTreeSet::new();
    for rule in &program.derived {
        walk_semantics(&rule.semantics, &mut |reference| {
            if let Ref::Parameter(name) = reference {
                parameters.insert(name.to_string());
            }
        });
    }
    parameters
}

// ---------------------------------------------------------------------------
// Datasets and queries
// ---------------------------------------------------------------------------

fn household_id(row: usize) -> String {
    format!("h{row}")
}

fn person_id(row: usize, member: usize) -> String {
    format!("p{row}_{member}")
}

fn num_value(value: u8, integer: bool) -> ScalarValueSpec {
    if integer {
        ScalarValueSpec::Integer {
            value: INT_VALUES[value as usize % INT_VALUES.len()],
        }
    } else {
        ScalarValueSpec::Decimal {
            value: DEC_VALUES[value as usize % DEC_VALUES.len()].to_string(),
        }
    }
}

fn record(name: &str, entity: &str, entity_id: &str, value: ScalarValueSpec) -> InputRecordSpec {
    InputRecordSpec {
        name: name.to_string(),
        entity: entity.to_string(),
        entity_id: entity_id.to_string(),
        interval: period_interval(),
        value,
    }
}

/// One household or person input slot with its per-entity values.
struct Slot {
    name: String,
    entity: &'static str,
    /// `(entity id, value, present per row, present as a column)`
    cells: Vec<(String, ScalarValueSpec, bool)>,
    column_present: bool,
}

fn input_slots(case: &CaseG, profile: Profile) -> Vec<Slot> {
    let integer_kinds = profile.integer_kinds;
    let mut slots = Vec::new();
    for index in 0..HH_NUM_INPUTS {
        let integer = integer_kinds && case.program.integer_inputs[index as usize];
        slots.push(Slot {
            name: hh_num_input(index),
            entity: HOUSEHOLD,
            cells: case
                .rows
                .iter()
                .enumerate()
                .map(|(row, data)| {
                    (
                        household_id(row),
                        num_value(data.nums[index as usize], integer),
                        data.num_present[index as usize],
                    )
                })
                .collect(),
            column_present: case.columns.nums[index as usize],
        });
    }
    for index in 0..HH_FLAG_INPUTS {
        slots.push(Slot {
            name: hh_flag_input(index),
            entity: HOUSEHOLD,
            cells: case
                .rows
                .iter()
                .enumerate()
                .map(|(row, data)| {
                    (
                        household_id(row),
                        ScalarValueSpec::Bool {
                            value: data.flags[index as usize],
                        },
                        data.flag_present[index as usize],
                    )
                })
                .collect(),
            column_present: case.columns.flags[index as usize],
        });
    }
    slots.push(Slot {
        name: TEXT_INPUT.to_string(),
        entity: HOUSEHOLD,
        cells: case
            .rows
            .iter()
            .enumerate()
            .map(|(row, data)| {
                (
                    household_id(row),
                    ScalarValueSpec::Text {
                        value: TEXT_VALUES[data.text as usize % TEXT_VALUES.len()].to_string(),
                    },
                    data.text_present,
                )
            })
            .collect(),
        column_present: case.columns.text,
    });
    // Person slots: px0 has integer kind in kind-exercising profiles.
    for index in 0..P_NUM_INPUTS {
        let integer = integer_kinds && index == 0;
        slots.push(Slot {
            name: person_num_input(index),
            entity: PERSON,
            cells: case
                .rows
                .iter()
                .enumerate()
                .flat_map(|(row, data)| {
                    data.members
                        .iter()
                        .enumerate()
                        .map(move |(member, person)| {
                            (
                                person_id(row, member),
                                num_value(person.nums[index as usize], integer),
                                person.num_present[index as usize],
                            )
                        })
                })
                .collect(),
            column_present: case.columns.person_nums[index as usize],
        });
    }
    slots.push(Slot {
        name: PERSON_FLAG_INPUT.to_string(),
        entity: PERSON,
        cells: case
            .rows
            .iter()
            .enumerate()
            .flat_map(|(row, data)| {
                data.members
                    .iter()
                    .enumerate()
                    .map(move |(member, person)| {
                        (
                            person_id(row, member),
                            ScalarValueSpec::Bool { value: person.flag },
                            person.flag_present,
                        )
                    })
            })
            .collect(),
        column_present: case.columns.person_flag,
    });
    slots
}

fn slot_present(slot: &Slot, row_present: bool, profile: Profile) -> bool {
    if profile.row_missing_inputs {
        row_present
    } else {
        slot.column_present
    }
}

fn lower_dataset(case: &CaseG, profile: Profile, referenced: &BTreeSet<String>) -> DatasetSpec {
    let mut inputs = Vec::new();
    for slot in input_slots(case, profile) {
        if !referenced.contains(&slot.name) {
            continue;
        }
        for (entity_id, value, row_present) in &slot.cells {
            if slot_present(&slot, *row_present, profile) {
                inputs.push(record(&slot.name, slot.entity, entity_id, value.clone()));
            }
        }
    }
    // A program with FILTERED also declares HEADS: each first member.
    let heads = case.program.filter.is_some() && profile.derived_relation;
    let relations = case
        .rows
        .iter()
        .enumerate()
        .flat_map(|(row, data)| {
            (0..data.members.len()).flat_map(move |member| {
                let tuple = vec![person_id(row, member), household_id(row)];
                let head = (heads && member == 0).then(|| RelationRecordSpec {
                    name: HEADS.to_string(),
                    tuple: tuple.clone(),
                    interval: period_interval(),
                });
                std::iter::once(RelationRecordSpec {
                    name: MEMBERS.to_string(),
                    tuple,
                    interval: period_interval(),
                })
                .chain(head)
            })
        })
        .chain(
            linked_targets(case, profile)
                .into_iter()
                .enumerate()
                .flat_map(|(row, targets)| {
                    targets.into_iter().map(move |target| RelationRecordSpec {
                        name: LINKED.to_string(),
                        tuple: vec![household_id(row), household_id(target)],
                        interval: period_interval(),
                    })
                }),
        )
        .collect();
    DatasetSpec { inputs, relations }
}

/// Each row's [`LINKED`] targets, as batch rows, when the profile has them:
/// distinct and in id order, as explain resolves related ids. A dense batch is
/// positional, so a repeated tuple would be a second related row there.
fn linked_targets(case: &CaseG, profile: Profile) -> Vec<Vec<usize>> {
    case.rows
        .iter()
        .map(|row| {
            if !profile.linked_relation {
                return Vec::new();
            }
            row.links
                .iter()
                .map(|link| *link as usize % case.rows.len())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        })
        .collect()
}

fn resolve_outputs(indices: &[u8], names: &[String]) -> Vec<String> {
    let mut outputs = Vec::new();
    for index in indices {
        let name = &names[*index as usize % names.len()];
        if !outputs.contains(name) {
            outputs.push(name.clone());
        }
    }
    outputs
}

fn lower_queries(case: &CaseG, profile: Profile, lowered: &LoweredProgram) -> Vec<ExecutionQuery> {
    let rule_names = lowered
        .rules
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let mut queries = case
        .rows
        .iter()
        .enumerate()
        .map(|(row, _)| {
            let outputs = if profile.mixed_requests {
                resolve_outputs(&case.requests.per_row[row], &rule_names)
            } else {
                resolve_outputs(&case.requests.shared, &rule_names)
            };
            query(&household_id(row), outputs)
        })
        .collect::<Vec<_>>();
    if profile.mixed_requests && !lowered.person_rules.is_empty() {
        let person_rule_names = lowered
            .person_rules
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for (row, member, outputs) in &case.requests.person_queries {
            let row = *row as usize % case.rows.len();
            let members = case.rows[row].members.len();
            if members == 0 {
                continue;
            }
            let id = person_id(row, *member as usize % members);
            if queries.iter().any(|query| query.entity_id == id) {
                continue;
            }
            queries.push(query(&id, resolve_outputs(outputs, &person_rule_names)));
        }
    }
    queries
}

/// The dense batch for a dense-profile case: household columns for every
/// referenced, present input, the members relation with person columns, and
/// (with [`Profile::linked_relation`]) [`LINKED`] with each linked household's
/// columns.
fn lower_dense_batch(
    case: &CaseG,
    profile: Profile,
    referenced: &BTreeSet<String>,
) -> DenseBatchSpec {
    let targets = linked_targets(case, profile);
    let mut inputs = HashMap::new();
    let mut person_inputs = HashMap::new();
    let mut linked_inputs = HashMap::new();
    for slot in input_slots(case, profile) {
        if !referenced.contains(&slot.name) || !slot.column_present {
            continue;
        }
        let values = slot
            .cells
            .iter()
            .map(|(_, value, _)| value.clone())
            .collect::<Vec<_>>();
        if slot.entity == HOUSEHOLD && profile.linked_relation {
            // A linked household's column holds that household's values.
            let linked = targets
                .iter()
                .flatten()
                .map(|target| values[*target].clone())
                .collect::<Vec<_>>();
            linked_inputs.insert(slot.name.clone(), dense_column(&values, linked));
        }
        let column = dense_column(&values, values.clone());
        if slot.entity == HOUSEHOLD {
            inputs.insert(slot.name, column);
        } else {
            person_inputs.insert(slot.name, column);
        }
    }
    let mut offsets = vec![0];
    for row in &case.rows {
        offsets.push(offsets.last().copied().unwrap_or(0) + row.members.len());
    }
    let mut relations = HashMap::from([(
        members_key(),
        DenseRelationBatchSpec {
            offsets,
            inputs: person_inputs,
            related_row_count: Some(case.rows.iter().map(|row| row.members.len()).sum()),
            ..Default::default()
        },
    )]);
    if profile.linked_relation {
        let mut offsets = vec![0];
        for row in &targets {
            offsets.push(offsets.last().copied().unwrap_or(0) + row.len());
        }
        relations.insert(
            DenseRelationKey {
                name: LINKED.to_string(),
                current_slot: 0,
                related_slot: 1,
            },
            DenseRelationBatchSpec {
                offsets,
                inputs: linked_inputs,
                related_row_count: Some(targets.iter().map(Vec::len).sum()),
                ..Default::default()
            },
        );
    }
    DenseBatchSpec {
        row_count: case.rows.len(),
        inputs,
        relations,
    }
}

/// `values` as a column of the dtype of the slot whose values are `slot`
/// (which `values` may be drawn from, possibly none of them).
fn dense_column(slot: &[ScalarValueSpec], values: Vec<ScalarValueSpec>) -> DenseColumn {
    match slot.first() {
        Some(ScalarValueSpec::Bool { .. }) => DenseColumn::Bool(
            values
                .iter()
                .map(|value| matches!(value, ScalarValueSpec::Bool { value: true }))
                .collect(),
        ),
        Some(ScalarValueSpec::Text { .. }) => DenseColumn::Text(
            values
                .iter()
                .map(|value| match value {
                    ScalarValueSpec::Text { value } => value.as_str().into(),
                    _ => unreachable!(),
                })
                .collect(),
        ),
        _ if slot
            .iter()
            .all(|value| matches!(value, ScalarValueSpec::Integer { .. })) =>
        {
            DenseColumn::Integer(
                values
                    .iter()
                    .map(|value| match value {
                        ScalarValueSpec::Integer { value } => *value,
                        _ => unreachable!(),
                    })
                    .collect(),
            )
        }
        _ => DenseColumn::Decimal(
            values
                .iter()
                .map(|value| spec_decimal(value).expect("numeric input value"))
                .collect(),
        ),
    }
}

fn members_key() -> DenseRelationKey {
    DenseRelationKey {
        name: MEMBERS.to_string(),
        current_slot: 1,
        related_slot: 0,
    }
}

/// A fully lowered case.
struct Lowered {
    program: ProgramSpec,
    /// The same program with every lazy construct forced (see [`Cx::force`]).
    forced: ProgramSpec,
    rules: Vec<(String, RuleTag)>,
    dataset: DatasetSpec,
    queries: Vec<ExecutionQuery>,
}

fn lower(case: &CaseG, profile: Profile) -> Lowered {
    let lowered = lower_program(&case.program, profile, false);
    let forced = lower_program(&case.program, profile, true);
    let referenced = referenced_inputs(&lowered.program);
    let dataset = lower_dataset(case, profile, &referenced);
    let queries = lower_queries(case, profile, &lowered);
    Lowered {
        program: lowered.program,
        forced: forced.program,
        rules: lowered.rules,
        dataset,
        queries,
    }
}

// ===========================================================================
// Execution and normalization
// ===========================================================================

fn date(year: i32, month: u32, day: u32) -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(year, month, day).expect("valid date")
}

fn period() -> PeriodSpec {
    PeriodSpec {
        kind: PeriodKindSpec::Month,
        start: date(2026, 1, 1),
        end: date(2026, 1, 31),
    }
}

fn model_period() -> Period {
    Period {
        kind: PeriodKind::Month,
        start: date(2026, 1, 1),
        end: date(2026, 1, 31),
    }
}

fn period_interval() -> IntervalSpec {
    IntervalSpec {
        start: period().start,
        end: period().end,
    }
}

fn query(entity_id: &str, outputs: Vec<String>) -> ExecutionQuery {
    ExecutionQuery {
        assessment_date: None,
        entity_id: entity_id.to_string(),
        period: period(),
        outputs,
    }
}

fn request(
    mode: ExecutionMode,
    program: &ProgramSpec,
    dataset: &DatasetSpec,
    queries: &[ExecutionQuery],
) -> ExecutionRequest {
    ExecutionRequest {
        relation_binding: Default::default(),
        mode,
        program: program.clone(),
        dataset: dataset.clone(),
        queries: queries.to_vec(),
    }
}

/// What one engine call produced, normalized for comparison.
#[derive(Clone, Debug)]
enum Outcome {
    /// Per-query results without traces, and whether fast fell back.
    Ok {
        results: Vec<serde_json::Value>,
        fell_back: bool,
    },
    Err {
        key: String,
        message: String,
    },
    Panic(String),
}

impl Outcome {
    fn is_ok(&self) -> bool {
        matches!(self, Outcome::Ok { .. })
    }

    fn render(&self) -> String {
        match self {
            Outcome::Ok { results, fell_back } => {
                let mut text = String::new();
                if *fell_back {
                    text.push_str("(fast fell back to explain) ");
                }
                for result in results {
                    let _ = write!(text, "\n      {}", render_result(result));
                }
                text
            }
            Outcome::Err { key, message } => format!("Err[{key}] {message}"),
            Outcome::Panic(message) => format!("PANIC {message}"),
        }
    }
}

fn render_result(result: &serde_json::Value) -> String {
    let mut parts = Vec::new();
    if let Some(outputs) = result["outputs"].as_object() {
        for (name, output) in outputs {
            let value = if output["kind"] == "judgment" {
                output["outcome"].as_str().unwrap_or("?").to_string()
            } else {
                let value = &output["value"];
                format!(
                    "{}:{}",
                    value["kind"].as_str().unwrap_or("?"),
                    match &value["value"] {
                        serde_json::Value::String(text) => text.clone(),
                        other => other.to_string(),
                    }
                )
            };
            parts.push(format!("{name}={value}"));
        }
    }
    format!(
        "{}: {{{}}}",
        result["entity_id"].as_str().unwrap_or("?"),
        parts.join(", ")
    )
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
        .unwrap_or_else(|| "non-string panic payload".to_string())
}

fn normalize_response(response: &ExecutionResponse) -> Outcome {
    Outcome::Ok {
        results: response
            .results
            .iter()
            .map(|result| {
                serde_json::json!({
                    "entity_id": result.entity_id,
                    "period": result.period,
                    "assessment_date": result.assessment_date,
                    "outputs": result.outputs,
                })
            })
            .collect(),
        fell_back: response.metadata.requested_mode == ExecutionMode::Fast
            && response.metadata.actual_mode != ExecutionMode::Fast,
    }
}

/// Error identity for explain/fast comparison: the variant, plus the fields
/// that identify where the reference evaluation stopped.
fn api_error_key(error: &ApiError) -> String {
    match error {
        ApiError::Eval(error) => eval_error_key(error, true),
        // `execute_request` refuses an inline program with the check that
        // compiling an artifact runs, so both are keyed alike.
        ApiError::InvalidProgram(error) => compile_error_key(error),
        ApiError::Spec(error) => format!("Spec::{}", variant_name(&format!("{error:?}"))),
        other => format!("Api::{}", variant_name(&format!("{other:?}"))),
    }
}

fn compile_error_key(error: &CompileError) -> String {
    format!("Compile::{}", variant_name(&format!("{error:?}")))
}

fn eval_error_key(error: &EvalError, with_location: bool) -> String {
    match error {
        EvalError::MissingInput {
            name, entity_id, ..
        } if with_location => format!("MissingInput({name} @ {entity_id})"),
        EvalError::MissingParameterValue { parameter, key, .. } if with_location => {
            format!("MissingParameterValue({parameter}[{key}])")
        }
        other => variant_name(&format!("{other:?}")),
    }
}

fn variant_name(debug: &str) -> String {
    debug
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .next()
        .unwrap_or(debug)
        .to_string()
}

fn run_sparse(request: ExecutionRequest) -> Outcome {
    match catch_unwind(AssertUnwindSafe(|| execute_request(request))) {
        Ok(Ok(response)) => normalize_response(&response),
        Ok(Err(error)) => Outcome::Err {
            key: api_error_key(&error),
            message: error.to_string(),
        },
        Err(payload) => Outcome::Panic(panic_message(payload)),
    }
}

fn run_compiled(program: &ProgramSpec, request: CompiledExecutionRequest) -> Outcome {
    let artifact = match CompiledProgramArtifact::compile(program.clone()) {
        Ok(artifact) => artifact,
        Err(error) => {
            return Outcome::Err {
                key: compile_error_key(&error),
                message: error.to_string(),
            };
        }
    };
    match catch_unwind(AssertUnwindSafe(|| {
        execute_compiled_request(artifact, request)
    })) {
        Ok(Ok(response)) => normalize_response(&response),
        Ok(Err(error)) => Outcome::Err {
            key: api_error_key(&error),
            message: error.to_string(),
        },
        Err(payload) => Outcome::Panic(panic_message(payload)),
    }
}

/// Explain vs fast: identical traces-stripped results (value kinds included),
/// or the same error.
fn compare_sparse(reference: &Outcome, candidate: &Outcome) -> Result<(), String> {
    match (reference, candidate) {
        (
            Outcome::Ok {
                results: expected, ..
            },
            Outcome::Ok {
                results: actual, ..
            },
        ) => {
            if expected == actual {
                Ok(())
            } else {
                let first = expected
                    .iter()
                    .zip(actual)
                    .position(|(expected, actual)| expected != actual)
                    .unwrap_or(expected.len().min(actual.len()));
                Err(format!(
                    "results differ (first difference at query {first})"
                ))
            }
        }
        (Outcome::Err { key: expected, .. }, Outcome::Err { key: actual, .. }) => {
            if expected == actual {
                Ok(())
            } else {
                Err(format!("errors differ: expected {expected}, got {actual}"))
            }
        }
        (Outcome::Ok { .. }, Outcome::Err { .. }) => {
            Err("reference succeeded, candidate failed".to_string())
        }
        (Outcome::Err { .. }, Outcome::Ok { .. }) => {
            Err("reference failed, candidate succeeded".to_string())
        }
        (_, Outcome::Panic(_)) => Err("candidate panicked".to_string()),
        (Outcome::Panic(_), _) => Err("reference panicked".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Dense
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum DenseOutcome {
    /// Per output, per row: the value as `ScalarValueSpec`, or a judgment.
    Ok(BTreeMap<String, Vec<DenseCell>>),
    Err {
        variant: String,
        message: String,
    },
    Panic(String),
    /// Compiling the artifact refused the program before dense saw it, keyed
    /// like explain's refusal (see [`compile_error_key`]).
    Refused {
        key: String,
        message: String,
    },
    /// The program is outside the dense compiler's fragment.
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq)]
enum DenseCell {
    Number(Decimal),
    Bool(bool),
    Text(String),
    Judgment(JudgmentOutcomeSpec),
    Other(String),
}

fn dense_cells(
    result: &DenseExecutionResult,
    outputs: &[String],
    dtypes: &HashMap<String, DType>,
) -> BTreeMap<String, Vec<DenseCell>> {
    let mut cells = BTreeMap::new();
    for output in outputs {
        let values = match result.outputs.get(output) {
            Some(DenseOutputValue::Scalar(column)) => (0..result.row_count)
                .map(|row| {
                    let dtype = dtypes.get(output).cloned().unwrap_or(DType::Decimal);
                    scalar_cell(&ScalarValueSpec::from_model(
                        column.scalar_value_at(row, &dtype),
                    ))
                })
                .collect(),
            Some(DenseOutputValue::Judgment(values)) => values
                .iter()
                .map(|value| DenseCell::Judgment(JudgmentOutcomeSpec::from(*value)))
                .collect(),
            None => vec![DenseCell::Other("missing output".to_string()); result.row_count],
        };
        cells.insert(output.clone(), values);
    }
    cells
}

fn scalar_cell(value: &ScalarValueSpec) -> DenseCell {
    match value {
        ScalarValueSpec::Integer { .. } | ScalarValueSpec::Decimal { .. } => {
            DenseCell::Number(spec_decimal(value).expect("numeric value"))
        }
        ScalarValueSpec::Bool { value } => DenseCell::Bool(*value),
        ScalarValueSpec::Text { value } => DenseCell::Text(value.clone()),
        ScalarValueSpec::Date { value } => DenseCell::Other(value.to_string()),
    }
}

fn output_cell(output: &OutputValue) -> DenseCell {
    match output {
        OutputValue::Scalar { value, .. } => scalar_cell(value),
        OutputValue::Judgment { outcome, .. } => DenseCell::Judgment(*outcome),
    }
}

fn spec_decimal(value: &ScalarValueSpec) -> Option<Decimal> {
    match value {
        ScalarValueSpec::Integer { value } => Some(Decimal::from(*value)),
        ScalarValueSpec::Decimal { value } => Decimal::from_str(value).ok(),
        _ => None,
    }
}

/// Dense as the PyO3 extension reaches it: compile an artifact, then compile
/// that for dense. Compiling the artifact refuses what `execute_request`
/// refuses before evaluating, such as a relation-routed cycle no queried rule
/// reaches (#197); `DenseCompiledProgram::from_program` takes a lowered
/// program as given, as `Engine::new` does.
fn compile_dense(program: &ProgramSpec) -> Result<(DenseCompiledProgram, Program), DenseOutcome> {
    compile_dense_for(program, None)
}

/// [`compile_dense`] for every household rule, or, given `requested`, for
/// those outputs and the rules they reach alone (#266).
fn compile_dense_for(
    program: &ProgramSpec,
    requested: Option<&[String]>,
) -> Result<(DenseCompiledProgram, Program), DenseOutcome> {
    let artifact = CompiledProgramArtifact::compile(program.clone()).map_err(|error| {
        DenseOutcome::Refused {
            key: compile_error_key(&error),
            message: error.to_string(),
        }
    })?;
    let unsupported = |error: DenseCompileError| DenseOutcome::Unsupported(error.to_string());
    let model = artifact
        .program
        .to_program()
        .map_err(|error| unsupported(error.into()))?;
    let dense = match requested {
        None => DenseCompiledProgram::from_artifact(&artifact, Some(HOUSEHOLD)),
        Some(outputs) => {
            DenseCompiledProgram::from_artifact_for_outputs(&artifact, Some(HOUSEHOLD), outputs)
        }
    }
    .map_err(unsupported)?;
    Ok((dense, model))
}

fn run_dense(program: &ProgramSpec, batch: DenseBatchSpec, outputs: &[String]) -> DenseOutcome {
    run_dense_for(program, batch, outputs, None)
}

/// [`run_dense`] on the program [`compile_dense_for`] compiles.
fn run_dense_for(
    program: &ProgramSpec,
    batch: DenseBatchSpec,
    outputs: &[String],
    requested: Option<&[String]>,
) -> DenseOutcome {
    let (dense, model) = match compile_dense_for(program, requested) {
        Ok(compiled) => compiled,
        Err(outcome) => return outcome,
    };
    let dtypes = model
        .derived
        .values()
        .map(|rule| (rule.name.clone(), rule.dtype.clone()))
        .collect::<HashMap<_, _>>();
    match catch_unwind(AssertUnwindSafe(|| {
        dense.execute(&model_period(), batch, outputs)
    })) {
        Ok(Ok(result)) => DenseOutcome::Ok(dense_cells(&result, outputs, &dtypes)),
        Ok(Err(error)) => DenseOutcome::Err {
            variant: eval_error_key(&error, false),
            message: error.to_string(),
        },
        Err(payload) => DenseOutcome::Panic(panic_message(payload)),
    }
}

/// Each output's raw dense column (dtype and values, via `Debug`), or the
/// error, for checking that a column does not depend on evaluation order.
fn dense_raw(
    program: &ProgramSpec,
    batch: DenseBatchSpec,
    outputs: &[String],
    f64_mode: bool,
) -> Option<Result<BTreeMap<String, String>, String>> {
    let (dense, _) = compile_dense(program).ok()?;
    let result = catch_unwind(AssertUnwindSafe(|| {
        if f64_mode {
            dense.execute_f64(&model_period(), batch, outputs)
        } else {
            dense.execute(&model_period(), batch, outputs)
        }
    }))
    .ok()?;
    Some(
        result
            .map(|result| {
                result
                    .outputs
                    .iter()
                    .map(|(name, value)| (name.clone(), format!("{value:?}")))
                    .collect()
            })
            .map_err(|error| error.to_string()),
    )
}

/// Dense columns, dtypes included, are a function of the batch: evaluating
/// the same outputs in the reverse order gives identical columns in both
/// numeric modes, although the derived caches are filled in another order.
fn check_dense_order_independence(
    program: &ProgramSpec,
    batch: &DenseBatchSpec,
    outputs: &[String],
) -> Result<(), String> {
    let reversed = outputs.iter().rev().cloned().collect::<Vec<_>>();
    for f64_mode in [false, true] {
        let forward = dense_raw(program, batch.clone(), outputs, f64_mode);
        let backward = dense_raw(program, batch.clone(), &reversed, f64_mode);
        match (forward, backward) {
            (Some(Ok(forward)), Some(Ok(backward))) if forward != backward => {
                return Err(format!(
                    "dense {} columns depend on output order:\n  forward: {forward:?}\n  reversed: {backward:?}",
                    if f64_mode { "f64" } else { "decimal" }
                ));
            }
            (Some(Ok(_)), Some(Err(error))) | (Some(Err(error)), Some(Ok(_))) => {
                return Err(format!(
                    "dense {} succeeds in one output order and fails in the other: {error}",
                    if f64_mode { "f64" } else { "decimal" }
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// A household rule that reads a person rule directly, with no relation, and
/// that no generated rule or query reaches: the shape that refused the 26 USC
/// 32 program in #266. Dense refuses it wherever it compiles it.
const UNREACHED_CROSSING: &str = "unreached_crossing";
/// The person rule [`UNREACHED_CROSSING`] reads.
const UNREACHED_PERSON_RULE: &str = "unreached_person_rule";

/// `program` with [`UNREACHED_CROSSING`] and the person rule it reads.
fn with_unreached_crossing(program: &ProgramSpec) -> ProgramSpec {
    let mut program = program.clone();
    program.derived.push(derived_spec(
        UNREACHED_PERSON_RULE,
        PERSON,
        DTypeSpec::Decimal,
        DerivedSemanticsSpec::Scalar { expr: dec_lit("1") },
    ));
    program.derived.push(derived_spec(
        UNREACHED_CROSSING,
        HOUSEHOLD,
        DTypeSpec::Decimal,
        DerivedSemanticsSpec::Scalar {
            expr: derived(UNREACHED_PERSON_RULE),
        },
    ));
    program
}

/// The dense program compiled for the requested outputs alone (#266),
/// against the whole root and explain:
///
/// * wherever the whole root compiles, or the artifact compiler refuses the
///   program, it gives exactly the whole root's outcome, messages included;
/// * wherever it compiles, it holds explain's values and fails with explain's
///   error variants, whatever the whole root does;
/// * adding [`UNREACHED_CROSSING`] leaves its outcome unchanged, while the
///   whole root refuses that program, naming the crossing when nothing else
///   refuses it.
fn check_requested_closure(
    program: &ProgramSpec,
    batch: &DenseBatchSpec,
    outputs: &[String],
    explain: &Outcome,
    whole_root: &DenseOutcome,
    stats: &mut Stats,
) -> Result<(), String> {
    if outputs.is_empty() {
        // A request for nothing is refused before compiling anything.
        return Ok(());
    }
    let requested = run_dense_for(program, batch.clone(), outputs, Some(outputs));
    let ran = !matches!(
        requested,
        DenseOutcome::Unsupported(_) | DenseOutcome::Refused { .. }
    );
    let whole_ran = !matches!(
        whole_root,
        DenseOutcome::Unsupported(_) | DenseOutcome::Refused { .. }
    );
    if !matches!(whole_root, DenseOutcome::Unsupported(_)) {
        let (whole, closure) = (render_dense(whole_root), render_dense(&requested));
        if whole != closure {
            return Err(format!(
                "the requested closure's outcome differs from the whole root's:\n  whole root: {whole}\n  requested closure: {closure}"
            ));
        }
    }
    compare_dense(explain, &requested, outputs)
        .map_err(|problem| format!("requested closure against explain: {problem}"))?;

    let crossing = with_unreached_crossing(program);
    let whole_with_crossing = run_dense_for(&crossing, batch.clone(), outputs, None);
    let names_crossing =
        format!("`{UNREACHED_PERSON_RULE}` from `{UNREACHED_CROSSING}` crosses into `{PERSON}`");
    match (whole_root, &whole_with_crossing) {
        (DenseOutcome::Refused { .. }, DenseOutcome::Refused { .. })
        | (DenseOutcome::Unsupported(_), DenseOutcome::Unsupported(_)) => {}
        (_, DenseOutcome::Unsupported(message)) if message.contains(&names_crossing) => {}
        (_, other) => {
            return Err(format!(
                "the whole root holding {UNREACHED_CROSSING} must refuse it, got: {}",
                render_dense(other)
            ));
        }
    }
    let requested_with_crossing = run_dense_for(&crossing, batch.clone(), outputs, Some(outputs));
    let (closure, with_crossing) = (
        render_dense(&requested),
        render_dense(&requested_with_crossing),
    );
    if closure != with_crossing {
        return Err(format!(
            "{UNREACHED_CROSSING}, which no requested output reaches, changed the requested closure's outcome:\n  without it: {closure}\n  with it: {with_crossing}"
        ));
    }
    if whole_ran {
        stats.closure_checked_where_whole_root_ran += 1;
        let compiled = |requested| {
            compile_dense_for(program, requested)
                .map(|(dense, _)| dense.output_names().into_iter().collect::<BTreeSet<_>>())
                .ok()
        };
        if let (Some(whole), Some(closure)) = (compiled(None), compiled(Some(outputs)))
            && closure.len() < whole.len()
            && closure.is_subset(&whole)
        {
            stats.closure_smaller_than_whole_root += 1;
        }
    } else if ran {
        stats.closure_compiled_where_whole_root_declined += 1;
    }
    Ok(())
}

/// Explain (one query per row, every output) vs dense: numeric values by
/// value (dense columns are typed), everything else exactly; errors by variant.
fn compare_dense(
    explain: &Outcome,
    dense: &DenseOutcome,
    outputs: &[String],
) -> Result<(), String> {
    match (explain, dense) {
        (_, DenseOutcome::Unsupported(_)) => Ok(()),
        (Outcome::Err { key, .. }, DenseOutcome::Refused { key: refusal, .. }) => {
            if key == refusal {
                Ok(())
            } else {
                Err(format!(
                    "explain failed with {key}, the dense path refused the program with {refusal}"
                ))
            }
        }
        (Outcome::Ok { .. }, DenseOutcome::Refused { key, .. }) => Err(format!(
            "explain answered, the dense path refused the program with {key}"
        )),
        (Outcome::Ok { results, .. }, DenseOutcome::Ok(columns)) => {
            for (row, result) in results.iter().enumerate() {
                for output in outputs {
                    let value: OutputValue =
                        serde_json::from_value(result["outputs"][output].clone())
                            .map_err(|error| format!("explain output {output} missing: {error}"))?;
                    let expected = output_cell(&value);
                    let actual = &columns[output][row];
                    if &expected != actual {
                        return Err(format!(
                            "row {row} ({}) output {output}: explain {expected:?}, dense {actual:?}",
                            result["entity_id"]
                        ));
                    }
                }
            }
            Ok(())
        }
        (Outcome::Err { key, .. }, DenseOutcome::Err { variant, .. }) => {
            let expected = variant_name(key);
            if &expected == variant {
                Ok(())
            } else {
                Err(format!(
                    "errors differ: explain {expected}, dense {variant}"
                ))
            }
        }
        (Outcome::Ok { .. }, DenseOutcome::Err { .. }) => {
            Err("explain succeeded, dense failed".to_string())
        }
        (Outcome::Err { .. }, DenseOutcome::Ok(_)) => {
            Err("explain failed, dense succeeded".to_string())
        }
        (_, DenseOutcome::Panic(_)) => Err("dense panicked".to_string()),
        (Outcome::Panic(_), _) => Err("explain panicked".to_string()),
    }
}

fn render_dense(outcome: &DenseOutcome) -> String {
    match outcome {
        DenseOutcome::Ok(columns) => {
            let mut text = String::new();
            for (output, cells) in columns {
                let _ = write!(text, "\n      {output} = {cells:?}");
            }
            text
        }
        DenseOutcome::Err { variant, message } => format!("Err[{variant}] {message}"),
        DenseOutcome::Panic(message) => format!("PANIC {message}"),
        DenseOutcome::Refused { key, message } => {
            format!("artifact compiler refused [{key}] {message}")
        }
        DenseOutcome::Unsupported(message) => format!("dense compiler declined: {message}"),
    }
}

// ===========================================================================
// Rendering counterexamples
// ===========================================================================

fn fmt_value(value: &ScalarValueSpec) -> String {
    match value {
        ScalarValueSpec::Integer { value } => value.to_string(),
        ScalarValueSpec::Decimal { value } if value.contains('.') => value.clone(),
        ScalarValueSpec::Decimal { value } => format!("{value}.0"),
        ScalarValueSpec::Bool { value } => value.to_string(),
        ScalarValueSpec::Text { value } => format!("{value:?}"),
        ScalarValueSpec::Date { value } => value.to_string(),
    }
}

fn fmt_scalar(expr: &ScalarExprSpec) -> String {
    let join = |items: &[ScalarExprSpec], separator: &str| {
        items
            .iter()
            .map(fmt_scalar)
            .collect::<Vec<_>>()
            .join(separator)
    };
    match expr {
        ScalarExprSpec::Literal { value } => fmt_value(value),
        ScalarExprSpec::Input { name } => name.clone(),
        ScalarExprSpec::InputOrElse { name, default } => {
            format!("input_or_else({name}, {})", fmt_value(default))
        }
        ScalarExprSpec::Derived { name } => name.clone(),
        ScalarExprSpec::ParameterLookup { parameter, index } => {
            format!("{parameter}[{}]", fmt_scalar(index))
        }
        ScalarExprSpec::Add { items } if items.len() == 1 => {
            format!("(+{})", fmt_scalar(&items[0]))
        }
        ScalarExprSpec::Add { items } => format!("({})", join(items, " + ")),
        ScalarExprSpec::Sub { left, right } => {
            format!("({} - {})", fmt_scalar(left), fmt_scalar(right))
        }
        ScalarExprSpec::Mul { left, right } => {
            format!("({} * {})", fmt_scalar(left), fmt_scalar(right))
        }
        ScalarExprSpec::Div { left, right } => {
            format!("({} / {})", fmt_scalar(left), fmt_scalar(right))
        }
        ScalarExprSpec::Max { items } => format!("max({})", join(items, ", ")),
        ScalarExprSpec::Min { items } => format!("min({})", join(items, ", ")),
        ScalarExprSpec::Ceil { value } => format!("ceil({})", fmt_scalar(value)),
        ScalarExprSpec::Floor { value } => format!("floor({})", fmt_scalar(value)),
        ScalarExprSpec::CountRelated {
            relation,
            where_clause,
            ..
        } => {
            let relation = fmt_relation(relation);
            match where_clause {
                Some(predicate) => format!("count({relation} where {})", fmt_judgment(predicate)),
                None => format!("count({relation})"),
            }
        }
        ScalarExprSpec::SumRelated {
            relation,
            value,
            where_clause,
            ..
        } => {
            let relation = fmt_relation(relation);
            let value = match value {
                RelatedValueRefSpec::Input { name } | RelatedValueRefSpec::Derived { name } => name,
            };
            match where_clause {
                Some(predicate) => {
                    format!("sum({relation}.{value} where {})", fmt_judgment(predicate))
                }
                None => format!("sum({relation}.{value})"),
            }
        }
        ScalarExprSpec::ExtremeRelated {
            relation,
            value,
            where_clause,
            ..
        }
        | ScalarExprSpec::SingleRelated {
            relation,
            value,
            where_clause,
            ..
        } => {
            let function = match expr {
                ScalarExprSpec::ExtremeRelated {
                    extreme: ExtremeSpec::Min,
                    ..
                } => "min",
                ScalarExprSpec::ExtremeRelated { .. } => "max",
                _ => "only",
            };
            let relation = fmt_relation(relation);
            let value = match value {
                RelatedValueRefSpec::Input { name } | RelatedValueRefSpec::Derived { name } => name,
            };
            match where_clause {
                Some(predicate) => format!(
                    "{function}({relation}.{value} where {})",
                    fmt_judgment(predicate)
                ),
                None => format!("{function}({relation}.{value})"),
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => format!(
            "(if {} then {} else {})",
            fmt_judgment(condition),
            fmt_scalar(then_expr),
            fmt_scalar(else_expr)
        ),
        other => format!("{other:?}"),
    }
}

fn fmt_relation(relation: &str) -> &str {
    if relation == MEMBERS {
        "members"
    } else {
        relation
    }
}

fn fmt_op(op: ComparisonOpSpec) -> &'static str {
    match op {
        ComparisonOpSpec::Lt => "<",
        ComparisonOpSpec::Lte => "<=",
        ComparisonOpSpec::Gt => ">",
        ComparisonOpSpec::Gte => ">=",
        ComparisonOpSpec::Eq => "==",
        ComparisonOpSpec::Ne => "!=",
    }
}

fn fmt_judgment(expr: &JudgmentExprSpec) -> String {
    let join = |items: &[JudgmentExprSpec], separator: &str| {
        items
            .iter()
            .map(fmt_judgment)
            .collect::<Vec<_>>()
            .join(separator)
    };
    match expr {
        JudgmentExprSpec::Comparison { left, op, right } => {
            format!("{} {} {}", fmt_scalar(left), fmt_op(*op), fmt_scalar(right))
        }
        JudgmentExprSpec::Derived { name } => name.clone(),
        JudgmentExprSpec::RoleDerived { term, name } => {
            format!("{}.{name}", term.to_model().as_str())
        }
        JudgmentExprSpec::RelationMember { relation, .. } => {
            format!("member_of({})", fmt_relation(relation))
        }
        JudgmentExprSpec::RelationAtom { relation, terms } => {
            let arguments = terms
                .iter()
                .map(|term| term.to_model().as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}({arguments})", fmt_relation(relation))
        }
        JudgmentExprSpec::Exists { .. } => {
            unreachable!("the legacy parity generator builds no exists expressions")
        }
        JudgmentExprSpec::SameEntity {
            left,
            right,
            negated,
        } => {
            let op = if *negated { "!=" } else { "==" };
            format!(
                "{} {op} {}",
                left.to_model().as_str(),
                right.to_model().as_str()
            )
        }
        JudgmentExprSpec::And { items } => format!("({})", join(items, " and ")),
        JudgmentExprSpec::Or { items } => format!("({})", join(items, " or ")),
        JudgmentExprSpec::ExactlyOne { items } => format!("exactly_one({})", join(items, ", ")),
        JudgmentExprSpec::Not { item } => format!("not {}", fmt_judgment(item)),
    }
}

fn render_program(program: &ProgramSpec) -> String {
    let mut text = String::new();
    for relation in &program.relations {
        if let Some(derivation) = &relation.derivation {
            let _ = write!(
                text,
                "\n    relation {} = {} where {}",
                relation.name,
                derivation
                    .source_relations()
                    .map(fmt_relation)
                    .collect::<Vec<_>>()
                    .join(" / "),
                fmt_judgment(&derivation.predicate)
            );
        }
    }
    for rule in &program.derived {
        let body = match &rule.semantics {
            DerivedSemanticsSpec::Scalar { expr } => fmt_scalar(expr),
            DerivedSemanticsSpec::Judgment { expr } => fmt_judgment(expr),
        };
        let _ = write!(
            text,
            "\n    {} [{}, {:?}] = {}",
            rule.name, rule.entity, rule.dtype, body
        );
        if let Some(rounding) = rule.rounding {
            let _ = write!(text, " (rounding: {rounding:?}, unit: {:?})", rule.unit);
        }
    }
    for parameter in &program.parameters {
        let values = parameter
            .versions
            .first()
            .map(|version| {
                version
                    .values
                    .iter()
                    .map(|(key, value)| format!("{key}: {}", fmt_value(value)))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let _ = write!(text, "\n    {} = {{{values}}}", parameter.name);
    }
    text
}

fn render_dataset(dataset: &DatasetSpec) -> String {
    let mut by_entity: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for input in &dataset.inputs {
        by_entity
            .entry(input.entity_id.as_str())
            .or_default()
            .push(format!("{}={}", input.name, fmt_value(&input.value)));
    }
    let mut members: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut links: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for relation in &dataset.relations {
        // LINKED reads from slot 0 to slot 1; the others from slot 1 to 0.
        let (list, owner, other) = if relation.name == LINKED {
            (&mut links, 0, 1)
        } else {
            (&mut members, 1, 0)
        };
        list.entry(relation.tuple[owner].as_str())
            .or_default()
            .push(relation.tuple[other].as_str());
    }
    let mut text = String::new();
    let entities = by_entity
        .keys()
        .chain(members.keys())
        .chain(links.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    for entity in entities {
        let _ = write!(
            text,
            "\n    {entity}: {}",
            by_entity
                .get(entity)
                .map(|cells| cells.join(" "))
                .unwrap_or_default()
        );
        if let Some(list) = members.get(entity) {
            let _ = write!(text, " members=[{}]", list.join(", "));
        }
        if let Some(list) = links.get(entity) {
            let _ = write!(text, " links=[{}]", list.join(", "));
        }
    }
    text
}

fn render_queries(queries: &[ExecutionQuery]) -> String {
    queries
        .iter()
        .map(|query| format!("{} -> [{}]", query.entity_id, query.outputs.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

fn render_case(profile: Profile, lowered: &Lowered, sections: &[(&str, String)]) -> String {
    let mut text = format!(
        "profile: {}\n  program:{}",
        profile.name,
        render_program(&lowered.program)
    );
    let _ = write!(text, "\n  dataset:{}", render_dataset(&lowered.dataset));
    let _ = write!(text, "\n  queries: {}", render_queries(&lowered.queries));
    for (label, body) in sections {
        let _ = write!(text, "\n  {label}: {body}");
    }
    let request_json = serde_json::to_string(&request(
        ExecutionMode::Fast,
        &lowered.program,
        &lowered.dataset,
        &lowered.queries,
    ))
    .unwrap_or_default();
    let _ = write!(text, "\n  request JSON (fast mode): {request_json}");
    text
}

// ===========================================================================
// Runner
// ===========================================================================

fn case_count() -> u32 {
    std::env::var("AXIOM_PARITY_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_CASES)
}

fn report_only() -> bool {
    std::env::var("AXIOM_PARITY_REPORT_ONLY").is_ok_and(|value| value != "0" && !value.is_empty())
}

fn seed_for(property: u64) -> [u8; 32] {
    let base = std::env::var("AXIOM_PARITY_SEED")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_SEED);
    let mut seed = [0u8; 32];
    seed[..8].copy_from_slice(&base.to_le_bytes());
    seed[8..16].copy_from_slice(&property.to_le_bytes());
    seed[16..24].copy_from_slice(&base.rotate_left(17).to_le_bytes());
    seed[24..].copy_from_slice(&(property ^ 0x9e37_79b9_7f4a_7c15).to_le_bytes());
    seed
}

/// How explain's error for an uncovered `match` subject begins.
const NO_MATCH_PREFIX: &str = "no `match` arm in ";
/// How explain's error for a `relation_member` outside a derived relation ends.
const RELATION_PREDICATE_OUTSIDE_SUFFIX: &str = "can only be evaluated inside a derived relation";

#[derive(Debug, Default)]
struct Stats {
    cases: u32,
    explain_ok: u32,
    explain_err: u32,
    /// Explain succeeded but the forced program (every branch and operand
    /// evaluated) failed: the case hides an error behind laziness.
    hazards: u32,
    /// Explain failed because a `match` without `_` covered no arm.
    uncovered_matches: u32,
    /// Explain succeeded, and the forced program failed on an uncovered
    /// `match`: the case hides one behind laziness.
    hidden_matches: u32,
    fast_ok_fast_path: u32,
    fast_ok_fallback: u32,
    /// The dense compiler compiled the program and dense answered: values or
    /// a row error.
    dense_ran: u32,
    dense_declined: u32,
    /// Dense ran, and both it and explain failed with the error for a
    /// `relation_member` outside a derived relation.
    dense_relation_member_errors: u32,
    /// Dense ran on a case whose explain answer a membership test in the
    /// derived relation's predicate decided (see `decisive_memberships`).
    dense_decisive_memberships: u32,
    /// Dense declined a derived relation whose predicate tests membership of
    /// a relation a dense batch does not carry.
    dense_membership_declines: u32,
    /// Compiling the artifact refused the program with the error explain
    /// refused it with.
    dense_refusals: u32,
    /// Explain failed on a `relation_member` outside a derived relation.
    relation_member_errors: u32,
    /// Explain succeeded, and reading the household rules of every
    /// [`LINKED`] `where` clause and summed value for the aggregating
    /// household instead of the linked one, as dense used to, changes its
    /// answer (see [`links_decide`]).
    decisive_links: u32,
    /// Dense ran on a case with decisive links.
    dense_decisive_links: u32,
    /// The whole root ran, and the program compiled for the requested outputs
    /// alone gave its exact outcome, also with [`UNREACHED_CROSSING`] added
    /// (see [`check_requested_closure`]).
    closure_checked_where_whole_root_ran: u32,
    /// Of those, the cases whose requested program compiled fewer rules than
    /// the whole root.
    closure_smaller_than_whole_root: u32,
    /// The dense compiler declined the whole root, but the program compiled
    /// for the requested outputs alone ran and matched explain, also with
    /// [`UNREACHED_CROSSING`] added.
    closure_compiled_where_whole_root_declined: u32,
    /// Explain succeeded, and fixing every membership test in the derived
    /// relation's predicate to hold, or not to, changes its answer: a
    /// `relation_member` was evaluated where explain allows it, and decided an
    /// output.
    decisive_memberships: u32,
    /// Explain succeeded and reported a value whose kind differs from its
    /// rule's declared numeric dtype (from any expression; tests/execution.rs
    /// pins `count` itself).
    kind_crossings: u32,
    reference_panics: u32,
    divergences: u32,
    samples: Vec<String>,
}

impl Stats {
    fn summary(&self, name: &str) -> String {
        format!(
            "{name}: {} cases; explain ok {} / err {}; laziness hazards {}; uncovered matches {} / hidden {}; fast path {} / fallback {}; dense ran {} / declined {}; dense relation_member errors {} / decisive memberships {} / membership declines {} / refusals {} / decisive links {}; relation_member errors {} / decisive memberships {} / decisive links {}; kind crossings {}; reference panics {}; divergences {}; requested closures checked where the whole root ran {} / smaller than it {} / compiled where it declined {}",
            self.cases,
            self.explain_ok,
            self.explain_err,
            self.hazards,
            self.uncovered_matches,
            self.hidden_matches,
            self.fast_ok_fast_path,
            self.fast_ok_fallback,
            self.dense_ran,
            self.dense_declined,
            self.dense_relation_member_errors,
            self.dense_decisive_memberships,
            self.dense_membership_declines,
            self.dense_refusals,
            self.dense_decisive_links,
            self.relation_member_errors,
            self.decisive_memberships,
            self.decisive_links,
            self.kind_crossings,
            self.reference_panics,
            self.divergences,
            self.closure_checked_where_whole_root_ran,
            self.closure_smaller_than_whole_root,
            self.closure_compiled_where_whole_root_declined
        )
    }
}

/// Run `check` over `cases` generated cases with a fixed seed. On failure,
/// proptest shrinks the case and the panic message carries `check`'s rendering
/// of the minimal counterexample. Returns the statistics of the passing run.
fn run_property(
    name: &str,
    property: u64,
    profile: Profile,
    check: impl Fn(&CaseG, &mut Stats) -> Result<(), String>,
) -> Stats {
    // Dense cases are cheap and dense has the most per-case state (column
    // dtypes across derived-cache extensions), so it searches longer.
    let cases = if profile.name == DENSE.name {
        case_count().saturating_mul(6)
    } else if profile.name == LINKED_DENSE.name {
        case_count().saturating_mul(2)
    } else {
        case_count()
    };
    run_property_cases(name, property, profile, cases, check)
}

fn run_property_cases(
    name: &str,
    property: u64,
    profile: Profile,
    cases: u32,
    check: impl Fn(&CaseG, &mut Stats) -> Result<(), String>,
) -> Stats {
    let stats = RefCell::new(Stats::default());
    let report_only = report_only();
    let config = Config {
        cases,
        failure_persistence: None,
        max_shrink_iters: 20_000,
        ..Config::default()
    };
    let mut runner = TestRunner::new_with_rng(
        config,
        TestRng::from_seed(RngAlgorithm::ChaCha, &seed_for(property)),
    );
    let outcome = runner.run(&case_strategy(profile), |case| {
        let mut stats = stats.borrow_mut();
        match check(&case, &mut stats) {
            Ok(()) => Ok(()),
            Err(report) if report_only => {
                stats.divergences += 1;
                if stats.samples.len() < 3 {
                    stats.samples.push(report);
                }
                Ok(())
            }
            Err(report) => Err(TestCaseError::fail(report)),
        }
    });
    let stats = stats.into_inner();
    eprintln!("{}", stats.summary(name));
    match outcome {
        Ok(()) => {
            if report_only {
                for sample in &stats.samples {
                    eprintln!("{name} divergence (unshrunk):\n{sample}\n");
                }
            }
            stats
        }
        Err(TestError::Fail(reason, _)) => {
            panic!("{name}: minimal failing case after shrinking:\n{reason}")
        }
        Err(TestError::Abort(reason)) => panic!("{name}: runner aborted: {reason}"),
    }
}

/// Non-vacuity: a passing run must have exercised what it claims to.
fn assert_exercised(name: &str, stats: &Stats, min_hazard_share: f64) {
    if report_only() || stats.cases < 200 {
        return;
    }
    let cases = f64::from(stats.cases);
    assert!(
        f64::from(stats.explain_ok) >= 0.25 * cases,
        "{name}: explain succeeded on too few cases to be meaningful: {}",
        stats.summary(name)
    );
    assert!(
        f64::from(stats.hazards) >= min_hazard_share * cases,
        "{name}: too few cases hide an error behind a dead branch or short circuit: {}",
        stats.summary(name)
    );
    assert!(
        f64::from(stats.uncovered_matches) >= 0.01 * cases && stats.hidden_matches > 0,
        "{name}: too few cases reach, or hide behind laziness, a `match` no arm covers: {}",
        stats.summary(name)
    );
    let fast_total = stats.fast_ok_fast_path + stats.fast_ok_fallback;
    if fast_total > 0 {
        assert!(
            f64::from(stats.fast_ok_fast_path) >= 0.8 * f64::from(fast_total),
            "{name}: fast fell back to explain too often for the fast path to be under test: {}",
            stats.summary(name)
        );
    }
    assert!(
        f64::from(stats.reference_panics) <= 0.01 * cases,
        "{name}: explain panicked on too many generated cases: {}",
        stats.summary(name)
    );
}

/// Non-vacuity for the two divergences the PR #195 review found (fast
/// answered a `relation_member` explain rejects, and converted a count's
/// integer to the rule's decimal dtype). Each of these must happen often
/// enough to matter in a passing run: explain fails on a `relation_member`
/// outside a derived relation; explain reports a value whose kind differs
/// from its rule's numeric dtype (tests/execution.rs pins `count` itself);
/// and a membership test in a derived relation's predicate, where explain
/// evaluates it, decides an answer.
fn assert_relation_regressions_exercised(name: &str, stats: &Stats) {
    if report_only() || stats.cases < 200 {
        return;
    }
    let cases = f64::from(stats.cases);
    for (count, what) in [
        (
            stats.relation_member_errors,
            "fail on a `relation_member` outside a derived relation",
        ),
        (
            stats.decisive_memberships,
            "answer where a membership test in a derived relation's predicate decides an output",
        ),
        (
            stats.kind_crossings,
            "report a value whose kind differs from its rule's numeric dtype",
        ),
    ] {
        assert!(
            f64::from(count) >= 0.01 * cases,
            "{name}: too few cases {what}: {}",
            stats.summary(name)
        );
    }
}

/// Explain the original program, and the forced program to count hazards.
/// Returns `None` (case skipped) when explain itself panics, which only
/// happens on decimal overflow in deep generated arithmetic.
fn explain_reference(lowered: &Lowered, stats: &mut Stats) -> Option<Outcome> {
    stats.cases += 1;
    let explain = run_sparse(request(
        ExecutionMode::Explain,
        &lowered.program,
        &lowered.dataset,
        &lowered.queries,
    ));
    match &explain {
        Outcome::Ok { results, .. } => {
            stats.explain_ok += 1;
            let decisive = [true, false].into_iter().any(|holds| {
                with_membership_tests_fixed(&lowered.program, holds).is_some_and(|fixed| {
                    let fixed = run_sparse(request(
                        ExecutionMode::Explain,
                        &fixed,
                        &lowered.dataset,
                        &lowered.queries,
                    ));
                    compare_sparse(&explain, &fixed).is_err()
                })
            });
            if decisive {
                stats.decisive_memberships += 1;
            }
            if crosses_numeric_kinds(results) {
                stats.kind_crossings += 1;
            }
            let forced = run_sparse(request(
                ExecutionMode::Explain,
                &lowered.forced,
                &lowered.dataset,
                &lowered.queries,
            ));
            if !forced.is_ok() {
                stats.hazards += 1;
            }
            if let Outcome::Err { message, .. } = &forced
                && message.starts_with(NO_MATCH_PREFIX)
            {
                stats.hidden_matches += 1;
            }
        }
        Outcome::Err { message, .. } => {
            stats.explain_err += 1;
            if message.starts_with(NO_MATCH_PREFIX) {
                stats.uncovered_matches += 1;
            }
            if message.ends_with(RELATION_PREDICATE_OUTSIDE_SUFFIX) {
                stats.relation_member_errors += 1;
            }
        }
        Outcome::Panic(_) => {
            stats.reference_panics += 1;
            return None;
        }
    }
    Some(explain)
}

/// How dense's refusal of a membership test it cannot evaluate reads.
const DENSE_MEMBERSHIP_DECLINE: &str = "in the predicate of derived relation";

/// Counts one dense case. `decisive` is whether explain's answer depended on a
/// membership test in the derived relation's predicate.
fn record_dense(explain: &Outcome, dense: &DenseOutcome, decisive: bool, stats: &mut Stats) {
    match dense {
        DenseOutcome::Unsupported(message) => {
            stats.dense_declined += 1;
            if message.contains(DENSE_MEMBERSHIP_DECLINE) {
                stats.dense_membership_declines += 1;
            }
            return;
        }
        DenseOutcome::Refused { key, .. } => {
            if matches!(explain, Outcome::Err { key: refused, .. } if refused == key) {
                stats.dense_refusals += 1;
            }
            return;
        }
        _ => {}
    }
    stats.dense_ran += 1;
    if decisive {
        stats.dense_decisive_memberships += 1;
    }
    if let (Outcome::Err { message, .. }, DenseOutcome::Err { message: dense, .. }) =
        (explain, dense)
        && message.ends_with(RELATION_PREDICATE_OUTSIDE_SUFFIX)
        && dense.ends_with(RELATION_PREDICATE_OUTSIDE_SUFFIX)
    {
        stats.dense_relation_member_errors += 1;
    }
}

/// Whether dense's former answer for [`LINKED`] aggregates differs from
/// explain's successful one: explain on the program lowered with
/// [`Cx::root_reads`], which reads every linked `where` clause's and summed
/// value's rules for the aggregating household, as dense did.
fn links_decide(case: &CaseG, profile: Profile, lowered: &Lowered, explain: &Outcome) -> bool {
    if case.rows.iter().all(|row| row.links.is_empty()) {
        return false;
    }
    let root_reads = lower_program_reading(&case.program, profile, false, true);
    let former = run_sparse(request(
        ExecutionMode::Explain,
        &root_reads.program,
        &lowered.dataset,
        &lowered.queries,
    ));
    compare_sparse(explain, &former).is_err()
}

fn record_fast(outcome: &Outcome, stats: &mut Stats) {
    if let Outcome::Ok { fell_back, .. } = outcome {
        if *fell_back {
            stats.fast_ok_fallback += 1;
        } else {
            stats.fast_ok_fast_path += 1;
        }
    }
}

// ===========================================================================
// Random properties
// ===========================================================================

fn check_explain_vs_fast(case: &CaseG, profile: Profile, stats: &mut Stats) -> Result<(), String> {
    let lowered = lower(case, profile);
    let Some(explain) = explain_reference(&lowered, stats) else {
        return Ok(());
    };
    let fast = run_sparse(request(
        ExecutionMode::Fast,
        &lowered.program,
        &lowered.dataset,
        &lowered.queries,
    ));
    record_fast(&fast, stats);
    compare_sparse(&explain, &fast).map_err(|problem| {
        render_case(
            profile,
            &lowered,
            &[
                ("divergence", problem),
                ("explain", explain.render()),
                ("fast", fast.render()),
            ],
        )
    })
}

/// Fast must return exactly what explain returns, on programs whose numeric
/// leaves are all decimals (so only evaluation order can make them differ).
#[test]
fn random_programs_fast_matches_explain_on_evaluation_order() {
    let stats = run_property(
        "random_programs_fast_matches_explain_on_evaluation_order",
        1,
        EVAL_ORDER,
        |case, stats| check_explain_vs_fast(case, EVAL_ORDER, stats),
    );
    assert_exercised("eval-order", &stats, 0.05);
}

/// Fast must return exactly what explain returns on the full generator:
/// integer/decimal kinds, relations, parameter tables, text and bool rules,
/// ill-typed comparisons, mixed per-row requests and person rows.
#[test]
fn random_programs_fast_matches_explain_on_full_generator() {
    let stats = run_property(
        "random_programs_fast_matches_explain_on_full_generator",
        2,
        FULL,
        |case, stats| check_explain_vs_fast(case, FULL, stats),
    );
    assert_exercised("full", &stats, 0.05);
}

/// Fast must return exactly what explain returns on programs built around
/// relation aggregation (the [`RELATIONS`] profile), and the run must reach
/// both divergences the PR #195 review found.
#[test]
fn random_programs_fast_matches_explain_on_relation_aggregation() {
    let stats = run_property(
        "random_programs_fast_matches_explain_on_relation_aggregation",
        6,
        RELATIONS,
        |case, stats| check_explain_vs_fast(case, RELATIONS, stats),
    );
    assert_exercised("relations", &stats, 0.05);
    assert_relation_regressions_exercised("relations", &stats);
}

// ===========================================================================
// Compiled fast-path metadata
// ===========================================================================

/// Fallback reasons that mean bulk fast mode declined a construct (the
/// prefixes `bulk::unsupported_reason` passes through), as opposed to a row
/// failing and explain deciding the outcome.
const CONSTRUCT_DECLINES: [&str; 3] = [
    "bulk execution does not yet support",
    "bulk fast mode does not yet support",
    "fast mode does not yet support",
];

/// The blocker every engine before #201 listed for a relation sum over a
/// related derived value.
const RETIRED_SUM_BLOCKER: &str =
    "fast mode does not yet support sum_related over related derived values";

/// How many blockers the pre-#201 analysis listed for `expr`: one per
/// `sum_related` over a related derived value, never looking inside a relation
/// aggregation. Written independently of `src/compile.rs`, and exhaustive, so
/// a new expression variant has to be classified here as well.
fn retired_sums_in_scalar(expr: &ScalarExprSpec) -> usize {
    match expr {
        ScalarExprSpec::SumRelated { value, .. } => {
            usize::from(matches!(value, RelatedValueRefSpec::Derived { .. }))
        }
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::InputForYear { .. }
        | ScalarExprSpec::Input { .. }
        | ScalarExprSpec::InputOrElse { .. }
        | ScalarExprSpec::Derived { .. }
        | ScalarExprSpec::CountRelated { .. }
        // Added after #201: no earlier engine listed a blocker for them.
        | ScalarExprSpec::OnlyRelated { .. }
        | ScalarExprSpec::ExtremeRelated { .. }
        | ScalarExprSpec::SingleRelated { .. }
        | ScalarExprSpec::RoleInput { .. }
        | ScalarExprSpec::RoleDerived { .. }
        | ScalarExprSpec::PeriodStart
        | ScalarExprSpec::PeriodEnd => 0,
        ScalarExprSpec::ParameterLookup { index, .. } => retired_sums_in_scalar(index),
        // A table read is no blocker itself; its input can hold one.
        ScalarExprSpec::IntervalTable { input, .. } => retired_sums_in_scalar(input),
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => items.iter().map(retired_sums_in_scalar).sum(),
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right } => {
            retired_sums_in_scalar(left) + retired_sums_in_scalar(right)
        }
        ScalarExprSpec::Ceil { value }
        | ScalarExprSpec::Floor { value }
        | ScalarExprSpec::CalendarYearsToMonths { years: value } => retired_sums_in_scalar(value),
        ScalarExprSpec::DateAddDays { date, days: other }
        | ScalarExprSpec::DateAddMonths {
            date,
            months: other,
        }
        | ScalarExprSpec::DateAddYears { date, years: other }
        | ScalarExprSpec::DaysBetween {
            from: date,
            to: other,
        } => retired_sums_in_scalar(date) + retired_sums_in_scalar(other),
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            retired_sums_in_judgment(condition)
                + retired_sums_in_scalar(then_expr)
                + retired_sums_in_scalar(else_expr)
        }
        ScalarExprSpec::Match { subject, arms, default } => {
 let arms = arms.iter().map(|arm| retired_sums_in_scalar(&arm.pattern) + retired_sums_in_scalar(&arm.value));
 retired_sums_in_scalar(subject) + arms.sum::<usize>() + default.as_deref().map_or(0, retired_sums_in_scalar)
 }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            retired_sums_in_scalar(subject)
                + patterns.iter().map(retired_sums_in_scalar).sum::<usize>()
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            retired_sums_in_scalar(value) + n.as_deref().map_or(0, retired_sums_in_scalar)
        }
    }
}

fn retired_sums_in_judgment(expr: &JudgmentExprSpec) -> usize {
    match expr {
        JudgmentExprSpec::Comparison { left, right, .. } => {
            retired_sums_in_scalar(left) + retired_sums_in_scalar(right)
        }
        JudgmentExprSpec::Derived { .. }
        | JudgmentExprSpec::RoleDerived { .. }
        | JudgmentExprSpec::RelationMember { .. } => 0,
        // These judgments contain only relation names and bound ids, so
        // neither can contain a retired scalar sum.
        JudgmentExprSpec::RelationAtom { .. } | JudgmentExprSpec::SameEntity { .. } => 0,
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            items.iter().map(retired_sums_in_judgment).sum()
        }
        JudgmentExprSpec::Not { item } | JudgmentExprSpec::Exists { body: item, .. } => {
            retired_sums_in_judgment(item)
        }
    }
}

fn retired_sums_in_semantics(semantics: &DerivedSemanticsSpec) -> usize {
    match semantics {
        DerivedSemanticsSpec::Scalar { expr } => retired_sums_in_scalar(expr),
        DerivedSemanticsSpec::Judgment { expr } => retired_sums_in_judgment(expr),
    }
}

/// The `fast_path` an engine before #201 stamped for a program in which no
/// other construct blocks fast mode: each rule's retired blockers, the rule's
/// formula and then its versions, in rule order. Every entry of one rule is
/// the same string, so the order within a rule cannot matter.
fn pre_lazy_fast_path(program: &ProgramSpec) -> FastPathMetadata {
    let blockers = program
        .derived
        .iter()
        .flat_map(|derived| {
            let count = retired_sums_in_semantics(&derived.semantics)
                + derived
                    .versions
                    .iter()
                    .map(|version| retired_sums_in_semantics(&version.semantics))
                    .sum::<usize>();
            std::iter::repeat_n(format!("{}: {RETIRED_SUM_BLOCKER}", derived.name), count)
        })
        .collect::<Vec<_>>();
    FastPathMetadata {
        strategy: "generic_bulk".to_string(),
        compatible: blockers.is_empty(),
        blockers,
    }
}

#[derive(Default)]
struct FastPathCounts {
    compiled: Cell<u32>,
    /// The program has a relation sum over a related derived value, which the
    /// pre-#201 analysis blocked.
    retired_shape: Cell<u32>,
    /// ...and fast mode answered the request on its own path.
    retired_shape_on_fast_path: Cell<u32>,
}

fn bump(counter: &Cell<u32>) {
    counter.set(counter.get() + 1);
}

/// The artifact-metadata contract on a generated program:
///
/// 1. **No false blocker.** Nothing the generator emits makes bulk fast mode
///    decline, so a fresh compile reports `compatible` with no blockers, and
///    fast mode never falls back with a construct-decline reason.
/// 2. **Round trip.** A fresh artifact loads with no stale diagnostic and
///    re-serializes to the same bytes.
/// 3. **Retired stamps load unchanged.** The same artifact as format 2,
///    stamped with what an engine before #201 wrote, loads through the
///    format-2 compatibility loader, keeps those bytes, and reports exactly
///    one `stale_fast_path_metadata` diagnostic when the stamp differs.
/// 4. **Nothing else loads.** Flipping `compatible`, dropping a blocker or
///    adding one is rejected as a metadata mismatch.
fn check_fast_path_metadata(
    case: &CaseG,
    profile: Profile,
    counts: &FastPathCounts,
) -> Result<(), String> {
    let lowered = lower(case, profile);
    let fail = |problem: String| render_case(profile, &lowered, &[("fast_path", problem)]);
    let Ok(artifact) = CompiledProgramArtifact::compile(lowered.program.clone()) else {
        // Programs the compiler refuses are other properties' concern.
        return Ok(());
    };
    bump(&counts.compiled);

    let current = &artifact.metadata.fast_path;
    if current.strategy != "generic_bulk" || !current.compatible || !current.blockers.is_empty() {
        return Err(fail(format!("a fresh compile reported {current:?}")));
    }
    let stale = |loaded: &CompiledProgramArtifact| {
        loaded
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "stale_fast_path_metadata")
            .count()
    };

    let source = serde_json::to_string(&artifact).expect("artifact serialises");
    let loaded = CompiledProgramArtifact::from_json_str(&source)
        .map_err(|error| fail(format!("a fresh artifact failed to load: {error}")))?;
    if stale(&loaded) != 0 || serde_json::to_string(&loaded).expect("serialises") != source {
        return Err(fail(
            "a fresh artifact did not round-trip unchanged and without diagnostics".to_string(),
        ));
    }

    // A pre-#201 stamp is on a format-2 artifact, which the format-2
    // compatibility loader reads.
    let mut format_2 = artifact.clone();
    format_2.artifact_format_version = 2;
    format_2.engine_build = None;
    format_2.source_closure = None;
    format_2.interface = None;
    let legacy = pre_lazy_fast_path(&artifact.program);
    let retired = !legacy.blockers.is_empty();
    let mut stamped = format_2.clone();
    stamped.metadata.fast_path = legacy.clone();
    let stamped_source = serde_json::to_string(&stamped).expect("artifact serialises");
    let loaded = CompiledProgramArtifact::from_legacy_format_2_json_str(&stamped_source).map_err(
        |error| {
            fail(format!(
                "the pre-#201 stamp {legacy:?} failed to load: {error}"
            ))
        },
    )?;
    if serde_json::to_string(&loaded).expect("serialises") != stamped_source {
        return Err(fail("loading changed a pre-#201 stamp".to_string()));
    }
    if stale(&loaded) != usize::from(retired) {
        return Err(fail(format!(
            "expected {} stale_fast_path_metadata diagnostics for {legacy:?}, got {:?}",
            usize::from(retired),
            loaded.diagnostics
        )));
    }

    if retired {
        bump(&counts.retired_shape);
        let mut flipped = legacy.clone();
        flipped.compatible = true;
        let mut dropped = legacy.clone();
        dropped.blockers.pop();
        let mut extra = legacy.clone();
        extra.blockers.push(legacy.blockers[0].clone());
        for (name, corrupt) in [("flipped", flipped), ("dropped", dropped), ("extra", extra)] {
            let mut corrupted = format_2.clone();
            corrupted.metadata.fast_path = corrupt;
            let json = serde_json::to_string(&corrupted).expect("artifact serialises");
            match CompiledProgramArtifact::from_legacy_format_2_json_str(&json) {
                Err(error) if error.to_string().contains("metadata does not match") => {}
                other => {
                    return Err(fail(format!(
                        "a {name} fast_path no engine computed was not rejected as a mismatch: {:?}",
                        other.map(|artifact| artifact.metadata.fast_path)
                    )));
                }
            }
        }
    }

    let fast = catch_unwind(AssertUnwindSafe(|| {
        execute_request(request(
            ExecutionMode::Fast,
            &lowered.program,
            &lowered.dataset,
            &lowered.queries,
        ))
    }));
    if let Ok(Ok(response)) = fast {
        match &response.metadata.fallback_reason {
            Some(reason)
                if CONSTRUCT_DECLINES
                    .iter()
                    .any(|prefix| reason.starts_with(prefix)) =>
            {
                return Err(fail(format!(
                    "metadata reported no blocker, but fast mode declined a construct: {reason}"
                )));
            }
            Some(_) => {}
            None if retired => bump(&counts.retired_shape_on_fast_path),
            None => {}
        }
    }
    Ok(())
}

/// Artifact `fast_path` metadata holds the contract in
/// [`check_fast_path_metadata`] on the full generator and on programs built
/// around relation aggregation, and enough cases exercise the retired shape,
/// with fast mode answering it, for the property to bite.
#[test]
fn random_programs_fast_path_metadata_is_accurate_and_loads_across_engines() {
    for (name, property, profile, min_retired_share) in [
        ("fast_path: full generator", 21, FULL, 0.02),
        ("fast_path: relation aggregation", 22, RELATIONS, 0.04),
    ] {
        let counts = FastPathCounts::default();
        let stats = run_property(name, property, profile, |case, stats| {
            stats.cases += 1;
            check_fast_path_metadata(case, profile, &counts)
        });
        eprintln!(
            "{name}: {} cases; {} compiled; {} with a relation sum over a related derived value, {} answered on the fast path",
            stats.cases,
            counts.compiled.get(),
            counts.retired_shape.get(),
            counts.retired_shape_on_fast_path.get()
        );
        if report_only() || stats.cases < 200 {
            continue;
        }
        let compiled = f64::from(counts.compiled.get());
        assert!(
            compiled >= 0.9 * f64::from(stats.cases),
            "{name}: too few generated programs compiled: {} of {}",
            counts.compiled.get(),
            stats.cases
        );
        assert!(
            f64::from(counts.retired_shape_on_fast_path.get()) >= min_retired_share * compiled,
            "{name}: too few cases had fast mode answer a relation sum over a related derived value: {} with the shape, {} answered on the fast path, {} compiled",
            counts.retired_shape.get(),
            counts.retired_shape_on_fast_path.get(),
            counts.compiled.get()
        );
    }
}

/// Dense must hold explain's value for every row and output of a dense-profile
/// case, fail exactly when explain fails for some row (same error variant), and
/// give columns that do not depend on the order outputs are requested in.
fn check_dense(case: &CaseG, profile: Profile, stats: &mut Stats) -> Result<(), String> {
    let lowered = lower(case, profile);
    let decisive_before = stats.decisive_memberships;
    let Some(explain) = explain_reference(&lowered, stats) else {
        return Ok(());
    };
    let decisive = stats.decisive_memberships > decisive_before;
    let decisive_links = explain.is_ok() && links_decide(case, profile, &lowered, &explain);
    if decisive_links {
        stats.decisive_links += 1;
    }
    // Every row of a dense-profile case requests the same outputs; dense
    // evaluates exactly those, for every row.
    let mut outputs = Vec::new();
    for output in lowered
        .queries
        .first()
        .map_or(&[][..], |query| &query.outputs)
    {
        if !outputs.contains(output) {
            outputs.push(output.clone());
        }
    }
    let referenced = referenced_inputs(&lowered.program);
    let batch = lower_dense_batch(case, profile, &referenced);
    let dense = run_dense(&lowered.program, batch.clone(), &outputs);
    record_dense(&explain, &dense, decisive, stats);
    if decisive_links
        && !matches!(
            dense,
            DenseOutcome::Unsupported(_) | DenseOutcome::Refused { .. }
        )
    {
        stats.dense_decisive_links += 1;
    }
    compare_dense(&explain, &dense, &outputs)
        .and_then(|()| check_dense_order_independence(&lowered.program, &batch, &outputs))
        .and_then(|()| {
            check_requested_closure(&lowered.program, &batch, &outputs, &explain, &dense, stats)
        })
        .map_err(|problem| {
            render_case(
                profile,
                &lowered,
                &[
                    ("divergence", problem),
                    ("explain", explain.render()),
                    ("dense", render_dense(&dense)),
                ],
            )
        })
}

/// Dense must hold explain's value for every row and output, and fail exactly
/// when explain fails for some row (same error variant).
#[test]
fn random_programs_dense_matches_explain() {
    let stats = run_property(
        "random_programs_dense_matches_explain",
        3,
        DENSE,
        |case, stats| check_dense(case, DENSE, stats),
    );
    assert_exercised("dense", &stats, 0.05);
    if !report_only() && stats.cases >= 200 {
        assert!(
            stats.dense_declined <= stats.cases * 2 / 10,
            "the dense compiler declined too many generated programs: {}",
            stats.summary("dense")
        );
        // The shapes behind issue #202: dense must fail with explain on a
        // `where` clause's `relation_member`, run where a test of the filter's
        // source's membership decides the answer, decline a test of another
        // relation's, and reach explain's refusal of a relation-routed cycle.
        let cases = f64::from(stats.cases);
        for (count, share, what) in [
            (
                stats.dense_relation_member_errors,
                0.01,
                "fail on a `relation_member` outside a derived relation",
            ),
            (
                stats.dense_decisive_memberships,
                0.01,
                "run where a membership test in a derived relation's predicate decides an output",
            ),
            (
                stats.dense_membership_declines,
                0.0,
                "decline a membership test of a relation it does not receive",
            ),
            (
                stats.dense_refusals,
                0.0,
                "refuse a relation-routed cycle as explain does",
            ),
            // Issue #266: a rule the requested outputs do not reach must not
            // refuse the program compiled for them.
            (
                stats.closure_compiled_where_whole_root_declined,
                0.01,
                "compile for the requested outputs alone where the whole root declined",
            ),
        ] {
            assert!(
                count > 0 && f64::from(count) >= share * cases,
                "dense: too few cases {what}: {}",
                stats.summary("dense")
            );
        }
        assert_closure_exercised("dense", &stats);
    }
}

/// Every case the whole root ran was also run compiled for its requested
/// outputs alone, and again with [`UNREACHED_CROSSING`] added, and in a
/// useful share of them the requested program left rules out.
fn assert_closure_exercised(name: &str, stats: &Stats) {
    assert_eq!(
        stats.closure_checked_where_whole_root_ran,
        stats.dense_ran,
        "{name}: the requested closure was not checked on every case dense ran: {}",
        stats.summary(name)
    );
    assert!(
        f64::from(stats.closure_smaller_than_whole_root) >= 0.25 * f64::from(stats.dense_ran),
        "{name}: too few requested programs left rules out: {}",
        stats.summary(name)
    );
}

/// Dense must match explain on counts and sums over [`LINKED`], whose `where`
/// clauses and summed values read household rules for the linked household,
/// and the run must reach cases where reading them for the aggregating
/// household instead, as dense did, changes the answer.
#[test]
fn random_programs_dense_matches_explain_over_linked_households() {
    let stats = run_property(
        "random_programs_dense_matches_explain_over_linked_households",
        7,
        LINKED_DENSE,
        |case, stats| check_dense(case, LINKED_DENSE, stats),
    );
    assert_exercised("linked-dense", &stats, 0.05);
    if !report_only() && stats.cases >= 200 {
        assert!(
            stats.dense_declined <= stats.cases * 2 / 10,
            "the dense compiler declined too many generated programs: {}",
            stats.summary("linked-dense")
        );
        assert!(
            f64::from(stats.dense_decisive_links) >= 0.01 * f64::from(stats.cases),
            "linked-dense: too few cases run where household rules read for a linked household decide an output: {}",
            stats.summary("linked-dense")
        );
        assert_closure_exercised("linked-dense", &stats);
    }
}

/// Whether a case's lowered program contains `min`/`max` or `only` over
/// related entities. This counts presence in the program, not evaluation: an
/// aggregate in a branch no row takes still counts. The roster properties in
/// `tests/related_extremes.rs` check evaluation of every new aggregate
/// directly.
fn uses_related_extremes(case: &CaseG, profile: Profile) -> bool {
    let program = serde_json::to_string(&lower(case, profile).program).expect("serializes");
    program.contains(r#""kind":"extreme_related""#)
        || program.contains(r#""kind":"single_related""#)
}

/// Fails unless at least a quarter of a full run's programs contain the new
/// aggregates, so the property cannot pass on programs that never use them.
fn assert_related_extremes_present(name: &str, stats: &Stats, present: u32) {
    eprintln!(
        "{name}: {present} of {} programs contain min/max/only",
        stats.cases
    );
    if report_only() || stats.cases < 200 {
        return;
    }
    assert!(
        present >= stats.cases.div_ceil(4),
        "{name}: only {present} of {} programs contain min/max/only",
        stats.cases
    );
}

/// Fast must return exactly what explain returns on programs with `min`,
/// `max` and `only` over the members relation and over a derived relation
/// filtering it, bare or guarded by a count, with `where` clauses.
#[test]
fn random_programs_fast_matches_explain_on_related_extremes() {
    let present = Cell::new(0);
    let stats = run_property(
        "random_programs_fast_matches_explain_on_related_extremes",
        8,
        RELATED_EXTREMES,
        |case, stats| {
            if uses_related_extremes(case, RELATED_EXTREMES) {
                present.set(present.get() + 1);
            }
            check_explain_vs_fast(case, RELATED_EXTREMES, stats)
        },
    );
    assert_exercised("related-extremes", &stats, 0.05);
    assert_related_extremes_present("related-extremes", &stats, present.get());
}

/// Dense must hold explain's value for every row and output, and fail exactly
/// when explain fails (same error variant), on programs with `min`, `max` and
/// `only` over the members relation and over a derived relation filtering it.
#[test]
fn random_programs_dense_matches_explain_on_related_extremes() {
    let present = Cell::new(0);
    let stats = run_property(
        "random_programs_dense_matches_explain_on_related_extremes",
        9,
        DENSE_EXTREMES,
        |case, stats| {
            if uses_related_extremes(case, DENSE_EXTREMES) {
                present.set(present.get() + 1);
            }
            check_dense(case, DENSE_EXTREMES, stats)
        },
    );
    assert_exercised("dense-extremes", &stats, 0.05);
    assert_related_extremes_present("dense-extremes", &stats, present.get());
    if !report_only() && stats.cases >= 200 {
        assert!(
            stats.dense_declined <= stats.cases * 2 / 10,
            "the dense compiler declined too many generated programs: {}",
            stats.summary("dense-extremes")
        );
        assert_closure_exercised("dense-extremes", &stats);
    }
}

/// A pinned rule evaluates to its literal in every mode and never needs the
/// inputs its original formula reads: fast with a pin equals explain with the
/// pin, and dropping the inputs only the pinned rule reads changes nothing.
#[test]
fn random_pins_match_explain_and_never_read_original_inputs() {
    let stats = run_property(
        "random_pins_match_explain_and_never_read_original_inputs",
        4,
        FULL,
        |case, stats| {
            let mut lowered = lower(case, FULL);
            let scalar_rules = lowered
                .rules
                .iter()
                .filter(|(_, tag)| *tag != RuleTag::Judg)
                .cloned()
                .collect::<Vec<_>>();
            let Some(explain_unpinned) = explain_reference(&lowered, stats) else {
                return Ok(());
            };
            let _ = explain_unpinned;
            if scalar_rules.is_empty() {
                return Ok(());
            }
            let (rule, tag) = &scalar_rules[case.pin.0 as usize % scalar_rules.len()];
            let value = match tag {
                RuleTag::Num => num_literal(case.pin.1, true),
                RuleTag::Bool => ScalarValueSpec::Bool {
                    value: case.pin.1 % 2 == 0,
                },
                RuleTag::Text => ScalarValueSpec::Text {
                    value: TEXT_VALUES[case.pin.1 as usize % TEXT_VALUES.len()].to_string(),
                },
                RuleTag::Judg => unreachable!(),
            };
            let pins = vec![RulePin {
                rule: rule.clone(),
                value,
            }];
            // Inputs only the pinned rule's own formula reads: no other rule
            // and no derived relation's predicate reads them.
            let pinned_spec = lowered
                .program
                .derived
                .iter()
                .find(|spec| &spec.name == rule)
                .expect("pinned rule exists");
            let mut others = relation_predicate_inputs(&lowered.program);
            others.extend(
                lowered
                    .program
                    .derived
                    .iter()
                    .filter(|spec| &spec.name != rule)
                    .flat_map(rule_inputs),
            );
            let exclusive = rule_inputs(pinned_spec)
                .difference(&others)
                .cloned()
                .collect::<BTreeSet<_>>();
            let full_dataset = lowered.dataset.clone();
            let mut reduced_dataset = full_dataset.clone();
            reduced_dataset
                .inputs
                .retain(|record| !exclusive.contains(&record.name));

            let compiled = |mode: ExecutionMode, dataset: &DatasetSpec| {
                run_compiled(
                    &lowered.program,
                    CompiledExecutionRequest {
                        relation_binding: Default::default(),
                        mode,
                        dataset: dataset.clone(),
                        queries: lowered.queries.clone(),
                        pins: pins.clone(),
                        interval_table_overrides: vec![],
                    },
                )
            };
            let explain_full = compiled(ExecutionMode::Explain, &full_dataset);
            let explain_reduced = compiled(ExecutionMode::Explain, &reduced_dataset);
            let fast_reduced = compiled(ExecutionMode::Fast, &reduced_dataset);
            record_fast(&fast_reduced, stats);
            lowered.dataset = reduced_dataset;
            let sections = |problem: String| {
                vec![
                    ("pin", format!("{rule} := {:?}", pins[0].value)),
                    (
                        "inputs only the pinned rule reads (dropped)",
                        format!("{exclusive:?}"),
                    ),
                    ("divergence", problem),
                    ("explain with pin, full dataset", explain_full.render()),
                    (
                        "explain with pin, reduced dataset",
                        explain_reduced.render(),
                    ),
                    ("fast with pin, reduced dataset", fast_reduced.render()),
                ]
            };
            compare_sparse(&explain_full, &explain_reduced)
                .map_err(|problem| {
                    render_case(
                        FULL,
                        &lowered,
                        &sections(format!(
                            "explain needed the pinned rule's inputs: {problem}"
                        )),
                    )
                })
                .and_then(|()| {
                    compare_sparse(&explain_reduced, &fast_reduced)
                        .map_err(|problem| render_case(FULL, &lowered, &sections(problem)))
                })
        },
    );
    assert_exercised("pins", &stats, 0.05);
}

/// Metamorphic checks in both sparse modes: a batch equals the concatenation
/// of its singleton queries (and fails, with the first failing singleton's
/// error, exactly when one of them fails), and permuting the queries permutes
/// the results without changing success or failure.
#[test]
fn random_batches_equal_concatenated_singletons_and_permute() {
    let stats = run_property(
        "random_batches_equal_concatenated_singletons_and_permute",
        5,
        FULL,
        |case, stats| {
            let lowered = lower(case, FULL);
            let Some(_) = explain_reference(&lowered, stats) else {
                return Ok(());
            };
            let mut order = (0..lowered.queries.len()).collect::<Vec<_>>();
            order.sort_by_key(|index| {
                case.requests.order_keys[index % case.requests.order_keys.len()]
            });
            let permuted_queries = order
                .iter()
                .map(|index| lowered.queries[*index].clone())
                .collect::<Vec<_>>();
            for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
                let run = |queries: &[ExecutionQuery]| {
                    run_sparse(request(
                        mode.clone(),
                        &lowered.program,
                        &lowered.dataset,
                        queries,
                    ))
                };
                let batch = run(&lowered.queries);
                if mode == ExecutionMode::Fast {
                    record_fast(&batch, stats);
                }
                if let Outcome::Panic(_) = batch
                    && mode == ExecutionMode::Explain
                {
                    return Ok(());
                }
                let singles = lowered
                    .queries
                    .iter()
                    .map(|single| run(std::slice::from_ref(single)))
                    .collect::<Vec<_>>();
                let expected = match singles.iter().find(|single| !single.is_ok()) {
                    Some(first_failure) => first_failure.clone(),
                    None => Outcome::Ok {
                        results: singles
                            .iter()
                            .flat_map(|single| match single {
                                Outcome::Ok { results, .. } => results.clone(),
                                _ => Vec::new(),
                            })
                            .collect(),
                        fell_back: false,
                    },
                };
                let permuted = run(&permuted_queries);
                let fail = |problem: String| {
                    render_case(
                        FULL,
                        &lowered,
                        &[
                            ("mode", format!("{mode:?}")),
                            ("divergence", problem),
                            ("batch", batch.render()),
                            (
                                "singletons",
                                singles
                                    .iter()
                                    .map(Outcome::render)
                                    .collect::<Vec<_>>()
                                    .join(" | "),
                            ),
                            ("permutation", format!("{order:?}")),
                            ("permuted batch", permuted.render()),
                        ],
                    )
                };
                compare_sparse(&expected, &batch).map_err(|problem| {
                    fail(format!("batch vs concatenated singletons: {problem}"))
                })?;
                match (&batch, &permuted) {
                    (
                        Outcome::Ok { results, .. },
                        Outcome::Ok {
                            results: permuted_results,
                            ..
                        },
                    ) => {
                        let expected_permuted = order
                            .iter()
                            .map(|index| results[*index].clone())
                            .collect::<Vec<_>>();
                        if &expected_permuted != permuted_results {
                            return Err(fail(
                                "permuted batch is not the permuted results".to_string(),
                            ));
                        }
                    }
                    (Outcome::Err { .. }, Outcome::Err { .. }) => {}
                    _ => {
                        return Err(fail(
                            "permuting the queries changed success/failure".to_string(),
                        ));
                    }
                }
            }
            Ok(())
        },
    );
    assert_exercised("metamorphic", &stats, 0.05);
}

// ===========================================================================
// Deferral (#206)
// ===========================================================================

/// Deferral thresholds the independence property runs at, besides
/// `usize::MAX` (no deferral). At 1 every reference to a rule not yet
/// evaluated defers once any expression is open, so the small generated
/// programs defer at nearly every rule reference.
const DEFERRAL_THRESHOLDS: [usize; 3] = [1, 2, 3];

/// Everything an explain or fast call returns, byte for byte: values, kinds,
/// metadata and the full explain trace, or the error with all its fields.
fn raw_sparse(request: ExecutionRequest) -> String {
    match catch_unwind(AssertUnwindSafe(|| execute_request(request))) {
        Ok(Ok(response)) => serde_json::to_string(&response).expect("responses serialize"),
        Ok(Err(error)) => format!("Err({error:?})"),
        Err(payload) => format!("PANIC {}", panic_message(payload)),
    }
}

/// Every dense output column, dtype and values, or the error, byte for byte.
fn raw_dense(program: &ProgramSpec, batch: DenseBatchSpec, outputs: &[String]) -> String {
    let (dense, _) = match compile_dense(program) {
        Ok(compiled) => compiled,
        Err(outcome) => return format!("not compiled: {}", render_dense(&outcome)),
    };
    match catch_unwind(AssertUnwindSafe(|| {
        dense.execute(&model_period(), batch, outputs)
    })) {
        // `outputs` is a hash map; order it so only content is compared.
        Ok(Ok(result)) => format!(
            "{:?}",
            result
                .outputs
                .iter()
                .map(|(name, value)| (name, format!("{value:?}")))
                .collect::<BTreeMap<_, _>>()
        ),
        Ok(Err(error)) => format!("Err({error:?})"),
        Err(payload) => format!("PANIC {}", panic_message(payload)),
    }
}

/// Run `run` with no deferral and at each of [`DEFERRAL_THRESHOLDS`]; every
/// run must return exactly what the recursive run returns, which is returned.
fn same_at_every_threshold(what: &str, run: impl Fn() -> String) -> Result<String, String> {
    let recursive = axiom_rules_engine::depth::with_suspend_depth(usize::MAX, &run);
    for threshold in DEFERRAL_THRESHOLDS {
        let deferred = axiom_rules_engine::depth::with_suspend_depth(threshold, &run);
        if deferred != recursive {
            return Err(format!(
                "{what} changed when deferring at level {threshold}\n  recursive: {recursive}\n  deferred:  {deferred}"
            ));
        }
    }
    Ok(recursive)
}

fn check_deferral_independence(
    case: &CaseG,
    profile: Profile,
    stats: &mut Stats,
) -> Result<(), String> {
    stats.cases += 1;
    let lowered = lower(case, profile);
    let mut checks = Vec::new();
    for (label, program) in [
        ("program", &lowered.program),
        ("forced program", &lowered.forced),
    ] {
        for mode in [ExecutionMode::Explain, ExecutionMode::Fast] {
            let what = format!("{label} in {mode:?} mode");
            let checked = same_at_every_threshold(&what, || {
                raw_sparse(request(
                    mode.clone(),
                    program,
                    &lowered.dataset,
                    &lowered.queries,
                ))
            });
            if let (Ok(response), "program", ExecutionMode::Explain) = (&checked, label, &mode) {
                if response.starts_with("Err(") {
                    stats.explain_err += 1;
                } else {
                    stats.explain_ok += 1;
                }
            }
            checks.push(checked);
        }
    }
    if profile.name == DENSE.name
        || profile.name == LINKED_DENSE.name
        || profile.name == DENSE_EXTREMES.name
    {
        let mut outputs = Vec::new();
        for output in lowered
            .queries
            .first()
            .map_or(&[][..], |query| &query.outputs)
        {
            if !outputs.contains(output) {
                outputs.push(output.clone());
            }
        }
        let referenced = referenced_inputs(&lowered.program);
        let batch = lower_dense_batch(case, profile, &referenced);
        let checked = same_at_every_threshold("dense", || {
            raw_dense(&lowered.program, batch.clone(), &outputs)
        });
        if let Ok(response) = &checked {
            if response.starts_with("not compiled") {
                stats.dense_declined += 1;
            } else {
                stats.dense_ran += 1;
            }
        }
        checks.push(checked);
    }
    checks
        .into_iter()
        .collect::<Result<Vec<String>, String>>()
        .map(|_| ())
        .map_err(|problem| render_case(profile, &lowered, &[("divergence", problem)]))
}

/// Deferring rules to the driver (src/depth.rs) never changes a result.
/// Explain's full response (values, kinds, metadata, trace), fast's response
/// and metadata, and dense's columns and dtypes, or the exact error each
/// reports, are identical whether every reference to a rule not yet
/// evaluated defers or none does. The forced program (every branch
/// evaluated) covers errors that laziness hides.
///
/// Each case runs every mode four times, so the property runs a fifth of
/// [`case_count`] per profile to keep the debug suite fast; the debug build
/// also defers at level 8 throughout every other test in the suite.
#[test]
fn random_programs_are_independent_of_the_deferral_threshold() {
    let cases = (case_count() / 5).max(1);
    for (name, property, profile) in [
        ("deferral: full generator", 11, FULL),
        ("deferral: relation aggregation", 12, RELATIONS),
        ("deferral: dense", 13, DENSE),
        // Aggregations over related households, whose folds evaluate rules
        // for an entity other than the row's.
        ("deferral: linked dense", 14, LINKED_DENSE),
        // `min`/`max`/`only` folds, which resume where a member deferred.
        ("deferral: related extremes", 16, RELATED_EXTREMES),
        ("deferral: dense related extremes", 17, DENSE_EXTREMES),
        ("deferral: evaluation order", 15, EVAL_ORDER),
    ] {
        let stats = run_property_cases(name, property, profile, cases, |case, stats| {
            check_deferral_independence(case, profile, stats)
        });
        assert!(report_only() || stats.cases > 0, "{name}: no cases ran");
    }
}
