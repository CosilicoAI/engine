//! Interval tables: law whose rows are keyed by ranges of a number, such as
//! tax brackets (`kind: interval_table`, docs/rulespec-format.md).
//!
//! The table's bounds and cells are data. A formula reads them through the
//! operations in [`IntervalTableOp`], so a reform moves a bound, changes a
//! cell or replaces the rows without touching a formula.
//!
//! Everything about the kind lives here: the authored form, the compiled
//! form, the checks, the row lookup and overrides. Every program goes through
//! the same checks however it arrives (`ProgramSpec::to_program` runs them),
//! and every evaluator reads a table through [`IntervalTable::prepare`], so
//! none of them has its own idea of which row covers a value.

#![deny(clippy::arithmetic_side_effects)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use crate::dense::DenseNum;
use crate::engine::EvalError;
use crate::formula::dtype_named;
use crate::model::{DType, ScalarValue};
use crate::number::{Number, read_decimal};
use crate::rulespec::{
    FIRST_FORMULA_DATE, LAST_FORMULA_DATE, RuleDefinition, RuleVersion, written_number,
};
use crate::spec::{DTypeSpec, ProgramSpec, ScalarValueSpec, SpecError, bounded_for_error};

// ---------------------------------------------------------------------------
// Compiled form
// ---------------------------------------------------------------------------

/// One interval table in a compiled program (`program.interval_tables`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct IntervalTableSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    /// What the bounds measure, such as `taxable_income`. A label for
    /// readers, like a parameter's `indexed_by`: a formula always writes the
    /// value it looks up.
    pub input: String,
    /// `integer` or `decimal`.
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::schema::table_boundary_dtype_schema")
    )]
    pub boundary_dtype: DTypeSpec,
    /// Which ends a row includes when it does not say so itself.
    #[serde(default)]
    pub rows: IntervalRowDefaults,
    /// The law leaves values between rows uncovered. Looking one up is still
    /// an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_gaps: bool,
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(transform = reserve_column_names))]
    pub columns: BTreeMap<String, IntervalColumnSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_citation_path: Option<String>,
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub versions: Vec<IntervalTableVersionSpec>,
}

/// A table's default for the ends of its rows. Half-open unless it says
/// otherwise: a row includes its lower end and excludes its upper end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct IntervalRowDefaults {
    pub lower_inclusive: bool,
    pub upper_inclusive: bool,
}

impl Default for IntervalRowDefaults {
    fn default() -> Self {
        Self {
            lower_inclusive: true,
            upper_inclusive: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct IntervalColumnSpec {
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::schema::table_column_dtype_schema")
    )]
    pub dtype: DTypeSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

/// The whole table in force over one date range.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct IntervalTableVersionSpec {
    pub effective_from: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub values: Vec<IntervalRowSpec>,
}

/// Both bounds are always written, `null` for an open end, so a forgotten one
/// is an error here as it is in a module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(transform = require_bounds))]
#[serde(deny_unknown_fields)]
pub struct IntervalRowSpec {
    #[cfg_attr(feature = "schema", schemars(range(min = i64::MIN, max = i64::MAX)))]
    pub key: i64,
    /// The decimal text of the row's lower bound. `null` leaves it open.
    #[serde(deserialize_with = "crate::interface::required_nullable")]
    pub lower: Option<String>,
    /// The decimal text of the row's upper bound. `null` leaves it open.
    #[serde(deserialize_with = "crate::interface::required_nullable")]
    pub upper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower_inclusive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_inclusive: Option<bool>,
    #[serde(default)]
    pub values: BTreeMap<String, ScalarValueSpec>,
}

/// Require the keys [`crate::interface::required_nullable`] reads.
#[cfg(feature = "schema")]
fn require_bounds(schema: &mut schemars::Schema) {
    let required = schema
        .ensure_object()
        .entry("required")
        .or_insert_with(|| serde_json::json!([]));
    if let serde_json::Value::Array(required) = required {
        for key in ["lower", "upper"] {
            if !required.iter().any(|existing| existing == key) {
                required.push(key.into());
            }
        }
    }
}

/// Names no column can have. The provenance checks read these keys as
/// citations wherever they stand in a module or an artifact, so a column of
/// that name would be taken for a malformed one.
pub(crate) const RESERVED_COLUMNS: [&str; 4] = [
    "corpus_citation_path",
    "corpus_citation_paths",
    "source_sha256",
    "source_verification",
];

/// Refuse [`RESERVED_COLUMNS`] in a schema whose keys are column names.
#[cfg(feature = "schema")]
pub(crate) fn reserve_column_names(schema: &mut schemars::Schema) {
    schema.insert(
        "propertyNames".to_string(),
        serde_json::json!({ "not": { "enum": RESERVED_COLUMNS } }),
    );
}

/// What a formula asks of a table for one value.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntervalTableOp {
    /// `t.band(x)`: the key of the row that covers `x`.
    Band {},
    /// `t.value(x, "column")`: that row's cell.
    Value { column: String },
    /// `t.interpolate(x, "start", "end")`: the point between that row's two
    /// cells at `x`'s distance along the row.
    Interpolate { start: String, end: String },
    /// `t.lower(x)`: that row's lower bound.
    Lower {},
    /// `t.upper(x)`: that row's upper bound.
    Upper {},
    /// `t.marginal(x, "rate")`: the sum over rows up to `x` of the row's rate
    /// times the part of `x` that falls in the row.
    Marginal { column: String },
}

/// The operations a formula can call, in the order messages list them.
const OPERATIONS: &str = "band(x), value(x, \"column\"), interpolate(x, \"start\", \"end\"), lower(x), upper(x), marginal(x, \"column\")";

impl IntervalTableOp {
    /// The operation `name` calls with these column names, or why there is
    /// none.
    pub(crate) fn from_call(name: &str, columns: Vec<String>) -> Result<Self, String> {
        let count = columns.len();
        let mut columns = columns.into_iter();
        let mut column = || columns.next().unwrap_or_default();
        let op = match name {
            "band" => Self::Band {},
            "lower" => Self::Lower {},
            "upper" => Self::Upper {},
            "value" => Self::Value { column: column() },
            "marginal" => Self::Marginal { column: column() },
            "interpolate" => Self::Interpolate {
                start: column(),
                end: column(),
            },
            _ => {
                return Err(format!(
                    "`{name}` is not an interval table operation; the operations are {OPERATIONS}"
                ));
            }
        };
        let expected = op.columns().count();
        if count != expected {
            return Err(format!(
                "`{name}` takes the value to look up and {expected} column name{}, got {count}; the operations are {OPERATIONS}",
                if expected == 1 { "" } else { "s" },
            ));
        }
        Ok(op)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Band {} => "band",
            Self::Value { .. } => "value",
            Self::Interpolate { .. } => "interpolate",
            Self::Lower {} => "lower",
            Self::Upper {} => "upper",
            Self::Marginal { .. } => "marginal",
        }
    }

    /// The columns the operation reads, in call order.
    pub fn columns(&self) -> impl Iterator<Item = &str> {
        let (first, second) = match self {
            Self::Band {} | Self::Lower {} | Self::Upper {} => (None, None),
            Self::Value { column } | Self::Marginal { column } => (Some(column), None),
            Self::Interpolate { start, end } => (Some(start), Some(end)),
        };
        first.into_iter().chain(second).map(String::as_str)
    }

    /// The call as a formula writes it, around an argument already written.
    pub(crate) fn describe(&self, table: &str, input: &str) -> String {
        let columns: String = self
            .columns()
            .map(|column| format!(", {column:?}"))
            .collect();
        format!("{table}.{}({input}{columns})", self.name())
    }
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// Why an interval table, a read of one or an override of one is refused.
/// Each reason has its own code, which starts the message in brackets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntervalTableErrorCode {
    /// The authored rule, a version, a column or a row has a key this kind
    /// does not define.
    UnknownKey,
    /// A key this kind requires is absent.
    MissingKey,
    /// A key holds the wrong shape of YAML.
    Shape,
    BoundaryDtype,
    ColumnDtype,
    /// A column has a name the provenance checks reserve.
    ReservedColumn,
    NoVersions,
    VersionDates,
    NoRows,
    DuplicateKey,
    BoundType,
    InvertedBounds,
    EmptyRow,
    OpenEnds,
    OverlappingRows,
    SharedEndpoint,
    Gap,
    MissingColumn,
    ExtraColumn,
    ValueType,
    DuplicateName,
    /// One reference names two tables: it is one's name and another's id.
    AmbiguousReference,
    NameClash,
    UnknownTable,
    UnknownColumn,
    ColumnNotNumeric,
    /// An operation needs a bound that some row leaves open.
    OpenRowRead,
    /// `marginal` over rows that leave a value between them out.
    MarginalGap,
    /// A formula reads the table's name as if it were a value.
    NameRead,
    UnknownVersion,
    UnknownRow,
}

