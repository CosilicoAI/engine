use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use thiserror::Error;

use crate::interval_table::{IntervalTable, IntervalTableOp};
pub use crate::number::Fraction;
use crate::number::Number;

/// Pseudo-entity assigned to formula parameters with no declared entity.
/// Rules at this entity are row-constant.
pub const SCALAR_ENTITY: &str = "Scalar";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PeriodKind {
    Month,
    BenefitWeek,
    TaxYear,
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Period {
    pub kind: PeriodKind,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl Period {
    pub fn month(year: i32, month: u32) -> Self {
        let start = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month start");
        let (next_year, next_month) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let next_start =
            NaiveDate::from_ymd_opt(next_year, next_month, 1).expect("valid next month");
        let end = next_start - Duration::days(1);
        Self {
            kind: PeriodKind::Month,
            start,
            end,
        }
    }

    pub fn benefit_week(start: NaiveDate) -> Self {
        Self {
            kind: PeriodKind::BenefitWeek,
            start,
            end: start + Duration::days(6),
        }
    }

    /// Whether `end` is the first day after the period. A dataset can write
    /// January as `2026-01-01..2026-01-31` or, as the README does,
    /// `2026-01-01..2026-02-01`, which ends on the day of the month it starts on.
    fn end_is_the_next_start(&self) -> bool {
        match self.kind {
            PeriodKind::BenefitWeek => self.end - self.start == Duration::days(7),
            _ => self.end > self.start && self.end.day() == self.start.day(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Interval {
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl Interval {
    pub fn covering(period: &Period) -> Self {
        Self {
            start: period.start,
            end: period.end,
        }
    }

    pub fn contains_period(&self, period: &Period) -> bool {
        self.start <= period.start && self.end >= period.end
    }
}

/// The days that some interval covers, in the order of the starts, so that one
/// search finds an overlap. Each start stands with the latest last day so far:
/// first with every end read as a day of its interval, then with every end read
/// as the first day after it. An interval that starts and ends on one day holds
/// that day both ways, and one that ends before it starts holds none.
pub(crate) struct Spans(Vec<(NaiveDate, [NaiveDate; 2])>);

impl Spans {
    pub(crate) fn new(mut intervals: Vec<Interval>) -> Self {
        intervals.retain(|interval| interval.start <= interval.end);
        intervals.sort_by_key(|interval| interval.start);
        let mut latest = [NaiveDate::MIN; 2];
        let spans = intervals.into_iter().map(|Interval { start, end }| {
            let before = end - Duration::days((start < end).into());
            latest = [latest[0].max(end), latest[1].max(before)];
            (start, latest)
        });
        Self(spans.collect())
    }

    /// Whether some interval shares a day with `period`, reading its ends the
    /// way `period` is written.
    pub(crate) fn overlap(&self, period: &Period) -> bool {
        let next = period.end_is_the_next_start();
        let last = period.end - Duration::days(next.into());
        let started = self.0.partition_point(|(start, _)| *start <= last);
        started > 0 && self.0[started - 1].1[usize::from(next)] >= period.start
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnitKind {
    Currency { minor_units: u8 },
    Count,
    Ratio,
    Duration,
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitDef {
    pub name: String,
    pub kind: UnitKind,
}

impl UnitDef {
    pub fn currency(name: impl Into<String>, minor_units: u8) -> Self {
        Self {
            name: name.into(),
            kind: UnitKind::Currency { minor_units },
        }
    }

    pub fn count(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: UnitKind::Count,
        }
    }

    pub fn custom(name: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: UnitKind::Custom(kind.into()),
        }
    }
}

/// Rounding mode a currency rule applies to its output. Named for the
/// statutory conventions encoders declare from source text: `HalfUp`
/// (round-half-away-from-zero, the SNAP/tax default), `HalfEven` (banker's
/// rounding), `Floor` (toward negative infinity), and `Ceil` (toward positive
/// infinity). See DECISIONS.md (2026-07-03) for the opt-in contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundingMode {
    HalfUp,
    HalfEven,
    Floor,
    Ceil,
}

impl RoundingMode {
    /// The `rust_decimal` strategy that realizes this mode. `HalfUp` maps to
    /// `MidpointAwayFromZero` so a `-0.5` midpoint rounds to `-1` (away from
    /// zero), matching how benefit and tax tables treat magnitudes.
    fn strategy(self) -> RoundingStrategy {
        match self {
            Self::HalfUp => RoundingStrategy::MidpointAwayFromZero,
            Self::HalfEven => RoundingStrategy::MidpointNearestEven,
            Self::Floor => RoundingStrategy::ToNegativeInfinity,
            Self::Ceil => RoundingStrategy::ToPositiveInfinity,
        }
    }

    /// Round a decimal to `minor_units` decimal places under this mode. This is
    /// the single definition of the rounding operation; every execution path
    /// (explain, bulk fast, dense decimal) routes through it so the three paths
    /// are byte-identical on the same value.
    pub fn round_decimal(self, value: Decimal, minor_units: u8) -> Decimal {
        value.round_dp_with_strategy(u32::from(minor_units), self.strategy())
    }

    /// Canonical serialized name (the RuleSpec `rounding:` vocabulary).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HalfUp => "half_up",
            Self::HalfEven => "half_even",
            Self::Floor => "floor",
            Self::Ceil => "ceil",
        }
    }
}

/// A rule's declared output-rounding contract. Present only when an encoder
/// explicitly declares `rounding:` on the rule; absent means today's behavior
/// (no rounding). `minor_units` is resolved at compile time from the rule's
/// currency unit, so the interpreter needs no unit lookup at evaluation time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rounding {
    pub mode: RoundingMode,
    pub minor_units: u8,
}

impl Rounding {
    pub fn apply(&self, value: Decimal) -> Decimal {
        self.mode.round_decimal(value, self.minor_units)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DType {
    Judgment,
    Bool,
    Integer,
    Decimal,
    Text,
    Date,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScalarValue {
    Bool(bool),
    Integer(i64),
    Decimal(Decimal),
    /// A number inside an evaluation that is not a decimal, such as `2 / 3`.
    /// Only the evaluators make one, and what they return holds its
    /// [`Fraction::written`] decimal instead (see [`ScalarValue::written`]).
    Fraction(Fraction),
    Text(String),
    Date(NaiveDate),
}

impl ScalarValue {
    /// The value as a decimal: a number's written decimal.
    pub fn as_decimal(&self) -> Option<Decimal> {
        self.as_number().map(|number| number.written())
    }

    /// The value as the exact number the evaluators compute with.
    pub(crate) fn as_number(&self) -> Option<Number> {
        match self {
            ScalarValue::Integer(value) => Some(Number::Decimal(Decimal::from(*value))),
            ScalarValue::Decimal(value) => Some(Number::Decimal(*value)),
            ScalarValue::Fraction(value) => Some(Number::Fraction(value.clone())),
            ScalarValue::Bool(_) | ScalarValue::Text(_) | ScalarValue::Date(_) => None,
        }
    }

    /// The value outside an evaluation: a fraction becomes its written
    /// decimal, and anything else is unchanged.
    pub fn written(self) -> Self {
        match self {
            ScalarValue::Fraction(value) => ScalarValue::Decimal(value.written()),
            other => other,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ScalarValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_date(&self) -> Option<NaiveDate> {
        match self {
            ScalarValue::Date(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_index(&self) -> Option<i64> {
        match self {
            ScalarValue::Integer(value) => Some(*value),
            ScalarValue::Decimal(_) | ScalarValue::Fraction(_) => {
                self.as_number().and_then(|number| number.as_index())
            }
            _ => None,
        }
    }
}

impl From<Number> for ScalarValue {
    fn from(value: Number) -> Self {
        match value {
            Number::Decimal(value) => ScalarValue::Decimal(value),
            Number::Fraction(value) => ScalarValue::Fraction(value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgmentOutcome {
    Holds,
    NotHolds,
    Undetermined,
}

impl JudgmentOutcome {
    pub fn is_holds(self) -> bool {
        matches!(self, JudgmentOutcome::Holds)
    }
}

impl From<bool> for JudgmentOutcome {
    fn from(holds: bool) -> Self {
        if holds { Self::Holds } else { Self::NotHolds }
    }
}

/// How `and`, `or` and `exactly_one` read their items: in order, stopping at
/// the item that settles the outcome. Every evaluator folds a row with this.
/// An undetermined item settles nothing. It leaves the row undetermined unless
/// a later item settles it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Gate {
    And,
    Or,
    /// Settled, as not held, by the second item that holds. This is what the
    /// `or` of `n` `and`s gives that `exactly_one` stands for, branch `i`
    /// asserting item `i` and denying the rest. Each branch reads a prefix of
    /// the items, up to its first false term. So their first reads are in item
    /// order, and they end where every branch has failed, at the second item
    /// that holds, or at the last item.
    ExactlyOne,
}

impl Gate {
    /// Whether the gate holds before any item is read.
    pub(crate) fn start(self) -> bool {
        matches!(self, Self::And)
    }

    /// Fold in an item that holds or doesn't. False when that settles it.
    pub(crate) fn admits(self, holds: &mut bool, item: bool) -> bool {
        match self {
            Self::And => {
                *holds = item;
                item
            }
            Self::Or => {
                *holds = item;
                !item
            }
            Self::ExactlyOne => {
                let second = *holds && item;
                *holds = (*holds || item) && !second;
                !second
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparisonOp {
    Lt,
    Lte,
    Gt,
    Gte,
    Eq,
    Ne,
}

#[derive(Clone, Debug)]
pub enum RelatedValueRef {
    Input(String),
    Derived(String),
}

/// Which end of the related entities' values an
/// [`ScalarExpr::ExtremeRelated`] returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extreme {
    Min,
    Max,
}

impl Extreme {
    /// The formula builtin that lowers to this aggregate, used in diagnostics:
    /// `min`/`max`, or `min_where`/`max_where` when a `where` clause selects
    /// the members.
    pub fn call_name(self, filtered: bool) -> &'static str {
        match (self, filtered) {
            (Self::Min, false) => "min",
            (Self::Max, false) => "max",
            (Self::Min, true) => "min_where",
            (Self::Max, true) => "max_where",
        }
    }

    /// Whether `candidate` replaces `best` as the extreme so far. Ties keep
    /// `best`; callers that must not depend on member order break them
    /// separately.
    pub fn improves<T: PartialOrd>(self, candidate: &T, best: &T) -> bool {
        match self {
            Self::Min => candidate < best,
            Self::Max => candidate > best,
        }
    }
}

/// An entity id in a derived relation's predicate. Anchor and candidate use
/// the containing derivation's slot kinds; a variable uses its generator's
/// slot kind. Terms are meaningful only inside a derived relation's
/// predicate (docs/relation-roles.md, section 3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Term {
    Anchor,
    Candidate,
    /// De Bruijn index, counted from the innermost enclosing `exists`.
    Var(usize),
    /// Literal ids exist only for independent expansion oracles in unit tests.
    #[cfg(test)]
    Id(&'static str),
}

impl Term {
    /// A stable term label for diagnostics and expression descriptions.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anchor => "anchor",
            Self::Candidate => "candidate",
            Self::Var(_) => "variable",
            #[cfg(test)]
            Self::Id(id) => id,
        }
    }
}

/// Which reduction an [`ScalarExpr::OverPeriods`] applies across an entity's
/// own period axis. Valid only under the lifetime execution surface
/// (`DenseCompiledProgram::execute_lifetime`); the per-period execution paths
/// reject these because a single period has no period axis to reduce over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverPeriodsKind {
    /// Sum of the inner value across all supplied periods.
    Sum,
    /// Maximum of the inner value across all supplied periods.
    Max,
    /// Count, per entity, of the supplied periods whose inner value is nonzero
    /// (a `Bool` inner value counts `true`). The inner value IS evaluated per
    /// period and tested against zero — this is not a bare period count.
    Count,
    /// Sum of the `n` largest per-period inner values. `n` must satisfy
    /// `1 <= n <= the supplied period count` (the strict n contract): an
    /// over-length `n` would only pad with zeros — an arithmetic no-op — so it
    /// is rejected as a likely data error rather than silently summing every
    /// period. `n` must also be period-invariant.
    SumTopN,
}

impl OverPeriodsKind {
    /// The formula builtin name that lowers to this reduction, used in
    /// diagnostics (e.g. rejecting the node under per-period execution).
    pub fn as_call_name(self) -> &'static str {
        match self {
            Self::Sum => "sum_over_periods",
            Self::Max => "max_over_periods",
            Self::Count => "count_over_periods",
            Self::SumTopN => "sum_top_n_over_periods",
        }
    }
}

#[derive(Clone, Debug)]
pub enum ScalarExpr {
    InputForYear {
        input: String,
        year: i32,
    },
    Literal(ScalarValue),
    Input(String),
    /// Look up an entity's input, returning `default` if no record covers the
    /// query period. Lets RuleSpec modules evolve their input surface without
    /// forcing every caller to supply every flag or amount — common when a
    /// calculation has many optional reliefs (blind person's allowance,
    /// marriage allowance transfer, country of residence, Gift Aid, etc.).
    InputOrElse {
        name: String,
        default: ScalarValue,
    },
    Derived(String),
    ParameterLookup {
        parameter: String,
        index: Box<ScalarExpr>,
    },
    IntervalTable {
        table: String,
        op: IntervalTableOp,
        input: Box<ScalarExpr>,
    },
    Add(Vec<ScalarExpr>),
    Sub(Box<ScalarExpr>, Box<ScalarExpr>),
    Mul(Box<ScalarExpr>, Box<ScalarExpr>),
    Div(Box<ScalarExpr>, Box<ScalarExpr>),
    Max(Vec<ScalarExpr>),
    Min(Vec<ScalarExpr>),
    Ceil(Box<ScalarExpr>),
    Floor(Box<ScalarExpr>),
    /// Convert whole Gregorian calendar-year units to exact month units.
    CalendarYearsToMonths {
        years: Box<ScalarExpr>,
    },
    PeriodStart,
    PeriodEnd,
    DateAddDays {
        date: Box<ScalarExpr>,
        days: Box<ScalarExpr>,
    },
    DateAddMonths {
        date: Box<ScalarExpr>,
        months: Box<ScalarExpr>,
    },
    DateAddYears {
        date: Box<ScalarExpr>,
        years: Box<ScalarExpr>,
    },
    DaysBetween {
        from: Box<ScalarExpr>,
        to: Box<ScalarExpr>,
    },
    OnlyRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRef,
    },
    CountRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        where_clause: Option<Box<JudgmentExpr>>,
    },
    SumRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRef,
        where_clause: Option<Box<JudgmentExpr>>,
    },
    /// The least or greatest `value` over the related entities `where`
    /// selects (`min(r.f)`, `max_where(r, f, p)`). Members resolve as for
    /// [`ScalarExpr::SumRelated`]. Numbers compare numerically and dates
    /// chronologically; with no selected member the evaluation fails rather
    /// than inventing a value.
    ExtremeRelated {
        extreme: Extreme,
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRef,
        where_clause: Option<Box<JudgmentExpr>>,
    },
    /// The `value` of the one related entity `where` selects (`only(r.f)`).
    /// Members resolve as for [`ScalarExpr::SumRelated`]; zero members or
    /// more than one fail the evaluation, so it never returns a default.
    SingleRelated {
        relation: String,
        current_slot: usize,
        related_slot: usize,
        value: RelatedValueRef,
        where_clause: Option<Box<JudgmentExpr>>,
    },
    If {
        condition: Box<JudgmentExpr>,
        then_expr: Box<ScalarExpr>,
        else_expr: Box<ScalarExpr>,
    },
    /// The fallback of a `match` without a `_ =>` arm: an error naming the
    /// subject's value and the arms. Lowering places it as the innermost
    /// `else` of the match's comparison chain, so an evaluation reaches it
    /// only when no pattern matched.
    NoMatch {
        subject: Box<ScalarExpr>,
        patterns: Vec<ScalarExpr>,
    },
    /// Reduction over an entity's own period axis (lifetime execution only).
    /// `value` is the inner per-period expression, evaluated once per supplied
    /// period; `n` is present only for [`OverPeriodsKind::SumTopN`] and gives
    /// the number of largest per-period values to sum. The per-period execution
    /// paths reject this node — it is meaningful only when a batch is supplied
    /// per period through `execute_lifetime`.
    OverPeriods {
        kind: OverPeriodsKind,
        value: Box<ScalarExpr>,
        n: Option<Box<ScalarExpr>>,
    },
    /// `t.name` for an input: the input read at the term's id. Valid only in
    /// a derived relation's predicate, outside any aggregation's `where`
    /// clause or aggregated value.
    RoleInput {
        term: Term,
        name: String,
    },
    /// `t.name` for a scalar derived rule: the rule evaluated at the term's
    /// id. The rule's entity is the term's kind (checked at compile).
    RoleDerived {
        term: Term,
        name: String,
    },
}

#[derive(Clone, Debug)]
pub enum JudgmentExpr {
    Comparison {
        left: ScalarExpr,
        op: ComparisonOp,
        right: ScalarExpr,
    },
    Derived(String),
    RelationMember {
        relation: String,
        current_slot: usize,
        related_slot: usize,
    },
    /// A tuple test whose arguments follow the relation's declared slot order.
    RelationAtom {
        relation: String,
        terms: Vec<Term>,
    },
    /// Finite disjunction over the generator's variable slot. Other generator
    /// terms address the enclosing environment; the body binds `Var(0)`.
    Exists {
        relation: String,
        terms: Vec<Term>,
        variable_slot: usize,
        body: Box<JudgmentExpr>,
    },
    /// Compare the ids of two terms of the same entity kind.
    SameEntity {
        left: Term,
        right: Term,
        negated: bool,
    },
    And(Vec<JudgmentExpr>),
    Or(Vec<JudgmentExpr>),
    /// Holds when exactly one item holds (see [`Gate::ExactlyOne`]).
    ExactlyOne(Vec<JudgmentExpr>),
    Not(Box<JudgmentExpr>),
    /// `t.name` for a judgment derived rule, evaluated at the term's id. The
    /// same scope and kind rules as [`ScalarExpr::RoleDerived`] apply.
    RoleDerived {
        term: Term,
        name: String,
    },
}

#[derive(Clone, Debug)]
pub enum DerivedSemantics {
    Scalar(ScalarExpr),
    Judgment(JudgmentExpr),
}

#[derive(Clone, Debug)]
pub struct DerivedVersion {
    pub effective_from: NaiveDate,
    pub effective_to: Option<NaiveDate>,
    pub semantics: DerivedSemantics,
}

impl DerivedVersion {
    pub fn applies_at(&self, date: NaiveDate) -> bool {
        self.effective_from <= date && self.effective_to.is_none_or(|end| date <= end)
    }
}

#[derive(Clone, Debug)]
pub struct Derived {
    pub id: Option<String>,
    pub name: String,
    pub entity: String,
    pub dtype: DType,
    pub unit: Option<String>,
    /// Output-rounding contract, resolved at compile time when the rule
    /// declares `rounding:` AND its `unit` is `Currency`. `None` means today's
    /// behavior: no rounding is applied. Held on the model (not looked up from
    /// the unit at evaluation time) so every execution path applies exactly the
    /// same operation without re-resolving units.
    pub rounding: Option<Rounding>,
    pub source: Option<String>,
    pub source_url: Option<String>,
    /// Corpus provision path of the rule's origin module, for joining the
    /// rule to its legal source. Descriptive only; never read by execution.
    pub corpus_citation_path: Option<String>,
    pub semantics: DerivedSemantics,
    pub versions: Vec<DerivedVersion>,
}

impl Derived {
    pub fn semantics_at(&self, period: &Period) -> Option<&DerivedSemantics> {
        if self.versions.is_empty() {
            return Some(&self.semantics);
        }
        self.version_at(period.start)
            .map(|(_, version)| &version.semantics)
    }

    /// Original version index and applicable semantics. `ProgramSpec` refuses
    /// versions that start together; in a `Program` built directly, the last
    /// of them wins.
    pub fn version_at(&self, date: NaiveDate) -> Option<(usize, &DerivedVersion)> {
        self.versions
            .iter()
            .enumerate()
            .filter(|(_, version)| version.applies_at(date))
            .max_by_key(|(_, version)| version.effective_from)
    }
}

#[derive(Clone, Debug)]
pub struct RelationSchema {
    pub name: String,
    pub arity: usize,
    /// Declared entity kind for each tuple position. Empty means the relation
    /// predates slot typing or otherwise leaves its positions undeclared.
    pub slot_entities: Vec<String>,
    pub derivation: Option<RelationDerivation>,
}

#[derive(Clone, Debug)]
pub struct RelationPathStep {
    pub relation: String,
    pub from_slot: usize,
    pub to_slot: usize,
}

#[derive(Clone, Debug)]
pub struct RelationDerivation {
    pub source_relation: Option<String>,
    pub source_path: Option<Vec<RelationPathStep>>,
    pub current_slot: usize,
    pub related_slot: usize,
    pub entity: Option<String>,
    pub member_relation: Option<String>,
    pub slot_entities: Vec<String>,
    pub predicate: JudgmentExpr,
}

impl RelationDerivation {
    /// Relation edges read to generate candidates, in source order.
    pub fn source_relations(&self) -> impl Iterator<Item = &str> {
        self.source_relation.as_deref().into_iter().chain(
            self.source_path
                .iter()
                .flatten()
                .map(|step| step.relation.as_str()),
        )
    }
}

#[derive(Clone, Debug)]
pub struct ParameterVersion {
    pub effective_from: NaiveDate,
    pub effective_to: Option<NaiveDate>,
    pub values: BTreeMap<i64, ScalarValue>,
}

impl ParameterVersion {
    pub fn applies_at(&self, date: NaiveDate) -> bool {
        self.effective_from <= date && self.effective_to.is_none_or(|end| date <= end)
    }
}

#[derive(Clone, Debug)]
pub struct IndexedParameter {
    pub id: Option<String>,
    pub name: String,
    pub unit: Option<String>,
    pub indexed_by: Option<String>,
    pub source: Option<String>,
    pub source_url: Option<String>,
    /// Corpus provision path of the parameter's origin module, for joining
    /// the parameter to its legal source. Descriptive only; never read by
    /// execution.
    pub corpus_citation_path: Option<String>,
    pub versions: Vec<ParameterVersion>,
}

impl IndexedParameter {
    /// Select the whole legal table version before looking up historical keys.
    pub fn version_at(&self, date: NaiveDate) -> Option<(usize, &ParameterVersion)> {
        self.versions
            .iter()
            .enumerate()
            .filter(|(_, version)| version.applies_at(date))
            .max_by_key(|(_, version)| version.effective_from)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub selected_year_inputs: HashMap<String, crate::selected_year::SelectedYearInput>,
    pub units: HashMap<String, UnitDef>,
    pub relations: HashMap<String, RelationSchema>,
    pub parameters: HashMap<String, IndexedParameter>,
    pub interval_tables: HashMap<String, IntervalTable>,
    pub derived: HashMap<String, Derived>,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("duplicate {namespace} name `{name}`")]
pub struct NamespaceCollisionError {
    pub namespace: &'static str,
    pub name: String,
}

fn insert_unique<T>(
    namespace: &'static str,
    values: &mut HashMap<String, T>,
    name: String,
    value: T,
) -> Result<(), NamespaceCollisionError> {
    match values.entry(name.clone()) {
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(value);
            Ok(())
        }
        std::collections::hash_map::Entry::Occupied(_) => {
            Err(NamespaceCollisionError { namespace, name })
        }
    }
}

impl Program {
    pub fn add_unit(&mut self, unit: UnitDef) -> Result<(), NamespaceCollisionError> {
        insert_unique("unit", &mut self.units, unit.name.clone(), unit)
    }

    pub fn add_relation(
        &mut self,
        name: impl Into<String>,
        arity: usize,
    ) -> Result<(), NamespaceCollisionError> {
        self.add_relation_schema(RelationSchema {
            name: name.into(),
            arity,
            slot_entities: Vec::new(),
            derivation: None,
        })
    }

    pub fn add_relation_schema(
        &mut self,
        schema: RelationSchema,
    ) -> Result<(), NamespaceCollisionError> {
        insert_unique("relation", &mut self.relations, schema.name.clone(), schema)
    }

    pub fn add_parameter(
        &mut self,
        parameter: IndexedParameter,
    ) -> Result<(), NamespaceCollisionError> {
        insert_unique(
            "parameter",
            &mut self.parameters,
            parameter.name.clone(),
            parameter,
        )
    }

    pub fn add_interval_table(
        &mut self,
        table: IntervalTable,
    ) -> Result<(), NamespaceCollisionError> {
        insert_unique(
            "interval table",
            &mut self.interval_tables,
            table.name.clone(),
            table,
        )
    }

    pub fn add_derived(&mut self, derived: Derived) -> Result<(), NamespaceCollisionError> {
        insert_unique(
            "derived rule",
            &mut self.derived,
            derived.name.clone(),
            derived,
        )
    }

    /// `minor_units` of a declared currency unit by name, or `None` if the unit
    /// is undeclared or is not a currency. Used to resolve a rule's rounding
    /// scale from its `unit` at compile time.
    pub fn currency_minor_units(&self, unit_name: &str) -> Option<u8> {
        match self.units.get(unit_name).map(|unit| &unit.kind) {
            Some(UnitKind::Currency { minor_units }) => Some(*minor_units),
            _ => None,
        }
    }

    /// Whether the program opts into the relation-role supplied-tuple contract.
    /// Inspect every version too, independent of the period being evaluated.
    pub fn uses_relation_roles(&self) -> bool {
        self.has_relation_construct(false)
    }

    /// Atoms require strict tuple binding, unlike qualified reads alone.
    pub fn uses_relation_atoms(&self) -> bool {
        self.has_relation_construct(true)
    }

    fn has_relation_construct(&self, atoms_only: bool) -> bool {
        self.relations.values().any(|relation| {
            relation.derivation.as_ref().is_some_and(|derivation| {
                derivation.source_path.is_some()
                    || judgment_has_relation_construct(&derivation.predicate, atoms_only)
            })
        }) || self.derived.values().any(|derived| {
            std::iter::once(&derived.semantics)
                .chain(derived.versions.iter().map(|version| &version.semantics))
                .any(|semantics| match semantics {
                    DerivedSemantics::Scalar(expr) => {
                        scalar_has_relation_construct(expr, atoms_only)
                    }
                    DerivedSemantics::Judgment(expr) => {
                        judgment_has_relation_construct(expr, atoms_only)
                    }
                })
        })
    }

    pub fn resolve_derived_name(&self, reference: &str) -> Option<String> {
        if let Some(derived) = self
            .derived
            .values()
            .find(|derived| derived.id.as_deref() == Some(reference))
        {
            return Some(derived.name.clone());
        }
        let derived = self.derived.get(reference)?;
        if derived.id.is_none() {
            Some(reference.to_string())
        } else {
            None
        }
    }

    pub fn resolve_parameter_name(&self, reference: &str) -> Option<String> {
        if let Some(parameter) = self
            .parameters
            .values()
            .find(|parameter| parameter.id.as_deref() == Some(reference))
        {
            return Some(parameter.name.clone());
        }
        let parameter = self.parameters.get(reference)?;
        if parameter.id.is_none() {
            Some(reference.to_string())
        } else {
            None
        }
    }

    /// Resolve only runtime input slots, never derived rules or parameters.
    pub fn resolve_input_name(&self, reference: &str) -> Option<String> {
        let input_catalog = self.input_catalog();
        self.resolve_input_name_with_catalog(reference, &input_catalog)
    }

    pub(crate) fn resolve_input_name_with_catalog(
        &self,
        reference: &str,
        input_catalog: &BTreeMap<String, Vec<String>>,
    ) -> Option<String> {
        if !reference.contains('#') {
            return input_catalog
                .get(reference)
                .is_some_and(|request_names| request_names.iter().any(|name| name == reference))
                .then(|| reference.to_string());
        }

        let public_reference = PublicReference::parse(reference)?;
        if let Some(input_name) = public_reference.fragment.strip_prefix("input.") {
            return input_catalog
                .get(input_name)
                .is_some_and(|request_names| request_names.iter().any(|name| name == reference))
                .then(|| input_name.to_string());
        }

        None
    }

    pub fn resolve_relation_name(&self, reference: &str) -> Option<String> {
        if self.relations.contains_key(reference) {
            return Some(reference.to_string());
        }
        if !self.has_public_ids() {
            return self
                .relations
                .contains_key(reference)
                .then(|| reference.to_string());
        }

        let public_reference = PublicReference::parse(reference)?;
        let relation_name = public_reference.fragment.strip_prefix("relation.")?;
        self.relations
            .contains_key(relation_name)
            .then(|| relation_name.to_string())
    }

    pub fn public_derived_key(&self, name: &str) -> String {
        self.derived
            .get(name)
            .and_then(|derived| derived.id.clone())
            .unwrap_or_else(|| name.to_string())
    }

    fn has_public_ids(&self) -> bool {
        self.derived.values().any(|derived| derived.id.is_some())
            || self
                .parameters
                .values()
                .any(|parameter| parameter.id.is_some())
            || self
                .interval_tables
                .values()
                .any(|table| table.id.is_some())
    }

    /// Canonical request names for every runtime input slot. Originless
    /// synthesized rules expose the bare slot; atomic rules expose only the
    /// exact owning `<module>#input.<slot>` name. A shared slot may therefore
    /// have multiple allowed request names.
    pub fn input_catalog(&self) -> BTreeMap<String, Vec<String>> {
        self.input_catalog_with_index_labels(true)
    }

    /// Request names from expression read sites, retaining their module
    /// owners. An unused parameter's `indexed_by` label contributes nothing.
    pub(crate) fn input_read_catalog(&self) -> BTreeMap<String, Vec<String>> {
        self.input_catalog_with_index_labels(false)
    }

    fn input_catalog_with_index_labels(
        &self,
        include_index_labels: bool,
    ) -> BTreeMap<String, Vec<String>> {
        let mut catalog: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for derived in self.derived.values() {
            let mut slots = HashSet::new();
            collect_input_slots_from_semantics(&derived.semantics, &mut slots);
            for version in &derived.versions {
                collect_input_slots_from_semantics(&version.semantics, &mut slots);
            }
            for slot in slots {
                let request_name = derived
                    .id
                    .as_deref()
                    .and_then(public_rule_target)
                    .map_or_else(
                        || slot.to_string(),
                        |target| format!("{target}#input.{slot}"),
                    );
                catalog
                    .entry(slot.to_string())
                    .or_default()
                    .insert(request_name);
            }
        }
        // A relation predicate can be the only consumer of an input slot.
        // Bind that slot to the relation's owner just like a derived rule's
        // direct inputs; callers must not borrow an importing module's id.
        for relation in self.relations.values() {
            let Some(derivation) = &relation.derivation else {
                continue;
            };
            let mut slots = HashSet::new();
            collect_input_slots_from_judgment_expr(&derivation.predicate, &mut slots);
            for slot in slots {
                let request_name = public_rule_target(&relation.name).map_or_else(
                    || slot.to_string(),
                    |target| format!("{target}#input.{slot}"),
                );
                catalog
                    .entry(slot.to_string())
                    .or_default()
                    .insert(request_name);
            }
        }
        if include_index_labels {
            for parameter in self.parameters.values() {
                let Some(slot) = parameter.indexed_by.as_deref() else {
                    continue;
                };
                let request_name = parameter
                    .id
                    .as_deref()
                    .and_then(public_rule_target)
                    .map_or_else(
                        || slot.to_string(),
                        |target| format!("{target}#input.{slot}"),
                    );
                catalog
                    .entry(slot.to_string())
                    .or_default()
                    .insert(request_name);
            }
        }
        catalog
            .into_iter()
            .map(|(slot, request_names)| (slot, request_names.into_iter().collect()))
            .collect()
    }
}

struct PublicReference<'a> {
    fragment: &'a str,
}

impl<'a> PublicReference<'a> {
    fn parse(reference: &'a str) -> Option<Self> {
        let (target, fragment) = reference.split_once('#')?;
        if reference != reference.trim()
            || fragment.is_empty()
            || fragment.contains('#')
            || crate::rulespec::validate_module_target(target).is_err()
        {
            return None;
        }
        Some(Self { fragment })
    }
}

pub(crate) fn public_rule_target(id: &str) -> Option<&str> {
    let (target, fragment) = id.split_once('#')?;
    (!fragment.is_empty()).then_some(target)
}

fn collect_input_slots_from_semantics<'a>(
    semantics: &'a DerivedSemantics,
    slots: &mut HashSet<&'a str>,
) {
    match semantics {
        DerivedSemantics::Scalar(expr) => collect_input_slots_from_scalar_expr(expr, slots),
        DerivedSemantics::Judgment(expr) => collect_input_slots_from_judgment_expr(expr, slots),
    }
}

fn collect_input_slots_from_scalar_expr<'a>(expr: &'a ScalarExpr, slots: &mut HashSet<&'a str>) {
    match expr {
        ScalarExpr::Literal(_)
        | ScalarExpr::Derived(_)
        | ScalarExpr::PeriodStart
        | ScalarExpr::PeriodEnd => {}
        ScalarExpr::InputForYear { input, .. } => {
            slots.insert(
                input
                    .rsplit_once("#input.")
                    .map_or(input.as_str(), |(_, slot)| slot),
            );
        }
        ScalarExpr::Input(name) => {
            slots.insert(name.as_str());
        }
        ScalarExpr::InputOrElse { name, .. } => {
            slots.insert(name.as_str());
        }
        // An input read only through a term enters the catalog as a bare
        // read does, under the owning relation's request name.
        ScalarExpr::RoleInput { name, .. } => {
            slots.insert(name.as_str());
        }
        ScalarExpr::RoleDerived { .. } => {}
        ScalarExpr::ParameterLookup { index, .. }
        | ScalarExpr::IntervalTable { input: index, .. } => {
            collect_input_slots_from_scalar_expr(index, slots);
        }
        ScalarExpr::Add(items) | ScalarExpr::Max(items) | ScalarExpr::Min(items) => {
            for item in items {
                collect_input_slots_from_scalar_expr(item, slots);
            }
        }
        ScalarExpr::Sub(left, right)
        | ScalarExpr::Mul(left, right)
        | ScalarExpr::Div(left, right) => {
            collect_input_slots_from_scalar_expr(left, slots);
            collect_input_slots_from_scalar_expr(right, slots);
        }
        ScalarExpr::Ceil(value)
        | ScalarExpr::Floor(value)
        | ScalarExpr::CalendarYearsToMonths { years: value } => {
            collect_input_slots_from_scalar_expr(value, slots);
        }
        ScalarExpr::DateAddDays { date, days } => {
            collect_input_slots_from_scalar_expr(date, slots);
            collect_input_slots_from_scalar_expr(days, slots);
        }
        ScalarExpr::DateAddMonths { date, months } => {
            collect_input_slots_from_scalar_expr(date, slots);
            collect_input_slots_from_scalar_expr(months, slots);
        }
        ScalarExpr::DateAddYears { date, years } => {
            collect_input_slots_from_scalar_expr(date, slots);
            collect_input_slots_from_scalar_expr(years, slots);
        }
        ScalarExpr::DaysBetween { from, to } => {
            collect_input_slots_from_scalar_expr(from, slots);
            collect_input_slots_from_scalar_expr(to, slots);
        }
        ScalarExpr::OnlyRelated { value, .. } => {
            if let RelatedValueRef::Input(name) = value {
                slots.insert(name.as_str());
            }
        }
        ScalarExpr::CountRelated { where_clause, .. } => {
            if let Some(where_clause) = where_clause {
                collect_input_slots_from_judgment_expr(where_clause, slots);
            }
        }
        ScalarExpr::SumRelated {
            value,
            where_clause,
            ..
        }
        | ScalarExpr::ExtremeRelated {
            value,
            where_clause,
            ..
        }
        | ScalarExpr::SingleRelated {
            value,
            where_clause,
            ..
        } => {
            if let RelatedValueRef::Input(name) = value {
                slots.insert(name.as_str());
            }
            if let Some(where_clause) = where_clause {
                collect_input_slots_from_judgment_expr(where_clause, slots);
            }
        }
        ScalarExpr::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_input_slots_from_judgment_expr(condition, slots);
            collect_input_slots_from_scalar_expr(then_expr, slots);
            collect_input_slots_from_scalar_expr(else_expr, slots);
        }
        ScalarExpr::NoMatch { subject, patterns } => {
            collect_input_slots_from_scalar_expr(subject, slots);
            for pattern in patterns {
                collect_input_slots_from_scalar_expr(pattern, slots);
            }
        }
        ScalarExpr::OverPeriods { value, n, .. } => {
            collect_input_slots_from_scalar_expr(value, slots);
            if let Some(n) = n {
                collect_input_slots_from_scalar_expr(n, slots);
            }
        }
    }
}

// Keep this walk exhaustive: new relation constructs must opt into binding's
// contract even when nested in a scalar conditional or an inactive version.
// Only variants a ProgramSpec could not express before relation roles count.
// A predicate's `parameter_lookup` is not one: raw ProgramSpec programs have
// always been able to build it, and they keep the union of supplied tuples.
fn judgment_has_relation_construct(expr: &JudgmentExpr, atoms_only: bool) -> bool {
    match expr {
        JudgmentExpr::RelationAtom { .. } | JudgmentExpr::Exists { .. } => true,
        JudgmentExpr::SameEntity { .. } | JudgmentExpr::RoleDerived { .. } => !atoms_only,
        JudgmentExpr::Derived(_) | JudgmentExpr::RelationMember { .. } => false,
        JudgmentExpr::Comparison { left, right, .. } => {
            scalar_has_relation_construct(left, atoms_only)
                || scalar_has_relation_construct(right, atoms_only)
        }
        JudgmentExpr::And(items) | JudgmentExpr::Or(items) | JudgmentExpr::ExactlyOne(items) => {
            items
                .iter()
                .any(|item| judgment_has_relation_construct(item, atoms_only))
        }
        JudgmentExpr::Not(item) => judgment_has_relation_construct(item, atoms_only),
    }
}

fn scalar_has_relation_construct(expr: &ScalarExpr, atoms_only: bool) -> bool {
    let scalar = |expr| scalar_has_relation_construct(expr, atoms_only);
    match expr {
        ScalarExpr::RoleInput { .. } | ScalarExpr::RoleDerived { .. } => !atoms_only,
        ScalarExpr::Literal(_)
        | ScalarExpr::Input(_)
        | ScalarExpr::InputOrElse { .. }
        | ScalarExpr::Derived(_)
        | ScalarExpr::InputForYear { .. }
        | ScalarExpr::PeriodStart
        | ScalarExpr::PeriodEnd
        | ScalarExpr::OnlyRelated { .. } => false,
        ScalarExpr::ParameterLookup { index, .. }
        | ScalarExpr::IntervalTable { input: index, .. } => scalar(index),
        ScalarExpr::Add(items) | ScalarExpr::Min(items) | ScalarExpr::Max(items) => {
            items.iter().any(scalar)
        }
        ScalarExpr::Sub(left, right)
        | ScalarExpr::Mul(left, right)
        | ScalarExpr::Div(left, right) => scalar(left) || scalar(right),
        ScalarExpr::Ceil(value)
        | ScalarExpr::Floor(value)
        | ScalarExpr::CalendarYearsToMonths { years: value } => scalar(value),
        ScalarExpr::DateAddDays { date, days } => scalar(date) || scalar(days),
        ScalarExpr::DateAddMonths { date, months } => scalar(date) || scalar(months),
        ScalarExpr::DateAddYears { date, years } => scalar(date) || scalar(years),
        ScalarExpr::DaysBetween { from, to } => scalar(from) || scalar(to),
        ScalarExpr::CountRelated { where_clause, .. }
        | ScalarExpr::SumRelated { where_clause, .. }
        | ScalarExpr::ExtremeRelated { where_clause, .. }
        | ScalarExpr::SingleRelated { where_clause, .. } => where_clause
            .as_ref()
            .is_some_and(|predicate| judgment_has_relation_construct(predicate, atoms_only)),
        ScalarExpr::If {
            condition,
            then_expr,
            else_expr,
        } => {
            judgment_has_relation_construct(condition, atoms_only)
                || scalar(then_expr)
                || scalar(else_expr)
        }
        ScalarExpr::NoMatch { subject, patterns } => scalar(subject) || patterns.iter().any(scalar),
        ScalarExpr::OverPeriods { value, n, .. } => {
            scalar(value) || n.as_ref().is_some_and(|n| scalar(n))
        }
    }
}

/// The rules and relations an expression reads by name.
#[derive(Default)]
pub(crate) struct Reads<'a> {
    pub(crate) rules: Vec<&'a str>,
    pub(crate) relations: Vec<&'a str>,
}

/// An over-periods reduction in `expr` itself: on any branch, in a condition,
/// a `where` clause or a top-N count. `reads` gains what the walk passed, all
/// of `expr` when it holds none: a rule or a relation can hold one in turn.
pub(crate) fn scalar_reduction<'a>(
    expr: &'a ScalarExpr,
    reads: &mut Reads<'a>,
) -> Option<OverPeriodsKind> {
    match expr {
        ScalarExpr::OverPeriods { kind, .. } => Some(*kind),
        ScalarExpr::Derived(name) | ScalarExpr::RoleDerived { name, .. } => {
            reads.rules.push(name);
            None
        }
        ScalarExpr::Literal(_)
        | ScalarExpr::Input(_)
        | ScalarExpr::InputOrElse { .. }
        | ScalarExpr::InputForYear { .. }
        | ScalarExpr::RoleInput { .. }
        | ScalarExpr::PeriodStart
        | ScalarExpr::PeriodEnd => None,
        ScalarExpr::ParameterLookup { index: value, .. }
        | ScalarExpr::IntervalTable { input: value, .. }
        | ScalarExpr::Ceil(value)
        | ScalarExpr::Floor(value)
        | ScalarExpr::CalendarYearsToMonths { years: value } => scalar_reduction(value, reads),
        ScalarExpr::Add(items) | ScalarExpr::Max(items) | ScalarExpr::Min(items) => {
            items.iter().find_map(|item| scalar_reduction(item, reads))
        }
        ScalarExpr::Sub(left, right)
        | ScalarExpr::Mul(left, right)
        | ScalarExpr::Div(left, right)
        | ScalarExpr::DateAddDays {
            date: left,
            days: right,
        }
        | ScalarExpr::DateAddMonths {
            date: left,
            months: right,
        }
        | ScalarExpr::DateAddYears {
            date: left,
            years: right,
        }
        | ScalarExpr::DaysBetween {
            from: left,
            to: right,
        } => scalar_reduction(left, reads).or_else(|| scalar_reduction(right, reads)),
        ScalarExpr::CountRelated {
            relation,
            where_clause,
            ..
        } => related_reduction(relation, None, where_clause.as_deref(), reads),
        ScalarExpr::OnlyRelated {
            relation, value, ..
        } => related_reduction(relation, Some(value), None, reads),
        ScalarExpr::SumRelated {
            relation,
            value,
            where_clause,
            ..
        }
        | ScalarExpr::ExtremeRelated {
            relation,
            value,
            where_clause,
            ..
        }
        | ScalarExpr::SingleRelated {
            relation,
            value,
            where_clause,
            ..
        } => related_reduction(relation, Some(value), where_clause.as_deref(), reads),
        ScalarExpr::If {
            condition,
            then_expr,
            else_expr,
        } => judgment_reduction(condition, reads)
            .or_else(|| scalar_reduction(then_expr, reads))
            .or_else(|| scalar_reduction(else_expr, reads)),
        // Patterns here are diagnostic labels. The actual comparisons live in the If conditions.
        ScalarExpr::NoMatch { subject, .. } => scalar_reduction(subject, reads),
    }
}

fn related_reduction<'a>(
    relation: &'a str,
    value: Option<&'a RelatedValueRef>,
    where_clause: Option<&'a JudgmentExpr>,
    reads: &mut Reads<'a>,
) -> Option<OverPeriodsKind> {
    reads.relations.push(relation);
    if let Some(RelatedValueRef::Derived(name)) = value {
        reads.rules.push(name);
    }
    where_clause.and_then(|clause| judgment_reduction(clause, reads))
}

/// [`scalar_reduction`] in a judgment.
pub(crate) fn judgment_reduction<'a>(
    expr: &'a JudgmentExpr,
    reads: &mut Reads<'a>,
) -> Option<OverPeriodsKind> {
    match expr {
        JudgmentExpr::Comparison { left, right, .. } => {
            scalar_reduction(left, reads).or_else(|| scalar_reduction(right, reads))
        }
        JudgmentExpr::Derived(name) | JudgmentExpr::RoleDerived { name, .. } => {
            reads.rules.push(name);
            None
        }
        JudgmentExpr::RelationMember { relation, .. }
        | JudgmentExpr::RelationAtom { relation, .. } => {
            reads.relations.push(relation);
            None
        }
        JudgmentExpr::SameEntity { .. } => None,
        JudgmentExpr::And(items) | JudgmentExpr::Or(items) | JudgmentExpr::ExactlyOne(items) => {
            items
                .iter()
                .find_map(|item| judgment_reduction(item, reads))
        }
        JudgmentExpr::Not(item) => judgment_reduction(item, reads),
        JudgmentExpr::Exists { relation, body, .. } => {
            reads.relations.push(relation);
            judgment_reduction(body, reads)
        }
    }
}

fn collect_input_slots_from_judgment_expr<'a>(
    expr: &'a JudgmentExpr,
    slots: &mut HashSet<&'a str>,
) {
    match expr {
        JudgmentExpr::Comparison { left, right, .. } => {
            collect_input_slots_from_scalar_expr(left, slots);
            collect_input_slots_from_scalar_expr(right, slots);
        }
        JudgmentExpr::Derived(_)
        | JudgmentExpr::RoleDerived { .. }
        | JudgmentExpr::RelationMember { .. }
        | JudgmentExpr::RelationAtom { .. }
        | JudgmentExpr::SameEntity { .. } => {}
        JudgmentExpr::And(items) | JudgmentExpr::Or(items) | JudgmentExpr::ExactlyOne(items) => {
            for item in items {
                collect_input_slots_from_judgment_expr(item, slots);
            }
        }
        JudgmentExpr::Not(item) | JudgmentExpr::Exists { body: item, .. } => {
            collect_input_slots_from_judgment_expr(item, slots);
        }
    }
}

#[derive(Clone, Debug)]
pub struct InputRecord {
    pub name: String,
    pub entity: String,
    pub entity_id: String,
    pub interval: Interval,
    pub value: ScalarValue,
}

#[derive(Clone, Debug)]
pub struct RelationRecord {
    pub name: String,
    pub tuple: Vec<String>,
    pub interval: Interval,
}

#[derive(Clone, Debug, Default)]
pub struct DataSet {
    pub inputs: Vec<InputRecord>,
    pub relations: Vec<RelationRecord>,
}

impl DataSet {
    pub fn add_input(
        &mut self,
        name: impl Into<String>,
        entity: impl Into<String>,
        entity_id: impl Into<String>,
        interval: Interval,
        value: ScalarValue,
    ) {
        self.inputs.push(InputRecord {
            name: name.into(),
            entity: entity.into(),
            entity_id: entity_id.into(),
            interval,
            value,
        });
    }

    pub fn add_relation(
        &mut self,
        name: impl Into<String>,
        tuple: Vec<String>,
        interval: Interval,
    ) {
        self.relations.push(RelationRecord {
            name: name.into(),
            tuple,
            interval,
        });
    }
}

pub fn year_start(year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, 1, 1).expect("valid year start")
}

