# Decisions

Short decision log for architecture choices. Publicly and internally, this is
the Axiom Rules Engine; the Rust crate and executable are `axiom-rules-engine`. One
entry per decision, most recent first.

## 2026-12-24 — Read bare numbers within decimal precision

**Decision.** Reread every module alongside YAML's tree. For bare floats in
parameter cells, interval bounds and cells, and single-number formulas,
compare the decimal parsed from the source with the decimal parsed from
YAML's printed number. When the source parses and the results differ, apply
the correction to that location in the typed rules. Equal values retain
their artifact spelling. No YAML tag identifies a correction.

**Why.** YAML reads a number with a point or an exponent as an `f64`, so
`1234567890123456.75` compiled to `1234567890123456.8` without a word (#80), where
a program supplied directly refuses such a number. Refusing would stop modules
whose numbers are exact, and storing every number as written would change
artifacts for spelling alone (`0.10` for `0.1`).

**Consequences.** As with quoted decimals, the coefficient fits in 96 bits
(up to `79228162514264337593543950335`) and the scale is at most 28.
Excess digits can round even before the 28th fractional place. A Rust caller
that deserializes a `RulesDocument` directly still gets YAML's number.

## 2026-12-24 — A nested reduction is refused wherever it stands

**Decision.** Dense refuses a reduction over periods whose argument reaches
another in a condition, a `where` clause or a related value, or through a rule or
a derived relation it reads. `NestedOverPeriods` names both, and the rule or
relation that holds the inner one. This check also runs inside related rules
and current-entity predicates before dense refuses a single reduction there.
It follows the subject of a match fallback. The patterns stored on that
fallback serve only as error labels.

**Why.** The old check missed conditions and named dependencies (#71).
A reduction evaluates its value in one observation. An inner reduction
there has no period axis to consume. The count in a top-N reduction runs
over the whole history and can use a reduction.

**Consequences.** The entry of 2026-07-05 left a reduction behind a rule to fail
when evaluated. Dense now refuses even a reduction on a branch no row takes.
A program with such a rule no longer compiles as a whole. Compiling only the
requested outputs, as `run-lifetime` does, still works for outputs that do
not reach it. The walk shares the compiler's version
selection. Without a calculation period, even a single end-bounded formula
keeps its version error. `NestedOverPeriods` gains a `through` field.
Keep the compiled-expression check until #339 is settled.

## 2026-12-24 — A member that cannot be decided is shown, not left out

**Decision.** When a member output reaches an input the dataset does not give, or
needs exactly one related entity and no record gives it a tuple at the slot the
rule reads from, `undetermined_instances` names the member and the input or
relation. A judgment also lists the member in `instance_trace` with the outcome
`undetermined`. An id that the dataset uses for two kinds is a member of each. An
input record or relation makes its id a member when it overlaps the query period,
and in every period when a rule reads the input by a named year. A record that
starts and ends on one day holds that day, however the period writes its end. A
record that ends before it starts holds no day.

There are three outcomes. If a member answers, the rule does not run at the query
id. If nobody answers and somebody lacks a related entity, the request fails. If
nobody answers for want of an input, or there is nobody, the rule runs at the query
id, and the missing facts now stand beside that answer. The last two are as before.
One exception stays too. An id with no record in the period is asked when no member
answers, and if it answers, the request neither fails nor asks the query id. That id
is no longer shown.

**Why.** Both members were left out, so a household with an unanswered
purchase-and-prepare question read as a smaller household (#220). The wire format
already had the outcome `undetermined`, so a list of members keeps its length for
a caller that knows nothing new. An amount has no such value, and an invented node
kind would break callers that read one, so only the new list names it.

**Consequences.** `QueryResult` gains a field, so a Rust struct literal must add
it. `EvalError::MissingRelation` gains `current_slot`, so a Rust pattern without
`..` must add that. A record that ends before it starts is not refused: every
lookup already passes over one, so a request can have one today.
The list gives the first fact each evaluation reached; others can be missing.
Counting a unit at its own id still fails when a member lacks an input. It still
reads only tuples that cover the whole period, so a person who moves in during it
is shown but not counted. A count with bounds, a unit's members as an output of
their own, and lists limited to the query's household wait for #215.

## 2026-12-24 — A compile lists the inputs nothing declares

**Decision.** `compile` and `compile-composed` list each input that no
`inputs:` block in the program names, with the closest declared name when it is
within two edits. `--strict-inputs` refuses them, `--strict-keys` refuses the
warnings of the next entry, and `--strict` refuses both.

**Why.** A misspelt rule name became an input without a word (#83). An
undeclared input stays legal by default: in `rulespec-us`, 3,315 of the 5,025
modules that compile have one. That is also why the warnings have an option of
their own: a tool can refuse dropped keys before those modules declare their
inputs.

**Consequences.** The artifact does not change. `CompileOptions` gains
`strict_inputs` and constructors for the two lists, `CompileError` gains
`InferredInputs`, and `CompiledProgramArtifact` and `RuleSpecLoweringOutcome`
each gain a field.

## 2026-12-24 — Dropped keys are reported at every level, and `--strict` refuses them

**Decision.** `unknown_rulespec_key` now also covers the document root,
`module`, `units` and the blocks inside a rule, a known field that a relation
does not read, and a relation block on a rule of another kind. `compile --strict`
and `compile-composed --strict` make every compile warning an error but
`unknown_relation_argument_entity`.

**Why.** A `data_relation` with `predicate: age < 18` compiled to a relation
without the condition (#317). `module.proof_validation` and
`module.deferred_outputs` are exempt: thousands of modules carry them as tool
records, and a warning on every compile hides the ones that matter. So is
`period` on a parameter table, which hundreds of tables state. An author cannot
always repair an unknown argument kind: a relation that is counted must state its
kinds, and a correct one can name a kind that no rule uses.

**Consequences.** `CompileOptions` gains `strict_rulespec`, so a Rust struct
literal without `..Default::default()` must add it. A warning about a key
outside `rules` has an empty `rule`.

## 2026-12-24 — Two versions of a rule cannot claim the same date

**Decision.** A parameter or derived rule is refused when two versions start on
the same date, or when one states an `effective_to` on or after a later
version's start. Compiling, loading an artifact and running a request's own
program all check it. A later version still takes over from one with no end, and
the open one applies again after a bounded later one ends.

**Why.** The last version listed won an equal start in silence, so its order
changed a result (#124). The RuleSpec loader has refused both since #130, but a
stored artifact or a program supplied directly was not checked. Interval tables
already had this rule.

**Consequences.** `SpecError` gains `OverlappingVersions`, so an exhaustive
match needs an arm for it. An artifact that holds such versions no longer loads,
in format 2 either; no module in `rulespec-us` has any. Merged declarations of a
parameter may overlap where they hold the same values, as before.

## 2026-12-22 — RuleSpec reports the keys it does not know

**Decision.** An unknown key in a rule or a version gives an
`unknown_rulespec_key` diagnostic, which strict loading makes an error. An
interval table refuses one in either mode, and the keys only it takes are
unknown on any other kind. When a rule fails to lower because it lacks something
it must declare, the error also lists that rule's unknown keys. A YAML merge key
(`<<`) is an error. So are a rule-level date or formula beside a non-empty
`versions` list, and a version of a table rule that has a formula or no values.

**Why.** An encoder candidate wrote the end date of a version as
`effective_until`. The loader dropped the key, and the version never ended
(#317). The loader ignored the refused shapes too, so a module could state
something the engine never applied. An unknown key stays a warning by default
because existing modules have some: two in `rulespec-us` have `visibility`.

**Consequences.**

- This breaks Rust callers. `RuleSpecError` gains
  `InvalidKey { path, message }` and `WithUnknownKeys { error, keys }`, and
  `RuleSpecDiagnosticCode` gains `UnknownKey`. Neither enum is
  `#[non_exhaustive]`, so an exhaustive match needs an arm for each.
- `WithUnknownKeys` holds the original error in `error`, and its `source()`
  returns that error, as a `Box<RuleSpecError>` to a caller that downcasts it.
  It wraps only the errors that say what a rule must declare: `MissingRuleKind`,
  `MissingFormula`, `MissingEffectiveFrom`, `MissingIndexedBy`,
  `MissingDataRelationArity`, `InvalidDerivedRelationFormulaVersions`,
  `RelationPathRequiresBinaryDeclaration`, and the variants whose names start
  with `MissingDerivedRelation`, `MissingSourceRelation` or `MissingAmendment`. A
  caller that matches one of these must also look inside the wrapper. Every other
  error, such as `Formula` or `UnsupportedRuleKind`, comes back as it was.
- `RuleDefinition` gains the field `metadata`, so a struct literal that names
  every field must add it.

## 2026-12-21 — A quotient that is not a decimal stays exact

**Decision.** When a rule states no rounding, the engine keeps the exact value.
A division whose quotient a `Decimal` cannot hold gives a fraction, and explain,
fast and decimal dense compute with it exactly until a rule rounds it or it is
written. Comparisons get no tolerance. `f64` dense stays inexact.

**Why.** `2 / 3` rounded to 28 digits is a little above two thirds, so
`200 >= (2 / 3) * 300` was false and a rule decided against the household at its
own threshold (#318). A tolerance would trade that error for another one nobody
wrote into the law, and rewriting each rule to multiply first fails where the
fraction is a rule of its own.

**Consequences.**

- A comparison, `min`, `max`, `floor`, `ceil`, declared rounding, zero-divisor
  check, table key or choice of an interval table row downstream of an inexact
  quotient can change, and only where the 28 digits fell on the wrong side of the
  exact value.
- A written value keeps the digits it had, with three exceptions. One that a
  decimal holds is written as itself: `(2 / 3) * 300` now writes `200`, not
  `200.00000000000000000000000001`. And where those digits have drifted from the
  exact value by more than one part in 10^18 (or 10^-18, for a value below
  one), the decimal nearest the exact value is written. And where a comparison,
  branch, `min`, `max`, ranking, `floor`, `ceil`, declared rounding, table key,
  choice of an interval table row or count gives another result on the exact value
  than on the rounded quotients, the digits that follow from the new result are
  written.
- Each number carries the decimal it used to be beside its exact value, because
  those digits are what recorded expectations hold. Writing the decimal nearest
  the exact value instead would change the last digit of some of them.
- A fraction's denominator is bounded at 4,096 bits, in every evaluator. One with
  a longer denominator is rounded to the nearest decimal, and evaluation
  continues from that. The numerator needs no bound: the decimal range keeps it
  within 96 bits of the denominator.
- Nothing decided depends on the order of related entities once the value of one
  of them is a fraction. Their sum is exact, only the total can overflow, and the
  bound applies to the least common multiple of their denominators, past which
  each value is rounded before they are added. Testing each step of the sum
  instead gave explain, which goes by id, and dense, which goes by batch order,
  different answers. The digits that adding rounded quotients gives, whose last
  places can still depend on the order, are only ever written.
- Whether two values add, subtract and multiply as decimals depends on their
  exact values and not on how they were computed, for the same reason.
- Declared rounding gives a fraction the declared places or fails with
  `ArithmeticOverflow`. Rounding to as many places as fit would have turned
  10^27 + 1/30, rounded up to the cent, into 10^27 + 0.1.
- Decimal products and sums still round in the 28th digit, and a sum of decimals
  over related entities still adds them in the evaluator's order. Making them
  exact too would change what programs that never divide compute.
- `num-bigint`, until now a dependency of the `unit-derivation` feature alone, is
  a dependency of the core, with `num-integer`, which it already used.
- `ScalarValue` and `DenseColumn` each gain a variant for values inside an
  evaluation. No request, response, artifact or public method returns one, but
  an exhaustive `match` in Rust needs an arm. `apply_output_rounding` returns a
  `Result`, since rounding can now fail. The artifact format is unchanged:
  compiling and loading do not evaluate.
- [Exact fractions](docs/execution-semantics.md#exact-fractions) is the contract.

## 2026-11-05 — Lifetime requests compile only what their outputs reach

**Decision.** Both lifetime wire versions bind each requested output's durable
ID first, then compile those outputs and the rules and parameters they reach,
and no other rule. For Rust callers, `CalculationLifetimePlan::from_artifact`,
`DenseCompiledProgram::from_program` and `from_artifact` still compile every
rule of the entity.

**Why.** The API compiled every rule of the request's entity before it read
`outputs`, so a rule no output reaches could refuse the request by reading
another entity's rule directly or by reading a relation (#298). #292 gave dense
a requested compile, and lifetime requests now use it with v2's calculation-date
version selection.

**Consequences.**

- Dense keeps the refusal and message for a request with a single defect, an
  unsupported construct a requested output reaches. When a request has several
  defects, the API may report an earlier validation error or a different reached
  refusal first. A request the API accepted before returns the same outputs
  (`tests/lifetime_requested_closure_properties.rs`).
- A request may name any `Scalar` rule as an output. The whole-root compile
  listed only the `Scalar` rules a root rule reaches, so the API used to answer
  "unknown public output" for any other.
- After it re-admits the artifact and runs the common request-shape and
  observation-period checks, the API checks that the entity exists, validates
  outputs in request order, then validates v2's calculation-period name and
  period and compiles. So it reports an unknown entity before any
  calculation-period error, and invalid or duplicate outputs before
  calculation-name errors and compile refusals. It compiles in output order,
  following each output's dependencies, where the former whole-root preparation
  walked a `HashMap`, so a request that reaches several refusals can get a
  different one first. The API still checks batch rows and cells after it
  compiles, so a reached compile refusal comes first. A refusal in a rule no
  requested output reaches no longer fires, so a request it used to refuse can
  now fail those later checks instead. For v2, the API still checks that
  `output_period` equals `calculation_period` before the common path.
- The API refuses an entity no rule belongs to with `UnknownEntity` itself, since
  a closure of `Scalar` rules would otherwise run for an entity the program never
  mentions.
- A supplied public input must resolve through the artifact's input catalog.
  The API admits its slot when the closure needs it or the checked interface
  lists it for the request's scope: the entity's underlying ID kind for a
  filtered entity, and `Scalar` itself for a `Scalar` request. The interface
  derives input scopes from read sites across formula versions, rule references
  and relation predicates, whether or not the requested closure reaches them.
  The API still accepts every column the whole-root check accepted for a
  requested root kind, `Scalar` included. It validates and counts every admitted
  column against request limits, then gives the plan only the columns the
  closure reads.
- v2's `selected_versions` lists only the rules and parameters the outputs reach.

## 2026-11-03 — Formula and input errors name what the user wrote

**Decision.** Three errors now report what the user wrote, not what the
loader or binder made of it.

- `RuleSpecError::Formula` becomes a struct variant,
  `Formula { rule, effective_from, error }`. A parse error in a rule's formula,
  or a lowering error in a derived relation's predicate, names the rule, and
  the version's `effective_from` when the rule has several. Its position
  counts from the formula as written, whitespace around it included. An error
  from the module the loader generates from every rule still names no rule.
- The new `RuleSpecError::EffectiveDateOutOfRange { path, name, field, date }`
  refuses any `effective_from` or `effective_to` outside 0000-01-01 to
  9999-12-31, for every rule kind and every place a date can sit.
- `EvalError::AmbiguousInput` gains `other_name: Option<String>`. `name` and
  `other_name` are the conflicting records' names as the request spelled
  them. `other_name` is set only when the two spellings differ.

**Why.** The loader writes version dates into generated formula source
unquoted, and chrono spells a year outside four digits with a sign, so
`+10000-01-01` failed as a parse error at a position in source the user never
sees. Parse positions counted from the trimmed formula, and nothing said which
of a module's formulas failed. The ambiguous-input error named the bound
slot, which a qualified program's binder refuses, and named neither
conflicting input.

**Consequences.**

- This breaks Rust callers in three ways. A pattern `Formula(_)` must become
  `Formula { .. }`. `RuleSpecError` is not `#[non_exhaustive]`, so an
  exhaustive match needs an arm for `EffectiveDateOutOfRange`. A pattern or
  struct literal of `AmbiguousInput` without `..` must name `other_name`.
  "Dense batches justify every row count they claim" (2026-10-14) already
  makes the next release a breaking one, 0.3.0; these changes ship in it.
- The display text of all three changes. Anyone who matches on it needs to
  update. The generated-module case keeps `failed to parse RuleSpec formula:`.
- The date check refuses some input that the loader accepted before, when no
  writer emitted the date: a table's `effective_to` and later versions, the
  dates of derived and data relations, and a rule-level `effective_from`
  beside a `versions:` list. None of these can be written into the formula
  source, and accepting them would leave one date rule for some kinds and none
  for others. No tracked fixture uses such a date.
- Direct `Engine` callers bind slots themselves, so their ambiguity error
  names the slot and leaves `other_name` unset.

## 2026-11-02 — Dense can compile only the outputs a caller requests; a direct cross-entity read stays refused

**Decision.** `DenseCompiledProgram::from_program_for_outputs` and
`from_artifact_for_outputs` compile the requested outputs and the rules they
reach, and no other rule. The Python loaders `CompiledDenseProgram.from_file`,
`from_composed_file` and `from_artifact_file` take the same request as
`outputs=`. Without a request, `from_program`, `from_artifact` and the Python
loaders still compile every rule of the root entity. Dense keeps refusing a
direct read of another entity's rule, with no relation, by a rule it
evaluates on root rows; the refusal now says that this is deliberate and
names the data relations the program declares between the two entities.

**Why.** A module names every rule its import closure reaches, so a whole-root
compile judges rules that no wanted output reaches. 26 USC 32 for `TaxUnit`
and 42 USC 1382 for `Person` both failed that way in `rulespec-us`, on an
unrelated rule that reads a rule of another entity (#266). A compile of the
requested closure judges only the program the caller asked for, and its
contents follow from the request alone.

The direct read stays refused. Explain evaluates it on the reading rule's own
entity id, so with well-kinded data, where a person's facts are keyed by
person ids, a `TaxUnit` rule's direct read of a `Person` rule finds none. A
dense batch holds the rows of one entity and reaches another entity's rows
only through a relation batch, and the artifact interface relies on dense
never reading a slot it does not list. A one-to-one or broadcast read would
need a contract of its own.

**Consequences.**

- New public Rust API: the two constructors above, and `DenseCompileError`
  variants `NoRequestedOutputs`, `UnknownOutput { output, rule }`,
  `OutputOfOtherEntity { output, entity, root_entity }` and
  `OutputsSpanEntities(Vec<String>)`. `CrossEntityDependency` gains
  `reader_entity` and `relations`, and its message keeps its first clause and
  adds the advice. A `match` on `DenseCompileError` without a wildcard, or a
  `CrossEntityDependency` pattern that lists its fields without `..`, needs
  updating.
- New Python API: `outputs=` on the three loaders and on the native
  extension's. A single string raises `TypeError`. A closure program's
  `output_names`, `root_inputs` and `relations` list only what its rules
  read; `derived_metadata` still lists every rule of the module.
- Requested outputs are rule names, as `execute` takes them. Each must be a
  rule of the root entity or a `Scalar` rule. With no entity named, the
  outputs name it; `Scalar` outputs alone take the program's one non-scalar
  entity, as the whole root does, since a `Scalar` rule (any rule written
  without `entity:`) can read that entity's rules. An empty request, an
  unknown name (with a hint when it is a rule's legal id), another entity's
  rule, and outputs of several entities each fail with their own error.
- The refusal of a direct read depends on the read alone, not on the path a
  compile reaches it by: the reading rows are root rows. A filtered root
  (such as `SnapUnit`) is matched to relations by the kind of its ids, and
  only data relations are named.
- For every output both compile, the closure and whole-root programs give the
  same values and errors on any batch the whole-root program binds. A closure
  batch needs only the columns and relations the closure reads, so a batch
  that omits a relation only another rule reads binds for the closure alone.
- Only the dense compile is limited to the closure. Relation entity typing
  still covers the whole program, as artifact compilation does, and the
  Python loaders still compile the whole RuleSpec import closure into an
  artifact first, so a rule no output reaches can still fail those checks.
- The Python extension infers a batch's row count from the program's own
  root inputs and relations, so a closure batch can need an explicit
  `row_count` where the whole root's did not.
- Tests: synthetic fixtures with the 26 USC 32 and 42 USC 1382 shapes; the
  parity suite compares the closure with the whole root and explain over its
  three dense profiles, and again with an unreached crossing added; a property
  over the artifact-interface generator compares each rule's closure with the
  whole root.

## 2026-11-02 — Lifetime execution can fix law at a calculation period

**Decision.** Add a `run-lifetime` CLI command and its JSON wire, with
schemas `lifetime-request`/`lifetime-response` v1 and v2. v1 runs the
existing Decimal lifetime executor on aligned period batches. v2 adds
`calculation_period`: every rule and parameter table the program reaches uses
the version in force at that period's start, while each observation keeps
its own dates for inputs and `period_start`/`period_end`. The Rust surface
is `dense::CalculationLifetimePlan` and `dense::SelectedVersion`; the response
reports each selected version's original index and bounds. Add the formula
builtin `calendar_years_to_months(years)`. A `sum_top_n_over_periods` count
may itself reduce over periods (`count_over_periods(...)`), evaluated once
per row in lifetime context.

**Why.** A benefit computed in one year often applies that year's formula
and tables to a completed earnings history. Selecting law at each
observation's date answers a different question, and v1's reference date,
the last observation's start, is not the calculation year when the history
ends earlier.
The count of years to keep is itself often a count over the history, which
the top-N count could not express.

**Consequences.**

- v2 refuses relations a requested output reaches, Float input columns, inputs
  outside the requested closure and the interface's admission scope, and
  observations that do not end before the calculation starts. A missing formula
  or table version at the calculation
  start is refused by name, with no fallback to an older version.
- Commencement in a calculation plan is checked at the calculation start;
  v1 keeps main's per-rule check (#270).
- In a nested count, values inside its reductions keep each period.
  Outside them, a value must agree across periods, or that row fails:
  - a bare input with `LifetimePeriodVaryingInput`, as any bare lifetime
    input does;
  - a parameter with `OverPeriodsTopNPeriodVarying`, except in a plan, which
    fixes the parameter's version.

  The same varying input used as a flat count fails with
  `OverPeriodsTopNPeriodVarying` instead
  (`tests/lifetime_law_properties.rs`,
  `period_varying_values_in_a_count_fail_with_their_own_errors`).
- `calendar_years_to_months` takes Integer or exactly integral Decimal years
  and refuses Float, fractions and i64 overflow. Fast mode declines it, and
  the artifact node extends format 3 (see `docs/artifact-format.md`).
- `capabilities` lists a new `lifetime_calculation` capability: the engine
  reads `calendar_years_to_months`, nests reductions in a top-N count and
  runs `run-lifetime` (wire v1 and v2).
- `docs/lifetime-cli.md`, `docs/calendar-unit-conversion.md` and
  `docs/execution-semantics.md` give the contracts. The tests are
  `tests/lifetime_cli.rs`, `tests/lifetime_calculation.rs`,
  `tests/lifetime_law_properties.rs` and the cross-path differential
  `tests/lifetime_differential.rs`.

## 2026-11-02 — Dense text columns share their values

**Decision.** `DenseColumn::Text` holds `Vec<Arc<str>>` instead of
`Vec<String>`. Rows that hold the same text share one allocation. Dense fills
a text column by cloning the `Arc`, never the text: a broadcast literal, a
projection to each related row, a parameter lookup, each read of an input or
cached rule, and each row an `if` or a cached stretch merges. Text literals and
parameter tables become `Arc<str>` once, at dense compile time, and
`assign_rows` moves each value instead of cloning it.

An error that quotes a column's value is not formatted when a row fails.
Three errors do this:

- `NoMatchingArm`: a `match` with no arm for its subject
- `LifetimePeriodVaryingInput`: a lifetime input that varies across periods
- `OverPeriodsTopNPeriodVarying`: a `sum_top_n` whose `n` varies across
  periods. A text `n` compiles, so its values can be texts.

The row records a quoted error that shares the text, and the compile-time
labels of the `match`. Consecutive rows failing on the same value
share one. Its message is built only for the error a call reports, with
strings reserved fallibly. If the allocator refuses one, the call fails with
the refusal of a buffer of the rows the error was raised on. Every other
`RowErrors` entry is unchanged.

**Why.** After "Dense execution reserves every row-count buffer fallibly"
(2026-10-14), every row buffer was reserved fallibly, but a text column
copied its value's heap data once per row with ordinary allocation. A stated
related count of N over a root text of L bytes asked for
about N × L bytes in small allocations. On wasm32 or under an address-space
limit the first refused one aborted the process; on a host that overcommits
memory the rest could exhaust it. An error naming the text copied it once per
failing row in the same way.

**Consequences.**

- `DenseColumn::Text` is a public type, so this breaks callers that build or
  match text columns outside the crate. `DenseColumn::Text(vec!["a".into()])`
  builds one, and `&*value` or `value.to_string()` reads one. The Python
  extension converts at its boundary, so Python callers see no change.
- A quoted error is built lazily, not eagerly. Building it when recorded
  would allocate the text's rendering for errors no call reports, such as a
  later row's failure when an earlier row fails first. The plan for this
  change named `Rc<EvalError>` entries; those would still build each message
  when recorded.
- Ready errors (everything but the three above) are stored and cloned as
  before. None of them quotes a text from a column.
  `OverPeriodsTopNOutOfRange` quotes `n`, but only after `n` converted to a
  number, so its label is a number; a text `n` fails that conversion first.
- Text comparison compares contents, as before. Sharing changes no result:
  `tests/dense_text_explain.rs` checks dense against explain on generated
  text programs, in both numeric modes.
- `tests/dense_text_alloc.rs` runs under the shared guard allocator
  (`tests/support/guarded_alloc.rs`), with texts four times a 16 KiB cap. A
  run whose result names no long text makes no allocation as large as the
  cap. Refusing any one large allocation of a run that does changes its
  result only to the refusal naming one of the batch's counts.

## 2026-10-31 — Relation roles express guarded household membership

**Decision.** Add terms and qualified reads, parameters in predicates,
relation atoms, term comparisons, bounded `exists` and path sources to
derived relations. Advertise the completed series as `relation_roles`.
Keep recursion (#231, #253) and the three-valued option (#215, #251) outside
this series.

**Why.** A household predicate needs facts about both ends of a pair,
required combinations between people in scope, and co-residents reached
through a residence roster. The synthetic 7 CFR 273.1 fixture demonstrates
those operations without inventing a bounded substitute for a transitive
household closure:

- It computes the exact household when no residence exception applies and
  the applicant's two-tie set is closed under ties.
- Otherwise it reads supplied household ids. With every supplied fact true,
  one full-period residence record for each co-resident, complete pair facts
  and correct ids wherever read, it never silently returns a wrong household.

**Consequences.** Explain and fast evaluate the constructs; dense refuses a
reachable qualified read, atom, term comparison, `exists` or path source by
name and names #218. Dense also compiles parameter reads in predicates.
The series extends artifact format 3 and its checked interface block (#250).
Programs using qualified reads, atoms, term comparisons, `exists` or path
sources refuse tuples supplied under any derived relation's name; programs
using none keep their existing union of supplied and derived tuples.
An atom, `exists` or path source also refuses lenient request binding.

The fixture declares every input with no default. Missing household ids
fail evaluation naming `snap_household_unit` when a guard selects the
supplied case. The tests cover eleven hand-worked households, compare an
independent union-find oracle over generated residences, and check symmetry,
partitioning, participation, order, modes and deferral. The pilot module in
rulespec-us#1428 comes from the encoder; this fixture is an engine test input.

## 2026-10-14 — Python callers can state a dense batch's row count, and the extension never defaults it

**Decision.** The Python dense surface takes an optional stated row count.
`CompiledDenseProgram.execute` and `execute_f64` take a keyword `row_count`
(keyword-only in the extension), and an `execute_lifetime_f64` batch can take
the form `(inputs, relations, row_count)`. A stated count becomes
`DenseBatchSpec::row_count`, so the engine checks it as it checks a Rust
caller's: every supplied root column and every relation's offsets must agree
with it, and the engine refuses a count above `MAX_DENSE_ROWS`. With no stated
count, the extension takes the count as before: from the first supplied root
input column, in the program's order, else from the first relation's offsets.
When neither gives one, it raises `ValueError` naming the program's root
inputs and any supplied inputs outside them, and saying how to state the
count. It never defaults to zero rows.

**Why.** Rust callers set `row_count` directly; Python callers could not. An
input-free program (a constant or a parameter lookup) could never run from
Python. A call that left out the program's root input, or misspelt its key,
got the false error "dense compilation produced neither root inputs nor
relations". Since #201 the engine treats an absent input as missing on the
rows that read it, so with a stated count it reports that. Defaulting to zero
rows would instead turn a misspelt key into an empty result with no error,
because no row would read the input.

**Consequences.**

- The extension accepts any non-negative Python or numpy integer that fits
  `usize` as a stated count, and refuses a bool. Every such count reaches the
  engine, so `MAX_DENSE_ROWS` alone decides which counts the engine refuses as
  too large.
- One Python integer now reaches the executor's per-row buffers, as a Rust
  caller's `row_count` already could. The executor reserves those buffers
  fallibly (the entry below), so it refuses a count under the bound that the
  allocator can't serve: `row_count=2**50` on a constant program raises
  `RuntimeError` naming the count.
- The extension reads `related_row_count` the same way: it refuses a bool, and
  a count above `i64::MAX` reaches the engine instead of raising
  `OverflowError`.
- A call to a program that reads a relation, with no root column, no stated
  count and no relations, now gets "missing dense relation batch `<key>`",
  naming the key, instead of "dense execution requires relation data".
- The extension still ignores supplied inputs outside the root inputs when it
  finds a row count, and names them only in the error for a batch with no row
  count.

## 2026-10-14 — Dense execution reserves every row-count buffer fallibly

**Decision.** Every buffer the dense executor sizes by a row count, the
batch's `row_count` or a relation's related count, is reserved with
`Vec::try_reserve_exact`, through `row_buffer`, `filled_rows` and
`copied_rows` in `src/lazy.rs`. When the allocator refuses one, the call
fails with `EvalError::TypeMismatch` naming the count ("evaluation needs a
buffer of N rows, more than this process can allocate"), propagated through
`Flow` like any whole-call error. A batch whose buffers fit gets exactly the
results it got before.

**Why.** Binding (the entry below) bounds each count by `MAX_DENSE_ROWS` and
reserves a relation's owners fallibly, but trusts a count up to that bound.
Execution then filled broadcast literals, operator results, row masks,
projections and cached rule columns with `vec!`. Two kinds of batch could
therefore still abort the process, the Python interpreter included:

- a stated related count whose 8-byte owners fit but whose 16-byte decimal or
  24-byte text buffers did not
- a huge `row_count` for a rule with no input and no relation, such as
  `formula: 5` over 2^50 rows

**Consequences.**

- The covered buffers are:
  - every operator's output column, broadcast literals and period dates
  - placeholders for missing inputs and failed rows
  - copies of input columns and of cached rule columns
  - numeric conversions and comparison outcomes
  - root and related row masks, and root-to-related projections
  - related counts and sums, parameter lookups, and the lifetime executor's
    reductions

  `RowMask`'s set operations now return `Result`, so the bulk evaluator
  propagates a refusal too; there it sends the request to explain, as any bulk
  error does.
- Some buffers are gone rather than made fallible:
  - a mask with no active row holds no bits
  - masks and relation offsets share their `Vec` instead of copying it into
    an `Rc` slice
  - `not` negates in place
  - a period-invariant input moves its column out instead of copying it
  - `RowErrors` renames its entries in place and restricts them by inserting
    them one at a time; collecting into a
    new map gathered every entry in one buffer first
- A rule before its commencement date types its formula, which allocates the
  formula's column, before it records an error on every row. A batch too large
  to evaluate is refused before a pass over its rows.
- Still infallible:
  - allocations sized by something other than a row count (one per rule,
    period, output or relation key)
  - the heap data of each text value, cloned per row with ordinary allocation
    (dense text columns now share their values; see the 2026-11-02 entry)
  - the entries `RowErrors` records, one per failing row; dense records them
    only after a buffer for the same rows was granted
- A reservation fails only when the allocator refuses it. On a host that
  overcommits memory, a large but possible count can pass its reservation and
  still exhaust memory as the buffer is filled. A request no host can grant is
  an error everywhere. On wasm32 the allocator returns null when linear memory
  cannot grow, so there a request that does not fit in 4 GiB is an error too.
- `tests/dense_executor_alloc.rs` runs in its own binary, so a regression aborts
  only that binary. Its allocator refuses three things: any single allocation
  above a cap that a test sets, the nth allocation of at least 2 KiB that a
  test chooses, and anything past 1 GiB live. A regression therefore aborts
  promptly. The cap tests a count whose narrow buffers fit and whose wide ones
  do not, with small, real batches. Refusing each large allocation in turn
  reaches the buffers no wider than one already granted, such as masks and
  copies, which no cap can single out.

## 2026-10-14 — Dense batches justify every row count they claim

**Decision.** Dense binding refuses a batch whose row counts nothing confirms,
before it makes any allocation sized by them. (Diagnostics and schema metadata
still allocate; no buffer sized by an unconfirmed count does.) `row_count` is
the caller's stated root row count: every supplied root column must have that
length, and it is at most `MAX_DENSE_ROWS` (`isize::MAX` divided by the widest
per-row buffer element). A relation's related row count is its last offset. A
nonzero one must be confirmed by a supplied related column of that length or
by an explicit `DenseRelationBatchSpec::related_row_count`; a stated count
must equal the last offset, and so must every supplied related column, whether
or not the program reads it. Counts above `MAX_DENSE_ROWS` are refused, and
the owners buffer is reserved with `try_reserve_exact`, so a reservation the
allocator reports as failed is an error rather than an abort. A reservation
that succeeds guarantees nothing about later allocations. Violations are
`EvalError::TypeMismatch`.

**Why.** Binding allocates one owner per related row, and the offsets were the
only statement of how many there are. A relation with no related column (a
`len`, or a filter that reads only the current entity) sized that buffer from
the last offset alone: offsets `[0, usize::MAX]` panicked with "capacity
overflow", and `[0, 2^50]` aborted the process, the Python interpreter
included. `row_count = usize::MAX` overflowed `row_count + 1`. Requiring
confirmation turns a malformed offsets vector into an error, as `row_count`
already did for root columns.

**Consequences.**

- A caller that passes offsets with related rows but no related column must
  state the count: `related_row_count` in Rust, or
  `DenseRelationBatch(related_row_count=...)` (the `"related_row_count"`
  relation-dict key) in Python. It is the caller's assertion, so it should be
  counted independently of the offsets: one per root and member pair, so a
  related entity two roots share counts twice. Fixtures in this repository
  that built such relations now state the counts they built.
- Missing input columns keep their lazy meaning: an absent root or related
  column fails only the rows that read it. A relation whose only related column
  is omitted that way still needs its count confirmed, by a stated count.
- Binding first walks the schemas in order, checking each key's offsets when
  its first schema reaches it and each schema's read columns, so the first
  error a per-schema binding reports is unchanged. Confirmation, the bound and
  the columns no schema reads are checked after that walk, key by key. The
  Python extension does not convert unread columns; it passes their lengths
  in `DenseRelationBatchSpec::input_lengths` (columns supplied by length
  alone, checked like `inputs` but never readable), so the engine orders
  the length and confirmation errors, and the extension makes no allocation
  sized by a claimed length. Unread entries get none of the checks converted
  columns get: their `len()` is taken as is, with no rank or dtype check.
  The `DenseRelationBatch` wrapper passes each entry through `np.asarray`,
  so there a `(3, 2)` array has length 3; the native extension called
  directly takes any sized object. An unread length that matches is
  trusted like a stated count, so it can authorize an owners reservation up
  to the bound. The extension
  raises its own errors before the engine checks anything, including a
  root column's length: an unread entry with no `len()` (`ValueError`), a
  non-string key (`TypeError`), and every error converting a read column.
- The extension's conversion of read columns checks rank and keeps the dtype
  of an empty array only for the cases it names: a numpy array that is not
  one-dimensional is refused, and an empty integer, float or string array
  keeps that dtype. Other empty arrays (complex, object, datetime, among
  others) still fall through to the list fallbacks and read as bool. A
  negative `related_row_count` raises `ValueError`. (The entry on Python
  callers stating a row count changes how the extension reads a count: one
  that fits `usize` now reaches the engine.)
- A stated count is trusted up to the bound. Binding's owners reservation fails
  cleanly only when the allocator reports the failure. Execution then reserves
  each per-row buffer fallibly too (the entry above), so a count that fits the
  owners buffer but not a later, wider buffer is refused there, when the
  allocator reports that failure.
- `DenseRelationBatchSpec` gained two public fields (`related_row_count`,
  `input_lengths`), which breaks struct literals outside this crate; it now
  derives `Default`, so literals can end with `..Default::default()`. With the new refusal, that makes the next release a
  breaking one for 0.2.x users: cut it as 0.3.0.
- Root columns, and the columns no schema reads within a key, are reported
  smallest name first; read columns keep schema order. So a malformed batch
  reports the same error on every run.

## 2026-10-10 — Format 3 carries the program interface and separate producer identities

**Decision.** `ARTIFACT_FORMAT_VERSION` is 3. Compiled artifacts carry
`program.interface`: an entity roster, input slots and relation
descriptors derived from the embedded program. The loader re-derives the
block and requires equality. Four identities have separate fields:
`artifact_format_version`, `engine_version`, `engine_build` (commit and dirty
flag), and `source_closure` (the hashes of every RuleSpec module text read,
with an aggregate digest). Only the format identity gates loading; the
other identities record the producer and source. An IR compile omits
`source_closure`.

The default loader accepts format 3 only. Format 2 requires the named
`from_legacy_format_2_*` loader or the corresponding CLI, Python or wasm
opt-in, and remains format 2 in memory with no interface. Its normalizations
and retired fast-path metadata tolerance are preserved. `migrate artifact`
continues to read and write format 2. The v2 schema is archived; the current
schema describes format 3.

RuleSpec's `inputs:` block declares an election with strict
`election: {actor, provision}` metadata. Lowering stores sorted
`ProgramSpec.input_declarations`, omitted when empty, so the interface is
derived from the program alone. `interface.inputs[].election` is null for a
fact. An election must name an input read by its declaring module; actor
and provision must be well formed; declarations sharing a slot must agree.
An unused parameter `indexed_by` label in the catalog is insufficient evidence
of a read.
Malformed, unsorted, duplicate or unknown IR declarations are refused. The
engine never defaults an election: any `input_or_else` read of its slot
is a compile error. Evaluation uses the supplied value; the simulation
layer chooses whether to branch over an election and must not optimize a fact.

**Why.** Hosts need a dependable description of the inputs and entities
required to execute a program, and separate identities for wire compatibility,
producer provenance and RuleSpec source. Format 2 does not require that
description or those identities. It also tolerates missing fields and older
emission shapes that format 3 deliberately closes. An old engine could ignore
the new fields while a host relied on them, so a capability string alone
cannot establish this contract.

The 2026-10-04 decision kept format 2 because advisory `fast_path` metadata
could remain valid under a retired analysis. The 2026-09-25 decision kept it
because existing safely typed artifacts already met the tightened relation
contract. Here every artifact gains required content and a loader-checked
interface; neither reason preserves the new contract at format 2. The
explicit compatibility loader retains safe existing artifacts without
claiming they carry the format-3 interface.

**Consequences.**

- For source without elections, `program` with the interface removed and
  `metadata` retain format 2's executable content. Elections add inert
  declarations. No evaluator reads the interface or election declarations.
- The derivation is frozen for every program a format-3 engine can already
  load. Changing one of those programs' interfaces requires a format bump
  and a compatibility derivation. A construct older engines refuse to
  deserialize can extend the derivation and `RelationProvenance` for programs
  using it without changing published artifacts; a derived relation without
  `source_relation` (#214) is one such planned extension.
- Stage-3 aggregation validates each embedded artifact through its own
  loader and compares regenerated phase-two `program` and `metadata`.
  Producer builds, versions and formats may differ. The source digest still
  hashes the loaded source artifact's serialization, preserving legacy
  digests across an engine rebuild.
- `engine_build` uses a dependency-free build script that tolerates missing
  git information. Artifacts are byte deterministic for a fixed build,
  source and compile options. The identities and consistency checks do not
  certify source authenticity; that remains in the signed release and
  supervisor chain.

**Alternatives.** Keeping format 2 or adding a 2-to-3 restamping command
would assert identities that only recompilation can establish. Comparing
whole phase-two artifacts would tie stage-3 loading to the running build;
comparing executable content preserves its validity across rebuilds. An
unfrozen derivation would let a later engine refuse previously published
artifacts when its inferred interface changed.

The independent review narrowed the interface's claims. Every potential
read site contributes, including sites without type evidence; dtype claims
are one way, integer includes whole decimals, and a null default means no
uniform fallback. Entity flow retains direct `Scalar` queries alongside
cross-entity references. An unresolved filtered alias has a null target,
and filtering a kind to itself leaves supplied instances. Lookup slots
record traversal direction without asserting cardinality; derived relations
still accept supplied tuples. Slot kinds stay positional, nullable keys
remain required, and id templates preserve kind spelling. Legacy byte
preservation distinguishes canonical round trips from normalized dialects.

The interface lives beside `ProgramSpec` in memory and is appended through
an artifact wire struct, avoiding serde flattening's integer-key buffering.
The later election requirement adds the one necessary program field:
`input_declarations`, because the loader must derive elections from program
content. Programs without elections still serialize that IR as before.
General input dtype, default and domain declarations remain deferred;
`only_related` and `input_for_year` retain their existing declaration checks.

## 2026-10-13 — An empty `min`/`max` and a non-singleton `only` over related entities fail rather than default

**Decision.** `min(r.f)` and `max(r.f)` (and `min_where` / `max_where`) over
related entities fail with `EmptyRelatedAggregate` when no member is
selected. `only(r.f)` fails with `MissingRelation` when none is and with
`AmbiguousRelation`, which reports the count, when several are: the errors
`only_related` (#261) raises for the same cases. Each error names the
relation, the entity and the period. None of them returns 0, a
sentinel, or the first member. A rule whose law gives the empty case a value
writes it as a guard, `if len(r) > 0: min(r.f) else: <value>`; conditionals
are lazy, so the guarded form never fails. The aggregates are new expression
kinds (`extreme_related`, `single_related`); `ARTIFACT_FORMAT_VERSION` stays 2
(#232, step 1).

`only(r.f)` is a kind of its own, `single_related`, not an extension of
`only_related`, which projects a Boolean input only. `ScalarExprSpec` does not
deny unknown fields, so an engine that knows only `only_related` would load an
`only_related` carrying a `where` clause, ignore the clause and answer over
every member, with no error for the dropped clause. It refuses the other
extensions: a derived value or any slot pair other than 0 and 1 at load, and a
non-Boolean input at evaluation.
Under a new kind that engine refuses the artifact instead. Where both
apply (a Boolean input, no `where` clause) they are the same function in every
mode, which `tests/single_related_vs_only_related.rs` checks on generated
data; `only_related` alone refuses a non-Boolean value.

**Why.**

- A default would invent a value the law does not give. A family with no
  children has no youngest child, and 0 would read as the age of a newborn. A
  child in no family has no family income, and 0 would read as a family that
  earns nothing. Where the law does say what the empty case is, the guard
  states it in the rule, next to the citation, instead of the engine choosing.
- Taking one member of an ambiguous `only` would make the answer depend on
  dataset or id order, and would hide a data error (a person recorded in two
  families) that the caller needs to see.
- A failure names its cause at the rule that needs the value. A default would
  flow silently into every rule that depends on it.

**Consequences.**

- Old to new: every artifact still loads, and a program that uses none of the
  new aggregates compiles to the same bytes (checked against `origin/main` on
  the repository's fixtures and on rulespec-nz and rulespec-us modules, PR #254).
- New to old: an engine without the variants refuses an artifact that uses
  them when it loads it, as for any new expression variant (#186).
  `capabilities` lists `related_min_max_only` on engines that load them.
- `min`/`max` compare numbers numerically and yield a decimal, as `sum`
  does, and compare dates chronologically. Equal decimals of different scale
  keep the larger scale, then the non-negative zero, so dense's batch order
  and explain's id order give the same value.
- Dense rows carry no entity ids. `EmptyRelatedAggregate` names the root
  entity kind where explain names the id, as a missing root input does;
  `MissingRelation` and `AmbiguousRelation` name the row index, as
  `only_related` does, so each error means one thing in dense whichever
  expression raised it. Every one of them names the relation as the formula
  does. A derived relation's dense schema is keyed to the base relation of its
  chain, and `only_related`'s dense errors had named that base relation where
  explain names the derived one; they now name the derived one too.

## 2026-10-04 — Artifact `fast_path` metadata may be stale; loading accepts retired rule sets

**Decision.** A fresh compile no longer lists "fast mode does not yet support
sum_related over related derived values": since #201, fast mode runs relation
aggregations row by row on the explain interpreter and answers that shape.
Artifact loading still requires `evaluation_order` and `input_catalog` to equal
what the embedded program yields. `fast_path` must equal this engine's
analysis or the analysis under a retired rule set
(`RETIRED_FAST_PATH_RULES` in `src/compile.rs`). The first retired set is the
one every v2 engine before this change used: v0.1.1, v0.1.2, v0.2.0
through v0.2.2, and main before this change. A retired value is kept byte for byte and reported as a
`stale_fast_path_metadata` diagnostic. `ARTIFACT_FORMAT_VERSION` stays 2.

**Why.**

- `fast_path` describes the compiling engine's fast mode as well as the
  program. Exact equality therefore turned every improvement to fast mode into
  a load failure for artifacts already published.
- Rewriting the value on load was rejected. Unit aggregation digests the
  serialization of the source artifact it loads (`source_artifact_digest`), so
  a rewrite would invalidate every stage-3 aggregation artifact embedding a
  stale one.
- Ignoring `fast_path` was rejected too. Accepting only values some engine
  actually computed for the embedded program keeps the consistency check's
  meaning: a hand-edited or tampered `fast_path` is still refused.
- A format bump would reject every published v2 artifact over a field
  execution never reads. The 2026-06-09 policy reserves bumps for changes
  that break the IR.

**Consequences.**

- Old to new: every published v2 artifact still loads.
- New to old: v0.2.0 through v0.2.2, and main before this change, reject a
  newly compiled artifact containing `sum_related` over a related derived
  value ("metadata does not match the compiled program"). Recompile for those
  engines, or upgrade them. v0.1.1, v0.1.2 and engines that predate the
  metadata check (such as the `c8e8db1` pin in axiom-api) never compare it. An engine cannot
  know a later engine's analysis, so each future retirement repeats this
  new-to-old refusal, as a new expression variant does (#186).
- Retiring a blocker, or changing its message or the scan order, means adding
  an entry to `RETIRED_FAST_PATH_RULES` that reproduces the old output exactly.
  `tests/fast_path_metadata.rs` holds the unmodified output of the pre-change
  engine as fixtures: a compiled artifact and a stage-3 aggregation artifact. `tests/execution_mode_parity.rs` checks generated
  programs against an independent reconstruction of the retired analysis.

## 2026-09-25 — Relation entity typing is mandatory

**Decision.** Every relation that a `count_related`, `sum_related`, or
membership node executes must have one entity kind per slot (declared, or
inherited by a derived relation from its source), and the slot a node keys
on must hold the entity evaluating it. The check (`relation_typing`) runs at
compile, at artifact load, on raw-program requests, and in the dense
compiler; there is no opt-out (`Engine::new` evaluates a `Program` as given
and documents that its callers check). RuleSpec lowering refuses a direction
it would have to guess (every slot holds the rule's entity), aggregates and
membership tests over a derived relation use the derivation's slots, and an
undeclared short-name relation stays untyped, so executing it is an error
that names its same-named declarations.
Binding uses queries as kind evidence alongside input records and rejects
tuples whose length differs from the arity. The artifact format stays 2:
artifacts that pass the typing check (including relation-free ones) load as
before, an artifact executing an untyped relation is refused with a pointer
to `migrate artifact`, and
`capabilities` lists `relation_entity_typing` so publishers can tell engines
apart.

**Why.** Entity ids are untyped strings and aggregation looks tuples up by
`(relation, current_slot, id)`. With an untyped relation, a tuple stored in
the other orientation matched nothing: rulespec-us `us/statutes/7/2012/j`'s
`member_of_household` returned `not_holds` for a household with an elderly
member, in explain and fast, exit 0, no warning (reproduced 2026-09-24 at
6e709eb). The orientation checks were warnings behind an opt-in strict mode
the CLI never set, and every backend shares the lookup, so differential
testing between modes could not see it. Four commits in two weeks (78e9442,
3edeab4, bbf9d3b, 6e709eb) fixed bugs in this area.

**Alternatives.** Bumping the artifact format to 3 would force recompiling
artifacts that are already safe and move engine, rulespec-us, the Python
package, and axiom-api in lockstep; the capability string carries the same
signal without that. A legacy load flag would reintroduce the silent zero the
change exists to remove. Giving an undeclared short name the kinds of its
same-named imported declarations (as an earlier head of this change did)
would type a relation that is still separate from that declaration, so
tuples supplied under the declaration's id would leave it empty: a silent
zero the error now exposes. Whether such a name should alias the imported
relation is #226; until axiom-compose can emit `arguments`, composition roots
that aggregate an undeclared `member_of_household` fail to compile. #190
separately made dataset binding strict by default.

## 2026-07-21 — Artifact v2 makes `effective_to` executable and fail-closed

**Decision.** Parameter and derived versions carry an optional inclusive
`effective_to` through RuleSpec lowering, `ProgramSpec`, compiled artifacts,
and runtime selection. A version applies when
`effective_from <= period.start <= effective_to`, with the upper comparison
omitted when `effective_to` is absent. Expired versions are not fallbacks: a
gap produces the existing missing-parameter or missing-derived-version error.
An upper bound before its lower bound is rejected at compile and artifact-load
boundaries. `ARTIFACT_FORMAT_VERSION` advances from 1 to 2, and engines accept
only their exact format version.

**Why.** RuleSpec already accepted `effective_to`, but the formula parser and
runtime IR discarded it, leaving a one-year rate or benefit rule live forever.
Adding the field without a format bump would let a v1 engine deserialize a new
artifact, ignore the unknown upper bound, and silently compute under expired
law. Exact cross-version rejection is required by the 2026-06-09 artifact
policy.

**Consequences.**

- Existing RuleSpec without `effective_to` retains its temporal behavior, but
  every compiled artifact must be rebuilt as v2; this engine rejects stored v1
  artifacts and v1 schema consumers reject v2 artifacts.
- `schemas/compiled-artifact.v1.schema.json` remains byte-for-byte archived for
  stored-data inspection. The derived current schema is
  `compiled-artifact.v2.schema.json` and includes `effective_to` on parameter
  and derived versions.
- Explain and bulk-fast execution honor bounded derived versions. The
  standalone dense compiler still rejects versioned derived formulas,
  including a single bounded version; bounded parameter lookups are supported
  in dense execution.

## 2026-07-05 — Lifetime execution surface: over-periods reductions and their semantics

**Decision.** A `derived` formula may reduce a value across an entity's own
period axis with one of four builtins — `sum_over_periods(x)`,
`max_over_periods(x)`, `count_over_periods(x)`, and
`sum_top_n_over_periods(x, n)` — which lower to a single additive expression
node (`ScalarExpr::OverPeriods { kind, value, n }`, serde-tagged, no artifact
format-version bump). They evaluate only under a new lifetime execution surface
(`DenseCompiledProgram::execute_lifetime` / `execute_lifetime_f64`), which takes
one input batch per supplied period, all describing the same entity rows in the
same positional order. The per-period execution paths reject every reduction
node (`EvalError::OverPeriodsOutsideLifetime`). The following semantics are
settled:

- **Reference period = the chronologically-last supplied period.** The entry
  points require the supplied periods to be **strictly ascending by start
  date** and error otherwise (`EvalError::LifetimePeriodsNotAscending`, naming
  the offending adjacent pair) rather than silently sorting — so the caller's
  period/batch pairing stays authoritative and a bend point / COLA parameter
  cannot resolve at the wrong year. Every period-specific scalar combined with a
  reduction (a `ParameterLookup`, and the `n` of `sum_top_n_over_periods`)
  resolves at that reference period.

- **Referential transparency (period-invariant input binding + inlined-body
  derived).** Inside any reduction, the inner expression is evaluated once per
  period with the ordinary per-period executor. Outside every reduction: a
  `ParameterLookup` resolves at the reference period; a bare **input** is bound
  only when it is provably identical across all supplied periods for each row
  (`eval_period_invariant_input`), else `EvalError::LifetimePeriodVaryingInput`
  names the input and the first divergence — this legalizes exactly the
  per-person-constant inputs (year attained 21 / 62) that a real
  computation-year count bottoms out in, and nothing else; and a **derived**
  reference means its body inlined and evaluated in this same lifetime context,
  so a derived denotes exactly its definition whether referenced inside or
  outside a reduction. A parameter-bearing derived reused in both contexts with
  a period-varying input inside it therefore errors loudly instead of silently
  computing two different values.

- **`count_over_periods` counts nonzero.** It evaluates its argument per period
  (the same leaf rules as the other reductions) and counts, per row, the
  periods whose value is nonzero (a `Bool` inner value counts `true`). It is not
  a bare supplied-period count; a text/date inner value has no zero and is
  rejected.

- **Strict `n` contract for `sum_top_n_over_periods`.** After truncation toward
  zero to an exact `i64`, `n` must satisfy `1 <= n <= the supplied period
  count`. A non-finite or out-of-range `n` (`try_to_i64_trunc` -> `None`), an
  over-length `n`, and an `n` that is not period-invariant all raise typed
  errors (`OverPeriodsTopNOutOfRange`, `OverPeriodsTopNPeriodVarying`) — no
  clamp to `i64::MAX`, no silent pin to the reference period, no zero-padding
  past the period count. Parameter-sourced and input-sourced `n` are held to the
  identical contract (both evaluated under every period's executor and required
  invariant). Summing more slots than periods only pads with zeros — an
  arithmetic no-op — so an over-length count is treated as a data error, not
  absorbed.

**Why.**

- 42 USC 415(b)'s AIME is the motivating shape: sum the top `n` of a worker's
  indexed annual earnings, where `n` (the benefit-computation-year count) is
  itself derived from per-person-constant inputs. That needs a period axis the
  per-period executor does not have, an `n` reached through a derived chain
  outside every reduction, and a floor-divided quotient — all of which the
  surface above supports end to end.
- The reductions must be *referentially consistent*: a named derived reused
  inside and outside a reduction, or a `count`/`n` whose value silently depends
  on evaluation position, would compute wrong money without any signal. Each
  ambiguous case is resolved by a single documented rule and a loud typed error
  when the inputs violate it, rather than a clamp or a positional default.

**Consequences.**

- **Additive; no artifact format-version bump.** The `over_periods` variant is
  additive on `ScalarExprSpec`; existing compiled artifacts and per-period
  execution are unchanged. Reductions are rejected in every non-lifetime path
  (per-period dense, sparse, bulk) with a clear error.
- **Lifetime outputs must reduce.** `execute_lifetime[_f64]` only supports
  outputs whose formula contains at least one over-periods reduction
  (`LifetimeOutputWithoutReduction`); period-specific outputs still use the
  per-period entry points.
- **Directly-nested reductions are a compile error**
  (`DenseCompileError::NestedOverPeriods`); a reduction reached only through a
  derived reference still fails safely at runtime.
- **PyO3 exposure is f64-only for now** (`execute_lifetime_f64`), matching the
  existing `execute_f64` parity; the exact Decimal `execute_lifetime` is staged
  for a follow-up before a consumer migrates an exact per-period workflow.

## 2026-07-03 — Currency rules opt into output rounding; `minor_units` becomes live

**Decision.** A `derived` rule may declare `rounding: <mode>` (one of
`half_up`, `half_even`, `floor`, `ceil`). When the declaration is present AND
the rule's `unit` is a `Currency { minor_units }`, the engine rounds the rule's
output to `minor_units` decimal places under the declared mode. The mode rides
on the RuleSpec rule, lowers onto `DerivedSpec.rounding`, and is resolved at
`to_program` / compile time into a `model::Rounding { mode, minor_units }` on
the model `Derived` (the unit's `minor_units` is read once at compile time, not
at evaluation). Rounding is applied to a rule's output at the single per-rule
memoization point in **every** execution path — the explain scalar interpreter
(`engine.rs`), the bulk fast columnar path (`bulk.rs`), and the dense columnar
path (`dense.rs`) — before the value is cached, so a rule that references a
rounded rule observes the rounded figure. Half-up on `Decimal` is
`MidpointAwayFromZero`; the three paths are byte-identical on the same value
(cross-path tests cover negatives and exact `.5` midpoints). The dense `f64`
mode rounds best-effort in `f64`, consistent with its documented
throughput-not-exactness role.

**Why.**

- `UnitKind::Currency { minor_units }` was declared but never applied
  (architecture review 2026-06-09 §3.4, P1 rec 6): every currency output
  carried arbitrary `Decimal` precision, which de-synchronised population
  comparisons and could not express statutory rounding (SNAP allotments to
  whole dollars; many benefit and tax figures round per their own rule).
- Rounding must be *declared*, not inferred from the unit: `minor_units`
  describes a currency's fractional digits, not a mandate to round, and most
  intermediate currency values are intentionally unrounded. Making rounding a
  per-rule opt-in lets encoders round exactly the outputs the statute rounds.
- Correct-by-construction across paths matters more than any single path:
  the same declaration rounds identically in explain, fast, and dense, so a
  program cannot round in one execution mode and not another.

**Consequences.**

- **Opt-in; no silent artifact change.** A rule with no `rounding:` behaves
  exactly as before — no path rounds it — so every existing compiled artifact
  and rule keeps its current numeric behavior. `minor_units` had no runtime
  effect before this change, so nothing shipped changes value without an
  explicit `rounding:` declaration.
- **Compile-time validation.** `rounding:` on a rule whose unit is not a
  currency, on a rule with no unit, or on a non-`derived` rule is a compile
  error (`CompiledProgramArtifact::compile` calls `ProgramSpec::validate_rounding`;
  `to_program` re-checks while resolving, so execution is guarded too).
- **Explicit units override built-in defaults.** The formula layer seeds
  common currency defaults (USD/GBP/EUR at `minor_units: 2`). A module that
  declares its own unit of the same name now overrides that default instead of
  being dropped, so `USD { minor_units: 0 }` yields whole-dollar rounding. This
  only affects `minor_units` (previously unread), so it changes no prior
  numeric result; it is what "modules may override their own units" always
  intended.
- **Trace shows the rounding step.** Explain-mode scalar trace nodes carry the
  applied `rounding` mode and, when rounding moved the value, the
  `pre_rounding_value`, so auditable law can show pre-value → mode → rounded.
- **Serde/schema additivity.** `DerivedSpec` gains an optional `rounding`
  field (a closed `half_up|half_even|floor|ceil` enum); absent it serializes
  as before. The derived artifact schema regenerates from `schemars`; the
  hand-written module schema adds the `rounding` property. No
  `ARTIFACT_FORMAT_VERSION` bump: the field is additive and ignored by older
  engines, which simply do not round.
- Out of scope, tracked elsewhere: teaching the encoder to *emit* `rounding:`
  from statutory text is an `axiom-encode` prompt/gate follow-up; this change
  only makes the engine honor the declaration.

## 2026-07-02 — The engine publishes the authoritative JSON Schemas for its serialized surface

**Decision.** The engine is the single source of truth for the shape of the
formats it exchanges, published as checked-in JSON Schemas under `schemas/`:
`rulespec-module.v1` (the RuleSpec module/authoring format), `rulespec-test.v1`
(the companion `*.test.yaml` case format), and `compiled-artifact.v1`
(`CompiledProgramArtifact`, embedding the `ProgramSpec` IR). A non-default
`schema` feature adds a `schema` module and an `emit-schemas --out <dir>` CLI
subcommand; a golden-file test regenerates the schemas in memory and fails on
any drift from the checked-in copies. The artifact schema is **derived** from
the serde types with `schemars`; the module and test schemas are **hand-written**
because their acceptance is wider than a derive can express.

**Why.**

- Python consumers (`axiom-encode`, `axiom-corpus`, `axiom-compose`) each
  re-implement the RuleSpec shape and citation parsing by hand, and drift from
  the engine silently. A published schema derived from — and tested against —
  the actual deserializer is a shared contract those consumers can validate
  and codegen from instead.
- The schema must mirror **serde acceptance**, not a tidied ideal: a file that
  deserializes must validate and vice versa. That forces hand-authoring where
  `RuleKind` accepts any string (unknown kinds defer to a lowering error, so
  the schema keeps `kind` an open string, not a closed enum), where
  `versions[].values` reads bare integer-keyed scalars through a custom
  deserializer, where `deserialize_optional_string_like` coerces
  string/bool/number, where `serde_yaml` accepts explicit `null` for defaulted
  `Vec`/`Option` fields, and where `EncodingProvenance` alone denies unknown
  fields. Each divergence from a naive derive is commented at its definition.

**Consequences.**

- `schema` is off by default so pure-runtime consumers (the PyO3 extension,
  wasm, finbot, microsim) do not compile `schemars`; the wasm32
  `--no-default-features` check is unaffected. CI runs the schema tests with
  `--features schema`.
- Fidelity is enforced by tests, not asserted: `schema_fidelity` checks the
  module schema agrees with the deserializer in both directions on adversarial
  inputs (unknown kind accepted, unknown provenance field rejected, bad
  enum/sha256 rejected); `schema_conformance` validates every module and
  companion test under a `rulespec-us` checkout (3,017 modules and 3,010 tests
  validate, 0 failures at introduction) against a ratchet, self-skipping when
  no checkout is present. Program-spec files under `programs/**` are a
  different format and are excluded.
- The schemas describe the **deserialization** layer only. A document can
  validate and still fail lowering for semantic reasons (unknown kind,
  top-level `relations:`, missing `effective_from`); that boundary is
  documented and asserted.
- Out of scope, tracked elsewhere: Python codegen from these schemas; the
  provision-record schema in `axiom-corpus`; the encoding-manifest schema in
  `axiom-encode`.

## 2026-06-10 — Browser execution is a first-class target; the wasm boundary is the CLI's JSON

**Decision.** `wasm/` hosts a sibling crate (the `python-ext/` convention),
`axiom-rules-engine-wasm`: a cdylib over wasm-bindgen exposing exactly four
functions — `compile(modules_json, root_target)`,
`execute(artifact_json, request_json)`, `engine_version()`, and
`artifact_format_version()`. The boundary is JSON strings in both directions,
reusing the CLI's serde types unchanged: `compile` takes a
`{canonical_target: yaml_text}` map (served to an in-memory `ModuleSource`)
and returns a `CompiledProgramArtifact`; `execute` takes a
`CompiledExecutionRequest` and returns an `ExecutionResponse`. The crate
depends on the core with `default-features = false`. wasm-pack builds two
targets: `--target web` (browser ESM) into `wasm/pkg-web/` and
`--target nodejs` into `wasm/pkg-node/`, which a Node smoke test
(`wasm/test/smoke.mjs`) runs in CI's `wasm-pkg` job — no browser required.

**Why.**

- Browser execution keeps household PII on-device with zero round-trip.
  `ModuleSource` made the core pure over (modules, dataset); this crate is
  the host layer that actually ships that purity to a page.
- JSON strings, not structured `JsValue` marshalling (serde-wasm-bindgen),
  keep one canonical wire format: any payload that works against the CLI
  works unchanged against the wasm build, artifacts cache and transfer as
  plain text, and the JS side needs no generated type definitions to drift.
- `engine_version()` / `artifact_format_version()` give UIs provenance to
  display alongside any result they render, matching the fields stamped
  into artifacts.

**Consequences.**

- The core gains a one-line `ENGINE_VERSION` const so bindings can report
  the core crate's version; nothing else in the core changes.
- Determinations computed in the browser are byte-identical to CLI output
  for the same artifact and request; the smoke test pins this with the
  fixture pair from `tests/module_source.rs`.
- JS-side ergonomics (typed wrappers, Web Worker hosting, module fetching)
  live with consuming apps, not in this crate; the exported surface stays
  four functions.
## 2026-06-10 — Source pinning, encoding provenance, and validation status are module content

**Decision.** The RuleSpec `module:` block carries inert provenance. When
present, `source_verification` is an exact mapping with one required singular
`corpus_citation_path` and optional `source_sha256` (the SHA-256 hex digest of
the exact corpus provision text the module was encoded from),
`encoding_provenance` (optional `encoder`, `model`, `run_id`, `reviewed_by`
strings; unknown subfields rejected), and `validation` (a list of
`{oracle, status, last_run}` records with `status` one of
`matches` / `mismatches` / `pending`). The engine validates shape at load —
a malformed sha fails with an error naming the module file — carries the
merged root module's metadata on `ProgramSpec.module`, and passes it
through compiled-artifact JSON. Load and artifact boundaries validate it;
the metadata does not alter formula semantics or execution results.

**Why.**

- Modules ground to legal text through
  `module.source_verification.corpus_citation_path`, but not to a content
  hash of the exact text version encoded. When eCFR republishes a section
  there is no mechanical "this module is stale" signal; pinning
  `source_sha256` makes staleness a hash comparison
  (`axiom-encode check-source-staleness`).
- Encoding provenance (tool, model, run id, reviewer) lives in a
  side-channel telemetry DB today. Provenance should travel with the
  content it describes so review and audit need only the module file.
- Oracle-validation status lives nowhere in content; consumers cannot tell
  a validated module from a pending one without external systems.

**Consequences.**

- The module block remains optional. A declared `source_verification` must
  identify exactly one canonical corpus provision; source lists are composed
  upstream before they reach the engine.
- Artifacts gain an optional `program.module` pass-through. No
  `ARTIFACT_FORMAT_VERSION` bump: the field is additive, ignored by older
  engines, and evaluation semantics are unchanged.
- Malformed `source_sha256` values (not 64 hex characters), unknown
  `encoding_provenance` subfields, and unknown `validation[].status`
  values are rejected at load instead of passing silently.
- Unknown `source_verification` subfields and plural
  `corpus_citation_paths` at any source/proof depth are rejected.
- axiom-encode owns stamping the blocks at encode time and the staleness
  checker that compares pinned hashes against the current corpus.

## 2026-07-11 — Filesystem module loading uses explicit canonical country roots only

**Decision.** Every filesystem compile/load caller supplies a non-empty
`CanonicalRuleSpecRoots`. CLI callers pass required repeatable
`--rulespec-root` arguments; Rust and PyO3 callers pass the roots directly.
Each root is an absolute, real, unaliased checkout named exactly
`rulespec-<two-letter-country>`, containing direct matching jurisdiction
directories. Environment, cwd, ancestor, sibling, suffixed-worktree, and
legacy standalone discovery are removed rather than retained as compatibility
paths.

The filesystem recognizes five jurisdiction content roots: `legislation/`,
`policies/`, `programs/`, `regulations/`, and `statutes/`. Only the other four
are atomic `rulespec/v1` module roots. `programs/` belongs to `axiom-compose`
and cannot be a module target. `.yml`, root-level content roots,
wrong-country jurisdictions, duplicate roots or countries, symlinks, aliases,
special paths, and empty checkouts fail closed.

**Why.** Ambient discovery made the compiled closure depend on unrelated
filesystem state and allowed false-green builds against stale sibling
checkouts. The former resolver also admitted relative imports and top-level
`extends`. A single validated capability object makes
the root module and its whole closure obey one deterministic policy.

**Consequences.** File API signatures intentionally break: callers must pass
`CanonicalRuleSpecRoots`. The removed `AXIOM_RULESPEC_REPO_ROOTS`,
`AXIOM_RULESPEC_REPO_ROOTS_EXCLUSIVE`, and `--exclusive-rulespec-roots`
surfaces have no compatibility aliases. Pure `ModuleSource` hosts remain
filesystem-free, while their canonical targets now also require an atomic
content root. Ephemeral `axiom-compose` output uses the separate
`compile-composed` / `from_composed_rulespec_file` surface: exact external
`module.kind: composition` input, originless synthesized rules, and canonical
atomic dependencies resolved only through the same explicit roots.
Atomic imports are exact absolute canonical targets with at most one validated
symbol fragment. Relative, extension-bearing, quoted, whitespace, redundant,
or dot-segment spellings are rejected. `extends` and the legacy `schema:`
discriminator are removed rather than aliased.

Compiled artifacts publish an exact input-owner catalog. Atomic owners expose
only `<module>#input.<slot>`; originless synthesized owners expose the bare
slot. The canonical request name is the bare owner when present, otherwise the
lexicographically first atomic owner, while every actual owner remains
accepted for the shared runtime slot. This is a deterministic runtime-input
catalog, not a source manifest. The loader recomputes this catalog and the
other compiler-derived metadata and rejects inconsistencies with the embedded
program; this is a derived-metadata consistency check, not tamper detection.
Source-tamper evidence lives in the signed-corpus-release and supervisor chain.
Source-level tamper evidence (full source manifest with SHA-256, race-safe
reads) is tracked as a follow-up issue.

## 2026-06-10 — Module resolution is a host concern behind `ModuleSource`

**Decision.** The core engine is a pure function over (modules, dataset):
lowering, compilation, and execution never touch a filesystem, environment
variable, or wall clock. Finding module text for a canonical target
(`us:statutes/7/2015/e`) goes behind the `source::ModuleSource` trait
(`load(target) -> Result<Option<String>, SourceError>`);
`load_rulespec_with_source` and `CompiledProgramArtifact::from_rulespec_with_source`
are the pure entry points. Exact absolute imports are validated and their
optional symbol fragments removed in the core (`resolve_import_target`). The
filesystem implementation is `FsModuleSource`, behind a default-on `fs`
feature; the CLI binary requires it. wasm32-unknown-unknown is a
supported check target: CI runs
`cargo check --target wasm32-unknown-unknown --no-default-features`.

**Why.**

- Running benefit calculations in the browser keeps household PII on-device —
  zero round-trip. That requires the core to compile for wasm32 with no
  filesystem assumptions.
- Servers with modules in memory, registry clients, and test harnesses all
  want to supply module text directly instead of staging checkouts on disk.
- Splitting "resolve an import to a canonical target" (pure, in core) from
  "find and read the text" (host) keeps durable ids identical across hosts:
  an in-memory host and a checkout produce byte-identical programs.

**Consequences (filesystem behavior superseded by the 2026-07-11 decision).**

- The default `fs` feature still owns filesystem APIs and the CLI; their root
  contract and signatures are now the explicit hard-cut surface above.
- With `--no-default-features` the crate has no `std::fs` / `std::env` usage
  and no clock reads; chrono is pinned `default-features = false` (no `clock`
  feature) so wall-clock reads cannot creep into core paths unnoticed.
- Hosts own availability semantics: `Ok(None)` means "no such module"
  (reported with importer context), `Err(SourceError)` means the host failed.
- Module identity, import cycles, and deduplication key on canonical targets
  rather than canonicalized paths in the source-driven loader.

## 2026-06-10 — Reserve the assessment-time axis before content depends on it

**Decision.** The engine is bitemporal by design: valid time (the benefit
period the law governs — the existing `period` / `effective_from` axis) and
decision/assessment time (when the determination is made) are separate axes.
`ExecutionQuery` reserves an optional `assessment_date` on both the direct and
compiled request paths, mirrored in the Python models and echoed on each
`QueryResult`. For now it is parsed and validated only — it must be on or
after `period.start` — and has no effect on evaluation. RuleSpec versions will
grow optional `enacted_on` / `known_from` alongside `effective_from`;
`assessment_date` will select which enactments are visible while `period`
keeps selecting which visible version applies. `docs/bitemporal.md` is the
full design.

**Why.**

- Retroactive amendments (ARPA's 2021-03-11 enactment effective for tax year
  2020), retroactive COLA corrections, SNAP retro-certification and restored
  benefits (7 CFR 273.10, 273.17), and appeals all separate "law in force
  during the period" from "law as known at assessment". One axis cannot
  represent a correct-when-made determination once an encoding absorbs a
  retroactive enactment.
- Among versions sharing an `effective_from`, selection currently falls
  through to document order — an accident of file layout. The assessment axis
  turns that into a principled rule: the latest-enacted visible version wins.
- Reserving the query field now lets requests, stored results, and callers
  carry assessment dates before any encoding depends on the semantics, instead
  of retrofitting the wire format later.

**Consequences.**

- Absent fields mean "known since forever": versions without
  `enacted_on`/`known_from` are visible at every assessment date, so selection
  reduces exactly to today's `effective_from` rule. Existing encodings,
  requests, artifacts, and responses are unchanged; unset fields are omitted
  from the wire.
- Queries with `assessment_date` before the period start are rejected;
  assessing a period before it begins is projection, which stays out of scope.
- When the engine starts honoring visibility dates, `ARTIFACT_FORMAT_VERSION`
  must bump (per the 2026-06-09 decision) and the evaluation cache key gains
  an assessment dimension.
- Explicitly out of scope: retro recalculation workflow, cross-period
  corrections/claims ledgers, and knowledge time for input data.

## 2026-06-09 — Compiled artifacts carry a format version and are bounded subprocesses

**Decision.** `CompiledProgramArtifact` stamps `artifact_format_version`
(currently 1) and `engine_version` at compile time. Before launch, version 1 is
the sole artifact contract: loading rejects missing, older, or newer format
versions. The Python wrapper bounds every
engine subprocess with a configurable timeout (default 600 s, `None` to
disable).

**Why.**

- Artifacts are durable and ship to consumers (finbot, microsim, demos).
  Without a version field, an engine reading an artifact from a different
  generation fails late or silently miscalculates; with one, mismatches fail
  loudly at load.
- A pathological or hung engine process previously blocked Python callers
  forever; web apps and batch microsim runs sit on that path.

**Consequences.**

- Missing or mismatched artifact versions fail closed; there is no unstamped
  compatibility surface before launch.
- Future IR-breaking changes must bump `ARTIFACT_FORMAT_VERSION` so older
  engines reject newer artifacts instead of guessing.
- The `compile` CLI summary now reports both versions.
- Callers that legitimately run longer than 600 s must pass an explicit
  `timeout` (or `None`).

## 2026-05-20 — Filtered entities lower as derived runtime relations

**Decision.** RuleSpec models filtered entity membership with
`kind: derived_relation`: a runtime relation derived from a source relation and
a judgment predicate. A derived relation may declare an entity name and a member
relation alias so rules can be scoped to the filtered view, for example
`entity: SnapUnit` with `formula: len(members)`.

**Why.**

- Legal constructs such as SNAP units, MAGI households, and qualifying-child
  sets are filtered membership sets, not household-level booleans.
- The existing runtime already understands relation aggregation. Extending
  relations preserves that model and avoids inventing a second collection
  mechanism.
- A filtered entity instance is keyed by the source relation's current entity
  id, which keeps execution compatible with existing query shapes.

**Consequences.**

- `len`, `sum`, `count_where`, and `sum_where` operate over filtered
  membership in explain mode, bulk fast mode, and dense mode for supported
  predicate shapes.
- The compiler rejects derived-relation cycles.
- Membership predicates can combine related entity rules with current/root
  entity rules, and a derived relation can use another derived relation as its
  source.
- Filtered entity ids are not separately materialized; a filtered entity such as
  `SnapUnit` is keyed by the source/current entity id, for example
  `household-1`.
- Jurisdiction repos must migrate their own SNAP approximations separately; this
  engine change only provides the runtime feature.

## 2026-05-04 — Runtime predicates and source relations are separate RuleSpec kinds

**Decision.** RuleSpec has separate record kinds for executable data predicates
and legal/provenance graph edges:

- `data_relation` declares runtime predicates such as `member_of_household`.
- `source_relation` declares non-executable source edges such as `restates`,
  `implements`, `sets`, `amends`, and `cites`.

`kind: reiteration`, `kind: relation`, and top-level RuleSpec `relations:` are
not accepted. Restatements are represented as `kind: source_relation` with
`source_relation.type: restates`.

**Why.**

- A runtime predicate and a legal authority edge have different schemas and
  lowering behavior.
- Keeping provenance out of `ProgramSpec` gives the runtime a clean executable
  program while still letting the harness verify upstream-first encoding,
  delegated settings, amendments, and restatements.
- `restates` is one member of a broader source-relation taxonomy; it should not
  be hard-coded as its own rule kind.

**Consequences.**

- `parameter`, `derived`, and `data_relation` lower into runtime.
- `source_relation` is validated but ignored during runtime lowering.
- Public relation dataset references remain durable ids of the form
  `<file>#relation.<local predicate>`.

## 2026-04-25 — RuleSpec is the only external rule format

**Decision.** The canonical authoring and interchange surface is RuleSpec
YAML/JSON: structured rule metadata with concise formula strings. Authoring
tools write RuleSpec, the Axiom app visualises RuleSpec and compiled traces, and
the Rust engine normalises RuleSpec into `ProgramSpec` before compilation.

`ProgramSpec` is the engine IR, not the author schema. It remains useful inside
compiled artifacts and tests, but rule files accepted by the compile path
must be explicit RuleSpec with exact `format: rulespec/v1`. The former
`schema:` discriminator is rejected.

**Why.**

- Machine authors need an unambiguous, schema-valid target more than a
  hand-written DSL.
- The Axiom app can provide human visualisers for rule graphs, provenance, and traces,
  so raw source readability is secondary to faithful generation and validation.
- A structured schema can represent provenance, source-document anchors,
  jurisdiction/repo ownership, temporal versions, rule kind, relation
  orientation, and future hard gaps without overloading expression syntax.
- Concise formula strings keep common calculations compact while the surrounding
  YAML/JSON keeps metadata machine-checkable.

**Consequences.**

- `axiom-rules-engine compile` accepts RuleSpec YAML only.
- Ambiguous YAML with a top-level `rules:` key and no discriminator is rejected.
- The formula parser is an internal implementation module for RuleSpec formula
  fields, not a separate rule format.
- Old experiments should be recovered from Git history, not preserved in active
  code.

## 2026-04-25 — Jurisdiction repo paths are canonical IDs

**Superseded on 2026-07-11.** Canonical country monorepos now use the five-root
taxonomy, while legal source artifacts live in immutable named `axiom-corpus`
releases rather than RuleSpec `sources/` trees.

**Decision.** Production rule content lives in jurisdiction repositories using
the same top-level taxonomy in every repo:

- `statutes/`
- `regulation/`
- `policy/`
- `sources/`

The canonical rule ID is the filepath, not an `id:` field:

- `us:statutes/7/2014/e/6/A`
- `us-tn:policy/dhs/snap/manual/23/L`

Rule files use the legal-unit stem, with companion tests beside them:

- `statutes/7/2014/e/6/A.yaml`
- `statutes/7/2014/e/6/A.test.yaml`

`sources/` mirrors the root rule tree and stores source-registry metadata. The
registry path also defines identity; remove the `sources/` prefix when deriving
the source ID. R2 object paths are deterministic from repo + relative source
path, so source registry files do not include `storage:` or `id:` by default.
They do include expected hashes in Git.

**Why.**

- Filepaths are already the reviewable, mergeable namespace.
- Explicit IDs and storage paths create drift risk when they repeat the path.
- Git needs expected hashes to prove which exact source artifacts a rule was
  reviewed against; R2 metadata only tells us what is stored now.
- Mirroring `sources/` to `statutes/`, `regulation/`, and `policy/` gives simple
  path-addressable joins between source material and executable rules.

**Consequences.**

- Source registry files default to metadata and hashes:
  `publisher`, `canonical_url`, `retrieved_at`, and `hashes`.
- Explicit `artifacts:` metadata is reserved for exceptions such as multiple
  files, nonstandard artifact names, page ranges, historical snapshots,
  alternate official URLs, or curated OCR text corrections.
- Jurisdiction repos should use legal-unit paths like
  `policy/dhs/snap/manual/23/L.yaml`.
- See `docs/jurisdiction-repos.md` for the concrete layout.

## 2026-04-19 — Rule content lives in jurisdiction repos

**Superseded on 2026-07-11.** The current loader accepts only explicit
canonical country roots and exact absolute imports; it does not resolve
top-level `extends` or arbitrary mounted layouts.

**Decision.** Production encodings live in the jurisdiction repo they belong to.
The engine repo keeps RuleSpec YAML only as parser/execution fixtures under
`tests/fixtures/rulespec/`. Canonical jurisdiction repositories use `statutes/`,
`regulation/`, `policy/`, and `sources/` paths.

The historical engine resolved dependency paths from arbitrary mounted
layouts; that behavior has been deleted.

**Why.**

- Keeps the engine repo focused on runtime and schema, not content.
- Per-jurisdiction repos have their own release cadence, reviewers, and license
  boundaries.

**Consequences.**

- `axiom-rules-engine` has no checked-in production policy content.
- Engine tests can keep a small set of RuleSpec fixtures for parser, compiler,
  and execution coverage.

## 2026-04-19 — `sets` and `amends` are graph-level metadata

**Decision.** State-delegation (`sets`) and regulation-amends-statute
(`amends`) edges stay in source/provenance graph metadata, not inside executable
RuleSpec formulas. The engine reads merged RuleSpec / `ProgramSpec`; graph-level
facts are consumed by validators, the Axiom app, and trace renderers.

**Why.**

- Overloading executable rules with graph metadata makes them harder to diff and
  harder to review.
- Multi-source citations on a derived output are an engine feature, but they are
  not the same thing as graph-level `sets` / `amends` edges.

**Consequences.**

- No engine execution change is required for `sets` / `amends`.
- A follow-up can teach explain traces to pull graph metadata for rendering.
- The `source` / `source_url` fields on derived outputs should become arrays to
  support multi-document provenance.

## 2026-06-14 — Parameter `sets` lower into executable bindings

**Decision.** `source_relation.type: sets` remains graph/provenance metadata,
but parameter-to-parameter `sets` records also lower into executable parameter
bindings when both sides are present in the merged RuleSpec program. The
upstream delegated slot stays addressable as the federal parameter; the
downstream `source_relation.value` parameter supplies that slot's versions.

**Why.**

- Federal formulas should encode the legal structure once, with state modules
  setting delegated standards rather than duplicating federal eligibility
  formulas.
- Keeping the upstream parameter name as the runtime slot preserves stable
  formula references and public IDs.
- The `sets` record still carries the legal edge needed for audit and trace
  rendering.

**Consequences.**

- Upstream sources that delegate a reformable setting should expose that setting
  as a `kind: parameter` slot.
- Downstream state modules can import the upstream formula, define the local
  value parameter, and bind it with `source_relation.type: sets`,
  `source_relation.target`, `source_relation.value`, and
  `source_relation.basis.delegation`.
- Non-parameter source relations, amendments, restatements, and source graph
  edges without a local `value` remain metadata-only.

## 2026-06-14 — Derived `sets` lower into delegated formula hooks

**Decision.** `source_relation.type: sets` also lowers same-kind
derived-to-derived bindings. The upstream target remains the executable hook
with its federal name and public id; the downstream value derived rule supplies
the hook's semantics when both sides are present in the merged program.

**Why.**

- Some delegations are not raw parameter settings. Federal law can define the
  formula surface and state-option category, while state law defines the
  conditional selection logic that fills that surface.
- SNAP utility allowances are the motivating case: federal rules define where
  state standard utility allowances enter the shelter-cost calculation, while
  state rules define the local HCSUA/LUA/individual allowance logic and amounts.
- Keeping the upstream hook addressable avoids duplicating federal formulas in
  every state module.

**Consequences.**

- Upstream formula hooks should be `kind: derived` placeholders with matching
  entity, dtype, unit, and period.
- Downstream state modules can bind local derived implementations to those
  hooks with `source_relation.type: sets` and `source_relation.value`.
- Lowering rejects cross-kind bindings and incompatible derived hooks instead
  of silently copying formulas across unlike concepts.

## 2026-07-21 — Upstream source audits survive strict engine boundaries

**Decision.** `module.source_verification` permits an optional exact
`upstream_source_check` mapping with required string `status`, string-list
`checked_paths`, and string `rationale`. The engine validates and preserves the
record but does not interpret its source-authority policy.

**Why.** Encoder-validated modules may use official guidance for a current
parameter after checking higher-authority law. That audit must travel with the
singular corpus citation through compilation without weakening strict unknown-
field rejection.

**Consequences.** RuleSpec, compiled-artifact, Python, and wasm boundaries
accept and preserve the typed optional record. Unknown or malformed nested
fields remain errors. The additive inert metadata does not require an artifact
version bump; axiom-encode continues to own allowed statuses, path authority,
and rationale-quality policy.

## 2026-12-24 — A record under the wrong relation name is refused, and an unread one is reported

**Decision.** Under strict binding, check an empty read after combining direct
and derived tuples where direct records are legal. Any record under the
requested name exempts it, even for another household in another year.
For a derived relation, a record under any source in its chain also exempts
it because the predicate can legitimately reject every candidate.
Otherwise look for records matching every
bound ID and the period under another name with the same short name and arity.
Match slot kinds in occurrence order, or positions when kinds are undeclared.

**Why.** A wrong name can turn a count into a silent zero (#118). Refuse a
match under a name that no formula reachable from the requested outputs reads.
If both relations are reachable, keep their separate answers and report the
empty read and its matching namesakes. Reachability includes untaken branches
and all versions. Only a valid RuleSpec module target qualifies a short name.

**Consequences.** `EvalError` gains `MisnamedRelation`. `ExecutionMetadata`
gains `empty_relation_matches` and `unread_relations`. The latter reports
formula reachability only, since records can still identify member instances.
Lenient binding skips the name check and can run in fast mode. Atoms, `exists`
and path sources require strict binding. Dense still refuses a batch missing a
relation its plan reads.

## Reject derived relation cycles through `only_related` (#340)

**Decision.** Check predicate reads through `only_related` for cycles at
compile time, separately from rule ordering. Keep the existing rule order.

**Why.** The compiler already refuses a derived relation that reads its own
members through a count, a sum or a membership test. `only_related` was the
exception. Such a read fails at run time when it returns to the same entity
and period. Over records that form no loop it could give an answer. The
check is structural, so it refuses those programs too, as well as cycles in
unused relations or in branches that a query would skip.

**Consequences.** An artifact compiled earlier that holds such a cycle loaded
before and is now refused on load. A cycle that links an `only_related` read
with a rule isn't covered. For example, `selected` reads the rule `z`, `z`
counts `inner`, and `inner` reads `selected` through `only_related`. It still
compiles in a program with no relation atom, `exists` or path step.