impl IntervalTableErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownKey => "interval_table_unknown_key",
            Self::MissingKey => "interval_table_missing_key",
            Self::Shape => "interval_table_shape",
            Self::BoundaryDtype => "interval_table_boundary_dtype",
            Self::ColumnDtype => "interval_table_column_dtype",
            Self::ReservedColumn => "interval_table_reserved_column",
            Self::NoVersions => "interval_table_no_versions",
            Self::VersionDates => "interval_table_version_dates",
            Self::NoRows => "interval_table_no_rows",
            Self::DuplicateKey => "interval_table_duplicate_key",
            Self::BoundType => "interval_table_bound_type",
            Self::InvertedBounds => "interval_table_inverted_bounds",
            Self::EmptyRow => "interval_table_empty_row",
            Self::OpenEnds => "interval_table_open_ends",
            Self::OverlappingRows => "interval_table_overlapping_rows",
            Self::SharedEndpoint => "interval_table_shared_endpoint",
            Self::Gap => "interval_table_gap",
            Self::MissingColumn => "interval_table_missing_column",
            Self::ExtraColumn => "interval_table_extra_column",
            Self::ValueType => "interval_table_value_type",
            Self::DuplicateName => "interval_table_duplicate_name",
            Self::AmbiguousReference => "interval_table_ambiguous_reference",
            Self::NameClash => "interval_table_name_clash",
            Self::UnknownTable => "interval_table_unknown_table",
            Self::UnknownColumn => "interval_table_unknown_column",
            Self::ColumnNotNumeric => "interval_table_column_not_numeric",
            Self::OpenRowRead => "interval_table_open_row_read",
            Self::MarginalGap => "interval_table_marginal_gap",
            Self::NameRead => "interval_table_name_read",
            Self::UnknownVersion => "interval_table_unknown_version",
            Self::UnknownRow => "interval_table_unknown_row",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntervalTableError {
    pub code: IntervalTableErrorCode,
    pub table: String,
    /// The start date of the version at fault, when one is.
    pub version: Option<NaiveDate>,
    /// The keys of the rows at fault, when some are.
    pub rows: Vec<i64>,
    pub problem: String,
}

impl std::error::Error for IntervalTableError {}

impl std::fmt::Display for IntervalTableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] interval table `{}`",
            self.code.as_str(),
            bounded_for_error(&self.table)
        )?;
        if let Some(version) = self.version {
            write!(f, ", version effective from {version}")?;
        }
        match self.rows.as_slice() {
            [] => {}
            [row] => write!(f, ", row {row}")?,
            [first, rest @ ..] => {
                write!(f, ", rows {first}")?;
                for row in rest {
                    write!(f, " and {row}")?;
                }
            }
        }
        write!(f, ": {}", self.problem)
    }
}

use IntervalTableErrorCode as Code;

fn refuse(
    code: Code,
    table: &str,
    version: Option<NaiveDate>,
    rows: &[i64],
    problem: impl Into<String>,
) -> IntervalTableError {
    IntervalTableError {
        code,
        table: table.to_string(),
        version,
        rows: rows.to_vec(),
        problem: problem.into(),
    }
}

// ---------------------------------------------------------------------------
// Runtime form and its checks
// ---------------------------------------------------------------------------

/// A checked interval table. `to_model` is the only way the engine builds
/// one from a program it reads.
#[derive(Clone, Debug)]
pub struct IntervalTable {
    pub id: Option<String>,
    pub name: String,
    pub input: String,
    pub boundary_dtype: DType,
    pub columns: BTreeMap<String, IntervalColumn>,
    pub source: Option<String>,
    pub source_url: Option<String>,
    pub corpus_citation_path: Option<String>,
    pub versions: Vec<IntervalTableVersion>,
}

#[derive(Clone, Debug)]
pub struct IntervalColumn {
    pub dtype: DType,
    pub unit: Option<String>,
}

