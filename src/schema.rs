//! Authoritative JSON Schemas for the serialized RuleSpec surface.
//!
//! Current schemas are published for each format the engine and its consumers
//! exchange, with superseded compiled-artifact schemas retained as archives:
//!
//! - `rulespec-module.v1` — the RuleSpec module/authoring format
//!   (`format: rulespec/v1`): the document [`crate::rulespec::RulesDocument`]
//!   deserializes, including module metadata, source verification, encoding
//!   provenance, validation records, rule kinds, and effective-dated
//!   versions.
//! - `rulespec-test.v1` — the companion `*.test.yaml` format: the case list
//!   the jurisdiction-repo and `axiom-encode` harnesses run against a module.
//! - `compiled-artifact.v3` — [`crate::compile::CompiledProgramArtifact`], the
//!   current compiled program (embedding the `ProgramSpec` IR and its
//!   `program.interface` block) that ships to consumers. `compiled-artifact.v2`
//!   and `compiled-artifact.v1` remain published unchanged so stored artifacts
//!   have a stable historical schema. This engine runs a format-2 artifact
//!   only through its format-2 compatibility loader, and does not execute v1.
//! - `execution-request.v1`, `compiled-execution-request.v1`, and
//!   `execution-response.v1` describe the served JSON boundary, including
//!   strict-by-default relation binding and its response metadata echo.
//! - With both `schema` and `unit-derivation` enabled, four explicitly
//!   experimental stage-3 schemas cover the aggregation authoring plan,
//!   compiled artifact, Knowledge-valued request, and Knowledge-valued result.
//!
//! Fidelity is the whole point: a file that serde deserializes MUST validate
//! against its schema, and a file that validates MUST deserialize. That goal
//! forces two authoring strategies:
//!
//! - The current **artifact** schema is derived from the Rust types with `schemars`
//!   (`#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]` on the
//!   `*Spec` types). Those types are ordinary internally-tagged enums and
//!   structs `schemars` mirrors exactly, so derivation is the source of
//!   truth and cannot drift from the deserializer. Superseded artifact schemas
//!   are frozen checked-in archives rather than regenerated from current types.
//! - The **module** and **test** schemas are written by hand. Several fields
//!   in the module format have hand-written `Deserialize` behavior a derive
//!   cannot mirror — `RuleKind` accepts *any* string (deferring unknown
//!   kinds to a compile-time error), `versions[].values` reads bare scalars
//!   keyed by integers through a custom deserializer, many scalar fields
//!   coerce string/bool/number, and the document permits unknown keys.
//!   The test format has no Rust type at all; it is a harness contract.
//!   Each hand-written divergence from a naive derive is commented at the
//!   point it is introduced, and the conformance test over `rulespec-us` is
//!   what pins these schemas to reality.

#[cfg(feature = "schema")]
use schemars::schema_for;
use serde_json::{Value, json};

/// A published schema: its stable file name and its JSON body.
pub struct NamedSchema {
    /// File name under `schemas/`, e.g. `rulespec-module.v1.schema.json`.
    pub file_name: &'static str,
    /// The JSON Schema document.
    pub schema: Value,
}

/// `$id` prefix so the published schemas resolve as a coherent family.
const ID_BASE: &str = "https://schemas.axiom-foundation.org/rules-engine";
const CORPUS_CITATION_PATH_PATTERN: &str = "^[a-z]{2,3}(?:-[a-z0-9]+)*/[a-z][a-z0-9-]*(?:/[A-Za-z0-9](?:[A-Za-z0-9 .:\\-–]*[A-Za-z0-9.:\\-–])?)+$";
const INTERPRETATION_ID_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";

/// All published schemas, in a stable order. The golden-file test writes
/// each `schema` to `schemas/<file_name>` and asserts the checked-in copy is
/// byte-identical; the `emit-schemas` CLI subcommand writes the same set.
#[cfg(feature = "schema")]
pub fn all_schemas() -> Vec<NamedSchema> {
    let mut schemas = vec![
        NamedSchema {
            file_name: "rulespec-module.v1.schema.json",
            schema: rulespec_module_schema(),
        },
        NamedSchema {
            file_name: "rulespec-test.v1.schema.json",
            schema: rulespec_test_schema(),
        },
        NamedSchema {
            file_name: "compiled-artifact.v1.schema.json",
            schema: archived_compiled_artifact_v1_schema(),
        },
        NamedSchema {
            file_name: "compiled-artifact.v2.schema.json",
            schema: archived_compiled_artifact_v2_schema(),
        },
        NamedSchema {
            file_name: "compiled-artifact.v3.schema.json",
            schema: compiled_artifact_schema(),
        },
        NamedSchema {
            file_name: "execution-request.v1.schema.json",
            schema: execution_request_schema(),
        },
        NamedSchema {
            file_name: "compiled-execution-request.v1.schema.json",
            schema: compiled_execution_request_schema(),
        },
        NamedSchema {
            file_name: "execution-response.v1.schema.json",
            schema: execution_response_schema(),
        },
        NamedSchema {
            file_name: "lifetime-request.v1.schema.json",
            schema: lifetime_request_schema(),
        },
        NamedSchema {
            file_name: "lifetime-response.v1.schema.json",
            schema: lifetime_response_schema(),
        },
        NamedSchema {
            file_name: "lifetime-request.v2.schema.json",
            schema: calculation_lifetime_request_schema(),
        },
        NamedSchema {
            file_name: "lifetime-response.v2.schema.json",
            schema: calculation_lifetime_response_schema(),
        },
    ];
    #[cfg(feature = "unit-derivation")]
    schemas.extend([
        NamedSchema {
            file_name: "experimental-unit-aggregation-plan.stage3.schema.json",
            schema: unit_aggregation_plan_schema(),
        },
        NamedSchema {
            file_name: "compiled-unit-aggregation.stage3.schema.json",
            schema: compiled_unit_aggregation_schema(),
        },
        NamedSchema {
            file_name: "unit-aggregation-request.stage3.schema.json",
            schema: unit_aggregation_request_schema(),
        },
        NamedSchema {
            file_name: "unit-aggregation-result.stage3.schema.json",
            schema: unit_aggregation_result_schema(),
        },
    ]);
    schemas
}

/// Serialize a schema to the canonical on-disk text: pretty-printed with two
/// spaces and a trailing newline. The golden test and CLI both use this so
/// the checked-in files and the generated bytes match exactly.
pub fn to_pretty_string(schema: &Value) -> String {
    let mut text = serde_json::to_string_pretty(schema).expect("schema serializes");
    text.push('\n');
    text
}

/// Write every published schema into `dir` (created if absent) as
/// `<dir>/<file_name>`, using [`to_pretty_string`]. Returns the paths written.
/// Backs the `emit-schemas` CLI subcommand; the golden-file test compares
/// against the same [`to_pretty_string`] bytes without writing.
#[cfg(all(feature = "schema", feature = "fs"))]
pub fn write_all_to_dir(dir: &std::path::Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    for named in all_schemas() {
        let path = dir.join(named.file_name);
        std::fs::write(&path, to_pretty_string(&named.schema))?;
        written.push(path);
    }
    Ok(written)
}

// ---------------------------------------------------------------------------
// Compiled artifact — derived from the Rust types via schemars.
// ---------------------------------------------------------------------------

/// Archived v1 schema. It is loaded from the checked-in bytes instead of being
/// regenerated from current Rust types because v1 predates executable
/// `effective_to` fields and must remain immutable.
#[cfg(feature = "schema")]
fn archived_compiled_artifact_v1_schema() -> Value {
    serde_json::from_str(include_str!("../schemas/compiled-artifact.v1.schema.json"))
        .expect("archived compiled-artifact.v1 schema is valid JSON")
}

