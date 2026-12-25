from __future__ import annotations

import re
from calendar import monthrange
from datetime import date
from typing import Annotated, Any, Literal

from pydantic import (
    AfterValidator,
    BaseModel,
    BeforeValidator,
    ConfigDict,
    Field,
    SerializationInfo,
    SerializerFunctionWrapHandler,
    StrictBool,
    field_validator,
    model_serializer,
    model_validator,
)


ExecutionMode = Literal["explain", "fast"]
RelationBinding = Literal["strict", "lenient"]


class _Exact(BaseModel):
    """Format-3 identity and interface objects, interval tables and their
    overrides have exactly their keys: an unknown key is refused, and so is a
    missing one that has no default, a nullable one included."""

    model_config = ConfigDict(extra="forbid")


class ScalarValue(BaseModel):
    kind: Literal["bool", "integer", "decimal", "text", "date"]
    value: bool | int | str


def _version_date(value: Any) -> Any:
    # Pydantic would read a number as a timestamp and name a version nobody
    # wrote.
    if type(value) is date:
        return value
    if isinstance(value, str) and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", value):
        return value
    raise ValueError("a version's date is a date or its text, YYYY-MM-DD")


# Decimal text as the engine reads it: no space, infinity or NaN. A number with
# an exponent has digits on both sides of any point, and no underscore.
_DECIMAL = re.compile(
    r"[+-]?(?:[0-9][0-9_]*(?:\.[0-9_]*)?|\.[0-9][0-9_]*|[0-9]+(?:\.[0-9]+)?[eE][+-]?[0-9]+)"
)


def _is_date(text: str) -> bool:
    found = re.fullmatch(r"([0-9]{4})-([0-9]{2})-([0-9]{2})", text)
    if found is None:
        return False
    # Not ``date``, which starts at year 1: a cell may hold a date in year 0.
    year, month, day = map(int, found.groups())
    return 1 <= month <= 12 and 1 <= day <= monthrange(year, month)[1]


def _cell(value: Any) -> Any:
    # ``ScalarValue`` alone would convert a value that isn't its kind's, such
    # as 1.0 or "1" for an integer, and change what the row holds.
    if isinstance(value, ScalarValue):
        kind, held = value.kind, value.value
    elif isinstance(value, dict):
        kind, held = value.get("kind"), value.get("value")
    else:
        return value
    good = {
        "bool": type(held) is bool,
        "integer": type(held) is int and -(2**63) <= held < 2**63,
        "decimal": type(held) is int
        or (type(held) is str and _DECIMAL.fullmatch(held) is not None),
        "text": type(held) is str,
        "date": type(held) is str and _is_date(held),
    }
    # A kind that isn't text has no entry, and a list cannot even be looked up:
    # ``ScalarValue`` refuses it.
    if isinstance(kind, str) and not good.get(kind, True):
        raise ValueError(f"{held!r} is not the value of a cell of kind {kind!r}")
    return value


def _unreserved_column(name: str) -> str:
    if name in _RESERVED_COLUMNS:
        raise ValueError(
            f"a column cannot be named {name!r}, because that key is checked as "
            "a citation of the law wherever it stands; rename the column"
        )
    return name


# The engine's list, in src/interval_table.rs.
_RESERVED_COLUMNS = frozenset(
    {
        "corpus_citation_path",
        "corpus_citation_paths",
        "source_sha256",
        "source_verification",
    }
)
# A row and a version are found by these, so a value of another type is
# refused rather than converted into the name of one.
RowKey = Annotated[int, Field(strict=True, ge=-(2**63), le=2**63 - 1)]
VersionDate = Annotated[date, BeforeValidator(_version_date)]
ColumnName = Annotated[str, AfterValidator(_unreserved_column)]
Cell = Annotated[ScalarValue, BeforeValidator(_cell)]


class IntervalRow(_Exact):
    """One row of an interval table. Both bounds are always given, ``None``
    for an open end; an inclusivity left out takes the table's default."""

    key: RowKey
    lower: str | None
    upper: str | None
    lower_inclusive: StrictBool | None = None
    upper_inclusive: StrictBool | None = None
    values: dict[str, Cell] = Field(default_factory=dict)

    @model_serializer(mode="wrap")
    def _write_both_bounds(self, handler: SerializerFunctionWrapHandler):
        # A request is written without its ``None`` values, and the engine
        # refuses a row that does not say what its bounds are.
        return {**handler(self), "lower": self.lower, "upper": self.upper}