pub fn year_of(period: &Period) -> i32 {
    period.start.year()
}

#[cfg(test)]
mod span_tests {
    use super::{Duration, Interval, NaiveDate, Period, PeriodKind, Spans};

    fn date(text: &str) -> NaiveDate {
        text.parse().expect("a date")
    }

    fn overlap(records: &[(NaiveDate, NaiveDate)], period: &Period) -> bool {
        let intervals = records.iter().map(|&(start, end)| Interval { start, end });
        Spans::new(intervals.collect()).overlap(period)
    }

    /// Each period as both conventions write it: a month, a tax year that
    /// starts on April 6, a benefit week and a single day.
    #[test]
    fn a_record_counts_on_every_day_of_the_period_and_on_no_other() {
        let day = || PeriodKind::Custom("day".into());
        for (kind, start, last, end) in [
            (PeriodKind::Month, "2026-01-01", "2026-01-31", "2026-01-31"),
            (PeriodKind::Month, "2026-01-01", "2026-01-31", "2026-02-01"),
            (PeriodKind::Month, "2028-02-01", "2028-02-29", "2028-02-29"),
            (PeriodKind::Month, "2028-02-01", "2028-02-29", "2028-03-01"),
            (
                PeriodKind::TaxYear,
                "2026-04-06",
                "2027-04-05",
                "2027-04-05",
            ),
            (
                PeriodKind::TaxYear,
                "2026-04-06",
                "2027-04-05",
                "2027-04-06",
            ),
            (
                PeriodKind::BenefitWeek,
                "2026-01-05",
                "2026-01-11",
                "2026-01-11",
            ),
            (
                PeriodKind::BenefitWeek,
                "2026-01-05",
                "2026-01-11",
                "2026-01-12",
            ),
            (day(), "2026-01-05", "2026-01-05", "2026-01-05"),
        ] {
            let (first, last, end) = (date(start), date(last), date(end));
            let period = Period {
                kind,
                start: first,
                end,
            };
            let one = Duration::days(1);
            let next = last + one;
            for day in first.iter_days().take_while(|day| *day <= last) {
                assert!(overlap(&[(day, day)], &period), "{day} {period:?}");
            }
            for day in [first - one, next] {
                assert!(!overlap(&[(day, day)], &period), "{day} {period:?}");
            }
            // The neighbours, written as the period is.
            let written = if end == last { one } else { Duration::zero() };
            let neighbours = [
                (first - Duration::days(30), first - written),
                (next, next + Duration::days(30)),
            ];
            assert!(!overlap(&neighbours, &period), "{period:?}");
            // A record that ends before it starts holds no day.
            if first < last {
                assert!(!overlap(&[(last, first)], &period), "{period:?}");
            }
            assert!(!overlap(&[], &period));
        }
    }