/// Archived v2 schema: the bytes `emit-schemas` wrote for artifact format 2
/// before format 3 (#125, #155). It is loaded from the checked-in file for the
/// same reason as v1: format-2 artifacts are still read, through the format-2
/// compatibility loader, and their schema must not move with current types.
/// It leaves the top-level keys open, so it accepts a format-2 payload that
/// carries `engine_build`, `source_closure` or `program.interface`, which the
/// compatibility loader refuses.
#[cfg(feature = "schema")]
fn archived_compiled_artifact_v2_schema() -> Value {
    serde_json::from_str(include_str!("../schemas/compiled-artifact.v2.schema.json"))
        .expect("archived compiled-artifact.v2 schema is valid JSON")
}

/// JSON Schema for the current [`crate::compile::CompiledProgramArtifact`],
/// artifact format 3, generated from the `schemars` derive so it tracks the
/// serde types automatically, then closed to what the format-3 loader
/// requires ([`close_format_3_artifact_schema`]).
///
/// Known, deliberate divergences from raw serde acceptance (documented in the
/// PR and in `docs/schema-alignment.md`):
///
/// - `ScalarValueSpec::Decimal.value` is a Rust `String` but its deserializer
///   also accepts a JSON integer; the schema says `["string","integer"]` via
///   [`string_or_integer_schema`].
/// - `usize` slot fields serialize as JSON numbers; schemars describes them as
///   non-negative integers, which is correct.
/// - `SourceVerification` is an exact mapping with one required singular
///   corpus citation path, an optional source digest, and an optional typed
///   higher-authority source check.
/// - `max` / `min` `items` deserialize from an empty list, but
///   `ProgramSpec::to_program` refuses one, so the schema says `minItems: 1`.
/// - The wire struct defaults `engine_version`, `engine_build`,
///   `source_closure`, `program.interface` and `metadata.input_catalog`,
///   because the format-2 compatibility loader reads the same struct. The
///   format-3 loader requires `engine_version`, `engine_build`,
///   `program.interface` and `metadata.input_catalog`, refuses a null for
///   any of them or for `source_closure`, refuses an unknown top-level key
///   and refuses `program.extends` in any form, so the schema says the same.
/// - Checks no JSON Schema can state are the loader's alone:
///   `program.interface` must equal what the engine derives from the
///   program and `metadata` what it computes; `source_closure.modules` must
///   be sorted by target without repeats and list the root, and `digest`
///   must be the digest of those modules. The module-target pattern
///   approximates `validate_module_target`, which also refuses `.` and `..`
///   segments and a final segment ending in `.yaml`, `.yml` or `.test`.
#[cfg(feature = "schema")]
pub fn compiled_artifact_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::compile::CompiledProgramArtifact))
        .expect("artifact schema serializes");
    harden_compiled_artifact_schema(&mut schema);
    close_format_3_artifact_schema(&mut schema);
    stamp_meta(
        &mut schema,
        "compiled-artifact.v3",
        "Axiom compiled program artifact",
        "A compiled RuleSpec program, artifact format 3: the ProgramSpec IR \
         with its interface block (entity roster, input slots, relations \
         and interval tables), evaluation order, fast-path metadata and input \
         catalog, stamped with the artifact format version, the compiling \
         engine's version and build, and the digests of the RuleSpec module \
         texts it was compiled from. Produced by `axiom-rules-engine \
         compile`.",
    );
    schema
}

/// The self-contained execution request accepted by the CLI and Rust API.
#[cfg(feature = "schema")]
pub fn execution_request_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::api::ExecutionRequest))
        .expect("execution request schema serializes");
    stamp_meta(
        &mut schema,
        "execution-request.v1",
        "Axiom execution request",
        "Execute a program and dataset. Relation binding defaults to strict; lenient retains mismatched tuples without reordering.",
    );
    schema
}

/// The JSON request shared by run-compiled, wasm and the Rust compiled API.
#[cfg(feature = "schema")]
pub fn compiled_execution_request_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::api::CompiledExecutionRequest))
        .expect("compiled execution request schema serializes");
    stamp_meta(
        &mut schema,
        "compiled-execution-request.v1",
        "Axiom compiled execution request",
        "Execute an existing compiled artifact against a dataset. Relation binding defaults to strict; lenient retains mismatched tuples without reordering.",
    );
    schema
}

/// Execution results and the binding policy used to produce them.
#[cfg(feature = "schema")]
pub fn execution_response_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::api::ExecutionResponse))
        .expect("execution response schema serializes");
    stamp_meta(
        &mut schema,
        "execution-response.v1",
        "Axiom execution response",
        "Execution results. metadata.relation_binding echoes the selected relation binding policy.",
    );
    schema
}

#[cfg(all(feature = "schema", feature = "unit-derivation"))]
pub fn unit_aggregation_plan_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::unit_derivation::AggregationPlan))
        .expect("unit aggregation plan schema serializes");
    set_property_const(
        &mut schema,
        "schema",
        crate::unit_derivation::EXPERIMENTAL_AGGREGATION_PLAN_SCHEMA,
    );
    stamp_meta(
        &mut schema,
        "experimental-unit-aggregation-plan.stage3",
        "Experimental unit aggregation plan",
        "Feature-gated authoring document compiled into a canonically digested unit aggregation artifact.",
    );
    schema
}

#[cfg(all(feature = "schema", feature = "unit-derivation"))]
pub fn compiled_unit_aggregation_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(
        crate::unit_derivation::CompiledAggregationArtifact
    ))
    .expect("compiled unit aggregation schema serializes");
    set_property_const(
        &mut schema,
        "format",
        crate::unit_derivation::COMPILED_AGGREGATION_ARTIFACT_FORMAT,
    );
    set_property_const(
        &mut schema,
        "semantics_version",
        crate::unit_derivation::EXPERIMENTAL_SEMANTICS_VERSION,
    );
    stamp_meta(
        &mut schema,
        "compiled-unit-aggregation.stage3",
        "Compiled experimental unit aggregation artifact",
        "Feature-gated, canonically digested aggregation plan with an embedded production-validated phase-two artifact.",
    );
    schema
}

#[cfg(all(feature = "schema", feature = "unit-derivation"))]
pub fn unit_aggregation_request_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::unit_derivation::AggregationRequest))
        .expect("unit aggregation request schema serializes");
    stamp_meta(
        &mut schema,
        "unit-aggregation-request.stage3",
        "Experimental unit aggregation request",
        "Evidence-bearing Knowledge-valued roster, relationship, person, child, and family inputs.",
    );
    schema
}

#[cfg(all(feature = "schema", feature = "unit-derivation"))]
pub fn unit_aggregation_result_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(crate::unit_derivation::AggregationResult))
        .expect("unit aggregation result schema serializes");
    set_property_const(
        &mut schema,
        "schema",
        crate::unit_derivation::EXPERIMENTAL_AGGREGATION_PLAN_SCHEMA,
    );
    stamp_meta(
        &mut schema,
        "unit-aggregation-result.stage3",
        "Experimental unit aggregation result",
        "Knowledge-valued family aggregation outputs with canonical plan and request-bound trace digests.",
    );
    schema
}

#[cfg(all(feature = "schema", feature = "unit-derivation"))]
fn set_property_const(schema: &mut Value, property: &str, value: &str) {
    if let Some(property_schema) = schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        .and_then(|properties| properties.get_mut(property))
        .and_then(Value::as_object_mut)
    {
        property_schema.insert("const".to_string(), json!(value));
    }
}