class IntervalTableVersion(_Exact):
    effective_from: VersionDate
    effective_to: VersionDate | None = None
    values: list[IntervalRow] = Field(min_length=1)


class IntervalColumn(_Exact):
    # The engine writes the lower-case name of each type and also reads the
    # others.
    dtype: Literal[
        "bool", "Bool", "Boolean", "boolean",
        "integer", "Integer",
        "decimal", "Decimal", "Money", "money", "Rate", "rate",
        "text", "Text",
        "date", "Date",
    ]
    unit: str | None = None


class IntervalRowDefaults(_Exact):
    lower_inclusive: StrictBool = True
    upper_inclusive: StrictBool = False


class IntervalTable(_Exact):
    """One of a program's ``interval_tables``. This checks its shape; the
    engine also checks what its rows must satisfy together."""

    id: str | None = None
    name: str
    input: str
    boundary_dtype: Literal[
        "integer", "Integer",
        "decimal", "Decimal", "Money", "money", "Rate", "rate",
    ]
    rows: IntervalRowDefaults = Field(default_factory=IntervalRowDefaults)
    allow_gaps: StrictBool = False
    columns: dict[ColumnName, IntervalColumn] = Field(default_factory=dict)
    source: str | None = None
    source_url: str | None = None
    corpus_citation_path: str | None = None
    versions: list[IntervalTableVersion] = Field(min_length=1)

    @model_serializer(mode="wrap")
    def _omit_absent_provenance(self, handler: SerializerFunctionWrapHandler):
        # The engine leaves out what a table does not have, and refuses an
        # artifact with a null `corpus_citation_path`.
        return {key: value for key, value in handler(self).items() if value is not None}


class Program(BaseModel):
    model_config = ConfigDict(extra="allow")

    units: list[dict[str, Any]] = Field(default_factory=list)
    relations: list[dict[str, Any]] = Field(default_factory=list)
    parameters: list[dict[str, Any]] = Field(default_factory=list)
    derived: list[dict[str, Any]] = Field(default_factory=list)
    interval_tables: list[IntervalTable] = Field(default_factory=list)

    @model_serializer(mode="wrap")
    def _omit_empty_interval_tables(self, handler: SerializerFunctionWrapHandler):
        # The engine writes the key only for a program that has a table, and
        # refuses it in a format-2 artifact.
        data = handler(self)
        if not self.interval_tables:
            data.pop("interval_tables", None)
        return data


class Interval(BaseModel):
    start: date
    end: date


class Period(BaseModel):
    period_kind: str
    start: date
    end: date
    name: str | None = None


class InputRecord(BaseModel):
    name: str
    entity: str
    entity_id: str
    interval: Interval
    value: ScalarValue


class RelationRecord(BaseModel):
    name: str
    tuple: list[str]
    interval: Interval


class Dataset(BaseModel):
    inputs: list[InputRecord] = Field(default_factory=list)
    relations: list[RelationRecord] = Field(default_factory=list)


class ExecutionQuery(BaseModel):
    entity_id: str
    period: Period
    outputs: list[str]
    # Decision/assessment time: the date the determination is made, as opposed
    # to `period` (valid time — the benefit period the law governs). Reserved
    # for the bitemporal semantics in docs/bitemporal.md. The engine parses and
    # validates it (it must be on or after `period.start`) but it has NO effect
    # on evaluation yet.
    assessment_date: date | None = None


class ExecutionRequest(BaseModel):
    mode: ExecutionMode
    relation_binding: RelationBinding = "strict"
    program: Program
    dataset: Dataset
    queries: list[ExecutionQuery]


class FastPathMetadata(BaseModel):
    strategy: str
    compatible: bool
    # Required, as the engine's artifact loader requires it. With a default,
    # an `exclude_defaults` or `exclude_unset` dump could omit it and write an
    # artifact the engine refuses.
    blockers: list[str]


class CompiledInputCatalogEntry(BaseModel):
    slot: str
    canonical_request_name: str
    request_names: list[str]


class CompiledProgramMetadata(BaseModel):
    evaluation_order: list[str]
    fast_path: FastPathMetadata
    input_catalog: list[CompiledInputCatalogEntry]