#[derive(Clone, Debug)]
pub struct IntervalTableVersion {
    pub effective_from: NaiveDate,
    pub effective_to: Option<NaiveDate>,
    /// In ascending order of bounds, whatever order they were written in.
    pub rows: Vec<IntervalRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntervalRow {
    pub key: i64,
    pub lower: Option<Decimal>,
    pub upper: Option<Decimal>,
    pub lower_inclusive: bool,
    pub upper_inclusive: bool,
    pub values: BTreeMap<String, ScalarValue>,
}

impl IntervalRowSpec {
    /// The row with its inclusivity spelled out.
    pub(crate) fn from_model(row: &IntervalRow) -> Self {
        let text = |bound: &Decimal| bound.normalize().to_string();
        Self {
            key: row.key,
            lower: row.lower.as_ref().map(text),
            upper: row.upper.as_ref().map(text),
            lower_inclusive: Some(row.lower_inclusive),
            upper_inclusive: Some(row.upper_inclusive),
            values: row
                .values
                .iter()
                .map(|(column, value)| (column.clone(), ScalarValueSpec::from_model(value.clone())))
                .collect(),
        }
    }
}

impl IntervalRow {
    /// The row's range as mathematics writes it, for messages.
    pub(crate) fn range(&self) -> String {
        let bound = |bound: &Option<Decimal>, open: &str| {
            bound
                .as_ref()
                .map_or_else(|| open.to_string(), |bound| bound.normalize().to_string())
        };
        format!(
            "{}{}, {}{}",
            if self.lower_inclusive && self.lower.is_some() {
                '['
            } else {
                '('
            },
            bound(&self.lower, "-inf"),
            bound(&self.upper, "inf"),
            if self.upper_inclusive && self.upper.is_some() {
                ']'
            } else {
                ')'
            },
        )
    }
}

impl IntervalTableSpec {
    /// Check the table and build its runtime form.
    pub(crate) fn to_model(&self) -> Result<IntervalTable, IntervalTableError> {
        let name = &self.name;
        if !matches!(self.boundary_dtype, DTypeSpec::Integer | DTypeSpec::Decimal) {
            return Err(refuse(
                Code::BoundaryDtype,
                name,
                None,
                &[],
                "bounds are numbers, so `boundary_dtype` is an integer or a decimal type",
            ));
        }
        for (column, spec) in &self.columns {
            check_column_name(name, column)?;
            if matches!(spec.dtype, DTypeSpec::Judgment) {
                return Err(refuse(
                    Code::ColumnDtype,
                    name,
                    None,
                    &[],
                    format!(
                        "column `{column}` cannot hold judgments; a yes-or-no cell has dtype Bool"
                    ),
                ));
            }
        }
        if self.versions.is_empty() {
            return Err(refuse(
                Code::NoVersions,
                name,
                None,
                &[],
                "declares no version, so every read of it would fail",
            ));
        }
        self.check_version_dates()?;
        Ok(IntervalTable {
            id: self.id.clone(),
            name: self.name.clone(),
            input: self.input.clone(),
            boundary_dtype: dtype(self.boundary_dtype.clone()),
            columns: self
                .columns
                .iter()
                .map(|(column, spec)| {
                    (
                        column.clone(),
                        IntervalColumn {
                            dtype: dtype(spec.dtype.clone()),
                            unit: spec.unit.clone(),
                        },
                    )
                })
                .collect(),
            source: self.source.clone(),
            source_url: self.source_url.clone(),
            corpus_citation_path: self.corpus_citation_path.clone(),
            versions: self
                .versions
                .iter()
                .map(|version| self.version_to_model(version))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Two versions never both apply on a date they each declare. An open
    /// version is superseded by a later one, as a parameter's is.
    fn check_version_dates(&self) -> Result<(), IntervalTableError> {
        let mut ranges = self
            .versions
            .iter()
            .map(|version| (version.effective_from, version.effective_to))
            .collect::<Vec<_>>();
        ranges.sort_unstable();
        let problem = |from: NaiveDate, problem: String| {
            Err(refuse(
                Code::VersionDates,
                &self.name,
                Some(from),
                &[],
                problem,
            ))
        };
        for (from, to) in &ranges {
            // A module's dates were checked when it was read. An artifact's and
            // an override's were not.
            for (field, date) in [
                ("effective_from", Some(from)),
                ("effective_to", to.as_ref()),
            ] {
                if let Some(date) = date
                    && !(FIRST_FORMULA_DATE..=LAST_FORMULA_DATE).contains(date)
                {
                    return problem(
                        *from,
                        format!(
                            "has {field} {date}, outside the dates a version can take (0000-01-01 to 9999-12-31)"
                        ),
                    );
                }
            }
            if let Some(to) = to
                && to < from
            {
                return problem(*from, format!("ends on {to}, before it starts on {from}"));
            }
        }
        for pair in ranges.windows(2) {
            let ((first, first_to), (second, _)) = (pair[0], pair[1]);
            if first == second {
                return problem(first, "two versions start on this date".to_string());
            }
            if let Some(first_to) = first_to
                && first_to >= second
            {
                return problem(
                    first,
                    format!("ends on {first_to}, on or after the next version starts on {second}"),
                );
            }
        }
        Ok(())
    }

    fn version_to_model(
        &self,
        version: &IntervalTableVersionSpec,
    ) -> Result<IntervalTableVersion, IntervalTableError> {
        let from = version.effective_from;
        let error = |code, rows: &[i64], problem: String| {
            refuse(code, &self.name, Some(from), rows, problem)
        };
        if version.values.is_empty() {
            return Err(error(
                Code::NoRows,
                &[],
                "has no row, so every read in it would fail".to_string(),
            ));
        }
        let mut keys = BTreeSet::new();
        for row in &version.values {
            if !keys.insert(row.key) {
                return Err(error(
                    Code::DuplicateKey,
                    &[row.key],
                    "two rows have this key; give each row its own".to_string(),
                ));
            }
        }
        let mut rows = version
            .values
            .iter()
            .map(|row| self.row_to_model(from, row))
            .collect::<Result<Vec<_>, _>>()?;
        for (side, open) in [
            (
                "lower",
                (|row| row.lower.is_none()) as fn(&IntervalRow) -> bool,
            ),
            ("upper", |row| row.upper.is_none()),
        ] {
            let open = rows
                .iter()
                .filter(|row| open(row))
                .map(|row| row.key)
                .collect::<Vec<_>>();
            if open.len() > 1 {
                return Err(error(
                    Code::OpenEnds,
                    &open,
                    format!("each has no {side} bound; at most one row may leave it open"),
                ));
            }
        }
        // An open lower end sorts first, and of two rows with one lower bound
        // the one that includes it does.
        rows.sort_by(|left, right| {
            (left.lower, !left.lower_inclusive).cmp(&(right.lower, !right.lower_inclusive))
        });
        for pair in rows.windows(2) {
            self.check_neighbours(from, &pair[0], &pair[1])?;
        }
        Ok(IntervalTableVersion {
            effective_from: from,
            effective_to: version.effective_to,
            rows,
        })
    }

    /// `next` starts where `row` ends: they claim no value twice and leave
    /// none out.
    fn check_neighbours(
        &self,
        from: NaiveDate,
        row: &IntervalRow,
        next: &IntervalRow,
    ) -> Result<(), IntervalTableError> {
        let error = |code, problem: String| {
            Err(refuse(
                code,
                &self.name,
                Some(from),
                &[row.key, next.key],
                problem,
            ))
        };
        let ranges = format!("{} and {}", row.range(), next.range());
        let (Some(upper), Some(lower)) = (row.upper, next.lower) else {
            // Only the first row sorted has an open lower end, so here an
            // open upper end runs into the next row.
            return error(Code::OverlappingRows, format!("{ranges} overlap"));
        };
        if upper > lower {
            return error(Code::OverlappingRows, format!("{ranges} overlap"));
        }
        if upper == lower && row.upper_inclusive && next.lower_inclusive {
            return error(
                Code::SharedEndpoint,
                format!(
                    "{ranges} both include {}; say which one owns it with `upper_inclusive: false` or `lower_inclusive: false`",
                    upper.normalize()
                ),
            );
        }
        if self.allow_gaps {
            return Ok(());
        }
        // Between integer rows only a whole number can be left out, so 1-10
        // and 11-20 touch.
        let covered = if matches!(self.boundary_dtype, DTypeSpec::Integer) {
            let last = last_integer(row);
            let first = first_integer(next);
            matches!((last, first), (Some(last), Some(first)) if last.checked_add(1) >= Some(first))
        } else {
            upper == lower && (row.upper_inclusive || next.lower_inclusive)
        };
        if covered {
            return Ok(());
        }
        error(
            Code::Gap,
            if upper == lower {
                format!(
                    "{ranges} both leave out {}; include it in one of them, or set `allow_gaps: true` if the law leaves it uncovered",
                    upper.normalize()
                )
            } else {
                format!(
                    "{ranges} leave values between them uncovered; set `allow_gaps: true` if the law does"
                )
            },
        )
    }

    fn row_to_model(
        &self,
        from: NaiveDate,
        row: &IntervalRowSpec,
    ) -> Result<IntervalRow, IntervalTableError> {
        let error =
            |code, problem: String| refuse(code, &self.name, Some(from), &[row.key], problem);
        let integer = matches!(self.boundary_dtype, DTypeSpec::Integer);
        let bound = |side: &str, text: &Option<String>| {
            let Some(text) = text else {
                return Ok(None);
            };
            let value = read_decimal(text)
                .filter(|value| !integer || (value.fract().is_zero() && value.to_i64().is_some()));
            value.map(Some).ok_or_else(|| {
                error(
                    Code::BoundType,
                    format!(
                        "`{side}` is `{}`, which is not {} number",
                        bounded_for_error(text),
                        if integer { "a whole" } else { "a decimal" }
                    ),
                )
            })
        };
        let mut model = IntervalRow {
            key: row.key,
            lower: bound("lower", &row.lower)?,
            upper: bound("upper", &row.upper)?,
            lower_inclusive: row.lower_inclusive.unwrap_or(self.rows.lower_inclusive),
            upper_inclusive: row.upper_inclusive.unwrap_or(self.rows.upper_inclusive),
            values: BTreeMap::new(),
        };
        if let (Some(lower), Some(upper)) = (model.lower, model.upper) {
            if lower > upper {
                return Err(error(
                    Code::InvertedBounds,
                    format!(
                        "its lower bound {} is above its upper bound {}",
                        lower.normalize(),
                        upper.normalize()
                    ),
                ));
            }
            let empty = if integer {
                !matches!(
                    (first_integer(&model), last_integer(&model)),
                    (Some(first), Some(last)) if first <= last
                )
            } else {
                lower == upper && !(model.lower_inclusive && model.upper_inclusive)
            };
            if empty {
                return Err(error(
                    Code::EmptyRow,
                    format!("{} holds no value", model.range()),
                ));
            }
        }
        if let Some(column) = self
            .columns
            .keys()
            .find(|column| !row.values.contains_key(*column))
        {
            return Err(error(
                Code::MissingColumn,
                format!("has no value for column `{column}`"),
            ));
        }
        for (column, value) in &row.values {
            let Some(spec) = self.columns.get(column) else {
                return Err(error(
                    Code::ExtraColumn,
                    format!("has a value for `{column}`, which is not a column of the table"),
                ));
            };
            let cell = cell(&spec.dtype, value).ok_or_else(|| {
                error(
                    Code::ValueType,
                    format!(
                        "column `{column}` holds {}, not {}",
                        dtype_label(&spec.dtype),
                        describe_cell(value)
                    ),
                )
            })?;
            // The dates a version can have. A year of more than four digits is
            // written with a sign, which other readers of an artifact refuse.
            if let ScalarValue::Date(date) = &cell
                && !(FIRST_FORMULA_DATE..=LAST_FORMULA_DATE).contains(date)
            {
                return Err(error(
                    Code::ValueType,
                    format!(
                        "column `{column}` holds {date}, outside the dates a cell can take (0000-01-01 to 9999-12-31)"
                    ),
                ));
            }
            model.values.insert(column.clone(), cell);
        }
        Ok(model)
    }
}

/// The least whole number an integer row covers.
fn first_integer(row: &IntervalRow) -> Option<i64> {
    let lower = row.lower?.to_i64()?;
    if row.lower_inclusive {
        Some(lower)
    } else {
        lower.checked_add(1)
    }
}

/// The greatest whole number an integer row covers.
fn last_integer(row: &IntervalRow) -> Option<i64> {
    let upper = row.upper?.to_i64()?;
    if row.upper_inclusive {
        Some(upper)
    } else {
        upper.checked_sub(1)
    }
}

fn dtype(spec: DTypeSpec) -> DType {
    match spec {
        DTypeSpec::Judgment => DType::Judgment,
        DTypeSpec::Bool => DType::Bool,
        DTypeSpec::Integer => DType::Integer,
        DTypeSpec::Decimal => DType::Decimal,
        DTypeSpec::Text => DType::Text,
        DTypeSpec::Date => DType::Date,
    }
}

fn dtype_label(dtype: &DTypeSpec) -> &'static str {
    match dtype {
        DTypeSpec::Judgment => "judgments",
        DTypeSpec::Bool => "true or false",
        DTypeSpec::Integer => "whole numbers",
        DTypeSpec::Decimal => "numbers",
        DTypeSpec::Text => "text",
        DTypeSpec::Date => "dates",
    }
}

fn describe_cell(value: &ScalarValueSpec) -> String {
    match value {
        ScalarValueSpec::Bool { value } => value.to_string(),
        ScalarValueSpec::Integer { value } => value.to_string(),
        ScalarValueSpec::Decimal { value } => bounded_for_error(value),
        ScalarValueSpec::Text { value } => format!("the text `{}`", bounded_for_error(value)),
        ScalarValueSpec::Date { value } => value.to_string(),
    }
}

/// A cell in its column's type. A whole number is also a decimal; every
/// other mismatch is `None`. A column therefore has one runtime type, which
/// the dense evaluator relies on.
fn cell(dtype: &DTypeSpec, value: &ScalarValueSpec) -> Option<ScalarValue> {
    match (dtype, value) {
        (DTypeSpec::Bool, ScalarValueSpec::Bool { value }) => Some(ScalarValue::Bool(*value)),
        (DTypeSpec::Integer, ScalarValueSpec::Integer { value }) => {
            Some(ScalarValue::Integer(*value))
        }
        (DTypeSpec::Decimal, ScalarValueSpec::Integer { value }) => {
            Some(ScalarValue::Decimal(Decimal::from(*value)))
        }
        (DTypeSpec::Decimal, ScalarValueSpec::Decimal { value }) => {
            read_decimal(value).map(ScalarValue::Decimal)
        }
        (DTypeSpec::Text, ScalarValueSpec::Text { value }) => {
            Some(ScalarValue::Text(value.clone()))
        }
        (DTypeSpec::Date, ScalarValueSpec::Date { value }) => Some(ScalarValue::Date(*value)),
        (
            DTypeSpec::Judgment
            | DTypeSpec::Bool
            | DTypeSpec::Integer
            | DTypeSpec::Decimal
            | DTypeSpec::Text
            | DTypeSpec::Date,
            _,
        ) => None,
    }
}

/// Check that an operation suits the table it reads, in every version.
/// `reader` is the rule or relation whose formula holds it.
pub(crate) fn check_operation(
    tables: &HashMap<String, IntervalTable>,
    reader: &str,
    name: &str,
    op: &IntervalTableOp,
) -> Result<(), IntervalTableError> {
    let by = format!("`{}` reads it", bounded_for_error(reader));
    let Some(table) = tables.get(name) else {
        return Err(refuse(
            Code::UnknownTable,
            name,
            None,
            &[],
            format!("{by}, but the program declares no interval table of that name"),
        ));
    };
    for column in op.columns() {
        let Some(declared) = table.columns.get(column) else {
            return Err(refuse(
                Code::UnknownColumn,
                name,
                None,
                &[],
                format!("{by} by column `{column}`, which it does not have"),
            ));
        };
        let numeric = matches!(declared.dtype, DType::Integer | DType::Decimal);
        if !numeric && !matches!(op, IntervalTableOp::Value { .. }) {
            return Err(refuse(
                Code::ColumnNotNumeric,
                name,
                None,
                &[],
                format!(
                    "{by} with `{}`, which computes with column `{column}`; that column does not hold numbers",
                    op.name()
                ),
            ));
        }
    }
    for version in &table.versions {
        check_bounds_read(table, version, op, &by)?;
    }
    Ok(())
}

/// The refusal of a formula that reads a table's name as a value. Without
/// it the name would be a dataset input that nobody declared.
pub(crate) fn name_read(reader: &str, table: &str) -> IntervalTableError {
    refuse(
        Code::NameRead,
        table,
        None,
        &[],
        format!(
            "`{}` reads its name as a value; read a table through an operation: {OPERATIONS}",
            bounded_for_error(reader)
        ),
    )
}

/// A table's name and public id belong to it alone: a reference that also
/// named a parameter, a rule, a relation or another table would be ambiguous.
/// `tables` are `program`'s own, or those an override would give it.
pub(crate) fn reject_name_collisions(
    program: &ProgramSpec,
    tables: &[IntervalTableSpec],
) -> Result<(), IntervalTableError> {
    if tables.is_empty() {
        return Ok(());
    }
    let mut taken = HashMap::new();
    let others = program
        .parameters
        .iter()
        .map(|parameter| ("parameter", &parameter.name, &parameter.id))
        .chain(
            program
                .derived
                .iter()
                .map(|rule| ("derived rule", &rule.name, &rule.id)),
        )
        .chain(
            program
                .relations
                .iter()
                .map(|relation| ("relation", &relation.name, &None)),
        );
    for (kind, name, id) in others {
        for reference in std::iter::once(name).chain(id) {
            taken.insert(reference.as_str(), kind);
        }
    }
    // The first table each reference names, and whether as its public id.
    let mut owners = HashMap::new();
    for (index, table) in tables.iter().enumerate() {
        let references =
            std::iter::once((&table.name, false)).chain(table.id.iter().map(|id| (id, true)));
        for (reference, is_id) in references {
            if let Some(kind) = taken.get(reference.as_str()) {
                return Err(refuse(
                    Code::NameClash,
                    &table.name,
                    None,
                    &[],
                    format!("`{}` also names a {kind}", bounded_for_error(reference)),
                ));
            }
            let (owner, other, other_is_id) =
                *owners
                    .entry(reference.as_str())
                    .or_insert((index, table.name.as_str(), is_id));
            if owner == index {
                continue;
            }
            let shown = bounded_for_error(reference);
            let (code, problem) = match (other_is_id, is_id) {
                // `Program::add_interval_table` refuses two of one name.
                (false, false) => continue,
                (true, true) => (
                    Code::DuplicateName,
                    format!(
                        "shares the public id `{shown}` with interval table `{}`",
                        bounded_for_error(other)
                    ),
                ),
                (true, false) => (
                    Code::AmbiguousReference,
                    format!(
                        "its name is also the public id of interval table `{}`, so a reference to it could mean either",
                        bounded_for_error(other)
                    ),
                ),
                (false, true) => (
                    Code::AmbiguousReference,
                    format!(
                        "its public id `{shown}` is also the name of another interval table, so a reference to it could mean either"
                    ),
                ),
            };
            return Err(refuse(code, &table.name, None, &[], problem));
        }
    }
    Ok(())
}

/// Refuse a column named by one of [`RESERVED_COLUMNS`].
fn check_column_name(table: &str, column: &str) -> Result<(), IntervalTableError> {
    if RESERVED_COLUMNS.contains(&column) {
        return Err(refuse(
            Code::ReservedColumn,
            table,
            None,
            &[],
            format!(
                "a column cannot be named `{column}`, because that key is checked as a citation of the law wherever it stands; rename the column"
            ),
        ));
    }
    Ok(())
}

/// [`check_column_name`] for each table in a module's YAML. It runs before
/// the module's provenance is checked, which would report the column as a
/// malformed citation.
pub(crate) fn check_module_column_names(module: &Value) -> Result<(), IntervalTableError> {
    let rules = module.get("rules").and_then(Value::as_sequence);
    for rule in rules.into_iter().flatten() {
        if rule.get("kind").and_then(Value::as_str) != Some("interval_table") {
            continue;
        }
        let name = rule.get("name").and_then(Value::as_str).unwrap_or_default();
        let columns = rule.get("columns").and_then(Value::as_mapping);
        for (column, _) in columns.into_iter().flatten() {
            if let Some(column) = column.as_str() {
                check_column_name(name, column)?;
            }
        }
    }
    Ok(())
}

/// [`check_module_column_names`] for the `program` in an artifact's JSON.
pub(crate) fn check_artifact_column_names(
    program: &serde_json::Value,
) -> Result<(), IntervalTableError> {
    use serde_json::Value;

    let tables = program.get("interval_tables").and_then(Value::as_array);
    for table in tables.into_iter().flatten() {
        let name = table
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let columns = table.get("columns").and_then(Value::as_object);
        for (column, _) in columns.into_iter().flatten() {
            check_column_name(name, column)?;
        }
    }
    Ok(())
}

/// An operation that computes with a bound needs that bound on every row it
/// could meet. Which row a value meets is unknown until evaluation, so any
/// open row refuses it.
fn check_bounds_read(
    table: &IntervalTable,
    version: &IntervalTableVersion,
    op: &IntervalTableOp,
    by: &str,
) -> Result<(), IntervalTableError> {
    let refuse = |code, rows: &[i64], problem: String| {
        Err(refuse(
            code,
            &table.name,
            Some(version.effective_from),
            rows,
            problem,
        ))
    };
    let (lower, upper) = match op {
        IntervalTableOp::Band {} | IntervalTableOp::Value { .. } => (false, false),
        IntervalTableOp::Lower {} | IntervalTableOp::Marginal { .. } => (true, false),
        IntervalTableOp::Upper {} => (false, true),
        IntervalTableOp::Interpolate { .. } => (true, true),
    };
    for (needed, side, open) in [
        (
            lower,
            "lower",
            version.rows.iter().find(|row| row.lower.is_none()),
        ),
        (
            upper,
            "upper",
            version.rows.iter().find(|row| row.upper.is_none()),
        ),
    ] {
        if needed && let Some(row) = open {
            return refuse(
                Code::OpenRowRead,
                &[row.key],
                format!(
                    "{by} with `{}`, which needs a {side} bound on every row; this one is open",
                    op.name()
                ),
            );
        }
    }
    if matches!(op, IntervalTableOp::Marginal { .. }) {
        for pair in version.rows.windows(2) {
            let (row, next) = (&pair[0], &pair[1]);
            // One of the two holds the bound they share. Both never do:
            // `check_neighbours` refuses that whatever the table allows.
            let touch = row.upper == next.lower && (row.upper_inclusive || next.lower_inclusive);
            if !touch {
                return refuse(
                    Code::MarginalGap,
                    &[row.key, next.key],
                    format!(
                        "{by} with `marginal`, which needs each row to start at the bound where the row before it ends and one of the two to include that bound; {} and {} do not, so part of a value would carry no rate",
                        row.range(),
                        next.range()
                    ),
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lookup
// ---------------------------------------------------------------------------

/// What an operation gives, before an evaluator puts it in its own value or
/// column type. A decimal is already in the evaluator's number type.
#[derive(Clone, Debug)]
pub(crate) enum TableValue<'a, N> {
    Integer(i64),
    Number(N),
    Bool(bool),
    Text(&'a str),
    Date(NaiveDate),
}

impl From<TableValue<'_, Number>> for ScalarValue {
    fn from(value: TableValue<'_, Number>) -> Self {
        match value {
            TableValue::Integer(value) => Self::Integer(value),
            TableValue::Number(value) => value.into(),
            TableValue::Bool(value) => Self::Bool(value),
            TableValue::Text(value) => Self::Text(value.to_string()),
            TableValue::Date(value) => Self::Date(value),
        }
    }
}

/// One operation over the version in force, with its bounds and cells in an
/// evaluator's number type. The columnar evaluators build it once per batch.
pub(crate) struct PreparedTable<'a, N> {
    table: &'a IntervalTable,
    pub(crate) version: &'a IntervalTableVersion,
    rows: Vec<PreparedRow<'a, N>>,
}

struct PreparedRow<'a, N> {
    row: &'a IntervalRow,
    lower: Option<N>,
    upper: Option<N>,
    /// A row's own failure, such as a base that overflows, fails only the
    /// values that row covers.
    answer: Result<Answer<'a, N>, EvalError>,
}

/// What an operation computes for a value the row covers.
#[derive(Clone)]
enum Answer<'a, N> {
    /// The same for every value in the row.
    Fixed(TableValue<'a, N>),
    /// `start` at `lower`, `end` at `upper` and in proportion between them.
    Along {
        lower: N,
        upper: N,
        start: N,
        end: N,
    },
    /// `base` for the rows below, and `rate` on the part above `lower`.
    Marginal { base: N, lower: N, rate: N },
}

impl<'a, N: DenseNum> Answer<'a, N> {
    fn at(&self, value: &N) -> Result<TableValue<'a, N>, EvalError> {
        match self {
            Self::Fixed(fixed) => Ok(fixed.clone()),
            // The ends give the cells themselves, with no arithmetic. A row
            // of one value has only its lower end.
            Self::Along { lower, start, .. } if value == lower => {
                Ok(TableValue::Number(start.clone()))
            }
            Self::Along { upper, end, .. } if value == upper => Ok(TableValue::Number(end.clone())),
            Self::Along {
                lower,
                upper,
                start,
                end,
            } => {
                let rise = end.try_sub(start)?.try_mul(&value.try_sub(lower)?)?;
                let along = rise.try_div(&upper.try_sub(lower)?)?;
                Ok(TableValue::Number(start.try_add(&along)?))
            }
            Self::Marginal { base, lower, rate } => Ok(TableValue::Number(
                base.try_add(&rate.try_mul(&value.try_sub(lower)?)?)?,
            )),
        }
    }
}

impl IntervalTable {
    /// The version in force on `date`, chosen as a parameter's is.
    pub fn version_at(&self, date: NaiveDate) -> Option<(usize, &IntervalTableVersion)> {
        self.versions
            .iter()
            .enumerate()
            .filter(|(_, version)| {
                version.effective_from <= date && version.effective_to.is_none_or(|to| date <= to)
            })
            .max_by_key(|(_, version)| version.effective_from)
    }

    /// The type `op` gives, whichever row it meets.
    pub(crate) fn result_dtype(&self, op: &IntervalTableOp) -> DType {
        match op {
            IntervalTableOp::Band {} => DType::Integer,
            IntervalTableOp::Lower {} | IntervalTableOp::Upper {}
                if self.boundary_dtype == DType::Integer =>
            {
                DType::Integer
            }
            IntervalTableOp::Lower {}
            | IntervalTableOp::Upper {}
            | IntervalTableOp::Interpolate { .. }
            | IntervalTableOp::Marginal { .. } => DType::Decimal,
            IntervalTableOp::Value { column } => self
                .columns
                .get(column)
                .map_or(DType::Decimal, |column| column.dtype.clone()),
        }
    }

    /// The version in force at `at`, ready to read. It refuses a version with
    /// two bounds that `N` cannot tell apart, as `f64` may not: a value at one
    /// of them would be read in the other's row.
    pub(crate) fn prepare<N: DenseNum>(
        &self,
        op: &IntervalTableOp,
        at: NaiveDate,
    ) -> Result<PreparedTable<'_, N>, EvalError> {
        let (_, version) =
            self.version_at(at)
                .ok_or_else(|| EvalError::MissingIntervalTableVersion {
                    table: self.name.clone(),
                    at,
                })?;
        // What `marginal` charges on the rows below the next one.
        let mut below = Ok(N::ZERO);
        // The bound before this one, as written and as an `N`.
        let mut last: Option<(Decimal, N)> = None;
        let mut rows = Vec::with_capacity(version.rows.len());
        for row in &version.rows {
            let lower = row.lower.as_ref().map(N::from_decimal);
            let upper = row.upper.as_ref().map(N::from_decimal);
            for (bound, number) in [(row.lower, &lower), (row.upper, &upper)] {
                let (Some(bound), Some(number)) = (bound, number) else {
                    continue;
                };
                if let Some((before, before_number)) = &last
                    && *before < bound
                    && before_number.partial_cmp(number) != Some(Ordering::Less)
                {
                    return Err(EvalError::IntervalTableBoundsMerge {
                        table: self.name.clone(),
                        version: version.effective_from,
                        lower: before.normalize().to_string(),
                        upper: bound.normalize().to_string(),
                    });
                }
                last = Some((bound, number.clone()));
            }
            let answer = match op {
                IntervalTableOp::Band {} => Ok(Answer::Fixed(TableValue::Integer(row.key))),
                IntervalTableOp::Value { column } => self.cell(row, column).map(Answer::Fixed),
                IntervalTableOp::Lower {} => self.bound(row, op, &row.lower).map(Answer::Fixed),
                IntervalTableOp::Upper {} => self.bound(row, op, &row.upper).map(Answer::Fixed),
                IntervalTableOp::Interpolate { start, end } => {
                    self.along(row, op, (lower.clone(), upper.clone()), (start, end))
                }
                IntervalTableOp::Marginal { column } => {
                    let answer = below.and_then(|base| {
                        Ok(Answer::Marginal {
                            base,
                            lower: self.closed(row, op, lower.clone())?,
                            rate: self.number(row, column)?,
                        })
                    });
                    below = answer.clone().and_then(|answer| {
                        match answer.at(&self.closed(row, op, upper.clone())?)? {
                            TableValue::Number(total) => Ok(total),
                            _ => Err(self.open_end(row, op)),
                        }
                    });
                    answer
                }
            };
            rows.push(PreparedRow {
                row,
                lower,
                upper,
                answer,
            });
        }
        Ok(PreparedTable {
            table: self,
            version,
            rows,
        })
    }

    fn along<N: DenseNum>(
        &self,
        row: &IntervalRow,
        op: &IntervalTableOp,
        (lower, upper): (Option<N>, Option<N>),
        (start, end): (&str, &str),
    ) -> Result<Answer<'_, N>, EvalError> {
        Ok(Answer::Along {
            lower: self.closed(row, op, lower)?,
            upper: self.closed(row, op, upper)?,
            start: self.number(row, start)?,
            end: self.number(row, end)?,
        })
    }

    fn bound<N: DenseNum>(
        &self,
        row: &IntervalRow,
        op: &IntervalTableOp,
        bound: &Option<Decimal>,
    ) -> Result<TableValue<'_, N>, EvalError> {
        let bound = self.closed(row, op, bound.as_ref())?;
        Ok(match self.boundary_dtype {
            DType::Integer => {
                TableValue::Integer(bound.to_i64().ok_or_else(|| self.open_end(row, op))?)
            }
            _ => TableValue::Number(N::from_decimal(bound)),
        })
    }