#[cfg(feature = "schema")]
fn harden_compiled_artifact_schema(value: &mut Value) {
    match value {
        Value::Object(mapping) => {
            let mut forbidden = vec!["corpus_citation_paths"];
            let object_schema = mapping.get("type").and_then(Value::as_str) == Some("object")
                || mapping.contains_key("properties");
            if let Some(Value::Object(properties)) = mapping.get_mut("properties") {
                if properties.contains_key("source_verification")
                    && properties.contains_key("encoding_provenance")
                {
                    forbidden.push("id");
                }
                if properties.contains_key("module")
                    && properties.contains_key("units")
                    && properties.contains_key("parameters")
                    && properties.contains_key("derived")
                {
                    // The removed composition directive. The format-2
                    // compatibility loader tolerates a null one, which
                    // v0.1-maintenance-line engines serialized
                    // unconditionally (the archived v2 schema says so); the
                    // format-3 loader refuses the key in any form.
                    forbidden.push("extends");
                }
                if let Some(Value::Object(version)) = properties.get_mut("artifact_format_version")
                {
                    version.insert(
                        "const".to_string(),
                        json!(crate::compile::ARTIFACT_FORMAT_VERSION),
                    );
                }
                if let Some(Value::Object(citation)) = properties.get_mut("corpus_citation_path") {
                    citation.insert("pattern".to_string(), json!(CORPUS_CITATION_PATH_PATTERN));
                }
                if let Some(Value::Object(digest)) = properties.get_mut("source_sha256") {
                    digest.insert("pattern".to_string(), json!("^[0-9a-fA-F]{64}$"));
                }
                if let Some(Value::Object(id)) = properties.get_mut("id") {
                    // Explicit metadata ID patterns also apply to alternatives;
                    // only executable IDs need the canonical rule-ID default.
                    id.entry("pattern").or_insert_with(|| {
                        json!("^[a-z]{2}(?:-[a-z0-9]+)*:(?:legislation|policies|regulations|statutes)/(?:[A-Za-z0-9_.~-]+/)*[A-Za-z0-9_.~-]+#[A-Za-z0-9_.-]+$")
                    });
                }
                if let Some(Value::Object(slot)) = properties.get_mut("slot") {
                    slot.insert("pattern".to_string(), json!("^[A-Za-z_][A-Za-z0-9_]*$"));
                }
                if let Some(Value::Object(request_names)) = properties.get_mut("request_names") {
                    request_names.insert(
                        "items".to_string(),
                        json!({
                            "type": "string",
                            "pattern": "^(?:[A-Za-z_][A-Za-z0-9_]*|[a-z]{2}(?:-[a-z0-9]+)*:(?:legislation|policies|regulations|statutes)/(?:[A-Za-z0-9_.~-]+/)*[A-Za-z0-9_.~-]+#input\\.[A-Za-z_][A-Za-z0-9_]*)$"
                        }),
                    );
                }
                if let Some(Value::Object(request_name)) =
                    properties.get_mut("canonical_request_name")
                {
                    request_name.insert(
                        "pattern".to_string(),
                        json!("^(?:[A-Za-z_][A-Za-z0-9_]*|[a-z]{2}(?:-[a-z0-9]+)*:(?:legislation|policies|regulations|statutes)/(?:[A-Za-z0-9_.~-]+/)*[A-Za-z0-9_.~-]+#input\\.[A-Za-z_][A-Za-z0-9_]*)$"),
                    );
                }
            }
            if object_schema {
                let constraints = mapping
                    .entry("allOf".to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Value::Array(constraints) = constraints {
                    constraints.extend(
                        forbidden
                            .into_iter()
                            .map(|field| json!({ "not": { "required": [field] } })),
                    );
                }
            }
            for nested in mapping.values_mut() {
                harden_compiled_artifact_schema(nested);
            }
        }
        Value::Array(sequence) => {
            for nested in sequence {
                harden_compiled_artifact_schema(nested);
            }
        }
        _ => {}
    }
}

/// Close the derived artifact schema to format 3, as `validate_format_3_shape`
/// and the identity checks in `src/compile.rs` do: an exact top-level key set;
/// `engine_version`, `engine_build`, `program.interface` and
/// `metadata.input_catalog` required and never null; `source_closure` an
/// object when present; and the identity fields' spelling.
#[cfg(feature = "schema")]
fn close_format_3_artifact_schema(schema: &mut Value) {
    const COMMIT: &str = "^[0-9a-f]{40}$";
    const SHA256: &str = "^[0-9a-f]{64}$";
    const MODULE_TARGET: &str = "^[a-z]{2}(?:-[a-z0-9]+)*:(?:legislation|policies|regulations|statutes)/(?:[A-Za-z0-9_.~-]+/)*[A-Za-z0-9_.~-]+$";

    fn object<'a>(value: &'a mut Value, path: &[&str]) -> &'a mut serde_json::Map<String, Value> {
        path.iter()
            .fold(value, |value, key| {
                value
                    .get_mut(*key)
                    .unwrap_or_else(|| panic!("artifact schema has `{}`", path.join(".")))
            })
            .as_object_mut()
            .unwrap_or_else(|| panic!("artifact schema `{}` is an object", path.join(".")))
    }
    fn require(schema: &mut serde_json::Map<String, Value>, keys: &[&str]) {
        let required = schema
            .entry("required".to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .expect("`required` is an array");
        for key in keys {
            if !required.iter().any(|existing| existing == key) {
                required.push(json!(key));
            }
        }
    }

    let root = schema
        .as_object_mut()
        .expect("artifact schema is an object");
    root.insert("additionalProperties".to_string(), json!(false));
    require(root, &["engine_version", "engine_build"]);
    let properties = object(schema, &["properties"]);
    properties.insert(
        "engine_version".to_string(),
        json!({
            "type": "string",
            "description": "The semantic version of the engine that compiled the artifact."
        }),
    );
    properties.insert(
        "engine_build".to_string(),
        json!({ "$ref": "#/$defs/EngineBuild" }),
    );
    properties.insert(
        "source_closure".to_string(),
        json!({
            "$ref": "#/$defs/SourceClosure",
            "description": "Omitted when the artifact was compiled from a ProgramSpec, which has no RuleSpec source."
        }),
    );

    let program = object(schema, &["$defs", "ArtifactProgram"]);
    require(program, &["interface"]);
    object(schema, &["$defs", "ArtifactProgram", "properties"]).insert(
        "interface".to_string(),
        json!({
            "$ref": "#/$defs/ProgramInterface",
            "description": "The program's entity roster, input slots and relations, derived from the program; the loader re-derives it and refuses an artifact whose block differs. Execution never reads it."
        }),
    );
    require(
        object(schema, &["$defs", "CompiledProgramMetadata"]),
        &["input_catalog"],
    );

    let build = object(schema, &["$defs", "EngineBuild"]);
    build.insert(
        "if".to_string(),
        json!({ "properties": { "commit": { "type": "null" } } }),
    );
    build.insert(
        "then".to_string(),
        json!({ "properties": { "dirty": { "type": "null" } } }),
    );
    object(schema, &["$defs", "EngineBuild", "properties", "commit"])
        .insert("pattern".to_string(), json!(COMMIT));
    // The modules list the root, so there is at least one, and under a
    // canonical root none is originless.
    let closure = object(schema, &["$defs", "SourceClosure"]);
    closure.insert(
        "if".to_string(),
        json!({ "properties": { "root": { "type": "string" } } }),
    );
    closure.insert(
        "then".to_string(),
        json!({ "properties": { "modules": { "items": {
            "properties": { "target": { "type": "string" } }
        } } } }),
    );
    object(schema, &["$defs", "SourceClosure", "properties", "modules"])
        .insert("minItems".to_string(), json!(1));
    object(schema, &["$defs", "SourceClosure", "properties", "root"])
        .insert("pattern".to_string(), json!(MODULE_TARGET));
    object(schema, &["$defs", "SourceClosure", "properties", "digest"])
        .insert("pattern".to_string(), json!("^sha256:[0-9a-f]{64}$"));
    object(
        schema,
        &["$defs", "SourceClosureModule", "properties", "target"],
    )
    .insert("pattern".to_string(), json!(MODULE_TARGET));
    object(
        schema,
        &["$defs", "SourceClosureModule", "properties", "sha256"],
    )
    .insert("pattern".to_string(), json!(SHA256));
}

