# Execution semantics

The engine has three evaluators for the same compiled program:

- **explain** (`src/engine.rs`): a recursive interpreter that evaluates one
  (entity, period, output) at a time and records a trace;
- **fast** (`src/bulk.rs`): a columnar evaluator over every query row of a
  request, used when `ExecutionRequest.mode` is `fast`;
- **dense** (`src/dense.rs`): a columnar evaluator over caller-supplied typed
  columns, reached through the Rust `DenseCompiledProgram` API and the PyO3
  extension.

This document fixes what each of them must compute. Explain is the reference.
Fast and dense are optimisations of it; a divergence is a bug in the optimised
path unless this document names it as a representation limit.

## Reference semantics

Each query names an entity id, a period and a list of outputs. Explain
processes queries and their outputs in request order.

- **A parameter output reads key 0** in the version covering the period's
  start. Query an indexed parameter through a derived rule that supplies its
  key. Program conversion requires a version and at least one value in each
  version. Without `indexed_by`, each version must contain exactly key 0
  (`parameter_key_shape`). A parameter's name and public id must each be
  distinct from every derived rule's name and public id
  (`parameter_derived_collision`).
- **An interval table operation reads one row.** It evaluates its input as a
  number, takes the table version covering the period's start, as a parameter
  lookup does, and then the row that covers the exact value. Compilation has
  checked that no two rows cover one value. A value no row covers fails
  naming the table and the value, and a period no version covers fails as it
  does for a parameter. `band` yields an integer, `value` its column's dtype
  (a whole number in a decimal column is a decimal), `lower` and `upper` the
  type of the table's bounds, and `interpolate` and `marginal` decimals.
  `interpolate` returns the row's own values at its ends and
  `start + (end - start) * (x - lower) / (upper - lower)` between them. A row
  of one value has one end, and gives its `start`.
  `marginal` adds the lower rows' full slices, lowest first, and then the
  covering row's rate times `x - lower`. Either can give an
  [exact fraction](#exact-fractions): `interpolate` divides, and `marginal` keeps
  one it is given. The trace lists each operation once for each exact value it
  looked up, with the row it used, and for `marginal` the rows below it, under
  `interval_table_reads`. It writes the value as a decimal. A table cannot be
  queried as an output.
  Dense `f64` mode compares the value and the bounds as `f64`, so an amount
  within rounding of a bound can land on either side of it, as for every
  comparison there. When two different bounds of a version become one `f64`,
  that mode cannot say which of their rows a value is in. The first operation
  that uses the version then fails, whatever the value is, and names the
  table, the version and the two bounds. Decimal arithmetic reads the version.
- **Member outputs are evaluated per instance.** When input records give the
  query id a single kind and a requested rule belongs to another entity kind,
  Explain tries each id of the rule's kind in the whole dataset, not only those
  related to the query id. Entity-free rules are exempt.
  - An input record gives its id its `entity`, and a tuple gives an id the kind
    its relation declares for the slot. A relation that declares no kinds
    identifies nobody. An id used for two kinds is a member of each.
  - The record or tuple must overlap the query period: a person who moves in on
    January 15 is tried for January. In a period that ends on the day of the
    month it starts on, such as `2026-01-01..2026-02-01`, or a benefit week that
    ends seven days after it starts, the end belongs to the next period, and so
    does the end of each record. A record that starts and ends on one day holds
    that day either way. One that ends before it starts holds no day: it is not
    refused, and no lookup finds it. A record of an input that a rule reads with
    `input_for_year` counts in every period. An id with no record that counts is
    in neither list. A count or a sum still reads only tuples that cover the
    whole period, so a unit's size for January leaves out the person of
    January 15.
  - Two kinds with one id share its inputs. If only TaxUnit `p2` supplies
    `pay = 999`, a Person rule reading `pay` at `p2` also sees 999. Use distinct
    ids for instances that need separate values. `input_for_year` is stricter:
    the record it picks must be labelled with the kind the input declares.
  - Answers go in `instance_trace` under the rule's public key and member id.
    When an evaluation reaches an input the dataset does not give, or needs
    exactly one related entity and no record gives it a tuple at the slot the
    rule reads from, `undetermined_instances` names the member and that input or
    relation, and a judgment's node says `undetermined`. The evaluation stops
    there, so a later condition that would settle a judgment is not looked at.
    Other errors fail the request, such as a filter that leaves the rule nobody.
  - What happens at the query id depends on who answers:
    1. A member answers. The rule is not evaluated at the query id, and
       `outputs` has no value for it.
    2. Nobody answers, and somebody lacks a related entity. The request fails
       and names the relation and the id.
    3. Nobody answers for want of an input, or there is nobody. Explain
       evaluates the rule at the query id as an ordinary output. If that
       succeeds, the missing facts stand beside its value.
  - An id with no record in the period is tried only when no member answers, and
    only if it has no other kind. If it answers, neither 2 nor 3 applies:
    `outputs` has no value, and the rule's entry in `instance_trace` doesn't show
    that id. If it fails for anything but a missing input, 2 applies with its
    error.
- **Each Explain result matches the query run alone.** Queries share a cache.
  The roots of `trace` are the completed rules at the query id reached by
  this query's evaluations. This includes a household rule a member reads,
  even if the member later lacks a fact. The trace follows those roots'
  recorded dependencies across ids. Each such node at another id also
  appears in `instance_trace`, alongside the member answers. A member answer
  alone does not add its entire dependency tree to either map. A query for
  parameters only has empty traces.
- **Conditionals are lazy.** `if c then a else b` evaluates `c` first. When `c`
  holds, only `a` is evaluated; when `c` does not hold or is undetermined, only
  `b` is evaluated. `match` lowers to nested `if` and inherits this. A
  `match` without `_` ends its chain in `no_match`, which fails the row with
  the subject's value when no arm covers it; a row whose conditions never
  reach the `match` never reaches that error.
- **Boolean operators short-circuit.** `and(x1, ..., xn)` evaluates its items
  left to right and stops at the first `not_holds`; it is `undetermined` if an
  evaluated item was undetermined and none failed, else `holds`. `or` stops at
  the first `holds` and is symmetric. `exactly_one` stops at the second item
  that holds, which makes it `not_holds`; otherwise it is `undetermined` if an
  item was, else it holds when one item held.
- **Every other node evaluates all of its operands, left to right,** with one
  exception: division evaluates its divisor first, fails on a zero divisor, and
  only then evaluates the dividend.
- **Aggregations are lazy per related entity.** `count`, `sum`, `min`/`max`
  and `only` over a relation visit the distinct related entity ids in sorted
  order. For each one, a derived relation's membership predicate is evaluated
  first, then the `where` clause, then (for `sum`, `min` and `max`) the
  member's value. A stage is evaluated only for entities that passed the
  previous one, and the first failing member fails the aggregation. `only`
  evaluates the `where` clause for every member and then reads the value of
  the one member it selected, so it reads no value when it selected none or
  several.
- **`min`, `max` and `only` over a relation never default.** `min`/`max`
  compare numbers numerically and dates chronologically; a Boolean or text
  member value is a type error, as is a date among numbers. With no selected
  member they fail with `EmptyRelatedAggregate`. `only` fails with
  `MissingRelation` when no member is selected and `AmbiguousRelation`
  (with the count) when several are, as `only_related` does. Each error names the relation, the
  entity and the period. `if len(r) > 0: min(r.f) else: ...` and
  `if len(r) == 1: only(r.f) else: ...` are total, because conditionals are
  lazy.
- **Derived rules are values.** A rule referenced from a formula is evaluated
  when evaluation reaches the reference, and not otherwise, for the entity the
  reference is evaluated for: in a rule body, the entity that rule is being
  evaluated for; in an aggregation's `where` clause or value, each
  related entity, whatever entity the referenced rule declares (a `Household`
  rule in a `where` clause over household members is evaluated for each
  member); and inside a derived relation's own predicate, the current entity
  when the rule's declared entity is the relation's current slot entity, and
  the related entity otherwise. A read through a term of that predicate
  overrides this choice: `anchor.rule` is evaluated for the current entity and
  `candidate.rule` for the related one, and `anchor.input` and
  `candidate.input` read the input of that entity where a bare input reads
  the related one's. The referenced rule's body is then evaluated for that
  entity, with no relation context. Its declared output rounding
  applies before any dependent reads the value, including when dense inlines
  the rule into an aggregation or predicate.
- **Predicates resolve parameters as rule bodies do.** Table parameters,
  scalar parameters and entity-free rules with literal values read the
  module's parameter values. A bare Boolean parameter can act as a judgment;
  a non-Boolean parameter used as a judgment fails when reached. A
  `parameter` record with an entity or a computed formula lowers to a rule;
  predicates read it with the routing and qualified-read kind checks of
  other rules. Parameters have no entity id, so the compiler refuses a
  qualified parameter read (`relation_role_entity_mismatch`); read it
  unqualified instead.
- **A value keeps the kind its expression computes.** A rule's declared
  `dtype` is reported beside its value but never converts it: `count` yields
  an integer even in a rule declared `decimal`, and `sum`, arithmetic,
  `max`/`min` (scalar or over numbers of related entities) and `ceil`/`floor`
  yield decimals even in a rule declared `integer`. `min`/`max` over dates
  yield a date, and `only` yields its member's value with its own kind. An
  `if` yields the kind of the branch each row takes. Output rounding applies
  to decimal values only. Equal decimals that differ in scale (`2.5` and
  `2.50`) or in the sign of zero are one value; a response writes every
  decimal normalized, and `min`/`max` over related entities keep the larger
  scale, then the non-negative zero, so no evaluator's member order shows in
  the value it computes.
- **`relation_member` needs a derived relation.** It tests whether the current
  and related entity of the derived relation whose predicate is being
  evaluated appear together, in the slots it names, in the named relation.
  That predicate is the only place that supplies them. Anywhere else, including an aggregation's `where` clause
  and a rule the predicate references, `relation_member` is a type error of
  the evaluation that reaches it. The same holds for a read through a term,
  which compilation and relation typing already refuse outside a predicate
  (`relation_role_outside_scope`); an evaluator that meets one fails the
  evaluation that reaches it.
- **Relation atoms fix slot order.** `R(t1, ..., tn)` in a derived relation's
  predicate tests its term ids in `R`'s declared slots. A data atom requires
  one supplied tuple matching every id whose interval contains the period.
  A binary derived atom resolves members for the term in its current slot
  and tests the term in its related slot. Computing another anchor's members
  can add substantial work in nested predicates
  ([relation-roles.md](relation-roles.md) §5; #211). `t1 == t2` and `t1 != t2`
  compare ids of the same kind and always determine a result. Compilation
  refuses these constructs outside the predicate's scope, including
  aggregation `where` clauses (`relation_role_outside_scope`).
- **Supplied derived tuples depend on the program's constructs.** Programs
  using qualified reads, relation atoms, term comparisons, `exists` or path
  sources refuse tuples
  supplied under any derived relation's name
  (`supplied_tuples_for_derived_relation`), and their members resolver ignores
  those tuples even through `Engine::new`. Programs using none retain the
  union of supplied tuples and filtered source members; a parameter read in a
  predicate, which raw `ProgramSpec` could always express, is not one of these
  constructs. An atom, `exists` or path source also refuses lenient request binding
  (`lenient_binding_with_relation_roles`).
- **`exists` evaluates a bounded disjunction.** In a derived relation's
  predicate, `exists(R(anchor, p), body)` binds `p` to each distinct domain id
  in sorted order. A data generator takes ids from tuples matching every
  other argument and containing the whole period; it reads the tuple index
  at the lowest-numbered bound slot, or all that relation's tuples for a
  unary generator with no bound slot. A derived generator resolves members
  for its current-slot term and can bind only its related slot. The body
  holds for some id or the quantifier does not hold, including for an empty
  domain. Evaluation stops at the first body that holds; a failure propagates
  in domain order as from `or`. `not exists(G, not body)` expresses "for all"
  and holds over an empty domain. Variables nest lexically and carry their
  generator slot's kind. Unqualified reads retain anchor/candidate routing;
  a variable is read through its term explicitly. Rules and aggregation
  clauses or values have no variable bindings
  (`relation_role_outside_scope`).
- **Path sources join before testing membership.** Starting with the anchor
  id, each binary step replaces the current ids with those reached from its
  `from_slot` to its `to_slot`. A data step includes only tuples whose
  interval contains the whole period. A derived step resolves forward
  members for each current id. Each frontier is distinct and sorted; only
  the final frontier becomes candidates, so intermediate ids are dropped.
  The outer predicate then runs once per candidate in sorted order, as for
  a single source. An empty frontier gives no members. A failure at any
  reached id fails the anchor's members, even for candidates that id does
  not reach. Kind checks require
  the first step to start at the anchor's kind, every junction to match, and
  the final step to end at the candidate's kind
  (`tests/relation_paths_surface.rs`, `tests/relation_paths.rs`).
- **An error fails the (query, output) it occurs in.** Division by zero, a
  missing input, a missing parameter cell, a non-integral parameter key, a
  value no interval table row covers and a type error are all errors of the
  evaluation that reaches them. Nothing that evaluation does not reach can
  fail it.
- **Once a request passes validation and dataset binding, it fails if and
  only if any of its (query, output) evaluations fails,** and the reported
  error is the first failure in query order, then output order. Validation
  (the program's dependency graph, assessment dates, input spells) and strict
  relation binding can refuse a request before any evaluation runs.

The consequence callers rely on: a guard such as

```yaml
formula: |
  if household_size == 0: 0
  else: income / household_size
```

is total. So are `household_size > 0 and income / household_size < limit`, an
input that is read only on one branch, and a derived rule that is referenced
only from a branch no row selects.

### Exact fractions

A `Decimal` holds 28 significant digits, so `2 / 3` is not one. When a quotient
is not a decimal, explain, fast and decimal dense keep it as a fraction: the
exact ratio of two integers. They share one number type (`src/number.rs`), so
everything below holds in all three. `f64` dense stays inexact.

- **A fraction stays exact.** Arithmetic on one is exact, and so is what a rule,
  a `sum`, `min`, `max` or `only` over related entities, or a lifetime reduction
  hands on. `(2 / 3) * 300` is 200, whether `2 / 3` is written there or is its
  own rule.
- **The exact value decides.** Comparisons, `min` and `max`, `floor` and `ceil`,
  declared rounding, the zero-divisor check, table keys, the row of an interval
  table, and the counts of `sum_top_n_over_periods` and
  `calendar_years_to_months` all read it. No comparison has a tolerance.
- **Only division makes a fraction,** the one inside an interval table's
  `interpolate` included. Two values that decimals hold add, subtract
  and multiply as those decimals, however they were computed: a result that
  needs more than 28 digits is rounded, and the rounded value is the exact one
  from then on. A program that does not divide computes in decimals throughout.
- **Declared rounding keeps the declared places.** A fraction is rounded from its
  exact value to the places the rule's currency has. If the rounded value needs
  more digits than a decimal holds, zeros at its end aside, the row fails with
  `ArithmeticOverflow` and is never rounded to fewer places. For cents that
  can happen from about 7.9 * 10^26 on. A decimal is rounded from the digits it
  has, and always fits.
- **A value is written as a decimal** in a response, a trace and a dense column.
  The written value keeps the digits it had before there were fractions, those
  the same operations give when each quotient is rounded to a decimal: `2 / 3` is
  `0.6666666666666666666666666667` and `(2 / 3) * 100` is
  `66.66666666666666666666666667`. There are three exceptions:
  - A value that a decimal holds is written as itself, so the product above is
    `200`.
  - Subtraction, or scaling up a very small quotient, can leave those digits far
    from the value. When they are more than one part in 10^18 away (or 10^-18, for
    a value below one), the decimal nearest the value is written.
    `((1 / 3) * 3 - 1) * 10000000000000000000000000000.0 + 1 / 7` is one seventh
    and is written as `0.1428571428571428571428571429`; its rounded quotients
    give a value near `-0.857`.
  - A comparison, a branch, a `min`, a `max`, a ranking, `floor`, `ceil`, declared
    rounding, a table key, the row of an interval table and a count are decided on
    the exact value. Where that gives another result than the rounded quotients
    did, the digits written are those that follow from the new result.
    `ceil((2 / 3) * 300) / 7` is 200 sevenths, where the rounded quotients gave
    201.
- **A written value read back is a decimal.** Inputs, parameter values, the bounds
  and cells of interval tables, literals and pins are decimals. Passing a written
  fraction back as an input, or pinning a rule to one, gives the 28 digits and not
  the fraction.
- **Size is bounded.** A result beyond the decimal range (about 7.9 * 10^28)
  fails with `ArithmeticOverflow`, as it does for decimals. A result whose
  denominator, in lowest terms, is longer than 4,096 bits is rounded to the
  nearest decimal, and evaluation continues from that decimal. A sum gets there after a little over two hundred terms
  whose divisors share nothing and have six digits, and `1 / 3` at its twelfth
  squaring. Each evaluator applies a formula's operations in the order the
  formula gives, so all of them round at the same step. Lifetime reductions,
  which only dense has, add their periods in time order, or from the largest
  value down for `sum_top_n_over_periods`.
- **A sum over related entities does not depend on their order** once the value
  of one of them is a fraction. Explain and fast meet related entities in the
  order of their ids, dense in the order of its batch, and the law gives them
  no order. So the exact total, whether it is rounded and whether it overflows
  follow from the values alone, and so does every decision on the total:
  - The total is the exact sum of the values. Nothing is rounded or refused on
    the way, and only a total beyond the decimal range is an
    `ArithmeticOverflow`.
  - The size bound applies to the least common multiple of the values'
    denominators, in lowest terms. When that is longer than 4,096 bits, each
    value is rounded to the nearest decimal, and the total is the exact sum of
    those decimals, rounded once in the same way.
  - A total that no decimal holds is written like any other value: with the
    digits that adding the rounded values one at a time gives, unless those are
    too far from the total or out of range. The last digits can depend on the
    order, as they could before, within one part in 10^18 of the total (or
    10^-18, for a total below one). They decide nothing.
  - A related entity whose `where` clause or value fails still ends the sum with
    its error, the first one in the evaluator's order. If the values before it
    are all decimals and their sum has left the range, the overflow comes first.
    Explain and fast now read the values after such an overflow too, since a
    fraction among them could bring the total back into the range.

  When a decimal holds every value, the sum is what it was: the decimals are
  added one at a time in the evaluator's order. That order can show in the last
  digit of a total that needs more than 28 digits, and in whether a sum leaves
  the decimal range on the way.

### Relation predicate compilation

Terms carry their relation slot's kind; a bound variable carries its
generator slot's kind. Compilation checks a qualified rule read against that
kind and checks each atom argument against its declared relation slot.
Input reads remain untyped. A term can appear in a qualified read, relation
atom or equality/inequality comparison, but the compiler refuses a term used
as a value (`relation_term_used_as_value`) and a bound variable used outside
its `exists` body (`relation_variable_out_of_scope`). A new variable
cannot hide a visible rule, parameter or relation, or rebind an enclosing
variable (`relation_variable_name_conflict`).

RuleSpec checks declaration names across the import-merged module closure
before lowering any formula. It refuses a parameter, rule or relation named
`anchor`, `candidate`, `period_start`, `period_end` or a formula keyword
(`reserved_declaration_name`), and a name declared as two of a parameter,
rule and relation (`declaration_name_clash`). A `parameter` record counts as
the kind it lowers to. Outside predicates, undeclared `anchor` and
`candidate` retain their ordinary input reads. A bare `period_start` or
`period_end` reads the built-in date in scalar position and refuses in
judgment position.

These contracts cover parameter predicates in
`tests/relation_roles.rs`, declaration and import clashes in
`tests/declaration_names.rs`, atom kinds in `tests/relation_atoms.rs`, and
variable scope and names in `tests/relation_exists_lowering.rs`.

### Guarded household fixture

The synthetic 7 CFR 273.1 fixture computes the people within two symmetric
ties of the applicant. When no co-resident has an exception flag and no tie
leaves that set, the set is the exact household. Otherwise it reads supplied
`snap_household_unit` ids and includes co-residents with the applicant's id;
a missing id fails naming that input. This never silently returns a wrong
household when every supplied fact is true, under section 8's three
preconditions: one full-period residence record for each co-resident, evaluated
or not, complete pair facts and correct supplied ids wherever read. The guard depends on the applicant,
so in a chain a–b–c–d, b's household needs no ids while a's does. The test
`applicants_a_and_b_on_a_three_tie_chain` in `tests/snap_household.rs` checks
both cases; `exception_for_older_roommate` checks the exception branch.
The separate `snap_participating_member` relation filters (b)(7) ineligible
members from composition without changing `snap_household_member`.

### Pins

A rule pin (`CompiledExecutionRequest.pins`) rewrites the pinned rule to
`if 0 == 0 then <literal> else <original formula>`. Under the reference
semantics the original formula is never evaluated, so a pinned rule never needs
the inputs its original formula reads. This holds in every mode. A rule pinned
more than once takes its last pin and is rewritten once, however many pins name
it. The rewrite makes the rule's expression one level deeper, or three levels
deep if it was shallower than two (see
[nesting depth and size](rulespec-format.md#nesting-depth-and-size)).

For reads through terms, explain records evaluated dependencies at the term's
id. A skipped rule read through `anchor` or `candidate` is also recorded at
that id. A skipped read through an enclosing `exists` variable is recorded
at its bound id when that enclosing quantifier is being evaluated. A wholly
skipped `exists` does not enumerate its domain: it records the body's
anchor/candidate dependencies once and omits reads through its own variable,
which has no bound id. Inside a running outer quantifier, a skipped nested
`exists` still records reads through the outer variable. When an evaluated
`exists` stops early, it records the body's skipped dependencies for each
remaining domain id with that variable bound to that id. An evaluated
`exists` with an empty domain evaluates no body and records no body
dependencies. Thus expansion as a disjunction preserves values and failures,
while the wholly skipped and empty
domain cases have distinct trace rules.

## Fast mode contract

When fast answers a request, it returns the same outputs as explain. Both
trace maps are empty and `metadata` reports `actual_mode: fast`. This covers every
output value, including its kind: a rule whose selected branch yields an
integer returns `{"kind": "integer"}` in both modes, even when another row's
branch yields a decimal. It also covers every error: fast fails exactly when
explain fails, with the error explain reports.

Member outputs send the whole request to explain. Fast also declines
requests with different periods, parameter or unknown outputs, or a live
construct such as date arithmetic that it cannot evaluate. A fallback runs
explain and records the reason in `metadata.fallback_reason`. A
fallback is never an error, and a construct that only a dead branch contains
never forces one. Fast never reports an evaluation error of its own: when a
live row fails, fast hands the request to explain, which reports its first
error, so a failing request's error is explain's by construction.

A compiled artifact's `metadata.fast_path` is a static, advisory scan of the
constructs fast declines or cannot answer (period bounds, date arithmetic,
over-periods reductions), listed per rule. Execution never reads it, so it
cannot change a result. It scans every branch, so a listed construct that only
dead branches reach still runs on the fast path. It does not look inside
relation aggregations (`count`, `sum`, `min`/`max`, `only`), which fast
evaluates row by row on the explain interpreter; one that yields a date sends
the request to explain. Date values are not listed either (date literals,
date inputs, and date-valued parameters and interval table columns), although
fast declines them when a live row reaches them.

## Dense contract

A dense batch is a set of rows, each standing for one entity, with typed input
columns and positional relation batches. For every row and every requested
output, the dense column holds the value explain would return for a query of
that row, and a dense call fails exactly when explain would fail for some row.
When several rows fail, the error is the first failing row's, then the first
failing output's in the requested order.

Each compile-time refusal below applies to the rules a compile reaches.
`DenseCompiledProgram::from_program` and `from_artifact` compile every rule
of the root entity, so one the compiler declines refuses the program, even
a rule that arrives only through imports and that no requested output
reaches. `from_program_for_outputs` and `from_artifact_for_outputs` (the
Python loaders' `outputs=`) compile only the requested outputs and the rules
they reach (#266). The dense compiler never sees a rule outside that
closure, so none of its refusals concerns one; relation entity typing, and
the RuleSpec compile the Python loaders run first, still judge every rule. A
rule inside the closure compiles as the whole root compiles it, so it
refuses with the same error. Wherever the whole root compiles, the two
programs give the same values and errors for every output both hold, given
a batch the whole-root program binds. The closure's program reads only the
root columns and relations its own rules read, so its batch needs no others.
The Python extension infers a batch's row count from the program's own root
columns and relations, so a closure batch can need an explicit `row_count`
where the whole root's did not.

Four representation limits apply. They are properties of typed columns and
positional relation batches, not of evaluation order. A column's dtype never
depends on which rows are live: dense still types a branch no row selects, and
a parameter lookup's dtype is that of the selected table, not of the keys a
batch happens to look up.

1. **One dtype per column.** An integer and a decimal (or `f64`) branch combine
   into the executor's numeric dtype, so dense returns `1` as a decimal where
   explain returns the integer `1`; values are equal. If the live rows of one
   `if` select branches whose dtypes cannot combine (for example, text on some
   rows and a number on others), dense rejects the batch with
   `dense if() branches must have the same dtype`. A branch that no row selects
   never constrains the dtype.
2. **`f64` mode is inexact.** `execute_f64` and `execute_lifetime_f64` trade
   exactness for throughput; they are not for published amounts. They keep no
   [fractions](#exact-fractions), so a comparison at a threshold can go the
   other way.
3. **Absent columns are missing for every row.** A root or related input
   column the caller does not supply is a missing input on every row. It is an
   error only if a live row reads it, exactly as a missing input record is in
   explain.
4. **Relation batches carry base relations only.** A derived relation is its
   base relation's batch filtered by its predicate, and related rows carry no
   entity ids. Tuples a dataset supplies under a derived relation's own name,
   which explain adds to the filtered ones, have no place in a batch. Inside a
   derived relation's predicate, dense accepts a `relation_member` only when
   it tests the relation's source, or a source further up its chain, with the
   slots the chain reads it with: such a test holds for every filtered tuple.
   The dense compiler rejects a predicate with any other membership test. A
   `relation_member` in an aggregation's `where` clause, in any rule such a
   clause or an aggregated value reads, or in a related entity's rule that a
   predicate reads, fails the rows that reach it, as in explain. One in a
   rule dense evaluates on the root row (a root entity's rule outside related
   expressions, or a current entity's rule that a predicate reads) makes the
   dense compiler reject the program, even where explain would never reach
   it.

Dense reduces `min`/`max` over each row's related rows, walking them as it
walks a `sum`, and gathers the one related row an `only` selects; both report
explain's errors for the rows that reach them. Because dense rows carry no
entity ids, `EmptyRelatedAggregate` names the root entity kind where explain
names the entity id, as a missing root input does, and `MissingRelation` and
`AmbiguousRelation` name the row index, as `only_related` does. Each names
the relation as the formula does, a derived relation included, although its
batch is its base relation's. An aggregation nested inside a
related expression (a related rule that itself aggregates) makes the dense
compiler reject the program, whichever aggregate it is.

A derived relation's path source or predicate using a qualified read
(`anchor.name`, `candidate.name`), relation atom, term comparison or `exists`
makes the dense compiler
reject any root entity whose rules reach that relation with
`DenseCompileError::Unsupported`, naming the construct and #218; a root that
reaches no such relation compiles. Explain and fast evaluate it. Parameter
reads in a predicate compile in dense as in a rule body.

Dense evaluates the rules a `where` clause, an aggregated value or a related rule's
body reads on the related rows, for the related entity as explain does. Only a
derived relation's own predicate reads a rule of the relation's current slot
entity on the root row. In that predicate, a rule of an entity that is neither
slot entity of a relation that declares them (other than an entity-free
`Scalar` rule) makes the dense compiler reject the program; explain evaluates
it for the related entity.

A dense call can also fail where explain would not, for want of memory.
Dense holds a column per node for every row, so it sizes each buffer by the
batch's root row count or a relation's related count. Binding refuses a count
nothing confirms, and execution reserves every such buffer fallibly. (A row
that holds a [fraction](#exact-fractions) also allocates that fraction, about
100 bytes, and a sum with a fraction in it holds one root row's values while it
adds them. Neither is reserved ahead.) When the
allocator refuses one, the call fails with a `TypeMismatch` naming the count,
whichever rows reach it. On a host that overcommits memory, a large but
possible count can pass its reservation and still exhaust memory as the buffer
is filled. Only a refused request becomes an error. A text column shares
each value among its rows rather than copying it per row, and an error that
quotes a column's value builds its message only when the call reports it,
fallibly. Three errors do: a `match` with no arm for its subject
(`NoMatchingArm`), a lifetime input that varies across periods
(`LifetimePeriodVaryingInput`), and a `sum_top_n` whose `n` varies across
periods (`OverPeriodsTopNPeriodVarying`).

A rule before its commencement date fails the rows that reach it, as the
explain path reports `MissingDerivedFormulaVersion` for that rule; a rule no
live row reaches cannot fail the batch. This also applies to a derived value
or judgment inlined into a related aggregate or a derived relation's filter.
Dense supports a single unbounded formula version for those dependencies;
multiple versions or an `effective_to` bound make compilation fail with
`DenseCompileError::Unsupported`. For `min`, `max` and `only`, a refusal of
the value the aggregate reads or of its `where` clause names the function and
the relation. A refusal from the relation itself, such as a derived relation's
filter, names only the construct that cannot be compiled: every reader of the
relation shares that filter, so its refusal reads the same whichever reader
reaches it first. Relation batches are positional, so
when several related rows of one entity fail, dense reports the first in batch
order where explain reports the first in sorted id order.

Lifetime execution (`execute_lifetime*`) has no explain counterpart. It follows
the same laziness: a reduction, a period-invariant input check and a top-N
count see only the rows that reach them, and a row stops at its first failing
period. Inside a reduction, each reached rule's commencement is checked against
that reduction period's start. The `n` argument of `sum_top_n_over_periods` is
also evaluated and checked in every period before its invariance check, unless
`n` itself reduces over periods (a per-person count of qualifying periods, for
example). Such an `n` has no per-period value, so it is evaluated once in the
lifetime context with caches of its own: values inside its reductions keep each
period, a bare input outside them must be period-invariant as for any lifetime
value, and a parameter lookup outside them is made in every period and must
agree, failing the row with `OverPeriodsTopNPeriodVarying` otherwise. An
interval table operation outside them is made in every period and must agree
in the same way. In the
lifetime context, requested outputs and derived rules referenced outside a
reduction are checked against the reference period's start: the chronologically
last supplied period. A row that reaches a
rule before its commencement fails with `MissingDerivedFormulaVersion`, naming
the rule and the applicable period start, just as per-period dense and explain
do for that period. Untaken branches do not fail. Lifetime uses the same dense
compiler as per-period execution: derived rules with an `effective_to` bound or
multiple formula versions are refused with `DenseCompileError::Unsupported`.

A calculation lifetime plan (`dense::CalculationLifetimePlan`, behind the
`lifetime-request/v2` CLI request) fixes law at one calculation period
instead. Every rule and parameter it reaches uses the version in force at the
calculation period's start, whatever its version count, and commencement is
checked against that date. Inputs, `period_start` and `period_end` keep each
observation's period. The plan refuses compiled relation contexts, Float input
columns and observations that do not end before the calculation starts; see
[the lifetime CLI](lifetime-cli.md).

Both lifetime wire versions compile only the requested outputs and the rules
and parameters they reach. Dense refuses an unsupported rule or a relation
context only inside that closure; artifact admission and relation entity typing
still check the whole program. The v2 response's `selected_versions` lists only
the derived rules and parameters those outputs reach. The public Rust
`CalculationLifetimePlan::from_artifact` still compiles every rule of the entity
and its dependencies, including rules the execution's output list leaves out.

When a request has several defects, the API may now report an output error or a
different reached compile refusal first, and it still checks batch rows and cells
after it compiles. A request with a single defect, an unsupported construct its
outputs reach, still gets the same refusal and message. See the
[lifetime CLI contract](lifetime-cli.md) for the full validation order and the
input-admission rule, including the interface's relation-predicate scopes and the
separate `Scalar` scope.

In an output that reduces over periods, a relation aggregation outside
the reduction has no period to read and fails with `LifetimeAmbiguousLeaf`,
which names it.

The dense compiler also declines one shape by depth. An aggregation inlines
the rules its `where` clause and value read, and a current-entity rule
read there inlines the same way, so the compiled expression nests as deep as
the chain of rules it inlines. Past `dense::MAX_INLINE_DEPTH` (512) levels the
compiler returns `DenseCompileError::Unsupported` and the generic API
evaluates the program. The bound depends on the program alone. It is a
compile-time decline, like the other unsupported shapes, not an evaluation
error. Inlined levels do not defer, so the bound, not the deferral
threshold, caps the stack they use: a chain of rules at the bound compiles
and evaluates on a 1 MiB thread in a release build but not on 512 KiB, and a
debug build needs far more.

## Deep programs

A program's rules can reference each other in arbitrarily long chains, and
every mode answers them. Explain, fast and dense evaluate a rule by recursing
into the rules its formula references, and the dense compiler compiles one the
same way. Each counts its nesting levels. At a reference to a rule it has not
evaluated yet, once that count reaches a threshold, it does not recurse.
Instead it returns to a driver loop and names the rule. The driver evaluates
that rule from level zero, then retries the evaluation it interrupted, which
now finds the rule cached. A long chain of rules therefore runs in segments,
each on a stack no deeper than the threshold plus one rule's own expression
nesting, whatever the chain's length: a 20,000-rule chain answers on a 1 MiB
thread in every mode (`src/depth.rs`). Fast's relation aggregations, which
run on the explain engine fast embeds, and dense's lifetime reductions, which
drive each period's executor, nest one bounded drive inside another and can
use twice that. Expressions dense inlines and derived-relation resolution
have separate bounds (see above and below).

Typing and binding a chain of derived relations is linear in its length and
never recurses once per link. A derived relation that declares no slot kinds
has its source's, so RuleSpec lowering (`relation_direction`), typing
(`relation_typing::check_program`, which compile, artifact load and
`execute_request` run) and dataset binding each resolve every relation's kinds
once per program, through one walker (`relation_typing::follow_chains`). A
chain is followed only until it meets a relation already resolved. Filters of
filters resolve the same way, and the used relations whose derivations typing
checks form a worklist. A 50,000-link chain types and binds well within a
second on a 2 MiB thread (`tests/relation_typing_chains.rs`), where looking
each relation's kinds up down its own chain overflowed the stack.

Deferral changes no result for an acyclic program, which every checked program
is. Evaluating a rule for an entity and period is deterministic, so a retry
reaches the same references in the same order. Every value, value kind, error
and explain trace is what uninterrupted recursion would produce. Only work
changes: a retry walks again, over cached values, what the interrupted
evaluation did before the deferral. The threshold is 128 levels in release
builds, so an evaluation that never nests that deep never retries, and 8 in
debug builds, whose frames are about thirty times larger; deferring early also
exercises deferral throughout the debug test suite.

Derived-relation resolution has its own native nesting limit
(`src/engine.rs`, `RELATION_NESTING_LIMIT`; #211). A predicate can ask for the
members of another derived relation. Once resolution reaches the limit, an
unresolved request stops the current resolution and names the members it
needs. The driver resolves those members, caches the result and its trace
records, then retries the stopped resolution. That retry reads completed work
from the caches and resumes its predicate at the candidate that stopped it.
A loop walks source chains, so their length does not consume this native
nesting budget. The limit is 32 in release builds and 8 in debug
builds, whose larger frames need an earlier stop: a counted-predicate chain
needed 2048 KiB at depth 32, but 576 KiB at depth 8 on aarch64-apple-darwin
(rustc 1.94.1, measured to 16 KiB). This limit is independent of the
rule-deferral threshold, and compiled artifact bytes do not depend on it.

For every acyclic program, a relation nesting limit of at least one preserves
the values, errors and explain traces of unlimited native resolution. The
`engine::relation_resolution_tests` property tests
`suspended_resolution_matches_native_resolution` and
`iterative_resolution_matches_recursive_semantics_on_small_dags` compare
limited resolution with native resolution and an independent recursive
oracle. `tests/relation_chains.rs` checks a long counted-predicate chain in
`a_chain_through_count_related_predicates_is_linear_not_exponential`, and
`count_related_chain_stays_within_a_bounded_stack` pins its native stack budget.
`tests/relation_atoms.rs` checks values, traces and rule-deferral depths across
a long atom chain in
`long_atom_dependency_chains_preserve_values_traces_and_suspend_depths`.

An `exists` keeps its sorted domain, the next id to evaluate and the outcome
accumulated so far across a suspension. Its progress key includes the node's
address, the anchor id, the candidate id, every enclosing variable's id in
order from innermost to outermost, the period, the parent rule evaluation and
the enclosing member resolution that owns its trace effects. This separates, for example,
`required_combination(p, candidate)` resolved for several values of `p` in
one parent rule evaluation. A retry resumes the interrupted body at the same
domain id; bodies before it retain their completed work.

A path's members resolution saves the step index, sorted current frontier,
the next id in that frontier, ids reached so far and captured trace effects.
A derived step can stop while resolving an intermediate id's members. The
retry reuses completed lookups, resumes that id, and advances to the next
step only after the frontier is complete. Once candidates are generated,
the ordinary members predicate loop saves its own progress. Both relation
nesting limits and rule deferral preserve results and traces
(`engine::relation_resolution_tests::suspended_resolution_matches_native_resolution`).

What a retry walks again is bounded by the program, not the data. Explain
records the progress of every loop over data that a deferral can interrupt:
a `count` or `sum` over related entities, an `exists` domain, and the resolution
of a relation's members, which generates a path's candidates and tests a derived
relation's predicate on each candidate. The
retry of the same rule evaluation resumes an interrupted loop at the member
that deferred, and reuses a loop that had finished, so a household whose
members each defer is not walked again for every member. A relation's own
tuples are read once, when its members are resolved. Fast evaluates each
row's relation aggregation as a drive of its own on the explain engine, so
the same holds within that row; when fast itself retries a column, it
evaluates the row's aggregation again, once per retry. Dense inlines the
rules an aggregation reads, so their members never defer. The rest is the
rules still open on the interrupted path and the operands they had evaluated.
So work grows linearly with a chain's length, and a rule with `k` operands
that each defer walks its earlier operands `k` times.
`tests/deferral_transparency.rs` measures work in nodes visited, counting
each expression level, each member a `count` or `sum` walks and each tuple
read, which does not depend on the machine: a 20,000-rule chain costs four
times a 5,000-rule one in every mode, and 1,000 members that each defer, or
a derived relation whose predicate defers for each of 256 members, cost 1.6
times what recursion costs (each bounded there at three times, whatever the
member count).

Rule deferral happens only at rule references, so one rule's own expression
nesting is still recursed through. The parser limits a formula to
`rulespec::MAX_FORMULA_DEPTH` (128) levels, the release threshold. The
engine checks the resulting program against `spec::MAX_EXPRESSION_DEPTH`
(131), allowing for lowering and a pin. Each rule expression, dated version
and derived relation predicate may expand to at most 100,000 nodes and
6,400,000 payload bytes. RuleSpec reserves five nodes for a pin and counts
relation reads at their resolved ids before replacing any names. See the
[format reference](rulespec-format.md#nesting-depth-and-size) for how copies
and literal values count. These checks apply to `ProgramSpec`. A hand-built
`Program` bypasses them. Inlined dense expressions have no rule
references, which is why dense bounds them (see above). Dense computes a rule
it has never computed even when no row reaches it (to fix the rule's dtype),
so it defers that computation too: a deep chain behind an untaken branch, or
in an empty batch, runs in segments like any other.

A rule that is deferred while an evaluation it transitively started still
waits for it depends on itself. The drivers report that as
`EvalError::DependencyCycle` (or the dense compiler's cyclic-dependency error)
instead of deferring forever. Compiled artifacts and `execute_request` refuse
cyclic programs before evaluating, so only a hand-built `Program` can reach it.
Which rule of the cycle the error names can depend on the threshold.

## How the columnar evaluators implement this

Fast and dense evaluate one expression node for many rows at once, so they
carry the reference control flow as data:

- **Active-row masks.** Every node is evaluated under a mask of the rows whose
  reference evaluation reaches it. An `if` splits its mask by the condition;
  `and`/`or` shrink the mask as rows are decided; an aggregation masks its
  related rows by the previous stage. A node under an empty mask does no
  per-row work and cannot fail.
- **Per-row errors.** An error on a live row is recorded against that row
  instead of aborting the batch, and the row leaves the mask for the rest of
  the enclosing expression, exactly as the reference evaluation of that row
  stops. Dense then reports the first recorded error in row order, then output
  order; fast hands any request with a recorded error to explain.
- **Incremental derived caches.** A derived rule's column is computed for the
  rows that have asked for it so far and extended when a later reference asks
  for more rows. A rule reached only through dead branches is never computed
  for those rows, and its errors never surface.
- **Shared inlined bodies.** Dense inlines a rule wherever an aggregation's
  value, a `where` clause or a derived relation's predicate reads it, along
  with the rules it reads. Each inlined rule's body is compiled once for each
  place it is evaluated: root rows, or one relation's related rows. A body
  read more than once is cached per row like a derived rule's column, so a
  rule graph with shared dependencies compiles and evaluates in time linear
  in its size. The body is the formula the inlined copy had; the rule's
  commencement check and rounding still apply at each read. A shared read is
  held to `MAX_INLINE_DEPTH` as if the body were compiled again there.
- **Relation aggregations** in fast run row by row on the explain
  interpreter itself, so related-id resolution, derived-relation filtering and
  `where` laziness match by construction. Dense masks related rows by stage:
  derived-relation filters, then the `where` clause, then the summed value,
  and evaluates the rules each stage reads on the related rows, except the
  current-entity rules a derived relation's own predicate reads, which it
  evaluates on the root row and projects to its related rows.
- **Fallback applies to the whole request.** Fast checks periods and output
  kinds before evaluation. During evaluation, an unsupported construct or
  error triggers fallback only when a live row reaches it.

`tests/evaluation_depth.rs` checks deep programs in every mode, including
chains around explicit thresholds, a 20,000-rule chain on a 1 MiB thread, and
the requests that reproduced #206.
`tests/execution_mode_parity.rs` checks this contract differentially: it
generates programs with dead branches, zero divisors, missing inputs, mixed
integer/decimal branches, pins and relations, runs them through explain, fast
and dense, and shrinks any disagreement to a minimal counterexample. It also
checks that a batch equals its concatenated single-query runs and that
permuting the queries permutes the results, and that every response, trace
and error is identical with deferral at every rule reference and with none.
`src/api/trace_tests.rs` compares member queries with a fresh engine's
entity-wide trace and checks the complete results in both query orders.
`tests/exact_fractions.rs` checks random programs that divide against an exact
rational evaluator of its own, and random programs that do not against plain
decimal arithmetic, in explain, fast and dense.
`tests/lazy_branches.rs` holds
named cases for the `rulespec-us` idioms that failed before masking.