    fn cell<'a, N: DenseNum>(
        &self,
        row: &'a IntervalRow,
        column: &str,
    ) -> Result<TableValue<'a, N>, EvalError> {
        let dtype = self.columns.get(column).map(|column| &column.dtype);
        match (dtype, row.values.get(column)) {
            (Some(DType::Bool), Some(ScalarValue::Bool(value))) => Ok(TableValue::Bool(*value)),
            (Some(DType::Integer), Some(ScalarValue::Integer(value))) => {
                Ok(TableValue::Integer(*value))
            }
            (Some(DType::Decimal), Some(ScalarValue::Decimal(value))) => {
                Ok(TableValue::Number(N::from_decimal(value)))
            }
            (Some(DType::Text), Some(ScalarValue::Text(value))) => Ok(TableValue::Text(value)),
            (Some(DType::Date), Some(ScalarValue::Date(value))) => Ok(TableValue::Date(*value)),
            // Only a `Program` built in Rust: `row_to_model` checks both.
            (dtype, _) => Err(EvalError::TypeMismatch(format!(
                "interval table `{}` has no {dtype:?} value for column `{column}` on row {}",
                self.name, row.key
            ))),
        }
    }

    fn number<N: DenseNum>(&self, row: &IntervalRow, column: &str) -> Result<N, EvalError> {
        match self.cell(row, column)? {
            TableValue::Integer(value) => Ok(N::from_integer(value)),
            TableValue::Number(value) => Ok(value),
            TableValue::Bool(_) | TableValue::Text(_) | TableValue::Date(_) => {
                Err(EvalError::TypeMismatch(format!(
                    "interval table `{}` column `{column}` does not hold numbers",
                    self.name
                )))
            }
        }
    }

    fn closed<T>(
        &self,
        row: &IntervalRow,
        op: &IntervalTableOp,
        bound: Option<T>,
    ) -> Result<T, EvalError> {
        bound.ok_or_else(|| self.open_end(row, op))
    }

    /// `ProgramSpec::to_program` refuses a program that could read a missing
    /// bound, cell or number. A `Program` built in Rust skips it, and fails
    /// here instead.
    fn open_end(&self, row: &IntervalRow, op: &IntervalTableOp) -> EvalError {
        EvalError::TypeMismatch(format!(
            "interval table `{}` cannot compute `{}` on row {}, which has an open end",
            self.name,
            op.name(),
            row.key
        ))
    }
}