/// `{ "type": ["string", "integer"] }` — the accepted JSON for a decimal
/// parameter value (quoted string for arbitrary precision, or a bare integer).
/// Floats are rejected by the deserializer and so are absent here.
#[cfg(feature = "schema")]
pub fn string_or_integer_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "integer"],
        "description": "Decimal value as a quoted string (arbitrary precision) or a JSON integer; floats are rejected."
    })
}

/// The full set of `dtype` strings the `DTypeSpec` deserializer accepts: the
/// six canonical snake_case names plus every serde alias (PascalCase forms and
/// the `Money`/`money`/`Rate`/`rate` synonyms for `decimal`). `schemars`
/// derives only the canonical names from the enum, dropping the aliases, which
/// would make the artifact schema reject a `dtype` serde accepts — so the
/// `dtype` field uses this instead. Emitted artifacts always use the canonical
/// forms, but the schema must still accept a hand-written or round-tripped
/// alias.
#[cfg(feature = "schema")]
pub fn dtype_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "enum": [
            "judgment", "Judgment",
            "bool", "Bool", "Boolean", "boolean",
            "integer", "Integer",
            "decimal", "Decimal", "Money", "money", "Rate", "rate",
            "text", "Text",
            "date", "Date"
        ],
        "description": "Output data type. Canonical: judgment, bool, integer, decimal, text, date. Aliases (accepted, but not emitted): PascalCase forms and Money/money/Rate/rate for decimal."
    })
}

/// The spellings [`dtype_schema`] lists for a type that an interval table's
/// bounds may have ([`crate::interval_table`]).
#[cfg(feature = "schema")]
pub fn table_boundary_dtype_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "enum": [
            "integer", "Integer",
            "decimal", "Decimal", "Money", "money", "Rate", "rate"
        ]
    })
}

/// The spellings [`dtype_schema`] lists for a type that an interval table's
/// column may have: any but a judgment.
#[cfg(feature = "schema")]
pub fn table_column_dtype_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "enum": [
            "bool", "Bool", "Boolean", "boolean",
            "integer", "Integer",
            "decimal", "Decimal", "Money", "money", "Rate", "rate",
            "text", "Text",
            "date", "Date"
        ]
    })
}

/// [`table_boundary_dtype_schema`] in `program.interface`, which the loader
/// compares as written, so it holds no alias.
#[cfg(feature = "schema")]
pub fn interface_boundary_dtype_schema(
    _generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({ "type": "string", "enum": ["integer", "decimal"] })
}

/// [`table_column_dtype_schema`] in `program.interface`, with no alias.
#[cfg(feature = "schema")]
pub fn interface_column_dtype_schema(
    _generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "enum": ["bool", "integer", "decimal", "text", "date"]
    })
}

// ---------------------------------------------------------------------------
// Shared hand-written fragments.
// ---------------------------------------------------------------------------

/// A YAML/JSON date, `YYYY-MM-DD` (serde `NaiveDate`).
fn date_schema() -> Value {
    json!({
        "type": "string",
        "format": "date",
        "pattern": r"^\d{4}-\d{2}-\d{2}$"
    })
}

/// A scalar that many module fields coerce to a string on load via
/// `deserialize_optional_string_like`: a string, bool, or number is accepted
/// (and stringified); explicit null clears the field. Mirrors that
/// deserializer exactly.
fn string_like_schema() -> Value {
    json!({
        "type": ["string", "boolean", "number", "null"],
        "description": "String, or a bool/number coerced to string on load; null clears the field."
    })
}

/// An array field that also accepts an explicit `null`. `serde_yaml` coerces
/// a `null` value into the empty vec for every `#[serde(default)]` `Vec`
/// field, so a file with e.g. `imports:` (an empty/null value) deserializes
/// and therefore must validate. Every list property in the module format uses
/// this rather than a bare `{"type": "array"}`.
fn nullable_array(items: Value) -> Value {
    json!({
        "type": ["array", "null"],
        "items": items
    })
}

/// An optional nested object that also accepts an explicit `null`. Optional
/// struct fields (`Option<T>`) treat a `null` value as `None`, so a file that
/// writes `data_relation:` (null) deserializes and must validate.
fn nullable_object(mut object: Value) -> Value {
    let type_field = object
        .as_object_mut()
        .expect("object schema")
        .entry("type")
        .or_insert(json!("object"));
    *type_field = json!(["object", "null"]);
    object
}

// ---------------------------------------------------------------------------
// RuleSpec module format — hand-written.
// ---------------------------------------------------------------------------

/// JSON Schema for the RuleSpec module/authoring format
/// ([`crate::rulespec::RulesDocument`]).
///
/// This is authored by hand rather than derived because the loader's
/// acceptance is wider and stranger than a `#[derive(JsonSchema)]` on
/// `RulesDocument` would emit. The specific divergences are commented inline;
/// the headline ones:
///
/// - **`kind` accepts any string.** `RuleKind`'s hand-written `Deserialize`
///   maps the five known kinds and folds every other string into
///   `Unsupported(String)`, which deserializes fine and only fails later at
///   lowering. A derived schema would emit a closed `enum`; this schema keeps
///   `kind` an open string (with the known values advertised in the
///   description) so serde-acceptance and schema-validity agree.
/// - **`versions[].values` are bare scalars keyed by integer.** The custom
///   `deserialize_parameter_value_map` reads a YAML mapping whose keys parse
///   as integers and whose values are bare scalars (`3`, `"x"`, `true`) — not
///   the internally-tagged `{kind: …}` form the artifact uses.
/// - **The document does not deny unknown fields.** Real modules carry
///   `module.proof_validation`, per-rule `metadata.proof.atoms`, and other
///   tooling side-channels that serde ignores. `additionalProperties` is left
///   open at the document, module, and rule levels to match.
pub fn rulespec_module_schema() -> Value {
    let mut schema = json!({
        "type": "object",
        // RulesDocument has no `deny_unknown_fields`; unknown top-level keys
        // (e.g. tooling side-channels) deserialize and are ignored.
        "additionalProperties": true,
        "properties": {
            "format": {
                "type": "string",
                "const": "rulespec/v1",
                "description": "Exact RuleSpec format discriminator."
            },
            "imports": nullable_array(json!({
                "type": "string",
                "pattern": "^[a-z]{2}(?:-[a-z0-9]+)*:(?:legislation|policies|regulations|statutes)/(?:[A-Za-z0-9_.~-]+/)*[A-Za-z0-9_.~-]+(?:#[A-Za-z0-9_.-]+)?$",
                "not": {
                    "pattern": "\\.(?:[Yy][Aa][Mm][Ll]|[Yy][Mm][Ll])(?:#|$)"
                }
            })),
            "module": nullable_object(module_metadata_schema()),
            "inputs": input_declarations_schema(),
            "units": nullable_array(unit_spec_schema()),
            // Top-level `relations:` deserializes but is rejected at lowering
            // (`TopLevelRelationsUnsupported`). It is included so that files
            // which *deserialize* still validate; consumers that lower will
            // surface the same error the engine does.
            "relations": nullable_array(json!({ "type": "object" })),
            "rules": nullable_array(rule_definition_schema())
        },
        "required": ["format"],
        // Unknown tooling side-channels remain open, but the removed engine
        // composition directive is explicitly forbidden.
        "allOf": [
            { "not": { "required": ["extends"] } },
            { "not": { "required": ["schema"] } }
        ]
    });
    stamp_meta(
        &mut schema,
        "rulespec-module.v1",
        "Axiom RuleSpec module",
        "A RuleSpec module: `format: rulespec/v1` metadata, imports, units, \
         and effective-dated rules (parameters, derived outputs, data/derived \
         relations, and source-relation provenance edges).",
    );
    schema
}