class _RequiredNullable(_Exact):
    """Format 3 requires explicit nulls for fields without defaults."""

    @model_serializer(mode="wrap")
    def _keep_required_nulls(self, handler: SerializerFunctionWrapHandler, info: SerializationInfo):
        data = handler(self)
        if info.exclude_none:
            # Respect explicit field selections, including on nested dumps.
            for name, value in self:
                if info.include is not None and name not in info.include:
                    continue
                if info.exclude is not None and name in info.exclude:
                    continue
                if value is None and type(self).model_fields[name].is_required():
                    data[name] = None
        return data


class EngineBuild(_RequiredNullable):
    """The build of the engine that compiled an artifact."""

    commit: str | None
    dirty: bool | None


class SourceClosureModule(_RequiredNullable):
    target: str | None
    sha256: str


class SourceClosure(_RequiredNullable):
    """The RuleSpec module texts an artifact was compiled from."""

    root: str | None
    modules: list[SourceClosureModule]
    digest: str


class SuppliedInstances(_Exact):
    source: Literal["supplied"]


class AliasInstances(_RequiredNullable):
    source: Literal["alias"]
    of: str | None
    via: list[str]


class UnscopedInstances(_Exact):
    source: Literal["unscoped"]


EntityInstances = Annotated[
    SuppliedInstances | AliasInstances | UnscopedInstances,
    Field(discriminator="source"),
]


class InterfaceEntity(_RequiredNullable):
    kind: str
    id_template: str | None
    instances: EntityInstances


class InputElection(_Exact):
    """A choice the law gives ``actor``, an entity kind, under
    ``provision``, a corpus citation path. The engine evaluates the value it
    is given and never defaults one."""

    actor: str
    provision: str


class InterfaceInput(_RequiredNullable):
    name: str
    legal_id: str
    entities: list[str]
    dtype: Literal["bool", "text", "date", "integer", "decimal"] | None
    dtype_basis: Literal["usage", "declared"] | None
    default: ScalarValue | None
    values: list[int] | None
    values_basis: Literal["parameter_index"] | None
    # Null for a fact, which a simulator must not optimize over.
    election: InputElection | None


class RelationReads(_Exact):
    inputs: list[str]
    rules: list[str]
    relations: list[str]


class SuppliedRelation(_Exact):
    kind: Literal["supplied"]


class DerivedRelation(_Exact):
    kind: Literal["derived"]
    rule: str
    source_relation: str
    reads: RelationReads


class RelationPathStep(_Exact):
    relation: str
    from_slot: int
    to_slot: int


class SourcePathRelation(_Exact):
    kind: Literal["source_path"]
    rule: str
    source_path: list[RelationPathStep]
    reads: RelationReads


RelationProvenance = Annotated[
    SuppliedRelation | DerivedRelation | SourcePathRelation,
    Field(discriminator="kind"),
]


class InterfaceRelation(_RequiredNullable):
    name: str
    arity: int
    slot_entities: list[str] | None
    lookup_slots: list[int]
    accepts_supplied_tuples: bool
    provenance: RelationProvenance


class InterfaceIntervalColumn(_RequiredNullable):
    dtype: Literal["bool", "integer", "decimal", "text", "date"]
    unit: str | None


class InterfaceIntervalTable(_RequiredNullable):
    """An interval table the program declares. Its rows are at
    ``program.interval_tables``."""

    name: str
    id: str | None
    boundary_dtype: Literal["integer", "decimal"]
    columns: dict[ColumnName, InterfaceIntervalColumn]


class ProgramInterface(_Exact):
    """``program.interface``: the entity roster, input slots, relations and
    interval tables the engine derived from the program. Execution never
    reads it."""

    entities: list[InterfaceEntity]
    inputs: list[InterfaceInput]
    relations: list[InterfaceRelation]
    # Omitted, never empty, when the program has none.
    interval_tables: list[InterfaceIntervalTable] = Field(default_factory=list)

    @model_serializer(mode="wrap")
    def _omit_empty_interval_tables(self, handler: SerializerFunctionWrapHandler):
        # The engine refuses an artifact whose interface is written any other
        # way than it writes it.
        data = handler(self)
        if not self.interval_tables:
            data.pop("interval_tables", None)
        return data


class CompiledProgramBody(Program):
    interface: ProgramInterface