    /// Every pair of records within a few days of a week, against the days
    /// that each one holds.
    #[test]
    fn two_records_overlap_a_week_when_one_of_them_holds_a_day_of_it() {
        let day = |offset| date("2026-01-01") + Duration::days(offset);
        let records = (0..15).flat_map(|start| (0..15).map(move |end| (start, end)));
        let records = records.collect::<Vec<(i64, i64)>>();
        // The week is days 4 to 10.
        for (end, ends_after) in [(10, false), (11, true)] {
            let period = Period {
                kind: PeriodKind::BenefitWeek,
                start: day(4),
                end: day(end),
            };
            let holds = |(start, end): (i64, i64)| {
                let last = end - i64::from(ends_after && start < end);
                (4..=10).any(|day| start <= day && day <= last)
            };
            for &one in &records {
                for &other in &records {
                    let pair = [one, other].map(|(start, end)| (day(start), day(end)));
                    let expected = holds(one) || holds(other);
                    assert_eq!(overlap(&pair, &period), expected, "{one:?} {other:?} {end}");
                }
            }
        }
    }
}

#[cfg(test)]
mod rounding_tests {
    use super::{Rounding, RoundingMode};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).expect("valid decimal")
    }

    /// Round `value` to whole dollars (`minor_units = 0`) under `mode`, the SNAP
    /// case: whole-dollar allotments.
    fn round0(mode: RoundingMode, value: &str) -> String {
        Rounding {
            mode,
            minor_units: 0,
        }
        .apply(dec(value))
        .normalize()
        .to_string()
    }

    /// Round `value` to cents (`minor_units = 2`) under `mode`.
    fn round2(mode: RoundingMode, value: &str) -> String {
        Rounding {
            mode,
            minor_units: 2,
        }
        .apply(dec(value))
        .to_string()
    }

    #[test]
    fn half_up_rounds_midpoint_away_from_zero() {
        // Exact .5 midpoints go away from zero, positive and negative.
        assert_eq!(round0(RoundingMode::HalfUp, "0.5"), "1");
        assert_eq!(round0(RoundingMode::HalfUp, "1.5"), "2");
        assert_eq!(round0(RoundingMode::HalfUp, "2.5"), "3");
        assert_eq!(round0(RoundingMode::HalfUp, "-0.5"), "-1");
        assert_eq!(round0(RoundingMode::HalfUp, "-2.5"), "-3");
        // Off-midpoint rounds to nearest.
        assert_eq!(round0(RoundingMode::HalfUp, "2.4"), "2");
        assert_eq!(round0(RoundingMode::HalfUp, "2.6"), "3");
        assert_eq!(round0(RoundingMode::HalfUp, "-2.4"), "-2");
        // Cents.
        assert_eq!(round2(RoundingMode::HalfUp, "1.005"), "1.01");
        assert_eq!(round2(RoundingMode::HalfUp, "-1.005"), "-1.01");
    }

    #[test]
    fn half_even_rounds_midpoint_to_even() {
        // Banker's rounding: .5 midpoints go to the nearest even digit.
        assert_eq!(round0(RoundingMode::HalfEven, "0.5"), "0");
        assert_eq!(round0(RoundingMode::HalfEven, "1.5"), "2");
        assert_eq!(round0(RoundingMode::HalfEven, "2.5"), "2");
        assert_eq!(round0(RoundingMode::HalfEven, "3.5"), "4");
        assert_eq!(round0(RoundingMode::HalfEven, "-0.5"), "0");
        assert_eq!(round0(RoundingMode::HalfEven, "-2.5"), "-2");
        assert_eq!(round0(RoundingMode::HalfEven, "-3.5"), "-4");
        // Off-midpoint rounds to nearest, same as any mode.
        assert_eq!(round0(RoundingMode::HalfEven, "2.6"), "3");
        assert_eq!(round2(RoundingMode::HalfEven, "1.005"), "1.00");
        assert_eq!(round2(RoundingMode::HalfEven, "1.015"), "1.02");
    }

    #[test]
    fn floor_rounds_toward_negative_infinity() {
        assert_eq!(round0(RoundingMode::Floor, "2.9"), "2");
        assert_eq!(round0(RoundingMode::Floor, "2.5"), "2");
        assert_eq!(round0(RoundingMode::Floor, "2.1"), "2");
        // Negative values go DOWN (more negative), not toward zero.
        assert_eq!(round0(RoundingMode::Floor, "-2.1"), "-3");
        assert_eq!(round0(RoundingMode::Floor, "-2.5"), "-3");
        assert_eq!(round2(RoundingMode::Floor, "1.009"), "1.00");
        assert_eq!(round2(RoundingMode::Floor, "-1.001"), "-1.01");
    }

    #[test]
    fn ceil_rounds_toward_positive_infinity() {
        assert_eq!(round0(RoundingMode::Ceil, "2.1"), "3");
        assert_eq!(round0(RoundingMode::Ceil, "2.5"), "3");
        assert_eq!(round0(RoundingMode::Ceil, "2.9"), "3");
        // Negative values go UP (toward zero) under ceil.
        assert_eq!(round0(RoundingMode::Ceil, "-2.9"), "-2");
        assert_eq!(round0(RoundingMode::Ceil, "-2.5"), "-2");
        assert_eq!(round2(RoundingMode::Ceil, "1.001"), "1.01");
        assert_eq!(round2(RoundingMode::Ceil, "-1.009"), "-1.00");
    }

    #[test]
    fn already_scaled_values_are_unchanged() {
        // A value already at the target scale is a fixed point under every mode.
        for mode in [
            RoundingMode::HalfUp,
            RoundingMode::HalfEven,
            RoundingMode::Floor,
            RoundingMode::Ceil,
        ] {
            assert_eq!(round0(mode, "7"), "7");
            assert_eq!(round2(mode, "7.00"), "7.00");
            assert_eq!(round0(mode, "-7"), "-7");
        }
    }

    #[test]
    fn as_str_round_trips_the_mode_vocabulary() {
        assert_eq!(RoundingMode::HalfUp.as_str(), "half_up");
        assert_eq!(RoundingMode::HalfEven.as_str(), "half_even");
        assert_eq!(RoundingMode::Floor.as_str(), "floor");
        assert_eq!(RoundingMode::Ceil.as_str(), "ceil");
    }
}