/// `inputs:` block. The loader keeps it as a raw YAML value: every key but
/// `election` is inert and unvalidated, so the block may be any value and
/// its entries any shape until one carries an `election`. An entry is a list
/// item with `name`, or a mapping value keyed by the name. That the name is
/// an input slot the module reads requires the engine's load-time
/// validation.
fn input_declarations_schema() -> Value {
    let election = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["actor", "provision"],
        "description": "The input is a choice the law gives `actor` under `provision`. The engine evaluates the value it is given and never defaults one.",
        "properties": {
            "actor": {
                "type": "string",
                "pattern": "^[A-Z][A-Za-z0-9]*$",
                "description": "The entity kind that makes the choice."
            },
            "provision": {
                "type": "string",
                "pattern": CORPUS_CITATION_PATH_PATTERN,
                "description": "The corpus citation path of the provision that gives the choice."
            }
        }
    });
    let carries_election = json!({ "type": "object", "required": ["election"] });
    json!({
        "description": "Declarations about the module's inputs. Inert except `election`: a list of entries with `name`, or a mapping from name to entry.",
        "items": {
            "if": carries_election,
            "then": {
                "required": ["name"],
                "properties": { "name": { "type": "string" }, "election": election }
            }
        },
        "additionalProperties": {
            "if": carries_election,
            "then": { "properties": { "election": election } }
        }
    })
}

/// `module:` block — [`crate::rulespec::ModuleMetadata`]. Every field is
/// optional and inert. Unknown subfields are ignored (no
/// `deny_unknown_fields`), which is why real files can hang `proof_validation`
/// and similar here.
fn module_metadata_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "not": { "required": ["id"] },
        "description": "Descriptive, inert module metadata. Never affects lowering, compilation, or execution.",
        "properties": {
            "kind": { "type": "string" },
            "title": { "type": "string" },
            "summary": { "type": "string" },
            "status": { "type": "string" },
            "source_verification": nullable_object(source_verification_schema()),
            "interpretations": interpretations_schema(),
            "encoding_provenance": nullable_object(encoding_provenance_schema()),
            "validation": nullable_array(validation_record_schema())
        }
    })
}

/// Typed, inert readings of ambiguous or conflicting source provisions.
/// Identity uniqueness and references to this document's rule names require
/// the engine's load-time validation; the schema enforces the local shape.
fn interpretations_schema() -> Value {
    json!({
        "type": "array",
        "description": "Descriptive readings adopted where source text is ambiguous, conflicting, or read other than literally. Never affects execution. Interpretation IDs must be unique within the module, alternative IDs must be unique within each interpretation, and affects must name rules defined in the same document. These identity and reference constraints require engine load-time validation. Corpus excerpt verification is the encoder's responsibility.",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "question", "texts", "reading", "alternatives", "basis", "status", "affects"],
            "properties": {
                "id": { "type": "string", "pattern": INTERPRETATION_ID_PATTERN },
                "question": non_blank_string_schema(),
                "texts": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["corpus_citation_path", "excerpt"],
                        "properties": {
                            "corpus_citation_path": { "type": "string", "pattern": CORPUS_CITATION_PATH_PATTERN },
                            "excerpt": non_blank_string_schema()
                        }
                    }
                },
                "reading": non_blank_string_schema(),
                "alternatives": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["id", "reading"],
                        "properties": {
                            "id": { "type": "string", "pattern": INTERPRETATION_ID_PATTERN },
                            "reading": non_blank_string_schema(),
                            "effect": { "type": "string" }
                        }
                    }
                },
                "basis": non_blank_string_schema(),
                "status": { "type": "string", "enum": ["open", "ruled", "confirmed", "contradicted"] },
                "ruling": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["by", "date", "record"],
                    "properties": {
                        "by": non_blank_string_schema(),
                        "date": date_schema(),
                        "record": https_record_schema()
                    }
                },
                "confirmation": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["by", "date", "excerpt"],
                    "properties": {
                        "by": non_blank_string_schema(),
                        "date": date_schema(),
                        "excerpt": non_blank_string_schema(),
                        "record": https_record_schema()
                    }
                },
                "affects": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string" }
                }
            },
            "oneOf": [
                {
                    "properties": { "status": { "const": "open" } },
                    "not": { "anyOf": [{ "required": ["ruling"] }, { "required": ["confirmation"] }] }
                },
                {
                    "properties": { "status": { "const": "ruled" } },
                    "required": ["ruling"],
                    "not": { "required": ["confirmation"] }
                },
                {
                    "properties": { "status": { "enum": ["confirmed", "contradicted"] } },
                    "required": ["ruling", "confirmation"]
                }
            ]
        }
    })
}

/// Apply the same strict metadata contract wherever `ModuleMetadata` is
/// embedded in a derived schema, including compiled artifacts and requests.
/// A field-level schema keeps serde's defaulted list optional while avoiding
/// nullable `Option` schemas for blocks that reject supplied null values.
#[cfg(feature = "schema")]
pub fn interpretations_json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    interpretations_schema()
        .try_into()
        .expect("interpretations fragment is an object schema")
}

// Match the Unicode White_Space definition used by the loader's str::trim.
const NON_BLANK_PATTERN: &str =
    r"[^\u0009-\u000D\u0020\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]";

fn non_blank_string_schema() -> Value {
    json!({ "type": "string", "pattern": NON_BLANK_PATTERN })
}

fn https_record_schema() -> Value {
    json!({ "type": "string", "pattern": "^https://" })
}

/// `module.source_verification` — [`crate::rulespec::SourceVerification`].
/// Exact mapping: one required singular corpus path, plus an optional digest
/// and typed higher-authority source check.
fn source_verification_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["corpus_citation_path"],
        "properties": {
            "corpus_citation_path": {
                "type": "string",
                "pattern": CORPUS_CITATION_PATH_PATTERN,
                "description": "Corpus provision path the module was encoded from."
            },
            "source_sha256": {
                "type": "string",
                "pattern": "^[0-9a-fA-F]{64}$",
                "description": "SHA-256 hex digest of the exact provision text. Validated at load — must be 64 hex chars."
            },
            "upstream_source_check": nullable_object(upstream_source_check_schema())
        }
    })
}

/// `module.source_verification.upstream_source_check` —
/// [`crate::rulespec::UpstreamSourceCheck`]. Structural fidelity is enforced
/// here; status and authority semantics remain encoder policy.
fn upstream_source_check_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["status", "checked_paths", "rationale"],
        "properties": {
            "status": { "type": "string" },
            "checked_paths": {
                "type": "array",
                "items": { "type": "string" }
            },
            "rationale": { "type": "string" }
        }
    })
}

/// `module.encoding_provenance` — [`crate::rulespec::EncodingProvenance`].
/// This is the one metadata block with `deny_unknown_fields`, so the schema
/// closes `additionalProperties`.
fn encoding_provenance_schema() -> Value {
    json!({
        "type": "object",
        // EncodingProvenance is #[serde(deny_unknown_fields)] — a typo'd
        // subfield is a hard load error, so the schema forbids extras too.
        "additionalProperties": false,
        "description": "Who/what produced the encoding. Unknown subfields are rejected at load.",
        "properties": {
            "encoder": { "type": "string" },
            "model": { "type": "string" },
            "run_id": { "type": "string" },
            "reviewed_by": { "type": "string" }
        }
    })
}

