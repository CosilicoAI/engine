# Axiom Rules Engine

Rust runtime and Python bindings for executing Axiom RuleSpec.

New to the format? [docs/rulespec-format.md](docs/rulespec-format.md) is the
expression-grammar reference (rule records, the formula language, operators
and functions, the lowered vocabulary); [docs/rulespec.md](docs/rulespec.md)
covers operational semantics (versioning, rounding, provenance).

`axiom-rules-engine` is engine infrastructure only. Production policy content belongs
in exact country checkouts such as `rulespec-us`, with direct jurisdiction directories
such as `us/` and `us-co/`; the file path supplies the legal ID. This repo keeps
RuleSpec YAML only as test fixtures under `tests/fixtures/`.

## What is implemented

- typed scalar and judgment outputs
- temporal periods and intervals
- relation facts over time
- RuleSpec import resolution across jurisdiction repos
- durable repo-backed output IDs, e.g.
  `us:statutes/7/2017/a#snap_regular_month_allotment`
- `explain` execution with traces
- `fast` execution: one columnar pass over a batch that returns exactly what
  `explain` returns, falling back to `explain` for constructs it does not
  implement — see [`docs/execution-semantics.md`](docs/execution-semantics.md)
- opt-in currency output rounding per rule (`rounding: half_up|half_even|floor|ceil`),
  applied identically across the explain, fast, and dense paths — see
  [`docs/rulespec.md`](docs/rulespec.md#currency-rounding)
- format-3 compiled artifacts with a checked entity/input/relation interface,
  build identity and RuleSpec source-closure hashes
- Python request/response models and subprocess wrapper

Direct `ProgramSpec` YAML is an internal engine IR. Rule authors should use
RuleSpec in jurisdiction repos.

## RuleSpec

RuleSpec files must declare exact `format: rulespec/v1`. The removed `schema:`
discriminator and YAML with a top-level `rules:` key but no exact format are
rejected.

Rule names are public concept fragments. Use
[`docs/concept-naming.md`](docs/concept-naming.md) when adding or reviewing
RuleSpec names.

Canonical imports use jurisdiction repo paths:

```yaml
format: rulespec/v1
imports:
  - us:policies/usda/snap/fy-2026-cola/maximum-allotments
  - us-co:regulations/10-ccr-2506-1/4.207.3
rules: []
```

For repo-backed RuleSpec files, public execution requests must use durable
legal IDs for queried outputs and dataset input/relation names. Bare local names
remain local formula symbols only.

Dataset inputs must name slots in the compiled input catalog. Derived rules
and parameters are rejected as dataset inputs. Use request `pins` to override
a scalar derived rule; see [dataset binding and pins](docs/rulespec.md).

## Commands

To install and verify a published executable, see [Install a released binary](docs/install.md).

### Released v0.1.1 binary

Release v0.1.1 uses a different CLI contract from current `main`. Its `compile`
command accepts `--program` and `--output` only and resolves canonical
cross-repo imports without a root flag:

```bash
axiom-rules-engine compile \
  --program rulespec-uk/uk-coventry/policies/coventry/council-tax-reduction.yaml \
  --output ctr.json
axiom-rules-engine run-compiled --artifact ctr.json < household.json
```

The v0.1.1 binary does not provide `compile-composed`.

### CLI built from current main

Commands invoked through `cargo run` use the current `main` contract.
Compile a RuleSpec file:

```bash
cargo run -- compile \
  --program /path/to/rulespec-us/us/policies/usda/snap/fy-2026-cola/maximum-allotments.yaml \
  --rulespec-root /path/to/rulespec-us \
  --output /tmp/snap.compiled.json
```

`--rulespec-root` is required and repeatable. Each value must be an absolute,
real, unaliased checkout named exactly `rulespec-<two-letter-country>`. The
engine never discovers roots from environment variables, cwd, ancestors, or
sibling checkouts.
Configured checkouts must remain trusted and quiescent for the compile. The
path validator provides deterministic authority selection, not a sandbox
against concurrent filesystem replacement or hard-link mutation.

Compile an ephemeral RuleSpec composition emitted by `axiom-compose`:

```bash
cargo run -- compile-composed \
  --program /tmp/snap-composition.yaml \
  --rulespec-root /path/to/rulespec-us \
  --output /tmp/snap.compiled.json
```

`compile-composed` requires exact `format: rulespec/v1` and
`module.kind: composition`, keeps the composition's synthesized root rules
originless, and permits only canonical imports resolved through the explicit
roots. Imported compositions are recursively merged on this surface and keep
their canonical rule origins and source citations; the ordinary atomic loader
continues to reject them. Atomic entry files, declarative ProgramSpecs,
relative dependencies, and composition entry files inside a RuleSpec checkout
are rejected.

Every compiled artifact publishes `metadata.input_catalog`. Each entry records
the internal runtime `slot`, one deterministic `canonical_request_name`, and all
accepted `request_names`. An originless synthesized owner makes the bare slot
canonical; otherwise the lexicographically first exact
`<module>#input.<slot>` owner is canonical. All listed names feed the same slot.
Invented module prefixes and `<target>#<slot>` aliases are rejected. Artifact
loading recomputes the catalog, evaluation order, and fast-path metadata as a
derived-metadata consistency check against the embedded program.

Format 3 also publishes `program.interface`: the entity roster, input slots
with conservative type/default/domain information and elections, and
relation descriptors. Loading re-derives this block and requires equality.
`engine_build` records the compiling commit and dirty flag;
`source_closure` hashes every RuleSpec module text read, including imports.
These fields describe the producer and program. Source authenticity remains
in the signed-corpus-release and supervisor chain. See the
[artifact format reference](docs/artifact-format.md) for the complete contract.

`metadata.fast_path` is advisory: it lists the compiling engine's static view
of which rules contain a construct bulk fast mode declines, and execution never
reads it (fast mode decides per request and reports any fallback in
`metadata.fallback_reason`). Because it describes an engine as well as a
program, the format-2 compatibility loader also accepts the value an earlier
engine computed under a retired rule set, keeps it byte for byte, and reports
a `stale_fast_path_metadata` diagnostic; recompiling refreshes it. The default
format-3 loader requires metadata equal to this engine's current analysis.

Run a compiled artifact:

```bash
cargo run -- run-compiled --artifact /tmp/snap.compiled.json < request.json
```

The default loader reads format 3 only. To run a stored format-2 artifact
through the compatibility loader, opt in explicitly:

```bash
cargo run -- run-compiled --artifact old-format-2.json --accept-artifact-format 2 < request.json
```

The CLI emits a notice on stderr and preserves the artifact's format-2
content. Recompile its RuleSpec source to produce format 3.

Before downloading or running an artifact, ask the binary what it can load.
`artifact_format_version` is matched **exactly** at load and moves
independently of the package version, so semver alone cannot answer the
question:

```bash
axiom-rules-engine capabilities
```

For a build whose commit is unknown, the response has this shape:

```json
{
  "artifact_format_version": 3,
  "capabilities": ["relation_entity_typing", "related_min_max_only", "artifact_interface", "relation_roles", "lifetime_calculation"],
  "engine_version": "0.3.0",
  "engine_build": { "commit": null, "dirty": null },
  "legacy_artifact_formats": [2]
}
```

Compare that number against the publisher's
`programs[].compat.requires_engine.artifact_format_version` in the artifact
manifest. A mismatch is refused by the default loader. A format listed in
`legacy_artifact_formats` loads only through its explicit compatibility path.
Its `capabilities` list names contracts beyond the format version: an engine
listing `relation_entity_typing` refuses a format-2 artifact that executes a
relation with no declared slot kinds (`axiom-rules-engine migrate artifact`
types one; see [docs/rulespec.md](docs/rulespec.md#migrating-compiled-artifacts)).
An engine listing `related_min_max_only` supports artifacts that take
`min`, `max` or `only` over related entities, through the appropriate format
loader; an engine without it refuses those expression variants on load (see
[docs/rulespec.md](docs/rulespec.md#minimum-maximum-and-exactly-one-over-related-entities)).
An engine listing `relation_roles` supports predicate terms and qualified
reads, parameters in predicates, relation atoms, term comparisons, bounded
`exists` and path sources. Explain and fast evaluate these constructs; dense
refuses a reachable qualified read, atom, term comparison, `exists` or path
source by name and names #218. Parameter reads in predicates also compile in
dense. See the [relation-role design](docs/relation-roles.md) and
[execution semantics](docs/execution-semantics.md).
An engine listing `lifetime_calculation` reads the
`calendar_years_to_months` expression node, accepts a `sum_top_n_over_periods`
count that itself reduces over periods, and runs `run-lifetime` with
`lifetime-request/v1` and `/v2` (law fixed at a calculation period). An engine
without it refuses an artifact carrying the node on load. See the
[lifetime CLI](docs/lifetime-cli.md).

`request.json` must key atomic inputs by one of the exact owners published in
`metadata.input_catalog`. Synthesized composition inputs use the catalog's bare
name. Queried atomic outputs and relations still use their legal RuleSpec IDs.
Relation tuples list entity ids in the relation's declared slot order
(`program.relations[].slot_entities`; here `[Person, Household]`):

```json
{
  "mode": "explain",
  "dataset": {
    "inputs": [
      {
        "name": "us:statutes/7/2017/a#input.household_size",
        "entity": "Household",
        "entity_id": "household:1",
        "interval": { "start": "2026-01-01", "end": "2026-02-01" },
        "value": { "kind": "integer", "value": 1 }
      },
      {
        "name": "us:statutes/7/2014/e/6/A#input.snap_net_income",
        "entity": "Household",
        "entity_id": "household:1",
        "interval": { "start": "2026-01-01", "end": "2026-02-01" },
        "value": { "kind": "decimal", "value": "100" }
      }
    ],
    "relations": [
      {
        "name": "us:statutes/7/2012/j#relation.member_of_household",
        "tuple": ["person:1", "household:1"],
        "interval": { "start": "2026-01-01", "end": "2026-02-01" }
      }
    ]
  },
  "queries": [
    {
      "entity_id": "household:1",
      "period": {
        "period_kind": "month",
        "start": "2026-01-01",
        "end": "2026-02-01"
      },
      "outputs": ["us:statutes/7/2017/a#snap_regular_month_allotment"]
    }
  ]
}
```

Search and validate public concept IDs discovered from jurisdiction RuleSpec
repos:

```bash
axiom concepts search "adjusted gross income" --root /path/to/rulespec-us --json
axiom concepts show us:statutes/26/1401#self_employment_tax --root /path/to/rulespec-us --json
axiom concepts validate us:statutes/26/62#adjusted_gross_income --root /path/to/rulespec-us --json
axiom concepts list --namespace us:statutes/26 --root /path/to/rulespec-us --json
```

The concept index is static and repo-backed. It includes module IDs, rule output
IDs, data-relation IDs, source-relation IDs, and inferred `#input.*` leaves from
RuleSpec formulas. A name that a formula reads from an imported module's
rules is not listed as an input, unless it is also the `indexed_by` label of one
of the module's own parameters. A root-level `programs/` folder is allowed and not indexed. This lets the Axiom app, validators, and encoding tools
validate source-to-legal-concept alignment without importing the runtime.

## JSON schemas

The `schemas/` directory holds the authoritative JSON Schemas (draft-07) for the
formats the engine exchanges:

- `rulespec-module.v1.schema.json` — the RuleSpec module/authoring format
  (`format: rulespec/v1`).
- `rulespec-test.v1.schema.json` — the companion `*.test.yaml` case format.
- `compiled-artifact.v3.schema.json` — the current `CompiledProgramArtifact`
  contract, including `program.interface`, producer identities and executable
  version `effective_to` bounds.
- `compiled-artifact.v2.schema.json` — the frozen archived v2 contract,
  accepted only through the format-2 compatibility loader.
- `compiled-artifact.v1.schema.json` — the immutable archived v1 contract.
  Current engines reject v1 artifacts rather than guessing at missing temporal
  semantics.
- `*.stage3.schema.json` — four explicitly experimental schemas for the
  unit-derivation aggregation plan, compiled aggregation artifact, request, and
  result. They are generated only when the `unit-derivation` feature is on too.

These are the single source of truth for consumers that would otherwise
re-implement the shape by hand. Current schemas mirror the engine's serde
**deserialization** acceptance: a document that deserializes validates, and
vice versa, with the loader-specific shape restrictions documented in
[schema alignment](docs/schema-alignment.md). Archived schemas describe stored
data. Validation does not establish interface or metadata agreement with a
program, a source-closure digest's correctness, or semantic validity
(unknown rule `kind`, top-level `relations:`, missing `effective_from`).

Schema generation lives behind the non-default `schema` feature, so pure-runtime
consumers do not compile `schemars`. Regenerate the checked-in files with:

```bash
cargo run --features "schema unit-derivation" -- emit-schemas --out schemas
```

Without `unit-derivation`, `emit-schemas` leaves the four stage-3 files
untouched. A golden-file test fails if the checked-in schemas drift from the
types: `cargo test --features schema` checks the others, and
`cargo test --features "schema unit-derivation"` checks all of them.
`schema_conformance` validates every module and companion test under the
explicit `AXIOM_RULESPEC_US_ROOT` checkout and self-skips when none is
configured.

## Python package

The Python wrapper lives under `python/axiom_rules_engine/`. It exposes
`Program`, `Dataset`, `AxiomRulesEngine`, atomic and composed dense execution
bindings, and concept discovery helpers. It shells out to the compiled
`axiom-rules-engine` binary for reference and compiled-artifact flows.
`CompiledProgram` models format 3, with `ProgramInterface`, `EngineBuild`
and `SourceClosure` models; `LegacyCompiledProgramV2` models format 2.
Pass `accept_artifact_format=2` to the client or dense artifact loader to
opt in to the legacy path.

Releases carry the dense extension as CPython 3.13 and 3.14 wheels for Linux
x86_64, and the wrapper as a pure-Python wheel, each with a checksum and a
build-provenance attestation. See
[Install the Python wheels from a release](docs/install.md#install-the-python-wheels-from-a-release).
The extension, the wrapper and the engine carry one version, and a version
cut bumps `Cargo.toml`, `python-ext/Cargo.toml` (with `python-ext/Cargo.lock`)
and `python/pyproject.toml` together; `python/tests/test_package_versions.py`
fails when they differ. At run time, `axiom_rules_engine_dense.__version__`,
`ENGINE_VERSION` and `engine_build()` report the extension's version, the
linked engine's version and the commit it was built from.

### Build on Linux and use the CI binaries

From a checkout with the current stable Rust toolchain and
[uv](https://docs.astral.sh/uv/), these commands build the dense extension as
a CPython 3.14 wheel and install it with the wrapper. The package supports
Python 3.13 and 3.14; for a 3.13 wheel, create the environment with
`--python 3.13`. CI's `PyO3 extension wheel (Linux, 3.13)` and
`(Linux, 3.14)` jobs build and install the wheels the same way.
The commands create `.venv`, so run them in a checkout that has none yet:

```bash
uv venv --python 3.14 .venv
uv pip install --python .venv/bin/python maturin==1.14.1
.venv/bin/maturin build --release --locked --manifest-path python-ext/Cargo.toml \
  --interpreter .venv/bin/python --out dist
uv pip install --python .venv/bin/python ./python dist/axiom_rules_engine_dense-*.whl
```

Every push to `main` and every pull request into it uploads both wheels and
the release `axiom-rules-engine` binary as workflow artifacts, named
`axiom-rules-engine-dense-wheel-cp313-linux-x86_64-<sha>`,
`axiom-rules-engine-dense-wheel-cp314-linux-x86_64-<sha>` and
`axiom-rules-engine-cli-linux-x86_64-<sha>` after the commit the run built.
On a pull request that commit is GitHub's merge commit, not the branch head.
A commit has an artifact only if the job that builds it passed, and GitHub
deletes artifacts after the repository's retention period of 90 days. CI
builds both on Ubuntu 24.04: the wheel is tagged `manylinux_2_34_x86_64`, and
the binary also needs x86_64 and glibc 2.34 or later.

Take the CLI from the commit you built the extension from. Loading a format-3
artifact re-derives its metadata and interface and refuses one that differs,
so a CLI from another commit can write artifacts this extension won't load.
In a checkout of a `main` commit, download that commit's CLI artifact from its
workflow run's page, then:

```bash
sha=$(git rev-parse HEAD)
unzip "axiom-rules-engine-cli-linux-x86_64-$sha.zip" -d engine-bin
chmod +x engine-bin/axiom-rules-engine
engine-bin/axiom-rules-engine capabilities
```

`unzip` keeps the binary's executable bit, and `chmod` restores it if another
extractor drops it. `capabilities` reports the commit the binary was built
from as `engine_build.commit`. Once a commit's artifacts have expired, build
its CLI with `cargo build --release --locked` and use
`target/release/axiom-rules-engine` instead.

The wrapper's default binary paths assume a checkout
(`target/debug/axiom-rules-engine`), so pass the binary as `binary_path`:

```python
from axiom_rules_engine import AxiomRulesEngine, CompiledDenseProgram

engine = AxiomRulesEngine(binary_path="engine-bin/axiom-rules-engine")
engine.compile(
    program_path="/path/to/rulespec-us/us/policies/example.yaml",
    rulespec_roots=("/path/to/rulespec-us",),
    output_path="example.compiled.json",
)
program = CompiledDenseProgram.from_artifact_file(
    "example.compiled.json", entity="Person"
)
```

`load_program` and `load_composed_program` take the same `binary_path`
argument. A bare name such as `"engine"` is looked up on `PATH`. For a file in
the working directory, pass the string `"./engine"`, because
`Path("./engine")` drops the `./`.

## Tests

```bash
cargo test
cargo test --features schema
cargo test --features "schema unit-derivation"
python -m pytest -q python/tests
```

The Rust tests cover parsing, lowering, execution, dense compilation, traces,
and RuleSpec import/ID behavior using fixtures under `tests/fixtures/rulespec/`.
The `--features schema` run adds the JSON Schema golden-file, fidelity, and
`rulespec-us` conformance tests. The `unit-derivation` run adds the
experimental unit-derivation suite in `src/unit_derivation`, the stage-3
schemas, and `tests/unit_aggregation_cli.rs`. That test compares CLI output
with `tests/fixtures/unit_derivation/nz_income_explorer_result.json` byte for
byte. The fixture's `plan_digest` and `trace_root` commit to the whole compiled
source artifact, including `engine_version`, `engine_build`, source closure
and the seeded unit table, so recompiling with a different producer or a new
seeded currency changes them. Stored stage-3 artifacts remain loadable across
rebuilds: each embedded artifact passes its own loader, and regenerated
phase-two content is compared by `program` and `metadata`. When the test
reports that only those digests moved and the cause is intended, regenerate the fixture and
review the diff:

```bash
AXIOM_UPDATE_UNIT_AGGREGATION_FIXTURE=1 cargo test --features "schema unit-derivation" --test unit_aggregation_cli
```

See [exactly-one related Boolean projection](docs/only-related.md) for `only_related`.