class CompiledProgram(BaseModel):
    """A format-3 compiled artifact, as ``compile`` writes it. Its top-level
    keys are a closed set, as the engine's loader requires."""

    model_config = ConfigDict(extra="forbid")

    artifact_format_version: Literal[3]
    engine_version: str
    engine_build: EngineBuild
    # Omitted, never null, for a program compiled without RuleSpec source.
    source_closure: SourceClosure | None = None
    program: CompiledProgramBody
    metadata: CompiledProgramMetadata

    @field_validator("source_closure", mode="before")
    @classmethod
    def _source_closure_is_omitted_not_null(cls, value: Any) -> Any:
        if value is None:
            raise ValueError("source_closure is omitted when there is none, never null")
        return value

    @model_serializer(mode="wrap")
    def _omit_absent_source_closure(self, handler: SerializerFunctionWrapHandler):
        # Every dump omits an absent closure, so a loaded artifact saves as
        # one the engine and this model accept. No return annotation: one
        # would replace the model's serialization schema with a bare object.
        data = handler(self)
        if self.source_closure is None:
            data.pop("source_closure", None)
        return data


class LegacyCompiledProgramMetadataV2(BaseModel):
    """``metadata`` of a format-2 artifact. Not a subclass of
    ``CompiledProgramMetadata``: format 3 requires the catalog, and a
    subclass instance would pass into ``CompiledProgram`` unvalidated."""

    evaluation_order: list[str]
    fast_path: FastPathMetadata
    # Omitted, never null, by engines that predate the catalog. The engine's
    # format-2 loader fills an absent catalog from the program but checks a
    # present one, `[]` included, against it, so absence must survive a dump.
    input_catalog: list[CompiledInputCatalogEntry] | None = None

    @field_validator("input_catalog", mode="before")
    @classmethod
    def _input_catalog_is_omitted_not_null(cls, value: Any) -> Any:
        if value is None:
            raise ValueError("input_catalog is omitted when there is none, never null")
        return value

    @model_serializer(mode="wrap")
    def _omit_absent_input_catalog(self, handler: SerializerFunctionWrapHandler):
        # As for `CompiledProgram.source_closure`: every dump omits an absent
        # catalog, so a loaded artifact saves as one the engine loads.
        data = handler(self)
        if self.input_catalog is None:
            data.pop("input_catalog", None)
        return data


class LegacyCompiledProgramV2(BaseModel):
    """A format-2 compiled artifact. The engine runs one only on request,
    through its format-2 compatibility loader (``accept_artifact_format=2``)."""

    artifact_format_version: Literal[2]
    engine_version: str | None = None
    program: Program
    metadata: LegacyCompiledProgramMetadataV2


class SetIntervalBound(_Exact):
    """Give one end of one row a bound, as decimal text. ``effective_from``
    names the version and may be left out when the table has one."""

    kind: Literal["set_bound"] = "set_bound"
    table: str
    effective_from: VersionDate | None = None
    key: RowKey
    end: Literal["lower", "upper"]
    value: str
    inclusive: StrictBool | None = None


class SetIntervalValue(_Exact):
    """Change one cell. ``effective_from`` is as for ``SetIntervalBound``."""

    kind: Literal["set_value"] = "set_value"
    table: str
    effective_from: VersionDate | None = None
    key: RowKey
    column: str
    value: Cell


class ReplaceIntervalTable(_Exact):
    """Replace every version of a table, keeping its columns and defaults."""

    kind: Literal["replace_table"] = "replace_table"
    table: str
    versions: list[IntervalTableVersion] = Field(min_length=1)


IntervalTableOverride = Annotated[
    SetIntervalBound | SetIntervalValue | ReplaceIntervalTable,
    Field(discriminator="kind"),
]
"""One change a reform makes to an interval table, named by public id or
name. A list applies in order and the engine checks the result, as it does a
module's tables; a change that names something absent is an error."""


class CompiledExecutionRequest(BaseModel):
    mode: ExecutionMode
    relation_binding: RelationBinding = "strict"
    dataset: Dataset
    queries: list[ExecutionQuery]
    interval_table_overrides: list[IntervalTableOverride] = Field(default_factory=list)


class ScalarOutput(BaseModel):
    kind: Literal["scalar"]
    name: str
    id: str | None = None
    dtype: str
    unit: str | None = None
    value: ScalarValue


class JudgmentOutput(BaseModel):
    kind: Literal["judgment"]
    name: str
    id: str | None = None
    unit: str | None = None
    outcome: Literal["holds", "not_holds", "undetermined"]