/// One `module.validation[]` record — [`crate::rulespec::ValidationRecord`].
fn validation_record_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "required": ["oracle", "status"],
        "properties": {
            "oracle": { "type": "string" },
            // ValidationStatus is a closed snake_case enum; an unknown status
            // is rejected at load, so the schema closes it too.
            "status": {
                "type": "string",
                "enum": ["matches", "mismatches", "pending"]
            },
            "last_run": date_schema()
        }
    })
}

/// A `units[]` entry — [`crate::spec::UnitSpec`] (`name` + a `kind`-tagged
/// [`crate::spec::UnitKindSpec`]). `Currency` carries `minor_units`; `Custom`
/// carries a `label`.
fn unit_spec_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name", "kind"],
        "properties": {
            "name": { "type": "string" },
            "kind": {
                "type": "string",
                "enum": ["currency", "count", "ratio", "duration", "custom"]
            },
            "minor_units": {
                "type": "integer",
                "minimum": 0,
                "maximum": 255,
                "description": "Required when kind is `currency`."
            },
            "label": {
                "type": "string",
                "description": "Required when kind is `custom`."
            }
        },
        "allOf": [
            {
                "if": { "properties": { "kind": { "const": "currency" } } },
                "then": { "required": ["minor_units"] }
            },
            {
                "if": { "properties": { "kind": { "const": "custom" } } },
                "then": { "required": ["label"] }
            }
        ]
    })
}

/// A `rules[]` entry — [`crate::rulespec::RuleDefinition`]. `name` is the only
/// required field; `kind` is required by the *loader* (a missing kind is an
/// error) but is modeled here as optional-with-open-string because its
/// hand-written deserializer accepts any string. Lowering diagnoses unknown keys.
fn rule_definition_schema() -> Value {
    let mut versions = nullable_array(rule_version_schema());
    versions["description"] = json!(
        "Dated entries. Beside a non-empty list, the loader rejects a rule-level `effective_from`, `from`, `effective_to`, `to` or `formula`."
    );
    json!({
        "type": "object",
        // Compatibility mode allows unknown fields with a diagnostic.
        "additionalProperties": true,
        "required": ["name"],
        "properties": {
            "name": { "type": "string" },
            // RuleKind::deserialize accepts ANY string: the known kinds
            // plus Unsupported(other). Unknown kinds deserialize and only
            // fail at lowering, so this stays an open string rather than a
            // closed enum. Known values are advertised for tooling.
            "kind": {
                "type": "string",
                "description": "Rule kind. Known: parameter, interval_table, derived, data_relation, derived_relation, source_relation. Any other string deserializes but fails at lowering (RuleKind::Unsupported).",
                "examples": [
                    "parameter",
                    "interval_table",
                    "derived",
                    "data_relation",
                    "derived_relation",
                    "source_relation"
                ]
            },
            "entity": string_like_schema(),
            "dtype": string_like_schema(),
            "period": string_like_schema(),
            "unit": string_like_schema(),
            // Opt-in output rounding for a `derived` currency rule. A closed
            // snake_case enum: RoundingModeSpec deserializes only these four
            // values, and an unknown mode is a load error, so (unlike `kind`)
            // this stays a closed enum. Rejected at lowering on non-derived or
            // non-currency rules.
            "rounding": {
                "type": "string",
                "enum": ["half_up", "half_even", "floor", "ceil"],
                "description": "Output-rounding mode for a derived currency rule: half_up (away from zero on .5), half_even (banker's), floor (toward -inf), ceil (toward +inf). Applies only to derived rules whose unit is a currency."
            },
            "label": string_like_schema(),
            "description": string_like_schema(),
            "default": string_like_schema(),
            "indexed_by": string_like_schema(),
            "status": string_like_schema(),
            "source": string_like_schema(),
            "source_url": string_like_schema(),
            "sources": nullable_array(source_ref_schema()),
            "data_relation": nullable_object(data_relation_ref_schema()),
            "derived_relation": nullable_object(derived_relation_ref_schema()),
            "source_relation": nullable_object(source_relation_ref_schema()),
            // Free-form; parsed as an opaque YAML value and not interpreted by
            // the engine.
            "metadata": true,
            "verification": true,
            // Top-level `arity` deserializes but is rejected at lowering
            // (TopLevelArityUnsupported); real arity goes under
            // data_relation.arity / derived_relation.arity.
            "arity": {
                "type": "integer",
                "minimum": 0,
                "description": "Deserializes, but lowering rejects top-level arity — use data_relation.arity / derived_relation.arity."
            },
            "effective_from": date_schema(),
            "effective_to": date_schema(),
            "from": date_schema(),
            "to": date_schema(),
            "formula": string_like_schema()
        },
        "if": {
            "required": ["kind"],
            "properties": { "kind": { "const": "interval_table" } }
        },
        "then": interval_table_rule_schema(),
        "else": {
            "properties": { "versions": versions }
        }
    })
}

/// The rest of a `rules[]` entry of `kind: interval_table`, read by
/// [`crate::interval_table`], which refuses an unknown key in the rule, in
/// `rows`, in a column, in a version and in a row. What `sources`,
/// `verification` and `metadata` hold is left as open as for every other
/// kind. What the rows must satisfy together is checked at lowering.
fn interval_table_rule_schema() -> Value {
    let boundary_dtypes = [
        "Money", "money", "Rate", "rate", "Decimal", "decimal", "float", "Integer", "integer",
        "int",
    ];
    let mut column_dtypes = boundary_dtypes.to_vec();
    column_dtypes.extend([
        "Boolean", "Bool", "boolean", "bool", "Text", "text", "String", "string", "Date", "date",
    ]);
    let nullable_date = json!({ "oneOf": [date_schema(), { "type": "null" }] });
    let row = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["key", "lower", "upper"],
        "properties": {
            "key": {
                "type": "integer",
                "minimum": i64::MIN,
                "maximum": i64::MAX,
                "description": "Names the row; `table.band(x)` gives it. Unique within a version."
            },
            "lower": {
                "type": ["number", "string", "null"],
                "description": "The row's lower bound; null for an open end."
            },
            "upper": {
                "type": ["number", "string", "null"],
                "description": "The row's upper bound; null for an open end."
            },
            "lower_inclusive": {
                "type": "boolean",
                "description": "Whether this row includes its lower bound, when it differs from the table's default."
            },
            "upper_inclusive": {
                "type": "boolean",
                "description": "Whether this row includes its upper bound, when it differs from the table's default."
            },
            "values": {
                "type": "object",
                "description": "One value for each of the table's columns.",
                "additionalProperties": { "type": ["string", "number", "boolean"] }
            }
        }
    });
    let version = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["values"],
        "oneOf": [{ "required": ["effective_from"] }, { "required": ["from"] }],
        "not": { "required": ["effective_to", "to"] },
        "properties": {
            "effective_from": date_schema(),
            "from": date_schema(),
            "effective_to": nullable_date.clone(),
            "to": nullable_date,
            "values": { "type": "array", "items": row }
        }
    });
    json!({
        "additionalProperties": false,
        "required": ["input", "boundary_dtype"],
        "properties": {
            // Typed above, with every kind's.
            "name": true,
            "kind": true,
            "entity": true,
            "period": true,
            "label": true,
            "description": true,
            "status": true,
            "source": true,
            "source_url": true,
            "sources": true,
            "verification": true,
            // Free-form, for other tools: the proof atoms live here.
            "metadata": true,
            "input": {
                "type": "string",
                "pattern": NON_BLANK_PATTERN,
                "description": "What the bounds measure."
            },
            "boundary_dtype": {
                "type": "string",
                "enum": boundary_dtypes,
                "description": "The type of `lower` and `upper`."
            },
            "rows": {
                "type": ["object", "null"],
                "additionalProperties": false,
                "description": "Which bounds a row includes unless it says otherwise: the lower and not the upper, when this is left out.",
                "properties": {
                    "lower_inclusive": { "type": "boolean" },
                    "upper_inclusive": { "type": "boolean" }
                }
            },
            "allow_gaps": {
                "type": ["boolean", "null"],
                "description": "Whether the law leaves values between two rows uncovered. Without it a gap is refused."
            },
            "columns": {
                "type": ["object", "null"],
                "propertyNames": {
                    "not": { "enum": crate::interval_table::RESERVED_COLUMNS }
                },
                "additionalProperties": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["dtype"],
                    "properties": {
                        "dtype": { "type": "string", "enum": column_dtypes },
                        "unit": { "type": ["string", "null"], "pattern": NON_BLANK_PATTERN }
                    }
                }
            },
            "versions": nullable_array(version)
        }
    })
}

