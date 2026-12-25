# RuleSpec format reference

This is the expression-grammar reference for RuleSpec authoring: what a rule
record contains, what the formula language accepts, and what the lowered,
`kind:`-tagged expression vocabulary looks like to downstream consumers.
[rulespec.md](rulespec.md) is the companion for operational semantics — rule
kinds in depth, versioning and effective ranges, currency rounding, source
pinning, and provenance. The JSON Schemas in [../schemas/](../schemas/)
(regenerated with the `emit-schemas` CLI subcommand) stay authoritative for
exact field shapes.

Every `yaml` block in this document is a complete module that CI lowers
through the real loader (`tests/format_reference_examples.rs`), so the
examples cannot drift from the grammar they document.

## Module shape

A module is one YAML document: a `format` marker, an optional `module` block
(source verification, interpretations, summary — see
[rulespec.md](rulespec.md)), an optional `inputs` block (elections and the
declarations required by `only_related` and `input_for_year`; see
[Input declarations and elections](rulespec.md#input-declarations-and-elections)),
and a `rules` list.

```yaml
format: rulespec/v1
rules:
  - name: snap_maximum_allotment
    kind: parameter
    dtype: Money
    unit: USD
    source: 7 USC 2017(a)
    versions:
      - effective_from: '2026-10-01'
        formula: "994"
  - name: snap_allotment
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: '2026-10-01'
        formula: max(0, snap_maximum_allotment - net_income * 0.3)
```

Rule records share these fields:

- `name` — the identifier other formulas use to reference the rule.
- `kind` — `parameter`, `interval_table`, `derived`, `data_relation`,
  `derived_relation`, or `source_relation`. [rulespec.md](rulespec.md) documents each kind's
  semantics and required sub-blocks.
- `entity` — the entity kind a `derived` rule is computed for (for example
  `Person`, `Household`, `TaxUnit`).
- `dtype` — see the data-type table below.
- `period`, `unit`, `source`, `source_url` — optional descriptive fields.
- `metadata` — tolerated and ignored by the engine loader; encoding tooling
  and validation gates consume it (proof atoms — see
  [rulespec.md](rulespec.md) on source pinning).
- `versions` — dated entries. Each version has `effective_from`, an optional
  inclusive `effective_to`, and either a `formula` (expression source) or,
  for indexed parameters and interval tables, `values`.

The loader rejects YAML merge keys (`<<`) anywhere, including inside
`metadata`. Write the supplied fields explicitly. With a non-empty `versions`
list, put dates (`effective_from` or `from`, `effective_to` or `to`) and
`formula` on the entries only. If any entry has `values`, every entry must
have a non-empty `values` table and none may have a `formula`. An empty
(null) field counts as absent. An `interval_table` rule is stricter: it takes no
rule-level date and no `formula`, not even an empty one, and every entry must
list its rows under `values`.

Unknown rule and version keys produce an `unknown_rulespec_key` warning
with the module, rule and key path, except in an `interval_table` rule, which
[refuses them](#interval-tables). For example, use `effective_to` for
the end date. A misspelling such as `effective_until` has no effect. Put tool
records such as `proof` inside rule `metadata`. The keys that only an interval
table takes (`input`, `boundary_dtype`, `rows`, `columns` and `allow_gaps`) are
unknown on a rule of any other kind.

The same warning names an unknown key at the document root and in `module`,
`module.validation[]`, `units[]`, `sources[]`, `data_relation` and its
`arguments[]`, `derived_relation`, and `source_relation` with its `basis` and
`amendment`. In `module`, `proof_validation` and `deferred_outputs` are records
that tools keep, and give no warning. The warning also names a field that the
rule's kind does not read: a date on a `data_relation` or `source_relation`,
`formula` or `versions` on a `data_relation`, an end date on a
`derived_relation`, a `dtype`, `period`, `unit` or `indexed_by` on either of
those two, a `data_relation` or `derived_relation` block on another kind, and a
`source_relation` block on another kind unless its type is `sets`. A derived
relation holds at every date, so its start date has no effect either; that is
not reported, because every such rule states one. Nor is the `period` of a
parameter table, which many tables state, or the `indexed_by` of a derived rule
with an entity. A rule whose kind is misspelt gets no such warning: the kind
itself is the error.

What `metadata` and `verification` hold is not checked. An entry under `inputs`
may describe its input under any key, so it gives the warning in one case: a
mapping or a list under a key within two letters of `election`, such as
`elecion`, which would otherwise leave the input a fact.

A name in a formula that no rule declares becomes an input. The two compile
commands print each such input that no `inputs:` block in the program lists, as
`inferred_input_001` and so on, and their count as `inferred_inputs`. The output
is sorted as text, so the count follows the lines. Each line gives the names a
dataset can use for the input. For a name of four to seven letters, the line
asks whether a declared rule or input that is one letter away was meant, and for
a longer name one that is up to two letters away; two swapped letters count as
two. A shorter name gets no suggestion. The line also says when a rule has the
name but the formula reads an input there, as `sum(members.rate)` does with a
parameter `rate`. To declare an input, list it under `inputs:` with its `name`.
One entry covers every module of the program, because a program has one input
slot per name.

When lowering fails, a missing declaration error that carries unknown keys
lists them for that rule in that module. Other lowering failures print the
keys to standard error and keep their original Rust error variant. A failure
while lowering a single rule reports that rule's keys, and prints the module's
own keys, those outside `rules`, to standard error. A failure involving
the merged program, such as a `sets` mismatch, can report keys from several
modules. Strict validation includes the keys in its diagnostic report.
If a table version lacks values, the error also names unknown keys in that
version.

Rust callers using struct literals should account for `RuleDefinition.metadata`
and the public, doc-hidden `RulesDocument.key_diagnostics` field.

The `compile` and `compile-composed` commands print the warning when the compile
succeeds. A module that lowers and then fails to compile gives only the compile
error. For example, when a rule that sums over a relation misspells `entity`, the
error says that the rule has no entity and does not name the key. Rust callers
get the warning in `diagnostics` or on standard error. The Python wrapper, the
dense extension and the WebAssembly build do not show it.

Three options of either command make what it prints an error, for the module and
its imports. Rust callers have a `CompileOptions` constructor for each.

| Option | Rust | Refuses |
|---|---|---|
| `--strict-keys` | `CompileOptions::strict_keys()` | every compile warning but one, whether or not it is about a key |
| `--strict-inputs` | `CompileOptions::strict_inputs()` | every inferred input |
| `--strict` | `CompileOptions::strict()` | both |

The exception is `unknown_relation_argument_entity`, which stays a warning
because a correct relation can name a kind that no rule uses. Most modules of
`rulespec-us` read an input that nothing declares, so `--strict-keys` checks the
warnings alone. `--strict` checks the warnings first: a module with both
faults is refused for its warnings, and its inferred inputs show once those are
repaired. A compile with none of the options prints both lists. Rust callers that
only lower use `RuleSpecLoweringOptions::strict()`, which refuses
`unknown_relation_argument_entity` too and does not look at inputs.

## Interpretations

`module.interpretations` records each reading an encoding adopts when its
source is ambiguous, contradicts itself, or is read other than literally.
Encoders and reviewers require an entry for a conflict between provisions,
including a conflict between operative text and a summary table; a departure
from literal text, such as supplying a missing multiplier or restoring a
dropped qualifier; and any question put to the publisher, whatever reading
is encoded while awaiting the reply.

The block is descriptive and inert: it never changes lowered output names,
compiled rules, or execution results. Provenance hashes that cover the whole
source artifact do change when entries are added: the experimental aggregation
response's `plan_digest` and `trace_root`, for example, while every computed
value stays the same. The root module's entries survive lowering
on `program.module` and round-trip through compiled-artifact JSON. The list
defaults to empty and is omitted when empty.

This complete synthetic example illustrates a ruled reading for the invented
Lantern Supply Scheme in the fictional Lantern jurisdiction. Its excerpts,
organisation, and record are invented for this example.

```yaml
format: rulespec/v1
module:
  interpretations:
    - id: weekly-review
      question: >-
        Does the Lantern Supply Scheme require a review at each weekly boundary
        or at each daily boundary?
      texts:
        - corpus_citation_path: zz-fictional-lantern/manual/lantern-supply-scheme/review-schedule
          excerpt: "Review supplies at the start of each period."
      reading: Review supplies at each weekly boundary.
      alternatives:
        - id: daily-review
          reading: Review supplies at each daily boundary.
          effect: Reviews would occur more often.
      basis: >-
        The synthetic guide's review calendar describes a weekly review,
        so its use of "period" is read as a week.
      status: ruled
      ruling:
        by: Fictional Lantern Scheme Office
        date: '2024-10-10'
        record: https://example.org/fictional-lantern/weekly-review
      affects:
        - lantern_weekly_review_required
rules:
  - name: lantern_weekly_review_required
    kind: parameter
    dtype: Boolean
    versions:
      - effective_from: '2024-04-01'
        formula: "true"
```

Each entry has these fields. Every mapping in an entry rejects unknown keys.

| Field | Shape and meaning |
|---|---|
| `id` | Required string, unique within the module; matches `^[a-z0-9]+(-[a-z0-9]+)*$`. |
| `question` | Required non-blank string; one question in plain words. |
| `texts` | Required non-empty list of mappings with `corpus_citation_path` and non-blank `excerpt`; the provisions in tension, verbatim. |
| `reading` | Required non-blank string describing the adopted reading. |
| `alternatives` | Required non-empty list of mappings with required string `id`, non-blank `reading`, and optional string `effect` describing what changes. Each alternative id matches `^[a-z0-9]+(-[a-z0-9]+)*$` and is unique within its interpretation. |
| `basis` | Required non-blank string explaining why this reading was adopted. |
| `status` | Required string: `open`, `ruled`, `confirmed`, or `contradicted`. Objects and YAML enum tags are rejected. |
| `ruling` | Status-dependent mapping with required `by`, `date`, and `record`. |
| `confirmation` | Status-dependent mapping with required `by`, `date`, and non-blank `excerpt`, plus optional `record`; quotes the publisher's confirming or contradicting words. |
| `affects` | Required non-empty list of names defined by `rules[].name` in this document. |

The engine requires or forbids the status-dependent mappings as follows:

| Status | `ruling` | `confirmation` |
|---|---|---|
| `open` | Forbidden | Forbidden |
| `ruled` | Required | Forbidden |
| `confirmed` | Required | Required |
| `contradicted` | Required | Required |

At load time, the engine checks all required fields and types, both id patterns
and their respective uniqueness scopes, non-empty lists, and the non-blank
strings listed above.
`ruling.by` and `confirmation.by` must also be non-blank. Each
`texts[].corpus_citation_path` must pass the same canonical corpus citation
path check as source verification. Dates must have exact `YYYY-MM-DD` shape
and identify real calendar dates. `ruling.record`, and `confirmation.record`
when present, must start with `https://`.

`affects` resolves against this document's rule names before imports merge or
runtime names are assigned. An imported name or a name listed only in
`deferred_outputs` is insufficient. An error reports all unresolved names
for the entry together. Compiled-artifact loading checks entry structure;
the document-local resolution check occurs while loading RuleSpec, where the
original document's rules are available.

Public records name organisations in `ruling.by` and `confirmation.by`, never
individuals. `confirmation.by` names the publisher. A ruling links a public
PR, issue, or comment; omit people’s names, decision-queue ids, session ids,
and local paths. These are authoring and review requirements: the engine
checks non-blank organisation fields and the HTTPS prefix, rather than
identifying organisations or checking public access.

The engine does not retrieve or match corpus text, so these are requirements
on the encoder: it must verify each excerpt verbatim against corpus text at
its citation, must not count interpretation excerpts toward its
complete-source coverage gate, and must treat `contradicted` as a blocking
finding requiring repair of the adopted reading. Model-generated entries may be `open` only: a human
ruling or publisher reply supplies `ruling` or `confirmation`.

## Data types

`dtype` accepts these names (case variants as listed):

| Declared | Lowers to |
|---|---|
| `Judgment`, `judgment` | judgment (three-valued: holds / not-holds / undetermined) |
| `Boolean`, `Bool`, `boolean`, `bool` | boolean |
| `Integer`, `integer`, `int` | integer |
| `Money`, `money`, `Rate`, `rate`, `Decimal`, `decimal`, `float` | decimal |
| `Text`, `text`, `String`, `string` | text |
| `Date`, `date` | date |

Anything else — including a missing `dtype` — silently lowers to decimal, so
spell the names exactly.

A rule with `dtype: Judgment` lowers its formula in judgment position; every
other dtype lowers in scalar position. The two positions accept different
constructs, listed below.

## Identifier resolution

A bare identifier in scalar position resolves in this order: the reserved
names `period_start` and `period_end` (the evaluation period's bounds), then
a declared parameter (lowered as a zero-index table lookup), then a declared
derived rule, and otherwise a free input slot supplied by the caller at
execution time. Judgment position resolves a bare name as `name == true`
does: `period_start` and `period_end` are refused (a date is not a
judgment), a declared parameter is compared against `true`, a declared
derived rule is read as a judgment, and otherwise a free input is compared
against `true`. Inside a `derived_relation` predicate, `anchor` and
`candidate` name terms and are refused bare, and a relation name, after the
rules, tests membership; ordinary rules have neither. A declaration may not
take a reserved name or be declared as two of a parameter, a rule and a
relation ([declaration names](rulespec.md#declaration-names)), so this order
never chooses between two declarations.

Undeclared names are not an error at lowering time — a typo becomes an input
the engine then reports as missing. The compile commands list each input that
no `inputs:` block declares in an [`inferred_input_` line](#module-shape), which
asks about a declared name close to it, and `--strict-inputs` refuses them.
`metadata.input_catalog` on compiled artifacts lists every owner of every input.

Format-3 compiled artifacts also publish `program.interface.inputs` for
slots expressions actually read. Each entry uses its catalog canonical
request name as `legal_id`, lists the entity kinds whose ids can read it,
and reports conservative usage-derived type/default/domain information plus
an election, when declared. An unused `indexed_by` label remains in the
catalog and is absent from the interface. The complete derivation and
format-2 opt-in are in [the artifact format reference](artifact-format.md).

## Indexed parameters

A `parameter` rule with `indexed_by` and versioned `values` encodes a source
table. Formulas address cells with `table_name[index_expr]`.

```yaml
format: rulespec/v1
rules:
  - name: eitc_phase_in_rates
    kind: parameter
    dtype: Rate
    indexed_by: qualifying_child_count
    source: 26 USC 32(b)(1)
    versions:
      - effective_from: '2026-01-01'
        values:
          0: 0.0765
          1: 0.34
          2: 0.40
          3: 0.45
  - name: eitc_phase_in_rate
    kind: derived
    entity: TaxUnit
    dtype: Rate
    period: Year
    versions:
      - effective_from: '2026-01-01'
        formula: eitc_phase_in_rates[eitc_capped_child_count]
```

A quoted cell with an exponent follows the rule's `dtype`: in a `Text` table
`'1E2'` is a code and stays text, and in any other table it is the number 100.
Write every code in quotes. YAML reads a cell without them as a number before
the engine sees it, so a bare `1E2` is the number 100 in a `Text` table too, and
a bare number that YAML itself spells with an exponent, such as `1e-7`, is
refused there. Quoted digits without an exponent (`'100'`) are still a number in
a `Text` table
([#341](https://github.com/TheAxiomFoundation/axiom-rules-engine/issues/341)).

### Precision of bare numbers

The loader rereads every module to check bare floats in parameter cells,
interval bounds and cells, and formulas consisting of one number. It
parses the source digits and YAML's printed number as decimals.
If the source parses and the values differ, it uses the source decimal.
For example, `600000000000000.25` survives even though YAML prints
`600000000000000.2`. Equal values keep the existing artifact spelling, so
`0.10` still becomes `0.1`.

Quoted and bare decimals share the same limits. The unsigned coefficient
can be at most `79228162514264337593543950335`, with 0 to 28 fractional
places and a separate sign. Extra digits can round even with only two
fractional places. For example, `1234567890123456789012345678.91` becomes
`1234567890123456789012345678.9`.

## Interval tables

An `interval_table` rule holds a table whose rows are ranges of a number: a
tax rate schedule, or a percentage that depends on income. The bounds and the
values stay data that a reform can change, and a formula asks the table for
the row that covers a value. The numbers in this example are made up.

```yaml
format: rulespec/v1
rules:
  - name: levy_schedule
    kind: interval_table
    entity: Household
    period: Year
    input: taxable_income
    boundary_dtype: Money
    source: Example Levy Act, section 3
    rows:
      lower_inclusive: true
      upper_inclusive: false
    columns:
      rate:
        dtype: Rate
      credit_at_start:
        dtype: Money
        unit: USD
      credit_at_end:
        dtype: Money
        unit: USD
    versions:
      - effective_from: '2026-01-01'
        values:
          - key: 1
            lower: 0
            upper: 10000
            values: { rate: 0.1, credit_at_start: 500, credit_at_end: 500 }
          - key: 2
            lower: 10000
            upper: 40000
            upper_inclusive: true
            values: { rate: 0.2, credit_at_start: 500, credit_at_end: 0 }
          - key: 3
            lower: 40000
            lower_inclusive: false
            upper: 1000000
            values: { rate: 0.3, credit_at_start: 0, credit_at_end: 0 }
  - name: levy
    kind: derived
    entity: Household
    dtype: Money
    unit: USD
    period: Year
    versions:
      - effective_from: '2026-01-01'
        formula: levy_schedule.marginal(taxable_income, "rate")
  - name: credit
    kind: derived
    entity: Household
    dtype: Money
    unit: USD
    period: Year
    versions:
      - effective_from: '2026-01-01'
        formula: levy_schedule.interpolate(taxable_income, "credit_at_start", "credit_at_end")
```

The rule's own keys are:

- `input` (required): text that says what the bounds measure. It names no
  input slot and restricts no formula; each operation says what it looks up.
- `boundary_dtype` (required): `Integer` or a decimal dtype.
- `rows`: which bounds a row includes unless it says otherwise. Without it a
  row includes its lower bound and not its upper.
- `columns`: each column's `dtype` (any but `Judgment`, and here a misspelt
  dtype is an error) and optional `unit`. No column can be named
  `corpus_citation_path`, `corpus_citation_paths`, `source_sha256` or
  `source_verification` (`interval_table_reserved_column`). The engine checks
  the first three as provenance wherever they stand in a module, and all four
  wherever they stand in an artifact, so a column of that name would be read
  as a citation.
- `allow_gaps`: `true` when the law leaves values between two rows
  uncovered.
- `versions`: each with a list of rows under `values`. A row has a whole
  number `key`, `lower`, `upper`, and one value for each column under
  `values`. `lower: null` or `upper: null` is an open end; leaving the key
  out is an error. `lower_inclusive` and `upper_inclusive` on a row replace
  the table's setting for that row.

The rule also takes the descriptive keys every kind has: `entity`, `period`,
`label`, `description`, `status`, `source`, `source_url`, `sources`,
`verification` and `metadata`, which holds proof atoms. `entity` and `period`
restrict nothing.

Every other kind warns about a key it does not know. This one refuses it
(`interval_table_unknown_key`) in five places: the rule, `rows`, a column, a
version and a row. As in every other kind, an unknown key in `sources` gives a
warning, and what `verification` and `metadata` hold is not checked.

Rows may be written in any order. Compilation refuses a version whose rows
do not cover each value once, and names the table, the version and the rows:

| Code | What is wrong |
|---|---|
| `interval_table_duplicate_key` | two rows have one key |
| `interval_table_overlapping_rows` | two rows both cover some value |
| `interval_table_shared_endpoint` | two adjacent rows both include the bound they share |
| `interval_table_gap` | a value between two rows is in neither, and `allow_gaps` is not `true` |
| `interval_table_inverted_bounds` | a row's lower bound is above its upper bound |
| `interval_table_empty_row` | a row covers no value |
| `interval_table_open_ends` | two rows leave the same side open |
| `interval_table_bound_type` | a bound is not a number of the table's `boundary_dtype` |
| `interval_table_missing_column`, `interval_table_extra_column` | a row's values are not the table's columns |
| `interval_table_value_type` | a value is not of its column's dtype, or is a date outside 0000-01-01 to 9999-12-31 |

Between the rows of an `Integer` table only whole numbers count, so 1 to 10
and 11 to 20, each with both ends included, have no gap. A fractional value
between them is in no row, so round the value first if the law does.

A formula reads a table with these operations. The first argument is any
scalar expression; column names are string literals.

| Operation | Gives | Refused at compile time when |
|---|---|---|
| `table.band(x)` | the `key` of the row that covers `x` | |
| `table.value(x, "column")` | that row's value | |
| `table.interpolate(x, "start", "end")` | the row's `start` at its lower bound, its `end` at its upper bound, and the straight line between; a row of one value gives its `start` | any row has an open end |
| `table.lower(x)`, `table.upper(x)` | that row's bound | any row leaves that side open |
| `table.marginal(x, "rate")` | each row's rate times the part of `x` inside the row, added up from the lowest row | the lowest row has no lower bound, a row does not start where the one below it ends, or two rows meet at a bound that neither includes |

`marginal` needs each row to start at the bound where the row below it ends, and
one of the two to include that bound. Some tables compile without this: one with
`allow_gaps: true`, and an `Integer` table whose rows run from 1 to 10 and from
11 to 20. A formula that reads such a table with `marginal` is refused as
`interval_table_marginal_gap`, because nothing gives a rate for what lies
between the two rows. A table with a gap it does not declare is refused as
`interval_table_gap`, whatever reads it.

`interpolate`'s two columns and `marginal`'s column must hold numbers. Which
row a value meets is known only when the formula runs, so one open row
anywhere in a table refuses every `interpolate` of it: give the row the bound
its source implies, such as 0 for a share of income, or keep the open row in
a table of its own.

The exact value of `x` picks the row. With a bound of
`0.3333333333333333333333333333`, `1 / 3` is above it, though the two are written
with the same digits. `interpolate` divides, so it can give a fraction, and
`marginal` can give one when `x` is one. Both hand it on as an
[exact fraction](execution-semantics.md#exact-fractions). The bounds and the
numbers in the cells are never fractions, only decimals.

A value no row covers, below the lowest row or above the highest included, is
an error that names the table and the value, never zero: `levy` above fails
for a negative income, so a formula that means "no tax below zero" says so
with `levy_schedule.marginal(max(0, taxable_income), "rate")`. An operation
is a value and not a judgment, so a `Bool` column is compared, as in
`table.value(x, "exempt") == true`. A table's name is not a value, so a
formula that reads it any other way does not compile, and a table shares its
name with no parameter, rule or relation. In a program or an artifact that did
not come from modules, one table's name could also be another's public id. A
reference to it would name two tables, so such a program does not compile or
load (`interval_table_ambiguous_reference`), whichever table comes first.

`tests/interval_table.rs` and `tests/interval_table_properties.rs` check
these rules. [Reforming an interval table](rulespec.md#reforming-an-interval-table)
describes how to change one without editing its module.

## Operators

Binary and unary operators, loosest-binding first (the parser's precedence
chain; parenthesize whenever a formula's grouping matters to a reader):

| Level | Operators | Position |
|---|---|---|
| 1 (loosest) | `or` | judgment |
| 2 | `and` | judgment |
| 3 | `<` `<=` `>` `>=` `==` `!=` | comparison: scalar operands, judgment result |
| 4 | `+` `-` | scalar |
| 5 | `*` `/` | scalar |
| 6 (tightest) | unary `-`, `not` | scalar / judgment |

Literals: integers (`3`), decimals (`0.3`), booleans (`true` / `false`),
and double- or single-quoted strings. Inside a string, `\n`, `\r`, and `\t`
stand for a newline, carriage return, and tab; a backslash before any other
character, including `\\`, `\"`, `\'`, or a non-ASCII character such as
`\é`, stands for that character. `#` starts a comment that runs to the
end of the line. Date literals are not part of the expression grammar —
dates come from inputs, parameters, the reserved `period_start` /
`period_end` identifiers, or the version envelope.

A quotient keeps its exact value, through further arithmetic and through the
rules that read it: `200 >= (2 / 3) * 300` holds, and still does when `2 / 3`
is a rule of its own. See
[exact fractions](execution-semantics.md#exact-fractions).

```yaml
format: rulespec/v1
rules:
  - name: household_is_eligible
    kind: derived
    entity: Household
    dtype: Judgment
    period: Month
    versions:
      - effective_from: '2026-01-01'
        formula: |-
          (net_income <= income_limit or has_categorical_eligibility)
          and not is_disqualified
          and household_size > 0
```

## Conditionals

Scalar formulas branch with `if cond: value` / `elif cond: value` /
`else: value`. The condition lowers in judgment position; the branches lower
in scalar position.

```yaml
format: rulespec/v1
rules:
  - name: standard_utility_allowance
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: '2026-01-01'
        formula: |-
          if has_heating_or_cooling_cost: full_sua_amount
          elif has_two_utility_costs: limited_sua_amount
          else: 0
```

## Match

`match subject:` selects by equality against literal patterns, one
`pattern => result` arm per line. A final `_ => result` arm is the explicit
fallback; matches without `_` are a compatibility-mode warning and a
strict-mode error, so always write the fallback arm. When a match without `_`
does compile, a subject that equals none of its patterns is an evaluation
error naming the rule, the subject and its value, in every execution mode; it
never takes the last arm's value. It fails only an evaluation that reaches the
match: a row whose conditions select another branch, or that reads the
matching rule only from such a branch, is unaffected.

```yaml
format: rulespec/v1
rules:
  - name: eitc_phase_out_rate
    kind: derived
    entity: TaxUnit
    dtype: Rate
    period: Year
    versions:
      - effective_from: '2026-01-01'
        formula: |-
          match eitc_capped_child_count:
              0 => 0.0765
              1 => 0.1598
              2 => 0.2106
              3 => 0.2106
              _ => 0.2106
```

## Functions: scalar position

| Function | Arity | Meaning |
|---|---|---|
| `max(a, b, ...)` | 1 or more | largest argument; `max()` is a compile error |
| `min(a, b, ...)` | 1 or more | smallest argument; `min()` is a compile error |
| `min(relation.field)` | 1 | least `field` over related entities; fails when there is none |
| `max(relation.field)` | 1 | greatest `field` over related entities; fails when there is none |
| `ceil(x)` | 1 | round up to an integer |
| `floor(x)` | 1 | round down to an integer |
| `calendar_years_to_months(years)` | 1 | convert signed whole Gregorian calendar-year units to exact Integer month units; reject fractions, Float and overflow |
| `days_between(from, to)` | 2 | day count between two dates |
| `date_add_days(date, days)` | 2 | shift a date by a day count |
| `date_add_months(date, months)` | 2 | shift by an integer number of calendar months; clamp a missing target day to month end |
| `date_add_years(date, years)` | 2 | shift by calendar years using the same month-end clamping |
| `len(relation)` | 1 | count of related entities |
| `sum(relation.field)` | 1 | sum a field over related entities |
| `count_where(relation, predicate_field)` | 2 | count related entities whose Boolean `predicate_field` holds |
| `sum_where(relation, field, predicate_field)` | 3 | sum `field` over related entities whose `predicate_field` holds |
| `min_where(relation, field, predicate_field)` | 3 | least `field` over related entities whose `predicate_field` holds; fails when there is none |
| `max_where(relation, field, predicate_field)` | 3 | greatest `field` over related entities whose `predicate_field` holds; fails when there is none |
| `only(relation.field)` | 1 | `field` of the one related entity; fails when there are none or several |
| `table.band(x)`, `table.value(x, "column")`, ... | 1 to 3 | read an [interval table](#interval-tables) |
| `sum_over_periods(x)` | 1 | sum `x` across the entity's own periods |
| `max_over_periods(x)` | 1 | maximum of `x` across periods |
| `count_over_periods(x)` | 1 | period count of `x` |
| `sum_top_n_over_periods(x, n)` | 2 | sum the `n` largest per-period values |

The `_where` predicate names a Boolean input or a derived judgment computed
on the related entity. The lowerer enforces the fixed arities (`ceil`,
`floor`, `calendar_years_to_months`, `days_between`, `date_add_days`, `date_add_months`, `date_add_years`,
`count_where`, `sum_where`, `min_where`, `max_where`, `only`, and the
reductions); `max` and `min` take one or more arguments. They aggregate over
related entities only when their single argument is a relation field access
(`min(member_of_family.age)`); every other form is the scalar `min`/`max`.
The related aggregates never default: an empty `min`/`max` and an `only` over
zero or several entities fail the evaluation, so a rule whose law gives the
empty case a value guards it (`if len(member_of_family) > 0:
min(member_of_family.age) else: ...`). See [RuleSpec](rulespec.md#minimum-maximum-and-exactly-one-over-related-entities). The `*_over_periods` reductions are meaningful only
under the lifetime execution surface; per-period execution paths reject
them, and an unrecognized `*_over_periods` name fails lowering with an error
that lists the supported reductions. Dense checks the per-period value
`x` for nested reductions in conditions, both result branches, related values
and predicates, and the rules and source relations they read. The error names
both reductions and, when reached by name, the rule or relation containing
the inner reduction. This also applies when the outer reduction occurs inside
a related rule. A single reduction there remains unsupported. The count `n`
in `sum_top_n_over_periods(x, n)` can itself use a reduction. Any other unknown
function name fails lowering.

`calendar_years_to_months` accepts Integer and exactly integral Decimal values,
including zero and negative values, and returns an Integer using checked
signed 64-bit arithmetic. It converts quantities of whole calendar years; it
does not measure date intervals, partial years, covered months, or eligibility.
The caller must establish the whole-year interpretation. Float arguments are
rejected even when they appear integral; use Decimal execution for counts
produced by arithmetic. See [calendar unit conversion](calendar-unit-conversion.md)
for lifetime use and execution-mode limits.

```yaml
format: rulespec/v1
rules:
  - name: member_of_household
    kind: data_relation
    data_relation:
      arity: 2
      arguments: [Person, Household]
  - name: household_size
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: '2026-01-01'
        formula: len(member_of_household)
  - name: countable_earned_income
    kind: derived
    entity: Household
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: '2026-01-01'
        formula: sum_where(member_of_household, earned_income, is_countable_member)
  - name: youngest_member_age
    kind: derived
    entity: Household
    dtype: Integer
    period: Month
    versions:
      - effective_from: '2026-01-01'
        formula: |-
          if len(member_of_household) > 0: min(member_of_household.age)
          else: 0
  - name: household_rent_of_member
    kind: derived
    entity: Person
    dtype: Money
    period: Month
    unit: USD
    versions:
      - effective_from: '2026-01-01'
        formula: only(member_of_household.rent)
```

Relation entity typing is mandatory. Every relation an aggregate or
membership test executes must have one entity kind per tuple slot, in tuple
order: a `data_relation` declares them with `arguments`, and a
`derived_relation` inherits its source's. The typing check reports
`untyped_relation` for an executed relation without slot kinds. A tuple
stored in the other orientation would aggregate nothing.

For a two-slot relation, aggregates use the slot whose kind is the enclosing
rule's `entity` as the current entity and the other slot as the related
entity. Both `[Person, Household]` and `[Household, Person]` work when dataset
tuples follow the declared order. Compilation fails when the direction cannot
be read from the kinds:

- when no slot holds the rule's entity (`relation_current_slot_entity_mismatch`);
- when a rule evaluated on the related ids has another entity
  (`relation_related_slot_entity_mismatch`);
- when every slot holds the rule's entity, as in `[Person, Person]`
  (`AmbiguousRelationDirection`). Wrap such a relation in a
  `derived_relation` whose explicit `current_slot` and `related_slot` say which
  side the rule aggregates from.

An aggregate over a `derived_relation` uses the derivation's `current_slot` and
`related_slot`. A derived relation takes its source's slot kinds; if it
declares `slot_entities`, they must match the source's.

Only references may contain `#relation.`. Declare relations and member
aliases with short names. A full id requires a canonical module target and
a nonempty relation name without whitespace, control characters or another
`#`. A valid id is final. A short name reads a local
declaration first, then a local `member_relation` alias for the rule's
entity, then such an alias in direct or transitive imports, then an
imported declaration. Derived relation bodies skip the alias steps.

Suppose the fictional module `us:policies/example/roster` declares
`member_of_household` with `arguments` of `[Person, Household]`. A household
rule importing that module can use `len(member_of_household)` to count
tuples under `us:policies/example/roster#relation.member_of_household`.

Two different targets at the winning step give
`[ambiguous_relation_reference]` on use. Matches only outside the module
and its imports give `[relation_not_imported]`. Both errors name the reader
and targets. With no match, `len(missing)` in a rule gives
`[untyped_relation]`. A count used only in a derived relation's predicate
can fail earlier with `UnknownRelationDependency`. An undeclared relation
in `only_related` fails the input owner check (`OnlyRelatedInput`). See
[relation names a module does not declare](rulespec.md#relation-names-a-module-does-not-declare).

The explicit format-2 compatibility loader still enforces relation typing.
An old compiled artifact that executes an untyped relation fails with a
message naming
`axiom-rules-engine migrate artifact`, which types the artifact as it executes
(see [`docs/rulespec.md`](rulespec.md#relation-entity-typing)). Recompiling from
typed source is the durable fix.

Wire dataset binding rejects known tuple entity-kind mismatches by default.
For example, a relation declared `[TaxUnit, Person]` expects the tax unit id
first and the person id second after RuleSpec compilation. Input records must
also label those ids `TaxUnit` and `Person`; `Entity` is not a wildcard. A
request can explicitly set `"relation_binding": "lenient"` during migration,
but leniency does not reorder the tuple and may still produce a zero count.
See [dataset binding in RuleSpec](rulespec.md#semantics) for the CLI override,
response metadata, and limits for unknown ids and older compiled artifacts.

## Reading a rule of another entity

A formula reads another entity's rules and inputs through a relation, with
one of the related aggregates above: `sum(member_of_tax_unit.income)`,
`only(member_of_household.rent)`, `count_where(...)`. A formula can also name
a rule of another entity directly, with no relation, as a `TaxUnit` rule
that adds a `Person` rule does. The engine's modes treat that read
differently.

- Explain evaluates the named rule on the reading rule's own entity id, and
  fast returns what explain returns. A `TaxUnit` query reads the `Person`
  rule for the tax unit's id, so it finds only facts filed under that id.
  With well-kinded data, where a person's facts are keyed by person ids, an
  input the person rule reads is missing.
- Dense refuses the read when a rule it evaluates on root rows makes it: a
  rule of the root entity, a `Scalar` rule one reaches, or a rule a derived
  relation's predicate reads on the current record. That refusal is by
  design. A dense batch holds the rows of one entity, and dense reaches
  another entity's rows only through a relation batch, so the read has no
  rows to evaluate on. Compilation fails with
  `DenseCompileError::CrossEntityDependency`. Its message says the
  restriction is deliberate, names the rule that reads and the rule it
  reads, and names by legal id the data relations the program declares
  between the two entities, or says it declares none. A filtered entity
  (such as `SnapUnit`) counts as the kind of its ids (`Household`), and a
  derived relation is not named, since dense may refuse its predicate or
  path; its data relation carries the same pairs.
- Inside a related aggregate's value or `where` clause, dense evaluates the
  rules it reads on the related rows, a direct read included, as explain
  does (see [dense execution semantics](execution-semantics.md#dense-contract)).

A `Scalar` rule belongs to no entity: any rule reads it directly, in every
mode.

Dense refuses only a read that the rules it compiles reach. Compiled for its
whole root entity (`DenseCompiledProgram::from_program` or `from_artifact`,
or the Python loaders without `outputs`), a program is refused when any of
its root-entity rules makes such a read, or reaches a rule that does,
including a rule that arrives only through imports and that no wanted output
reaches. Compiled for requested outputs (`from_program_for_outputs`,
`from_artifact_for_outputs`, or the Python loaders' `outputs=[...]`), it is
refused only when one of those outputs reaches such a read. Only the dense
compile is limited to those outputs: relation entity typing, and the
RuleSpec compile the Python loaders run first, still judge every rule. To
compute the rule in dense, read it through a relation between the two
entities.

## Judgment position

A `dtype: Judgment` formula composes:

- comparisons between scalar expressions;
- `and`, `or`, `not`;
- references to other judgment-dtype derived rules;
- bare Boolean facts (an undeclared name lowers to an input compared against
  `true`);
- inside `derived_relation` predicate formulas only: relation-predicate
  names, which lower to membership tests;
- `exactly_one(a, b, ...)` — two or more judgment-position arguments; holds
  when exactly one holds. Serialises as a first-class `exactly_one` node
  (one n-input gate in artifacts and graphs) and evaluates with the outcomes,
  reads and missing-input faults of the hand-written or-of-ands, with one
  exception in dense batches — see the
  mutual-exclusivity section of [rulespec.md](rulespec.md).

Scalar constructs (`if`, `match`, arithmetic, the function table above) are
rejected in judgment position, and judgment constructs are rejected in scalar
position — the two grammars meet only at comparisons.

## Formula parse errors

When the lexer or parser rejects a formula, lowering fails with the rule's
name, a line and a column. This formula, in the rule `subject`, has `×` where
it needs `*`:

```text
if canton == 'Zürich': base × 1.2
else: base
```

Lowering it fails with:

```text
failed to parse the formula of RuleSpec rule `subject`: formula parse error at line 1, col 29: unexpected char '×'
```

When the rule has several versions, the message also names the failing
version's `effective_from`:
`` failed to parse the formula of RuleSpec rule `subject` effective from 2026-01-01: ... ``.

The line and column point into the formula's own text as YAML reads it, not
into the YAML file that holds it. A block scalar's indentation is not part of
that text, and YAML reads the file's CRLF and CR line breaks as line feeds. A
folded (`>`) scalar, for example, joins most of its lines with spaces, so its
positions follow the joined text. Within the formula text only a line feed
starts a new line; a `\r` escape in a double-quoted scalar takes a column.
Whitespace before the formula counts: a formula that starts with a blank line
reports its first non-blank line as line 2, and spaces before its first
character move line 1's columns right. The engine trims the formula before it
parses it and then moves the position back by what it trimmed, so every
error that carries a position counts from the formula as written.

A column counts Unicode scalar values (Rust `char`s) from 1, not UTF-8 bytes
or user-perceived characters. `ü`, `×`, a tab and `😀` take one column each.
A character that spans several code points takes one column per code point:
`é` spelled as `e` plus U+0301 takes two, and so does 👍🏽.

The column names the offending character or the first character of the
offending token, such as the opening quote of an unterminated string. When a
formula ends too early, the position falls one column past its last
non-whitespace character. The error for a line break inside a string literal
counts the same way. Errors that lowering finds after parsing (`formula lower
error:`) carry no position. One found in the module the loader generates from
every rule names no rule: `failed to parse RuleSpec formula: formula lower
error: ...`. `tests/formula_error_positions.rs` checks each of these
statements.

### Effective dates

Every `effective_from` and `effective_to` a rule declares must lie between
0000-01-01 and 9999-12-31. That covers each version's two fields and the
rule-level pair, which dates a rule that has no `versions:` list. A rule-level
date beside such a list is an error, since the list gives the dates. The loader
writes the version dates of a derived rule or a parameter into the formula
source it generates, which spells a year in four digits. A parameter table
writes only its first version's `effective_from`, and an interval table and a
relation write none. The engine checks every date anyway, so one rule holds for
every kind. A date outside the range, such as `'+10000-01-01'`, fails with a
date error, never a formula parse error:

```text
RuleSpec file `<memory>` rule `subject` has effective_from +10000-01-01, outside the dates a RuleSpec version can take (0000-01-01 to 9999-12-31)
```

`tests/effective_date_range.rs` checks this for derived rules, scalar
parameters, parameter tables, derived relations and data relations, at every
place each can hold a date. The loader does not check the range on a rule whose
`kind` it does not support, so a date outside it does not hide that error.
Another mistake in the rule can still come first, such as a rule-level date
beside a `versions:` list.

A date in a column of an interval table must lie in the same range, and so must
the dates of a table's versions in an artifact or an override. One outside it
fails as `interval_table_value_type` in a column and as
`interval_table_version_dates` in a version.

Python's own dates start in year 1, so the Python client cannot load an
artifact whose interval table has a version dated in year 0, or name that
version in an override. It also refuses a whole response when an explanation in
it read such a version.

## Nesting depth and size

Rule, relation, parameter, unit, entity and input names, relation aliases,
input slots, import strings and source relation references are limited to
1,024 UTF-8 bytes (`spec::MAX_NAME_BYTES`). The loader checks each root and
imported module target before asking `ModuleSource` to load it or attaching
it to any rules. The qualified id, including the module target, must also
fit. The engine checks merged declarations before lowering formulas and
checks inferred input slots when measuring the resulting expressions. Name
errors show up to the first 64 bytes, ending on a whole character. Other
diagnostics that quote a module target, import, invalid relation reference,
corpus citation path, interpretation id or field, source digest, public
rule id, artifact key, engine commit or decimal literal longer than 1,024
bytes show a prefix of up to 64 bytes and the total byte length.

A formula nests at most 128 levels (`rulespec::MAX_FORMULA_DEPTH`). A deeper
one fails with `formula nests more than 128 levels deep; split it into
named rules`. The bound covers a `derived_relation` predicate too.

The parser counts levels in the formula tree before lowering.

- Each operator, function call, table lookup and `if` adds a level. A flat
  chain nests because `a + b + c` is `(a + b) + c`. A sum of n names is n
  levels deep.
- Each `elif` and each concrete `match` arm adds a level. A chain of branches
  lowers to one nested `if` per branch. A `match` on a name with n concrete
  literal patterns and literal results is n + 2 levels deep.
- Parentheses add no level. The parser counts the expressions it is inside
  as it reads, though, so parentheses cannot nest past the bound either.

A reference to another rule is one level, however deep that rule is. A
long `elif` chain can therefore be split by moving its tail into a second
rule and making that rule the first one's `else` (see
[execution semantics](execution-semantics.md#deep-programs)).

Lowering, compilation and evaluation walk a formula's tree recursively.
An evaluator can defer a rule reference at 128 levels in a release build,
but it cannot defer partway through one formula. The parser uses the same
limit so it can report an error before a deep formula overflows the stack.
CI's release tests use 1 MiB threads to check formulas at the bound in
explain, fast and dense, including dense compilation by requested output
and both lifetime request versions.

A compiled artifact or an inline program can supply expression trees
directly. After decoding, the engine checks their depth before measuring
their size or converting them to runtime expressions. The depth limit is
131 levels (`spec::MAX_EXPRESSION_DEPTH`), counting each expression node
on a path as one level. A deeper rule fails with
``the expression of derived rule `name` nests more than 131 levels deep``.

Each rule expression, dated version and derived relation predicate has two
independent limits after expansion. The engine allows up to 100,000 nodes
(`spec::MAX_EXPRESSION_SIZE`) and 6,400,000 payload bytes
(`spec::MAX_EXPRESSION_BYTES`) per expression. The byte count includes
names and the stored UTF-8 strings of text and decimal literals and input
defaults. Each term in a relation atom or an `exists` generator costs
another 16 bytes.

Before lowering a formula, the engine counts a copy of the `match` subject
for each comparison. Without a wildcard the fallback also holds the
subject and all the patterns. A wildcard-only match counts the subject
that lowering checks and discards.

Before replacing any relation name, lowering measures each rule, dated
version and derived relation predicate using the ids its reads resolve to.
This includes imported names and reads inside aggregate predicates. A
member alias resolves directly to its filter's id. Derived relation bodies
skip aliases. A read that stays as written or fails resolution costs its
original byte length. If every expression fits, a failed lookup reports
the usual relation error. A refusal leaves all names unchanged.

Before the first `sets` copy, the engine checks the bound expressions.
It counts each selected-year input at its qualified `<module>#input.<slot>`
id, including the final target's prefix when a rule moves between modules.
After the assignments it checks the resulting rules again before qualifying
those inputs.

RuleSpec allows 99,995 nodes per formula (`spec::MAX_FORMULA_SIZE`),
leaving five nodes for a request pin. A pin wraps the original in
`if 0 == 0 then <literal> else <original>`. The original must fit in
130 levels, and the wrapper and original together must fit both size
limits. Programs supplied directly can use all 100,000 nodes without
a pin. Before rewriting any rule, the engine checks every pin's rule and
then each rule's last pin against the rule and every dated version: depth
first, then size, in program order. Decimal pins must parse even if a later
pin replaces them. Every refusal leaves the program unchanged.

A size error names the rule or relation and gives the expanded size and limit.
A dated version's error names its owning rule. For example, `exactly_one`
on 33,332 Boolean inputs gives
``the formula of `name` expands to 99,997 nodes; the limit is 99,995; split it into named rules``.
The byte error gives the number of payload bytes and the limit of 6,400,000.
When the counter reaches its largest value, the error says `at least`.

Dense execution uses the last arm of a `match` without a wildcard to
determine the fallback column type. It compiles that arm once for both
uses. When deciding which inlined results to cache, the compiler counts
the fallback as a second use where needed. Enclosing fallbacks skip
reads already handled by inner ones.

A compiled artifact's JSON nests about two levels per level of a sum,
a `max` call or an `and`/`or` chain, and one per level of an `if`, an `elif`
branch or a `match` arm. An artifact can nest about 260 levels deep.
The engine reads JSON nested up to 512 levels
(`compile::MAX_JSON_DEPTH`, four times the formula bound) for compiled
artifacts, stage-3 aggregation artifacts and requests with inline programs.
The lifetime artifact reader uses the same limit for its duplicate-key
check. Neither lifetime request version embeds a program.
The default serde_json limit of 128 levels used to reject artifacts
`compile` had just written, including a sum of 62 terms, an `and` chain
of 61 terms and an `elif` chain of 119 branches. A host that reads or writes an artifact with its own
JSON library needs one that allows the same nesting.
Pydantic doesn't, so the Python client's `compile` and `execute` fall back to
the standard library's `json`. The models' own JSON methods still refuse such
programs.

## The lowered expression vocabulary

Lowering a module produces a program whose expressions are `kind:`-tagged
objects (snake_case). This is the vocabulary downstream consumers — compiled
artifacts, the graph viewer, wasm hosts — actually traverse; the generated
JSON Schemas give exact field shapes.

Scalar kinds: `literal`, `input`, `input_for_year`, `derived`,
`parameter_lookup`, `interval_table`, `add`, `sub`, `mul`, `div`, `max`, `min`, `ceil`,
`floor`, `calendar_years_to_months`, `period_start`, `period_end`,
`date_add_days`, `date_add_months`, `date_add_years`, `days_between`, `only_related`, `single_related`,
`count_related`, `sum_related`, `extreme_related`, `if`, `no_match`,
`over_periods`.

Judgment kinds: `comparison` (with `op` one of `lt`, `lte`, `gt`, `gte`,
`eq`, `ne`), `derived`, `relation_member`, `and`, `or`, `not`,
`exactly_one`.

The wire schemas (execution requests, compiled artifacts) also admit
`input_or_else`, an input read with a fallback value, for hand-built
ProgramSpec programs. No RuleSpec construct lowers to it, and RuleSpec
refuses rule-level defaults.

An `interval_table` node has the `table`'s name, the `input` expression and an
`op`, itself tagged with a `kind`: `band`, `value` (with `column`),
`interpolate` (with `start` and `end`), `lower`, `upper` or `marginal` (with
`column`).

Literal values carry their own `kind`: `bool`, `integer`, `decimal`, `text`,
or `date`. A `decimal` holds text: plain digits, or digits with an exponent
(`-7.6e-13`), which mean the same number written out. That holds in a dataset, a
pin and a lifetime column, and in the `values` of a parameter or an interval
table unless their `dtype` is `Text`. A `formula` may be one such number, unless
its rule is `Text`; a longer formula takes no exponent. A whole number in a
formula must fit in 64 bits, so `formula: 1e19` is refused.

Formula surface and lowered form do not map one-to-one: `match` lowers into
nested `if` comparisons (a match without `_` ends in a `no_match` node carrying
the subject and every pattern, which evaluates to an error), unary minus lowers into `0 - x`, chained `and`/`or`
operators nest as binary pairs while some sugar lowers n-ary, and Boolean
facts lower into `== true` comparisons. Consumers should target this
vocabulary, not the formula text. Dense execution accepts a `no_match` only as
the `else` of an `if`, where the lowering puts it, and refuses a program with
one anywhere else.

Calendar shifts accept negative and zero offsets. For example, adding one
month to 2025-01-31 yields 2025-02-28; adding one year to 2024-02-29 yields
2025-02-28. Shifts outside the supported date range return an evaluation
error. These are date operations, not jurisdictional age or deadline rules:
encode statutory inclusion, exclusion and expiry semantics explicitly.
As with date_add_days, generic dense and explain execution support calendar
shifts; the specialized bulk path reports them as unsupported.

### Reading a declared annual input for a selected year

`input_for_year(income, 2025)` reads the current entity's `income` fact covering
January 1 through December 31, 2025, even when the enclosing query is monthly.
The initial form accepts only an integer year literal from 1 through 9999. Rule
versions must express the source's applicable reference year; the engine does
not infer a jurisdiction's reference-year policy or accept a caller override.

The primitive must have one explicit declaration in the citing module, a
matching entity, `period: Year`, a supported scalar dtype, and no default. A
`Money` input also requires a declared currency unit. Imported declarations
sharing a runtime slot, foreign primitives, derived values and undeclared inputs
are rejected. The compiled `selected_year_inputs` contract retains the input's
canonical identity, runtime slot, entity, dtype, period and unit. Structural IR
validation is not proof of source authorship or source certification.

The lookup changes only the input's period. It preserves the current entity and
the query period used for relation membership, rule versions and other inputs.
A related entity's annual input can be read through a typed derived rule over
that entity. Direct annual reads in relation predicates are not supported.

Missing facts, wrong value types and ambiguous equal-precedence facts fail;
zero and false remain actual values. Decimal values retain their precision and
are not automatically rounded to currency minor units. Existing latest-start
covering-interval precedence applies. The trace records the selected input,
entity, annual interval and value separately from the enclosing query.

Explain executes the lookup. Fast falls back to Explain with the original
historical dataset when execution reaches this expression; an inactive branch
does not force a fallback. Dense and lifetime execution refuse the expression
because those representations do not retain the required historical axis.
Older engines reject the new expression rather than silently treating it as a
current-period input. Hosts must deploy matching compiler/runtime artifacts and
transport historical facts explicitly before using this feature.