impl<'a, N: DenseNum> PreparedTable<'a, N> {
    /// The row that covers `value` and what the operation gives there. A
    /// value no row covers is an error, never a zero.
    pub(crate) fn read(
        &self,
        value: &N,
    ) -> Result<(&'a IntervalRow, TableValue<'a, N>), EvalError> {
        // No two rows cover one value (`check_neighbours`), so the first
        // that covers it is the only one.
        let covering = self.rows.iter().find(|row| row.covers(value));
        let Some(PreparedRow { row, answer, .. }) = covering else {
            return Err(EvalError::IntervalTableUncovered {
                table: self.table.name.clone(),
                value: value.describe(),
                version: self.version.effective_from,
            });
        };
        let answer = answer.as_ref().map_err(EvalError::clone)?;
        Ok((row, answer.at(value)?))
    }
}

impl<N: DenseNum> PreparedRow<'_, N> {
    fn covers(&self, value: &N) -> bool {
        // A float that is not a number is in no row, not even an open one.
        value.partial_cmp(value).is_some()
            && self
                .lower
                .as_ref()
                .is_none_or(|lower| value > lower || (self.row.lower_inclusive && value == lower))
            && self
                .upper
                .as_ref()
                .is_none_or(|upper| value < upper || (self.row.upper_inclusive && value == upper))
    }
}