/// A `rules[].sources[]` entry — [`crate::rulespec::SourceRef`]. `citation`
/// also accepts the alias `source`; both fields coerce string-like scalars.
fn source_ref_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "citation": string_like_schema(),
            "source": string_like_schema(),
            "url": string_like_schema()
        }
    })
}

/// `rules[].data_relation` — [`crate::rulespec::DataRelationRef`].
fn data_relation_ref_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "arity": { "type": "integer", "minimum": 0 },
            "arguments": nullable_array(json!({
                "oneOf": [
                    { "type": "string" },
                    {
                        "type": "object",
                        "additionalProperties": true,
                        "properties": {
                            "name": { "type": "string" },
                            "entity": { "type": "string" }
                        },
                        "required": ["entity"]
                    }
                ]
            }))
        }
    })
}

/// `rules[].derived_relation` — [`crate::rulespec::DerivedRelationRef`].
/// `source_relation` also accepts the alias `source`.
fn derived_relation_ref_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "arity": { "type": "integer", "minimum": 0 },
            "source_relation": { "type": ["string", "null"] },
            "source": { "type": ["string", "null"] },
            "source_path": nullable_array(json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "relation": { "type": "string" },
                    "from_slot": { "type": "integer", "minimum": 0 },
                    "to_slot": { "type": "integer", "minimum": 0 }
                },
                "required": ["relation", "from_slot", "to_slot"]
            })),
            "entity": string_like_schema(),
            "member_relation": string_like_schema(),
            "slot_entities": nullable_array(json!({ "type": "string" })),
            "current_slot": { "type": "integer", "minimum": 0 },
            "related_slot": { "type": "integer", "minimum": 0 }
        }
    })
}

/// `rules[].source_relation` — [`crate::rulespec::SourceRelationRef`].
/// `type` is a closed snake_case enum in the struct; `effective` under
/// `amendment` is an opaque YAML value.
fn source_relation_ref_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            // SourceRelationType is a closed snake_case enum: an unknown type
            // is a load error, so this stays a closed enum (unlike `kind`).
            "type": {
                "type": "string",
                "enum": ["defines", "delegates", "implements", "sets", "amends", "restates", "cites"]
            },
            "target": string_like_schema(),
            "authority": string_like_schema(),
            "value": string_like_schema(),
            "basis": {
                "type": "object",
                "additionalProperties": true,
                "properties": {
                    "delegation": string_like_schema()
                }
            },
            "amendment": {
                "type": "object",
                "additionalProperties": true,
                "properties": {
                    "operation": string_like_schema(),
                    // Opaque YAML value (date, string, or structured note).
                    "effective": true,
                    "superseding_rule": string_like_schema()
                }
            }
        }
    })
}

/// A `rules[].versions[]` entry — [`crate::rulespec::RuleVersion`].
/// `effective_from`/`effective_to` accept the `from`/`to` aliases. `values`
/// is the parameter-table map read by the custom deserializer.
fn rule_version_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "effective_from": date_schema(),
            "effective_to": date_schema(),
            "from": date_schema(),
            "to": date_schema(),
            "formula": string_like_schema(),
            // deserialize_parameter_value_map: a YAML mapping whose keys parse
            // as integers and whose values are BARE scalars (bool, number,
            // string; a string is re-parsed as int/decimal/date/text). This
            // is NOT the internally-tagged {kind: …} ScalarValueSpec used by
            // the artifact — expressing it needs the bare-scalar value shape
            // and integer-string keys below. `values:` with nothing after it
            // is an empty map, and reads as null here.
            "values": {
                "type": ["object", "null"],
                "description": "Indexed parameter table: integer keys (as strings in JSON) to bare scalar values. Distinct from the tagged ScalarValueSpec in compiled artifacts. If any version of a rule has `values`, the loader rejects a version that has no values or that has a `formula`.",
                "propertyNames": { "pattern": "^-?\\d+$" },
                "additionalProperties": {
                    "type": ["string", "number", "boolean"]
                }
            }
        }
    })
}

// ---------------------------------------------------------------------------
// RuleSpec companion test format — hand-written.
// ---------------------------------------------------------------------------