#[cfg(test)]
mod gate_tests {
    use super::{Gate, JudgmentOutcome};

    /// Fold `items` as the evaluators do. `None` is an item that fails. Gives
    /// the outcome, and how many items were read.
    fn fold(
        gate: Gate,
        items: impl Iterator<Item = Option<JudgmentOutcome>>,
    ) -> (Option<JudgmentOutcome>, usize) {
        let (mut holds, mut undetermined, mut read) = (gate.start(), false, 0);
        for item in items {
            read += 1;
            match item {
                None => return (None, read),
                Some(JudgmentOutcome::Undetermined) => undetermined = true,
                Some(item) if !gate.admits(&mut holds, item.is_holds()) => {
                    return (Some(holds.into()), read);
                }
                Some(_) => {}
            }
        }
        let outcome = if undetermined {
            JudgmentOutcome::Undetermined
        } else {
            holds.into()
        };
        (Some(outcome), read)
    }

    /// `exactly_one` gives what the `or` of `and`s gives on every list of up to
    /// six items that hold, don't, are undetermined or fail, and reads as far.
    #[test]
    fn exactly_one_is_its_expansion() {
        use JudgmentOutcome::{Holds, NotHolds, Undetermined};
        for n in 0..=6_usize {
            for case in 0..4_usize.pow(n as u32) {
                let items = (0..n)
                    .map(|i| {
                        [Some(Holds), Some(NotHolds), Some(Undetermined), None]
                            [case / 4_usize.pow(i as u32) % 4]
                    })
                    .collect::<Vec<_>>();
                let furthest = std::cell::Cell::new(0);
                let branch = |holds: usize| {
                    let terms = items.iter().enumerate().map(|(position, item)| match item {
                        Some(Holds) if position != holds => Some(NotHolds),
                        Some(NotHolds) if position != holds => Some(Holds),
                        item => *item,
                    });
                    let (outcome, read) = fold(Gate::And, terms);
                    furthest.set(furthest.get().max(read));
                    outcome
                };
                let (expansion, _) = fold(Gate::Or, (0..n).map(branch));
                let node = fold(Gate::ExactlyOne, items.iter().copied());
                assert_eq!(node, (expansion, furthest.get()), "{items:?}");
            }
        }
    }
}