// ---------------------------------------------------------------------------
// Overrides
// ---------------------------------------------------------------------------

/// One change a reform makes to a table. `table` is the table's public id or
/// its name.
///
/// A list of overrides applies in order and is checked once, at the end, as
/// a module with those rows is. Moving the bound two rows share therefore
/// takes two overrides, and only their joint result has to be a good table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntervalTableOverride {
    /// Give one end of one row a bound. To leave an end open instead,
    /// replace the table.
    SetBound {
        table: String,
        /// The start date of the version to change. It may be left out when
        /// the table has one version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effective_from: Option<NaiveDate>,
        #[cfg_attr(feature = "schema", schemars(range(min = i64::MIN, max = i64::MAX)))]
        key: i64,
        end: IntervalRowEnd,
        /// Decimal text, as in a compiled table.
        value: String,
        /// Whether the row includes the new bound. Unchanged when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inclusive: Option<bool>,
    },
    /// Change one cell.
    SetValue {
        table: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effective_from: Option<NaiveDate>,
        #[cfg_attr(feature = "schema", schemars(range(min = i64::MIN, max = i64::MAX)))]
        key: i64,
        column: String,
        value: ScalarValueSpec,
    },
    /// Replace every version. The columns, the type of the bounds and the
    /// table's defaults stay, so formulas that read the table still fit.
    ReplaceTable {
        table: String,
        #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
        versions: Vec<IntervalTableVersionSpec>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum IntervalRowEnd {
    Lower,
    Upper,
}

/// Read a JSON list of overrides, for a caller that has them as text.
pub fn overrides_from_json(source: &str) -> Result<Vec<IntervalTableOverride>, serde_json::Error> {
    crate::json::from_str(source)
}

/// Apply `overrides` in order. An override that names a table, version, row
/// or column the program does not have is an error. The tables they give must
/// then pass every check `ProgramSpec::to_program` makes of tables and of the
/// formulas that read them. A refusal changes nothing.
pub fn apply_overrides(
    program: &mut ProgramSpec,
    overrides: &[IntervalTableOverride],
) -> Result<(), SpecError> {
    if overrides.is_empty() {
        return Ok(());
    }
    let mut tables = program.interval_tables.clone();
    for change in overrides {
        let (IntervalTableOverride::SetBound { table: name, .. }
        | IntervalTableOverride::SetValue { table: name, .. }
        | IntervalTableOverride::ReplaceTable { table: name, .. }) = change;
        let table = named_table(&mut tables, name)?;
        match change {
            IntervalTableOverride::SetBound {
                effective_from,
                key,
                end,
                value,
                inclusive,
                ..
            } => {
                let row = table.row_mut(*effective_from, *key)?;
                let (bound, includes) = match end {
                    IntervalRowEnd::Lower => (&mut row.lower, &mut row.lower_inclusive),
                    IntervalRowEnd::Upper => (&mut row.upper, &mut row.upper_inclusive),
                };
                *bound = Some(value.clone());
                if inclusive.is_some() {
                    *includes = *inclusive;
                }
            }
            IntervalTableOverride::SetValue {
                effective_from,
                key,
                column,
                value,
                ..
            } => {
                if !table.columns.contains_key(column) {
                    return Err(refuse(
                        Code::UnknownColumn,
                        &table.name,
                        *effective_from,
                        &[*key],
                        format!(
                            "an override names column `{column}`, which the table does not have"
                        ),
                    )
                    .into());
                }
                table
                    .row_mut(*effective_from, *key)?
                    .values
                    .insert(column.clone(), value.clone());
            }
            IntervalTableOverride::ReplaceTable { versions, .. } => {
                table.versions = versions.clone();
            }
        }
    }
    // The checks walk every formula, so bound how deep that goes first.
    program.check_expression_depth()?;
    program.check_interval_tables(&tables)?;
    program.interval_tables = tables;
    Ok(())
}

/// The one table `reference` names, by its public id or its name. When two
/// answer to it neither is picked, whichever the program declares first.
fn named_table<'t>(
    tables: &'t mut [IntervalTableSpec],
    reference: &str,
) -> Result<&'t mut IntervalTableSpec, IntervalTableError> {
    let mut named = tables
        .iter_mut()
        .filter(|table| table.id.as_deref() == Some(reference) || table.name == reference);
    match (named.next(), named.next()) {
        (Some(table), None) => Ok(table),
        (None, _) => Err(refuse(
            Code::UnknownTable,
            reference,
            None,
            &[],
            "an override names it, but the program declares no such interval table",
        )),
        (Some(_), Some(_)) => Err(refuse(
            Code::AmbiguousReference,
            reference,
            None,
            &[],
            "an override names it, but two interval tables have it as their name or public id",
        )),
    }
}

