# Lifetime execution over supplied periods

`axiom-rules-engine run-lifetime --artifact compiled.json` reads one JSON request
from standard input and runs the compiled artifact through
[`DenseCompiledProgram::execute_lifetime`](../src/dense.rs), using Decimal
arithmetic with [exact fractions](execution-semantics.md#exact-fractions). The command and [Rust API](../src/lifetime_api.rs) share validation.
The existing `run-compiled` command keeps its scalar request format.

Both lifetime wire versions compile only the requested outputs and the rules
and parameters they reach. Dense refuses an unsupported rule or a relation
context only inside that closure; artifact admission and relation entity typing
still check the whole program.

The request uses the following shape. This example describes two invented
observations; it requires an artifact whose public input and output IDs match.

```json
{
  "schema": "axiom-rules-engine/lifetime-request/v1",
  "entity": "Worker",
  "periods": [
    {"period_kind": "tax_year", "start": "2001-01-01", "end": "2001-12-31"},
    {"period_kind": "tax_year", "start": "2002-01-01", "end": "2002-12-31"}
  ],
  "batches": [
    {"row_count": 1, "entity_ids": ["worker-001"], "inputs": {
      "us:statutes/99/1#input.amount": {"kind": "decimal", "values": ["0.1"]}
    }},
    {"row_count": 1, "entity_ids": ["worker-001"], "inputs": {
      "us:statutes/99/1#input.amount": {"kind": "decimal", "values": ["0.2"]}
    }}
  ],
  "outputs": ["us:statutes/99/1#history_total"],
  "output_period": {"period_kind": "tax_year", "start": "2002-01-01", "end": "2002-12-31"}
}
```

`arithmetic` may be omitted or set to `"decimal"`. Input columns have `kind` and
`values`: `decimal` takes quoted strings exactly representable by Rust Decimal;
`integer` takes signed 64-bit integers; `bool`, `text`, and `date` take booleans,
strings, and ISO date strings. Nulls, floating-point numbers, duplicate JSON
keys, and unknown fields are refused. Declared optional input defaults still
use the engine's existing `InputOrElse` semantics; missing required inputs fail
for the rows that read them. Evaluation is lazy per row, as for every dense
call: a branch, `and`/`or` operand or relation member is evaluated only for the
rows that reach it, so an input read only by an unselected branch may be
absent. [Execution semantics](execution-semantics.md#dense-contract) gives the
full contract.

Every batch must contain the same unique, nonempty string `entity_ids` in the
same order. Each input column length equals `row_count`. These IDs declare row
alignment; the engine does not authenticate identity or infer links. Zero rows
remain zero rows. Input names must appear in the artifact's
[input catalog](../src/model.rs); computed output or parameter IDs cannot
substitute for input IDs. The command admits a column's slot when the requested
closure needs it or when the checked [interface](../src/interface.rs) lists it
for the request's scope. For a filtered entity, the command uses the entity's
underlying ID kind as that scope; a `Scalar` request keeps its own `Scalar` scope
even when a derived relation declares an entity named `Scalar`. The interface collects read
sites across formula versions, rule references and relation predicates, so the
command can admit columns the requested closure does not read. The command still
accepts every column the whole-root check accepted for a requested root kind,
`Scalar` included. It validates and counts every admitted column against the
request's limits, then ignores one that no requested output reads. Input and
output references must be full durable public IDs, even for originless rules,
and the command refuses bare names. It also refuses two supplied names that
resolve to one input or output.

When a request has several defects, the API reports the first one it finds.
After it re-admits the artifact and runs the common request-shape and
observation-period checks, it checks that the entity exists, then validates
output IDs and duplicates in request order. It next validates v2's
calculation-period name and period, then compiles the requested outputs and
their dependencies in output order. So the API reports an unknown entity before
any calculation-period error, and invalid or duplicate outputs before
calculation-name errors and compile refusals. The former whole-root compile
walked a `HashMap`, so when a request reaches several refusals, the API can now
report a different one first. A request with a single defect, an unsupported
construct its outputs reach, still gets the same refusal and message. The API
still checks batch rows and cells after it compiles, so a reached compile
refusal comes first. A refusal in a rule no requested output reaches no longer
fires, so a request it used to refuse can now fail those later checks instead.
For v2, the API checks that `output_period` equals `calculation_period` before
the common path.

Periods must be nonempty, ascending, non-overlapping, and of the same kind.
Allowed kinds are `month`, `benefit_week`, `tax_year`, and `custom`; only `custom`
has a required nonempty `name`. Their start/end dates are explicit. Gaps are
permitted and are never filled. `output_period` must equal the final supplied
period. The existing lifetime evaluator uses that period for outer parameter
lookups and evaluates reduction expressions in each supplied period. Its
existing invariance and top-N checks still apply.

The count in `sum_top_n_over_periods(value, n)` can itself use a lifetime
reduction, directly or through derived rules. For example, an invented
observation model can use `count_over_periods(credit)` to choose a separate
number of amounts for each entity. The count scans the same supplied history;
it does not create observations or fill missing years. The value being selected
still evaluates per observation. Dense checks both branches of a conditional,
even if every row takes the same branch. A lifetime reduction in the value,
including one reached through a rule or derived relation, causes a compile
error naming both reductions. A match fallback's subject counts as a read.
The labels printed when no pattern matches do not.

Without a calculation period, a rule with multiple versions or a single
end-bounded version still requires generic execution. For a v2 root rule,
the nesting check follows the formula selected at the calculation start.

For a reduction-bearing count, bare inputs and parameter lookups outside its
inner reductions must be invariant across observation contexts. A parameter
inside an inner reduction retains its observation context. V2 applies its fixed
calculation-law selection in both places. A varying outer parameter is refused
even when its variation cancels elsewhere in the count expression. Ordinary
counts keep their existing per-observation invariance check. The existing
fractional-count truncation is unchanged; a whole-year denominator should use
`calendar_years_to_months`, which rejects fractional quantities.

`calendar_years_to_months(value)` is an exact unary unit conversion usable
inside or outside a reduction. For complete calendar-year observations, the
same integral count used by top-N can supply its month denominator. It does
not count actual covered months or prove that periods are complete years.
See [calendar unit conversion](calendar-unit-conversion.md) for the numeric
contract and partial-year/floating execution limits.

The dense plan's commencement check now runs for **every supplied period**, as
it does for scalar execution. A history predating any compiled formula's
commencement fails. This restriction does not introduce separate determination
date semantics or make pre-commencement histories executable under later law.
Versioned or end-bounded derived formulas unsupported by the dense compiler
remain unsupported. Every requested output must contain an over-periods
reduction. JSON v1 refuses relation contexts only when a requested output reaches
them.

Success writes one `axiom-rules-engine/lifetime-response/v1` JSON object. It
contains `engine_version`, integer `artifact_format_version`, `arithmetic`,
`entity`, `row_count`, `entity_ids`, `periods`, `reference_period`,
`output_period`, and an `outputs` map. Both reference and output periods equal
the final supplied period. Dates are serialized in their canonical date form.
Each output entry contains `id` (the retained full public ID), internal `name`, declared
`dtype`, `unit` (string or null), and `column: {kind, values}`. Decimal results
are normalized quoted strings, with no binary-float conversion. Judgment values
are `holds`, `not_holds`, or `undetermined`; other column kinds match the input
vocabulary. The metadata describes the admitted rule and the column preserves
the executor's value type. Integer results of a rule declared Decimal are
widened exactly to Decimal strings. Other declared/evaluated type mismatches
fail; Decimal results are never truncated into integers.

Handled validation and execution errors return exit status 1, no result on
standard output, and a JSON
diagnostic on standard error: `schema` is
`axiom-rules-engine/lifetime-error/v1`, `category` is `invalid_request`,
`unsupported`, `artifact`, or `evaluation`, `field` is a string or null, and
`message` is bounded. The Rust error retains the underlying typed error as its
source. These are execution diagnostics, not legal validation verdicts.

If a Decimal sum overflows in `sum_over_periods` or `sum_top_n_over_periods`,
`run-lifetime` reports an `evaluation` error with a null `field`. The message
identifies arithmetic overflow during addition. Other process failures may
leave no JSON diagnostic. Hosts must treat every nonzero exit or invalid
response as failure and never use a partial result or substitute arithmetic.

The transport limits a request to 16 MiB, an artifact to 64 MiB, a history to
512 periods, a batch to 100,000 rows and 256 input columns, requested outputs to
256, and individual supplied strings to 4,096 bytes. Supplied row-ID and input
cells together are limited to 2,000,000; output cells have the same separate
limit. These bounds do not replace a host's execution timeout or memory limit
for a complex artifact. Standard compiled-artifact admission remains in force.

`emit-schemas` publishes request and response schemas alongside the existing
schemas. The companion test schema adds a strict `lifetime` case: top-level
`name`, optional `description`, `period`, `output`, and `lifetime`; the nested
object contains `entity`, `periods`, `batches`, and optional `arithmetic`.
Expected outputs may be scalars for one row or arrays in row order. Decimal
expectations must be quoted. Runtime binding and the fixture harness enforce
cross-field equality and declared output types. Scalar companion cases keep
their previous schema. No encoded statutory module or fixture is supplied by
this transport change.

## Fixed calculation period in v2

The same `run-lifetime` command also accepts the explicit
`axiom-rules-engine/lifetime-request/v2` schema. V2 adds a required
`calculation_period`; `output_period` must equal it. Every historical observation
must end strictly before calculation starts. Observation periods retain their
same-kind, ordered, non-overlapping contract; calculation may have a different
kind, such as a monthly calculation over complete annual observations.

V2 selects every compiled derived formula and parameter-table version at
`calculation_period.start`. Effective bounds are inclusive, and the active
version with the latest start is selected. Compiling a program and loading an
artifact refuse versions of one rule that claim the same date, except a
parameter's versions that hold the same values. No active version is an error;
explicit versions never fall back to a base formula.
The whole selected parameter table governs all lookups. A missing historical key
does not borrow from an older table. An
[interval table](rulespec-format.md#interval-tables) is selected in the same
way, and a value none of its rows covers is an error.

Inputs and date expressions inside reductions retain their actual observation
periods. Outer parameter lookups use the calculation date, while ambiguous outer
date expressions still fail. Historical series must use explicit data-year keys
or supplied history inputs; parameter effective dates describe legal version
selection in this mode. It does not implement mixed observation-law and
calculation-law selection, knowledge-time assessment, statutory eligibility,
partly completed history, or missing-period inference. A relation context reached
by a requested output is refused.

The public Rust `dense::CalculationLifetimePlan::from_artifact` re-admits the
original artifact and prepares an immutable plan for an entity and calculation
period. The plan exposes canonical Decimal execution only, preserving original
version definitions. As with the existing dense compiler, every root for the
selected entity and its syntactic dependencies must be compilable at that legal
date, including roots not requested in the output list.

The `axiom-rules-engine/lifetime-response/v2` response echoes the observation
periods and calculation period. Both `reference_period` and `output_period`
equal the calculation period. Its `selected_versions` array identifies each
derived, parameter or interval table node reached by the requested outputs by
name, retained source ID (or null), original zero-based version index, and
original effective bounds. Unversioned derived nodes have the explicit `unversioned_derived` kind and no
invented version range. This is execution metadata, not legal proof or source
admission. The existing error schema remains `lifetime-error/v1`.

V1 keeps its request schema and dedicated parser, which reject v2 fields.
Separate v2 request/response schemas are published by `emit-schemas`.
The encoder's existing companion-fixture adapter supports v1 only; v2 fixture
transport requires a separate reviewed encoder extension. The synthetic tests
in `tests/lifetime_calculation.rs` exercise the actual plan and CLI, including
version changes, gaps, table-key failures, cache isolation and v1 compatibility.