OutputValue = Annotated[ScalarOutput | JudgmentOutput, Field(discriminator="kind")]


class IntervalTableOp(BaseModel):
    """What a formula asked of a table. ``value`` and ``marginal`` name one
    column, and ``interpolate`` names two in ``start`` and ``end``."""

    kind: Literal["band", "value", "interpolate", "lower", "upper", "marginal"]
    column: str | None = None
    start: str | None = None
    end: str | None = None


class TraceIntervalTableRead(BaseModel):
    """One interval table operation and the rows it used: the row that covers the
    exact value looked up and, for ``marginal``, every row below it first.
    ``input`` is that value written as a decimal."""

    table: str
    name: str
    id: str | None = None
    op: IntervalTableOp
    input: str
    key: int
    rows: list[IntervalRow]
    value: ScalarValue
    effective_from: date
    effective_to: date | None = None
    source: str | None = None
    source_url: str | None = None


class TraceAdmissionRule(BaseModel):
    rule: str
    entity_id: str
    source: str | None = None
    source_url: str | None = None
    corpus_citation_path: str | None = None


class TraceRelationMember(BaseModel):
    relation: str
    anchor_id: str
    member_id: str
    rules: list[TraceAdmissionRule]


class _TraceNode(BaseModel):
    """What the two kinds of trace node share."""

    relation_members: list[TraceRelationMember] = Field(default_factory=list)

    @model_serializer(mode="wrap")
    def _omit_empty_reads(self, handler: SerializerFunctionWrapHandler):
        data = handler(self)
        if not data.get("relation_members"):
            data.pop("relation_members", None)
        if not data.get("interval_table_reads"):
            data.pop("interval_table_reads", None)
        return data


class ScalarTraceNode(_TraceNode):
    kind: Literal["scalar"]
    name: str
    id: str | None = None
    dtype: str
    unit: str | None = None
    value: ScalarValue
    source: str | None = None
    source_url: str | None = None
    interval_table_reads: list[TraceIntervalTableRead] = Field(default_factory=list)
    dependencies: list[str] = Field(default_factory=list)


class JudgmentTraceNode(_TraceNode):
    kind: Literal["judgment"]
    name: str
    id: str | None = None
    unit: str | None = None
    outcome: Literal["holds", "not_holds", "undetermined"]
    source: str | None = None
    source_url: str | None = None
    interval_table_reads: list[TraceIntervalTableRead] = Field(default_factory=list)
    dependencies: list[str] = Field(default_factory=list)


DerivedTraceNode = Annotated[
    ScalarTraceNode | JudgmentTraceNode, Field(discriminator="kind")
]


class MissingFact(BaseModel):
    """The first fact an evaluation reached that no record gives.

    Exactly one of ``input`` and ``relation`` is set.
    """

    input: str | None = None
    relation: str | None = None
    entity_id: str
    start: date
    end: date

    @model_validator(mode="after")
    def _is_an_input_or_a_relation(self) -> MissingFact:
        if (self.input is None) == (self.relation is None):
            raise ValueError("exactly one of input and relation must be set")
        return self


class QueryResult(BaseModel):
    entity_id: str
    period: Period
    # Echo of the query's `assessment_date` (see docs/bitemporal.md).
    assessment_date: date | None = None
    outputs: dict[str, OutputValue]
    trace: dict[str, DerivedTraceNode] = Field(default_factory=dict)
    # Rule values at other entity instances: rule key -> entity id -> node.
    # Explain mode only; the engine omits it when empty.
    instance_trace: dict[str, dict[str, DerivedTraceNode]] = Field(default_factory=dict)
    # Members a member output cannot be decided for: rule key -> entity id ->
    # the fact it lacks. A judgment is in `instance_trace` too, undetermined.
    undetermined_instances: dict[str, dict[str, MissingFact]] = Field(default_factory=dict)


class ExecutionMetadata(BaseModel):
    requested_mode: ExecutionMode
    actual_mode: ExecutionMode
    relation_binding: RelationBinding | None = None
    fallback_reason: str | None = None
    # Empty reads and their reachable namesakes with matching records.
    empty_relation_matches: dict[str, list[str]] = Field(default_factory=dict)
    # No reachable formula reads these relations in any version or branch.
    unread_relations: list[str] = Field(default_factory=list)


class ExecutionResponse(BaseModel):
    metadata: ExecutionMetadata
    results: list[QueryResult]