impl IntervalTableSpec {
    /// The row an override names. With no date the table must have one
    /// version: picking one of several would change a year nobody named.
    fn row_mut(
        &mut self,
        effective_from: Option<NaiveDate>,
        key: i64,
    ) -> Result<&mut IntervalRowSpec, IntervalTableError> {
        let name = &self.name;
        let dates = self
            .versions
            .iter()
            .map(|version| version.effective_from.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let unknown = |problem: &str| {
            refuse(
                Code::UnknownVersion,
                name,
                effective_from,
                &[key],
                format!("{problem}; the versions start on {dates}"),
            )
        };
        let version = match effective_from {
            Some(from) => self
                .versions
                .iter_mut()
                .find(|version| version.effective_from == from)
                .ok_or_else(|| unknown("an override names a version the table does not have"))?,
            None => match self.versions.as_mut_slice() {
                [version] => version,
                _ => {
                    return Err(unknown(
                        "an override must say which version it changes, with `effective_from`",
                    ));
                }
            },
        };
        let from = version.effective_from;
        version
            .values
            .iter_mut()
            .find(|row| row.key == key)
            .ok_or_else(|| {
                refuse(
                    Code::UnknownRow,
                    name,
                    Some(from),
                    &[key],
                    "an override names a row the version does not have",
                )
            })
    }
}

// ---------------------------------------------------------------------------
// Authored form
// ---------------------------------------------------------------------------

/// The rule keys this kind takes. `entity` and `period` say whose input the
/// bounds measure and over what period; like a parameter's `period`, they
/// restrict nothing and are not carried further. `metadata`, which holds the
/// proof atoms, and `verification` belong to other tools.
pub(crate) const RULE_KEYS: [&str; 18] = [
    "name",
    "kind",
    "entity",
    "period",
    "input",
    "boundary_dtype",
    "rows",
    "columns",
    "allow_gaps",
    "versions",
    "label",
    "description",
    "status",
    "source",
    "source_url",
    "sources",
    "metadata",
    "verification",
];

/// The rule keys only this kind takes. `RuleDefinition` has a field for each,
/// so the reader leaves them out of the keys it knows on any other kind.
pub(crate) const OWN_RULE_KEYS: [&str; 5] =
    ["input", "boundary_dtype", "rows", "columns", "allow_gaps"];

/// Read a rule of `kind: interval_table`. It refuses a key it does not know
/// in the rule, in `rows`, in a column, in a version and in a row. As for every
/// other kind, the loader warns about one in `sources`, and what `verification`
/// and `metadata` hold is not checked. The loader adds the id and provenance,
/// and the rows are checked in [`IntervalTableSpec::to_model`] with every other
/// program's.
pub(crate) fn from_rule(rule: &RuleDefinition) -> Result<IntervalTableSpec, IntervalTableError> {
    let name = rule.name.as_str();
    let at = At {
        table: name,
        version: None,
        row: None,
    };
    at.check_keys("the rule", rule.keys.iter().map(String::as_str), &RULE_KEYS)?;
    let columns = match &rule.columns {
        None => BTreeMap::new(),
        Some(value) => at
            .mapping("columns", value)?
            .into_iter()
            .map(|(column, value)| {
                check_column_name(name, column)?;
                let place = format!("column `{column}`");
                let entry = at.mapping(&place, value)?;
                at.check_keys(&place, entry.keys().copied(), &["dtype", "unit"])?;
                let dtype = at.text(&format!("{place} `dtype`"), at.required(&place, &entry, "dtype")?)?;
                let spec = IntervalColumnSpec {
                    dtype: dtype_named(dtype)
                        .filter(|dtype| !matches!(dtype, DTypeSpec::Judgment))
                        .ok_or_else(|| {
                        at.refuse(
                            Code::ColumnDtype,
                            format!("{place} has dtype `{}`; use Money, Rate, Decimal, Integer, Bool, Text or Date", bounded_for_error(dtype)),
                        )
                    })?,
                    unit: match entry.get("unit") {
                        None | Some(Value::Null) => None,
                        Some(unit) => Some(at.text(&format!("{place} `unit`"), unit)?.to_string()),
                    },
                };
                Ok((column.to_string(), spec))
            })
            .collect::<Result<_, IntervalTableError>>()?,
    };
    let field = |key: &str, value: &'_ Option<Value>| {
        value
            .as_ref()
            .ok_or_else(|| at.refuse(Code::MissingKey, format!("the rule has no `{key}`")))
            .and_then(|value| at.text(&format!("`{key}`"), value).map(str::to_string))
    };
    let boundary = field("boundary_dtype", &rule.boundary_dtype)?;
    let boundary_dtype = dtype_named(&boundary)
        .filter(|dtype| matches!(dtype, DTypeSpec::Integer | DTypeSpec::Decimal))
        .ok_or_else(|| {
            at.refuse(
                Code::BoundaryDtype,
                format!(
                    "`boundary_dtype` is `{}`; bounds are numbers, so use Money, Rate, Decimal or Integer",
                    bounded_for_error(&boundary)
                ),
            )
        })?;
    let mut rows = IntervalRowDefaults::default();
    if let Some(value) = &rule.rows {
        let entry = at.mapping("`rows`", value)?;
        at.check_keys(
            "`rows`",
            entry.keys().copied(),
            &["lower_inclusive", "upper_inclusive"],
        )?;
        for (key, side) in [
            ("lower_inclusive", &mut rows.lower_inclusive),
            ("upper_inclusive", &mut rows.upper_inclusive),
        ] {
            if let Some(value) = entry.get(key) {
                *side = at.boolean(&format!("`rows.{key}`"), value)?;
            }
        }
    }
    let table = IntervalTableSpec {
        id: None,
        name: name.to_string(),
        input: field("input", &rule.input)?,
        boundary_dtype,
        rows,
        allow_gaps: rule
            .allow_gaps
            .as_ref()
            .map(|value| at.boolean("`allow_gaps`", value))
            .transpose()?
            .unwrap_or(false),
        columns,
        source: None,
        source_url: None,
        corpus_citation_path: None,
        versions: Vec::new(),
    };
    let versions = rule
        .versions
        .iter()
        .map(|version| read_version(&table, version))
        .collect::<Result<_, _>>()?;
    Ok(IntervalTableSpec { versions, ..table })
}