/// JSON Schema for the companion `*.test.yaml` format.
///
/// This format has **no Rust serde type** in the engine: it is the contract
/// the jurisdiction-repo test harness and `axiom-encode` consume, not
/// something `axiom-rules-engine` itself parses. Its authority is therefore
/// the corpus plus the consuming harness, and the conformance test over
/// `rulespec-us` is what keeps this schema honest.
///
/// Observed shape across the corpus (10,957 cases in 3,009 files; see the
/// conformance test):
///
/// - The document is a list of case objects. Every case carries `name`,
///   `period`, and `output`; `input` is present in all but ~0.4% (an empty
///   `input: {}` or a `tables`-only case).
/// - `period` is either a full object (`period_kind` + `start`/`end`, plus a
///   `name` when `period_kind: custom`) OR a shorthand string like `2026-01`.
///   Observed kinds: `tax_year`, `custom`, `benefit_week` (and `month` in the
///   in-repo fixtures) — kept an open string.
/// - `input` maps an input/flag name (a durable id) to a scalar or a list.
/// - `output` maps an output name/id to an expected value: a scalar (amount,
///   date, or judgment outcome such as `holds`/`not_holds`) or a
///   single-element list wrapping one such scalar.
/// - `tables` (~3.8% of cases) maps an entity name (only `Payment` seen) to a
///   list of input-row objects.
/// - `oracle_inputs` (~0.1%) maps an oracle name (only `policyengine` seen) to
///   free-form key/value inputs for cross-engine validation.
///
/// The schema is deliberately permissive where the corpus shows variety; the
/// conformance test, not tightness here, is the ratchet.
pub fn rulespec_test_schema() -> Value {
    let scalar = json!({ "type": ["string", "number", "boolean", "null"] });
    // An input value: a scalar, or a list (of scalars or of related-entity
    // objects), or a nested object.
    let input_value = json!({
        "oneOf": [
            scalar.clone(),
            {
                "type": "array",
                "items": {
                    "oneOf": [
                        scalar.clone(),
                        { "type": "object", "additionalProperties": true }
                    ]
                }
            },
            { "type": "object", "additionalProperties": true }
        ]
    });
    // An expected output value: a scalar, or a single-element list wrapping a
    // scalar (both forms occur in the corpus).
    let output_value = json!({
        "oneOf": [
            scalar.clone(),
            { "type": "array", "items": scalar.clone() },
            { "type": "object", "additionalProperties": true }
        ]
    });
    let mut schema = json!({
        "type": "array",
        "description": "A list of test cases run against a companion RuleSpec module.",
        "items": {
            "type": "object",
            "additionalProperties": true,
            "required": ["name", "period", "output"],
            "properties": {
                "name": { "type": "string" },
                "description": { "type": "string" },
                "period": {
                    "description": "A full period object, or a shorthand string such as `2026-01`.",
                    "oneOf": [
                        { "type": "string" },
                        {
                            "type": "object",
                            "additionalProperties": true,
                            "required": ["period_kind"],
                            "properties": {
                                "period_kind": {
                                    "type": "string",
                                    "description": "e.g. month, tax_year, benefit_week, custom. When custom, `name` gives the label."
                                },
                                "name": { "type": "string" },
                                // Dates are strings (`YYYY-MM-DD`); keep this a
                                // plain string rather than a date/string
                                // `oneOf`, which a date value would match twice
                                // and thereby fail.
                                "start": { "type": "string" },
                                "end": { "type": "string" }
                            }
                        }
                    ]
                },
                "input": {
                    "type": "object",
                    "description": "Dataset input/flag values keyed by catalog request name, or relation ids for related-entity facts. Scalars, or lists (of scalars or related-entity objects). Derived rule and parameter ids are not dataset inputs and do not implicitly pin computations; program-aware binding rejects them.",
                    "additionalProperties": input_value.clone()
                },
                "tables": {
                    "type": "object",
                    "description": "Related-entity rows keyed by entity name (e.g. Payment): a list of input-row objects.",
                    "additionalProperties": {
                        "type": "array",
                        "items": { "type": "object", "additionalProperties": input_value.clone() }
                    }
                },
                "oracle_inputs": {
                    "type": "object",
                    "description": "Cross-engine validation inputs keyed by oracle name (e.g. policyengine).",
                    "additionalProperties": { "type": "object", "additionalProperties": true }
                },
                "output": {
                    "type": "object",
                    "description": "Expected outputs keyed by output name or durable id. Amounts, dates, or judgment outcomes (holds/not_holds/undetermined), optionally single-element-list-wrapped.",
                    "additionalProperties": output_value.clone()
                }
            }
        }
    });
    // Scalar cases retain their complete historical schema. Lifetime cases
    // have a separate strict shape; no scalar input, tables or oracle inputs
    // can be silently ignored by a lifetime-aware encoder harness.
    let wire = lifetime_request_schema();
    let properties = &wire["properties"];
    let lifetime = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["entity", "periods", "batches"],
        "properties": {
            "entity": properties["entity"],
            "periods": properties["periods"],
            "batches": properties["batches"],
            "arithmetic": properties["arithmetic"]
        }
    });
    let expected = json!({"type": ["string", "integer", "boolean"]});
    let mut scalar_case = schema["items"].take();
    scalar_case["not"] = json!({"required": ["lifetime"]});
    schema["items"] = json!({"oneOf": [scalar_case, {
        "type": "object",
        "additionalProperties": false,
        "required": ["name", "period", "output", "lifetime"],
        "properties": {
            "name": {"type": "string"},
            "description": {"type": "string"},
            "period": properties["output_period"],
            "lifetime": lifetime,
            "output": {
                "type": "object", "minProperties": 1,
                "additionalProperties": {"oneOf": [expected, {"type": "array", "items": expected}]}
            }
        }
    }]});
    if let Some(definitions) = wire.get("$defs") {
        schema["$defs"] = definitions.clone();
    }
    stamp_meta(
        &mut schema,
        "rulespec-test.v1",
        "Axiom RuleSpec companion test",
        "A companion `*.test.yaml` case list: named cases with a period, \
         inputs, and expected outputs, run against a RuleSpec module by the \
         jurisdiction-repo and axiom-encode test harnesses.",
    );
    schema
}

#[cfg(feature = "schema")]
pub fn lifetime_request_schema() -> Value {
    let mut schema =
        serde_json::to_value(schema_for!(crate::lifetime_api::LifetimeExecutionRequest))
            .expect("lifetime request schema serializes");
    stamp_meta(
        &mut schema,
        "lifetime-request.v1",
        "Axiom lifetime execution request",
        "Typed positional period batches for Decimal lifetime execution. Runtime checks bind public IDs, row alignment, non-overlapping periods, exact decimals, resource limits and output_period equal to the final supplied period.",
    );
    schema
}

#[cfg(feature = "schema")]
pub fn lifetime_response_schema() -> Value {
    let mut schema =
        serde_json::to_value(schema_for!(crate::lifetime_api::LifetimeExecutionResponse))
            .expect("lifetime response schema serializes");
    stamp_meta(
        &mut schema,
        "lifetime-response.v1",
        "Axiom lifetime execution response",
        "Canonical Decimal lifetime results with exact decimal strings, public output IDs and caller-declared aligned entity IDs. The reference period is the last supplied period.",
    );
    schema
}

#[cfg(feature = "schema")]
pub fn calculation_lifetime_request_schema() -> Value {
    let mut schema =
        serde_json::to_value(schema_for!(crate::lifetime_api::CalculationLifetimeRequest))
            .expect("calculation request schema serializes");
    stamp_meta(
        &mut schema,
        "lifetime-request.v2",
        "Axiom calculation lifetime request",
        "Decimal completed-history execution under law selected at calculation_period.start. Output period must equal calculation period; every observation ends before calculation starts. Runtime additionally checks canonical IDs, exact decimals, alignment and resource limits.",
    );
    schema
}

#[cfg(feature = "schema")]
pub fn calculation_lifetime_response_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(
        crate::lifetime_api::CalculationLifetimeResponse
    ))
    .expect("calculation response schema serializes");
    stamp_meta(
        &mut schema,
        "lifetime-response.v2",
        "Axiom calculation lifetime response",
        "Exact Decimal results retaining historical observation periods and the separate legal calculation/reference/output period, with original selected version indices and inclusive source ranges. No knowledge-time selection is implied.",
    );
    schema
}

// ---------------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------------

/// Stamp the draft-07 `$schema`, a stable `$id`, a `title`, and a
/// `description` onto a schema object. Applied uniformly so every published
/// schema carries the same header, whether hand-written or derived.
fn stamp_meta(schema: &mut Value, id_stem: &str, title: &str, description: &str) {
    let object = schema
        .as_object_mut()
        .expect("schema root is a JSON object");
    // schemars emits its own draft `$schema`; normalize every published
    // schema to draft-07, which every consumer (jsonschema, ajv, python
    // jsonschema) validates without a meta-schema fetch.
    object.insert(
        "$schema".to_string(),
        json!("http://json-schema.org/draft-07/schema#"),
    );
    object.insert(
        "$id".to_string(),
        json!(format!("{ID_BASE}/{id_stem}.schema.json")),
    );
    // Put title/description first-ish by re-inserting; serde_json preserves
    // insertion order only with the preserve_order feature, so ordering is
    // not guaranteed — these are set for content, not position.
    object.insert("title".to_string(), json!(title));
    object.insert("description".to_string(), json!(description));
}

#[cfg(all(test, feature = "schema"))]
mod tests {
    /// The archived artifact schemas never change: `emit-schemas` writes them
    /// back from the checked-in bytes, so only an edit to a file could move
    /// one, and this pins each file's SHA-256. The v2 archive is the last
    /// schema `main` emitted for format 2, at `e1d4a67c` (#268, which added
    /// the relation-role nodes).
    #[test]
    fn archived_artifact_schemas_are_frozen() {
        for (name, text, sha256) in [
            (
                "compiled-artifact.v1.schema.json",
                include_str!("../schemas/compiled-artifact.v1.schema.json"),
                "c0d9b9518a784579095610164fb912fbec88a0da2d83ab698ff71427eddd5cf0",
            ),
            (
                "compiled-artifact.v2.schema.json",
                include_str!("../schemas/compiled-artifact.v2.schema.json"),
                "d066179dee8dba247bcf4940e6edd11203b6200e50b4526c09cbc6c114d4fbf6",
            ),
        ] {
            assert_eq!(
                crate::digest::hex(&crate::digest::sha256(text.as_bytes())),
                sha256,
                "{name} is an archive; it must not change"
            );
        }
    }
}