fn read_version(
    table: &IntervalTableSpec,
    version: &RuleVersion,
) -> Result<IntervalTableVersionSpec, IntervalTableError> {
    let at = At {
        table: &table.name,
        version: version.effective_from,
        row: None,
    };
    at.check_keys(
        "a version",
        version.keys.iter().map(String::as_str),
        &["effective_from", "from", "effective_to", "to", "values"],
    )?;
    let effective_from = version
        .effective_from
        .ok_or_else(|| at.refuse(Code::MissingKey, "a version has no `effective_from`"))?;
    let rows = version.rows.as_ref().ok_or_else(|| {
        if version.values.is_empty() {
            at.refuse(Code::MissingKey, "the version has no `values`")
        } else {
            at.refuse(Code::Shape, "`values` is a list of rows")
        }
    })?;
    Ok(IntervalTableVersionSpec {
        effective_from,
        effective_to: version.effective_to,
        values: rows
            .iter()
            .map(|row| read_row(&at, table, row))
            .collect::<Result<_, _>>()?,
    })
}

fn read_row(
    at: &At<'_>,
    table: &IntervalTableSpec,
    row: &Value,
) -> Result<IntervalRowSpec, IntervalTableError> {
    let entry = at.mapping("a row", row)?;
    let key = at.required("a row", &entry, "key")?;
    let key = key
        .as_i64()
        .ok_or_else(|| at.refuse(Code::Shape, "a row's `key` is a whole number"))?;
    let at = At {
        row: Some(key),
        ..*at
    };
    at.check_keys(
        "the row",
        entry.keys().copied(),
        &[
            "key",
            "lower",
            "upper",
            "lower_inclusive",
            "upper_inclusive",
            "values",
        ],
    )?;
    let bound = |side: &str| {
        // An open end is written, so a forgotten bound is not read as one.
        let value = entry.get(side).ok_or_else(|| {
            at.refuse(
                Code::MissingKey,
                format!("the row has no `{side}`; write `{side}: null` for an open end"),
            )
        })?;
        match value {
            Value::Null => Ok(None),
            Value::Number(number) => Ok(Some(number.to_string())),
            Value::String(text) => Ok(Some(text.clone())),
            _ => match written_number(value) {
                Some(number) => Ok(Some(number.to_string())),
                None => Err(at.refuse(Code::BoundType, format!("`{side}` is not a number"))),
            },
        }
    };
    let inclusive = |key: &str| {
        entry
            .get(key)
            .map(|value| at.boolean(&format!("`{key}`"), value))
            .transpose()
    };
    let values = match entry.get("values") {
        None => BTreeMap::new(),
        Some(values) => at
            .mapping("the row's `values`", values)?
            .into_iter()
            .map(|(column, value)| {
                let dtype = table.columns.get(column).map(|column| &column.dtype);
                Ok((column.to_string(), at.cell(column, dtype, value)?))
            })
            .collect::<Result<_, IntervalTableError>>()?,
    };
    Ok(IntervalRowSpec {
        key,
        lower: bound("lower")?,
        upper: bound("upper")?,
        lower_inclusive: inclusive("lower_inclusive")?,
        upper_inclusive: inclusive("upper_inclusive")?,
        values,
    })
}

/// Where in the authored table the reader is, for its refusals.
#[derive(Clone, Copy)]
struct At<'a> {
    table: &'a str,
    version: Option<NaiveDate>,
    row: Option<i64>,
}

impl At<'_> {
    fn refuse(&self, code: Code, problem: impl Into<String>) -> IntervalTableError {
        refuse(code, self.table, self.version, self.row.as_slice(), problem)
    }

    fn check_keys<'k>(
        &self,
        place: &str,
        keys: impl IntoIterator<Item = &'k str>,
        known: &[&str],
    ) -> Result<(), IntervalTableError> {
        match keys.into_iter().find(|key| !known.contains(key)) {
            Some(key) => Err(self.refuse(
                Code::UnknownKey,
                format!(
                    "{place} has an unknown key `{}`; the keys are {}",
                    bounded_for_error(key),
                    known.join(", ")
                ),
            )),
            None => Ok(()),
        }
    }

    fn mapping<'v>(
        &self,
        place: &str,
        value: &'v Value,
    ) -> Result<BTreeMap<&'v str, &'v Value>, IntervalTableError> {
        value
            .as_mapping()
            .and_then(|mapping| {
                mapping
                    .iter()
                    .map(|(key, value)| Some((key.as_str()?, value)))
                    .collect()
            })
            .ok_or_else(|| self.refuse(Code::Shape, format!("{place} is a mapping with text keys")))
    }

    fn required<'v>(
        &self,
        place: &str,
        entry: &BTreeMap<&str, &'v Value>,
        key: &str,
    ) -> Result<&'v Value, IntervalTableError> {
        entry
            .get(key)
            .copied()
            .ok_or_else(|| self.refuse(Code::MissingKey, format!("{place} has no `{key}`")))
    }

    fn text<'v>(&self, place: &str, value: &'v Value) -> Result<&'v str, IntervalTableError> {
        value
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| self.refuse(Code::Shape, format!("{place} is text")))
    }

    fn boolean(&self, place: &str, value: &Value) -> Result<bool, IntervalTableError> {
        value
            .as_bool()
            .ok_or_else(|| self.refuse(Code::Shape, format!("{place} is true or false")))
    }

    /// A cell, read by its column's type: `'1'` is text in a Text column and
    /// a number in a Rate column. With no such column the value keeps the
    /// type YAML gives it, and the table's own check names the extra column.
    fn cell(
        &self,
        column: &str,
        dtype: Option<&DTypeSpec>,
        value: &Value,
    ) -> Result<ScalarValueSpec, IntervalTableError> {
        let number = |text: String| match text.parse::<i64>() {
            Ok(value) if !matches!(dtype, Some(DTypeSpec::Decimal)) => {
                ScalarValueSpec::Integer { value }
            }
            _ => ScalarValueSpec::Decimal { value: text },
        };
        if let Some(written) = written_number(value) {
            return Ok(number(written.to_string()));
        }
        Ok(match value {
            Value::Bool(value) => ScalarValueSpec::Bool { value: *value },
            Value::Number(value) => number(value.to_string()),
            Value::String(text) => match dtype {
                Some(DTypeSpec::Integer | DTypeSpec::Decimal) if read_decimal(text).is_some() => {
                    number(text.clone())
                }
                Some(DTypeSpec::Date) => match NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                    Ok(value) => ScalarValueSpec::Date { value },
                    Err(_) => ScalarValueSpec::Text {
                        value: text.clone(),
                    },
                },
                _ => ScalarValueSpec::Text {
                    value: text.clone(),
                },
            },
            Value::Null | Value::Sequence(_) | Value::Mapping(_) | Value::Tagged(_) => {
                return Err(self.refuse(
                    Code::ValueType,
                    format!("column `{column}` holds no single value here"),
                ));
            }
        })
    }
}
