use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::interface::ProgramInterface;
use crate::interval_table::{
    IntervalTableOverride, IntervalTableSpec, apply_overrides, check_artifact_column_names,
};
pub use crate::json::MAX_JSON_DEPTH;
use crate::rulespec::ModuleMetadata;
use crate::spec::{
    DerivedSemanticsSpec, DerivedSpec, IndexedParameterSpec, JudgmentExprSpec,
    ParameterVersionSpec, ProgramSpec, RelatedValueRefSpec, RelationSpec, ScalarExprSpec, UnitSpec,
};

#[derive(Debug, Error)]
pub enum CompileError {
    #[error(transparent)]
    Spec(#[from] crate::spec::SpecError),
    #[cfg(feature = "fs")]
    #[error("failed to read compiled artefact `{path}`: {error}")]
    ReadArtifactFile { path: String, error: std::io::Error },
    #[error("unknown derived dependency `{dependency}` referenced from `{derived}`")]
    UnknownDerivedDependency { derived: String, dependency: String },
    #[error("duplicate derived rule `{name}`")]
    DuplicateDerivedRule { name: String },
    #[error(
        "{path}: duplicate parameter `{name}` ({declaration}) is rejected under strict namespace mode; merge its declarations into one parameter or rename one"
    )]
    DuplicateParameterDeclaration {
        path: String,
        name: String,
        declaration: String,
    },
    #[error(
        "{path}: duplicate parameter `{name}` ({declaration}) has conflicting declarations ({reason}); merge compatible versions into one parameter or rename one"
    )]
    ConflictingParameterDeclarations {
        path: String,
        name: String,
        declaration: String,
        reason: String,
    },
    #[error("cyclic derived dependency detected involving: {cycle}")]
    CyclicDependency { cycle: String },
    #[error("unknown relation dependency `{dependency}` referenced from relation `{relation}`")]
    UnknownRelationDependency {
        relation: String,
        dependency: String,
    },
    #[error("cyclic relation dependency detected involving: {cycle}")]
    CyclicRelationDependency { cycle: String },
    #[cfg(feature = "fs")]
    #[error("failed to write compiled artefact `{path}`: {error}")]
    WriteArtifactFile { path: String, error: std::io::Error },
    #[error("failed to serialise compiled artefact: {0}")]
    SerializeArtifact(serde_json::Error),
    #[error("failed to parse compiled artefact `{path}`: {error}")]
    DeserializeArtifact {
        path: String,
        error: serde_json::Error,
    },
    #[error("compiled artefact `{path}` violates the artifact contract: {message}")]
    InvalidArtifactContract { path: String, message: String },
    #[error("failed to load RuleSpec module `{path}`: {error}")]
    RuleSpec {
        path: String,
        error: crate::rulespec::RuleSpecError,
    },
    #[error(
        "ambiguous RuleSpec module YAML `{path}` has a top-level `rules:` key but no exact RuleSpec discriminator (`format: rulespec/v1`)"
    )]
    AmbiguousRuleSpecYaml { path: String },
    #[error("strict relation entity validation failed:\n{0}")]
    StrictRelationEntityDiagnostics(CompileDiagnosticReport),
    #[error(
        "{path}: formulas read these names as inputs, and no `inputs:` block lists them; list each one, or correct the formula:\n{}",
        inputs.iter().map(|input| format!("  {input}")).collect::<Vec<_>>().join("\n")
    )]
    InferredInputs {
        path: String,
        inputs: Vec<InferredInput>,
    },
    #[error("{path}: relation entity typing failed:\n{report}")]
    RelationTyping {
        path: String,
        report: crate::relation_typing::RelationTypingReport,
    },
    #[error(
        "compiled artefact `{path}` executes relations that fail mandatory entity typing:\n{report}\nRecompile the program with this engine, or type the artefact in place with `axiom-rules-engine migrate artifact --artifact {path} --output <typed.json>` (add `--relation-entities <relation>=<Kind>,<Kind>` for any slot it cannot infer)"
    )]
    LegacyArtifactRelationTyping {
        path: String,
        report: crate::relation_typing::RelationTypingReport,
    },
    /// The default loader reads [`ARTIFACT_FORMAT_VERSION`] only. The message
    /// says which side is older and how to go on.
    #[error(
        "{}",
        artifact_format_mismatch(.path, *.found, *.supported, .artifact_engine_version.as_deref())
    )]
    UnsupportedArtifactFormatVersion {
        path: String,
        found: u32,
        supported: u32,
        /// The `engine_version` the artifact records, if any.
        artifact_engine_version: Option<String>,
    },
    /// The format-2 compatibility loader reads format 2 only.
    #[error(
        "compiled artefact `{path}` is artifact format {found}, and the format-2 compatibility loader reads format 2 only{}",
        legacy_loader_hint(*.found)
    )]
    LegacyArtifactFormat { path: String, found: u32 },
    #[cfg(feature = "fs")]
    #[error("failed to read corpus provisions `{path}`: {error}")]
    ReadProvisionsFile { path: String, error: std::io::Error },
    #[error(
        "invalid expected SHA-256 pin for `{path}`: expected 64 hexadecimal digits, got `{value}`"
    )]
    InvalidExpectedSha256 { path: String, value: String },
    #[error("SHA-256 mismatch for `{path}`: expected `{expected}`, got `{actual}`")]
    ChecksumMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("failed to parse corpus provision record at `{path}` line {line}: {error}")]
    ParseProvisionRecord {
        path: String,
        line: usize,
        error: serde_json::Error,
    },
}

/// Format version stamped into every artifact this engine compiles, and the
/// only one the default loader ([`CompiledProgramArtifact::from_json_str`])
/// reads. Format 3 adds `program.interface`, `engine_build` and
/// `source_closure` to format 2 (`docs/artifact-format.md`). Missing, older
/// and newer versions are rejected, with a message that names the older
/// side; format 2 loads only through the separately named compatibility
/// loader and stays format 2 in memory.
pub const ARTIFACT_FORMAT_VERSION: u32 = 3;

/// Older formats a separately named compatibility loader reads.
pub const LEGACY_ARTIFACT_FORMATS: [u32; 1] = [LEGACY_FORMAT_2];

const LEGACY_FORMAT_2: u32 = 2;

/// The top-level keys of a format-3 artifact.
const FORMAT_3_KEYS: [&str; 6] = [
    "artifact_format_version",
    "engine_version",
    "engine_build",
    "source_closure",
    "program",
    "metadata",
];

fn legacy_loader_hint(found: u32) -> &'static str {
    if found == ARTIFACT_FORMAT_VERSION {
        "; load it with the default loader"
    } else {
        ""
    }
}

/// Which side of a format mismatch is older, and how to go on.
fn artifact_format_mismatch(
    path: &str,
    found: u32,
    supported: u32,
    artifact_engine_version: Option<&str>,
) -> String {
    let engine = format!(
        "{}, build {}",
        env!("CARGO_PKG_VERSION"),
        EngineBuild::current()
    );
    let written = artifact_engine_version.map_or_else(
        || "written by an engine that did not record its version".to_string(),
        |version| format!("written by engine {version}"),
    );
    if found > supported {
        return format!(
            "this engine ({engine}) is older than compiled artefact `{path}` (format {found}, {written}): it reads format {supported}; upgrade the engine"
        );
    }
    let ways_forward = if LEGACY_ARTIFACT_FORMATS.contains(&found) {
        format!(
            "Recompile it with this engine, or run it unchanged through the format-{found} compatibility loader (CLI `--accept-artifact-format {found}`; Rust `CompiledProgramArtifact::from_legacy_format_2_json_str`; Python `accept_artifact_format={found}`; wasm `execute_legacy_format_2`)"
        )
    } else {
        format!("Recompile it with this engine; no loader in this engine reads format {found}")
    };
    format!(
        "compiled artefact `{path}` is older than this engine: it is artifact format {found} ({written}) and this engine ({engine}) reads format {supported}. {ways_forward}"
    )
}

/// Whether an artefact load enforces mandatory relation entity typing. Only
/// the migration tool defers it, to type an artefact the loader rejects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RelationTypingGate {
    Enforce,
    DeferToMigration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompileOptions {
    /// Escalate compatible duplicate-namespace diagnostics to compile errors.
    pub strict_namespaces: bool,
    /// Escalate relation argument label diagnostics (a label that is not an
    /// UpperCamelCase entity kind, or a kind no rule in the closure uses) to
    /// compile errors. Arity is structural in every mode, and executed
    /// relations must be entity-typed in every mode (`relation_typing`).
    pub strict_relation_entities: bool,
    /// Refuse a RuleSpec program with a lowering diagnostic: an unknown key, a
    /// `match` without a fallback arm, a malformed relation argument label. It
    /// lets `unknown_relation_argument_entity` through as a warning, because a
    /// correct module can name a kind that no rule uses;
    /// `strict_relation_entities` refuses that one. It has no effect on loading
    /// an artifact.
    pub strict_rulespec: bool,
    /// Refuse a RuleSpec program with an [`InferredInput`].
    pub strict_inputs: bool,
}

impl CompileOptions {
    /// Refuse what `strict_keys()` refuses and what `strict_inputs()` refuses.
    pub const fn strict() -> Self {
        Self {
            strict_inputs: true,
            ..Self::strict_keys()
        }
    }

    /// Every compile warning is an error, but for
    /// `unknown_relation_argument_entity`, which an author cannot always
    /// repair. An [`InferredInput`] is not a warning, and stays legal.
    pub const fn strict_keys() -> Self {
        Self {
            strict_namespaces: true,
            strict_relation_entities: false,
            strict_rulespec: true,
            strict_inputs: false,
        }
    }

    /// Every [`InferredInput`] is an error, and no warning is.
    pub const fn strict_inputs() -> Self {
        Self {
            strict_namespaces: false,
            strict_relation_entities: false,
            strict_rulespec: false,
            strict_inputs: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileDiagnostic {
    pub code: &'static str,
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileDiagnosticReport {
    pub diagnostics: Vec<CompileDiagnostic>,
}

impl std::fmt::Display for CompileDiagnosticReport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 {
                formatter.write_str("\n")?;
            }
            write!(formatter, "{diagnostic}")?;
        }
        Ok(())
    }
}

impl std::fmt::Display for CompileDiagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} [{}]: {}", self.path, self.code, self.message)
    }
}

/// A compiled program. On the wire (`ArtifactWire`) the interface sits
/// inside `program`, at `program.interface`; in memory it is a field beside
/// the `ProgramSpec`, which does not change, so a raw `ExecutionRequest`
/// program never carries one.
#[derive(Clone, Debug)]
pub struct CompiledProgramArtifact {
    pub artifact_format_version: u32,
    /// The semantic version of the engine that compiled the artifact.
    pub engine_version: Option<String>,
    /// The build of the engine that compiled the artifact.
    pub engine_build: Option<EngineBuild>,
    /// The RuleSpec module texts the program was lowered from; `None` for a
    /// program compiled from a `ProgramSpec`.
    pub source_closure: Option<SourceClosure>,
    pub program: ProgramSpec,
    /// The program's entity roster, input slots and relations
    /// ([`crate::interface`]), derived by every compile. Lifetime request
    /// admission uses its input scopes; evaluators do not read it.
    pub interface: Option<ProgramInterface>,
    pub metadata: CompiledProgramMetadata,
    /// Compile-time warnings are intentionally not part of the executable
    /// artifact contract. They are available to the invoking host and emitted
    /// by `compile_summary_lines`, while serialized artifact bytes stay stable.
    pub diagnostics: Vec<CompileDiagnostic>,
    /// The inputs no module declares, sorted by slot. Known only to a compile
    /// from RuleSpec, and like `diagnostics` not serialized.
    pub inferred_inputs: Vec<InferredInput>,
}

/// A name that a formula reads as an input and no module declares. Lowering
/// makes any name it cannot resolve an input, so a misspelt rule name asks for
/// a value instead of reading the rule. It is declared when an `inputs:` block
/// of any module in the program lists it: a program has one input slot per name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InferredInput {
    pub slot: String,
    /// The names a dataset can supply it under, each with the module whose
    /// formula reads it.
    pub request_names: Vec<String>,
    /// The declared rule or input whose name is a likely correction, or the
    /// slot's own name when a rule has it but a formula reads an input there.
    pub nearest: Option<String>,
}

impl std::fmt::Display for InferredInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.request_names.join(", "))?;
        match &self.nearest {
            Some(name) if *name == self.slot => {
                formatter.write_str(" (a rule has this name, but a formula reads an input here)")
            }
            Some(name) => write!(formatter, " (did you mean `{name}`?)"),
            None => Ok(()),
        }
    }
}

fn inferred_inputs(
    model: &crate::model::Program,
    names: &crate::rulespec::RuleSpecNames,
) -> Vec<InferredInput> {
    model
        .input_read_catalog()
        .into_iter()
        .filter(|(slot, _)| !names.inputs.contains(slot))
        .map(|(slot, request_names)| InferredInput {
            nearest: names.nearest(&slot).map(str::to_string),
            slot,
            request_names,
        })
        .collect()
}

/// Which build of the engine compiled an artifact, stamped by `build.rs`.
/// Two builds with the same `engine_version` can differ here, and builds that
/// differ here write artifacts that differ in this field alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(transform = crate::interface::require_every_key)
)]
#[serde(deny_unknown_fields)]
pub struct EngineBuild {
    /// The commit the engine was built from (40 lowercase hex digits), or
    /// null when the build could not know it.
    #[serde(deserialize_with = "crate::interface::required_nullable")]
    pub commit: Option<String>,
    /// Whether the engine's `src/`, `build.rs`, `Cargo.toml` or `Cargo.lock`
    /// differed from that commit; null when unknown, and always null when
    /// `commit` is.
    #[serde(deserialize_with = "crate::interface::required_nullable")]
    pub dirty: Option<bool>,
}

const STAMPED_COMMIT: &str = env!("AXIOM_RULES_ENGINE_STAMPED_COMMIT");
const STAMPED_DIRTY: &str = env!("AXIOM_RULES_ENGINE_STAMPED_DIRTY");

impl EngineBuild {
    /// This engine's build.
    pub fn current() -> Self {
        let commit = (!STAMPED_COMMIT.is_empty()).then(|| STAMPED_COMMIT.to_string());
        let dirty = match STAMPED_DIRTY {
            "true" if commit.is_some() => Some(true),
            "false" if commit.is_some() => Some(false),
            _ => None,
        };
        Self { commit, dirty }
    }

    fn validate(&self) -> Result<(), String> {
        if let Some(commit) = &self.commit
            && !is_lower_hex(commit, 40)
        {
            return Err(format!(
                "engine_build.commit `{}` is not 40 lowercase hex digits",
                crate::spec::bounded_for_error(commit)
            ));
        }
        if self.commit.is_none() && self.dirty.is_some() {
            return Err("engine_build.dirty must be null when engine_build.commit is".to_string());
        }
        Ok(())
    }
}

/// `5d63e8f`, `5d63e8f (dirty)`, or `unknown`.
impl std::fmt::Display for EngineBuild {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.commit {
            None => formatter.write_str("unknown"),
            Some(commit) => {
                formatter.write_str(commit.get(..7).unwrap_or(commit))?;
                match self.dirty {
                    Some(true) => formatter.write_str(" (dirty)"),
                    Some(false) => Ok(()),
                    None => formatter.write_str(" (dirty unknown)"),
                }
            }
        }
    }
}

/// Which RuleSpec text an artifact was compiled from: every module text the
/// loader read to lower the program, the root included. It identifies module
/// text and nothing else; a corpus provision index, which fills `source_url`
/// fields after compilation, is not in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(transform = crate::interface::require_every_key)
)]
#[serde(deny_unknown_fields)]
pub struct SourceClosure {
    /// The root module's canonical target; null for an originless root (an
    /// in-memory string, or a composition file).
    #[serde(deserialize_with = "crate::interface::required_nullable")]
    pub root: Option<String>,
    /// One entry per module text, sorted by target, an originless root first.
    pub modules: Vec<SourceClosureModule>,
    /// `sha256:` and the SHA-256 of `axiom-rules-engine/source-closure/v1\n`
    /// followed by one `<target>\t<sha256>\n` line per module, in order
    /// (an empty target for an originless root).
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(transform = crate::interface::require_every_key)
)]
#[serde(deny_unknown_fields)]
pub struct SourceClosureModule {
    /// The module's canonical target; null for an originless root.
    #[serde(deserialize_with = "crate::interface::required_nullable")]
    pub target: Option<String>,
    /// The SHA-256 of the module's exact text, 64 lowercase hex digits.
    pub sha256: String,
}

const SOURCE_CLOSURE_DOMAIN: &str = "axiom-rules-engine/source-closure/v1\n";

impl SourceClosure {
    fn from_texts(texts: crate::rulespec::RuleSpecSourceTexts) -> Self {
        let mut modules = texts
            .modules
            .into_iter()
            .map(|(target, sha256)| SourceClosureModule { target, sha256 })
            .collect::<Vec<_>>();
        modules.sort_by(|left, right| left.target.cmp(&right.target));
        let digest = source_closure_digest(&modules);
        Self {
            root: texts.root,
            modules,
            digest,
        }
    }

    /// The shape format 3 requires: canonical targets and digests, the root
    /// among the modules, sorted unique targets, and a digest that is the
    /// digest of the listed modules. It does not read any source.
    fn validate(&self) -> Result<(), String> {
        for module in &self.modules {
            if let Some(target) = &module.target
                && crate::rulespec::validate_module_target(target).is_err()
            {
                return Err(format!(
                    "source_closure lists `{}`, which is not a canonical module target",
                    crate::rulespec::module_target_for_error(target)
                ));
            }
            if !is_lower_hex(&module.sha256, 64) {
                return Err(format!(
                    "source_closure digest `{}` is not 64 lowercase hex digits",
                    crate::spec::bounded_for_error(&module.sha256)
                ));
            }
        }
        if !self
            .modules
            .windows(2)
            .all(|pair| pair[0].target < pair[1].target)
        {
            return Err(
                "source_closure.modules must be sorted by target, without repeats".to_string(),
            );
        }
        if !self.modules.iter().any(|module| module.target == self.root) {
            return Err("source_closure.modules must list its root".to_string());
        }
        if self.root.is_some() && self.modules.iter().any(|module| module.target.is_none()) {
            return Err(
                "source_closure lists an originless module under a canonical root".to_string(),
            );
        }
        if self.digest != source_closure_digest(&self.modules) {
            return Err("source_closure.digest is not the digest of its modules".to_string());
        }
        Ok(())
    }
}

fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn source_closure_digest(modules: &[SourceClosureModule]) -> String {
    let mut preimage = SOURCE_CLOSURE_DOMAIN.as_bytes().to_vec();
    for module in modules {
        preimage.extend_from_slice(module.target.as_deref().unwrap_or("").as_bytes());
        preimage.push(b'\t');
        preimage.extend_from_slice(module.sha256.as_bytes());
        preimage.push(b'\n');
    }
    format!(
        "sha256:{}",
        crate::digest::hex(&crate::digest::sha256(&preimage))
    )
}

/// The serialized artifact. `program` repeats `ProgramSpec`'s fields in
/// order, with their serde attributes, and appends `interface`, so the block
/// sits at `program.interface` while `ProgramSpec` itself is unchanged. It
/// does not use `#[serde(flatten)]`: flattening buffers values, and the
/// buffered form cannot read the integer keys of a parameter table.
#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "CompiledProgramArtifact"))]
struct ArtifactWire {
    artifact_format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    engine_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    engine_build: Option<EngineBuild>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_closure: Option<SourceClosure>,
    program: ArtifactProgramWire,
    metadata: CompiledProgramMetadata,
}

/// `ProgramSpec` plus `interface`, as written inside an artifact.
#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "ArtifactProgram"))]
struct ArtifactProgramWire {
    /// As `ProgramSpec`'s field of the same name, first so the two serialize
    /// in the same order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    selected_year_inputs: Vec<crate::selected_year::SelectedYearInput>,
    /// Module-level metadata (source pinning, encoding provenance,
    /// validation status) carried through RuleSpec lowering for tooling and
    /// artifact pass-through. Load/compile boundaries validate it; execution
    /// semantics do not depend on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    module: Option<ModuleMetadata>,
    #[serde(default)]
    units: Vec<UnitSpec>,
    #[serde(default)]
    relations: Vec<RelationSpec>,
    #[serde(default)]
    parameters: Vec<IndexedParameterSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    interval_tables: Vec<IntervalTableSpec>,
    #[serde(default)]
    derived: Vec<DerivedSpec>,
    /// As `ProgramSpec`'s field of the same name, last of its fields so the
    /// two serialize in the same order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    input_declarations: Vec<crate::spec::InputDeclarationSpec>,
    /// The program's entity roster, input slots and relations. Lifetime request
    /// admission reads its input scopes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interface: Option<ProgramInterface>,
}

/// [`ArtifactWire`], borrowed, for serialization.
#[derive(Serialize)]
struct ArtifactWireRef<'a> {
    artifact_format_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_version: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_build: Option<&'a EngineBuild>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_closure: Option<&'a SourceClosure>,
    program: ArtifactProgramWireRef<'a>,
    metadata: &'a CompiledProgramMetadata,
}

/// [`ArtifactProgramWire`], borrowed, for serialization.
#[derive(Serialize)]
struct ArtifactProgramWireRef<'a> {
    #[serde(skip_serializing_if = "slice_is_empty")]
    selected_year_inputs: &'a [crate::selected_year::SelectedYearInput],
    #[serde(skip_serializing_if = "Option::is_none")]
    module: Option<&'a ModuleMetadata>,
    units: &'a [UnitSpec],
    relations: &'a [RelationSpec],
    parameters: &'a [IndexedParameterSpec],
    #[serde(skip_serializing_if = "slice_is_empty")]
    interval_tables: &'a [IntervalTableSpec],
    derived: &'a [DerivedSpec],
    #[serde(skip_serializing_if = "slice_is_empty")]
    input_declarations: &'a [crate::spec::InputDeclarationSpec],
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<&'a ProgramInterface>,
}

fn slice_is_empty<T>(items: &&[T]) -> bool {
    items.is_empty()
}

impl<'a> ArtifactProgramWireRef<'a> {
    fn new(program: &'a ProgramSpec, interface: Option<&'a ProgramInterface>) -> Self {
        Self {
            selected_year_inputs: &program.selected_year_inputs,
            module: program.module.as_ref(),
            units: &program.units,
            relations: &program.relations,
            parameters: &program.parameters,
            interval_tables: &program.interval_tables,
            derived: &program.derived,
            input_declarations: &program.input_declarations,
            interface,
        }
    }
}

impl Serialize for CompiledProgramArtifact {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ArtifactWireRef {
            artifact_format_version: self.artifact_format_version,
            engine_version: self.engine_version.as_ref(),
            engine_build: self.engine_build.as_ref(),
            source_closure: self.source_closure.as_ref(),
            program: ArtifactProgramWireRef::new(&self.program, self.interface.as_ref()),
            metadata: &self.metadata,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CompiledProgramArtifact {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ArtifactWire::deserialize(deserializer)?;
        Ok(Self {
            artifact_format_version: wire.artifact_format_version,
            engine_version: wire.engine_version,
            engine_build: wire.engine_build,
            source_closure: wire.source_closure,
            program: ProgramSpec {
                selected_year_inputs: wire.program.selected_year_inputs,
                module: wire.program.module,
                units: wire.program.units,
                relations: wire.program.relations,
                parameters: wire.program.parameters,
                interval_tables: wire.program.interval_tables,
                derived: wire.program.derived,
                input_declarations: wire.program.input_declarations,
            },
            interface: wire.program.interface,
            metadata: wire.metadata,
            diagnostics: Vec::new(),
            inferred_inputs: Vec::new(),
        })
    }
}

/// The artifact's schema is the wire struct's, so it describes the block at
/// `program.interface`.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for CompiledProgramArtifact {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        ArtifactWire::schema_name()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        ArtifactWire::schema_id()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ArtifactWire::json_schema(generator)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CompiledProgramMetadata {
    pub evaluation_order: Vec<String>,
    /// Advisory: the compiling engine's static scan for constructs bulk fast
    /// mode declines or cannot answer, one blocker per occurrence. Execution
    /// never reads it. Fast mode decides per request and reports
    /// any fallback in the response's `metadata.fallback_reason`. A later
    /// engine whose fast mode has since gained a listed construct still loads
    /// the artifact and keeps this value unchanged, with a
    /// `stale_fast_path_metadata` diagnostic.
    pub fast_path: FastPathMetadata,
    /// Required in format 3. Defaulted only so a format-2 artifact that
    /// predates the catalog can be read at all: the format-2 compatibility
    /// loader fills an absent one from the embedded program. A catalog that
    /// IS present is still checked against the program, so an explicit `[]`
    /// remains a mismatch rather than a way to skip the check.
    #[serde(default)]
    pub input_catalog: Vec<CompiledInputCatalogEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CompiledInputCatalogEntry {
    pub slot: String,
    pub canonical_request_name: String,
    pub request_names: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FastPathMetadata {
    /// Always `generic_bulk`.
    pub strategy: String,
    /// True exactly when `blockers` is empty.
    pub compatible: bool,
    /// One `<rule>: <reason>` entry per occurrence of a construct bulk fast
    /// mode declines or cannot answer, in rule order, each rule's formula
    /// before its versions. It is a static scan: a construct only a dead
    /// branch reaches never forces a fallback at runtime; nothing inside a
    /// relation aggregation is listed, because fast mode evaluates those on
    /// the explain interpreter; and date-valued literals, inputs and parameter
    /// values, which bulk fast mode also declines, are not listed.
    pub blockers: Vec<String>,
}

impl CompiledProgramArtifact {
    pub fn compile(program: ProgramSpec) -> Result<Self, CompileError> {
        Self::compile_with_options(program, CompileOptions::default())
    }

    pub fn compile_with_options(
        program: ProgramSpec,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        Self::compile_at(program, "<program>", options, None, None)
    }

    fn compile_rulespec_outcome(
        outcome: crate::rulespec::RuleSpecLoweringOutcome,
        path: &str,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        use crate::rulespec::{RuleSpecDiagnosticCode, RuleSpecDiagnosticReport, RuleSpecError};
        if options.strict_rulespec {
            let advisory = RuleSpecDiagnosticCode::UnknownRelationArgumentEntity;
            let mut diagnostics = outcome.diagnostics.clone();
            diagnostics.retain(|diagnostic| diagnostic.code != advisory);
            if !diagnostics.is_empty() {
                return Err(CompileError::RuleSpec {
                    path: path.to_string(),
                    error: RuleSpecError::StrictDiagnostics(RuleSpecDiagnosticReport {
                        diagnostics,
                    }),
                });
            }
        }
        let rulespec_diagnostics = outcome
            .diagnostics
            .into_iter()
            .map(|diagnostic| CompileDiagnostic {
                code: diagnostic.code.as_str(),
                path: diagnostic.path,
                message: diagnostic.message,
            })
            .collect::<Vec<_>>();
        if options.strict_relation_entities {
            let diagnostics = rulespec_diagnostics
                .iter()
                .filter(|diagnostic| {
                    matches!(
                        diagnostic.code,
                        "invalid_relation_argument_entity_shape"
                            | "unknown_relation_argument_entity"
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            if !diagnostics.is_empty() {
                return Err(CompileError::StrictRelationEntityDiagnostics(
                    CompileDiagnosticReport { diagnostics },
                ));
            }
        }

        let source_closure = outcome.source.map(SourceClosure::from_texts);
        let mut artifact = Self::compile_at(
            outcome.program,
            path,
            options,
            source_closure,
            Some(&outcome.names),
        )?;
        artifact.diagnostics.splice(0..0, rulespec_diagnostics);
        Ok(artifact)
    }

    fn compile_at(
        mut program: ProgramSpec,
        path: &str,
        options: CompileOptions,
        source_closure: Option<SourceClosure>,
        names: Option<&crate::rulespec::RuleSpecNames>,
    ) -> Result<Self, CompileError> {
        // Check depth and expansion before the metadata walk.
        program.check_expressions()?;
        program.validate_provenance()?;
        // Reject a rounding declaration on a non-currency (or undeclared) unit
        // at compile time, so a malformed artifact never ships. Execution paths
        // re-check the same invariant via `to_program`.
        crate::selected_year::validate(&program)?;
        program.validate_rounding()?;
        program.validate_effective_ranges()?;
        let diagnostics = normalize_parameter_duplicates(&mut program, path, options)?;
        let metadata = compiled_metadata(&program)?;
        let model = program.to_program()?;
        crate::relation_typing::check_program(&model).map_err(|report| {
            CompileError::RelationTyping {
                path: path.to_string(),
                report,
            }
        })?;
        let interface = crate::interface::derive_from_model(&model, &program.input_declarations)?;
        let inferred_inputs = names.map_or_else(Vec::new, |names| inferred_inputs(&model, names));
        if options.strict_inputs && !inferred_inputs.is_empty() {
            return Err(CompileError::InferredInputs {
                path: path.to_string(),
                inputs: inferred_inputs,
            });
        }
        Ok(Self {
            artifact_format_version: ARTIFACT_FORMAT_VERSION,
            engine_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            engine_build: Some(EngineBuild::current()),
            source_closure,
            program,
            interface: Some(interface),
            metadata,
            diagnostics,
            inferred_inputs,
        })
    }

    /// This program with `overrides` made to its interval tables, compiled
    /// again, so the changed tables meet every check a module's do. The
    /// result names no source closure: its modules compile to another
    /// program.
    pub fn with_interval_table_overrides(
        mut self,
        overrides: &[IntervalTableOverride],
    ) -> Result<Self, CompileError> {
        if overrides.is_empty() {
            return Ok(self);
        }
        apply_overrides(&mut self.program, overrides)?;
        let compiled = Self::compile_at(
            self.program,
            "<program>",
            CompileOptions::default(),
            None,
            None,
        )?;
        self.diagnostics.extend(compiled.diagnostics);
        Ok(Self {
            diagnostics: self.diagnostics,
            inferred_inputs: self.inferred_inputs,
            ..compiled
        })
    }

    /// The format-3 checks, after the raw shape checks of `from_json_source`:
    /// the identities' shapes, the program checks compilation runs, metadata
    /// equal to what this engine computes, relation typing, and the stored
    /// `program.interface` equal, as JSON, to what this engine derives.
    fn check_format_3(
        mut self,
        path: &str,
        options: CompileOptions,
        stored_interface: &serde_json::Value,
    ) -> Result<Self, CompileError> {
        let engine_build = self
            .engine_build
            .as_ref()
            .ok_or_else(|| invalid_artifact_contract(path, "format 3 requires `engine_build`"))?;
        engine_build
            .validate()
            .map_err(|message| invalid_artifact_contract(path, message))?;
        if let Some(source_closure) = &self.source_closure {
            source_closure
                .validate()
                .map_err(|message| invalid_artifact_contract(path, message))?;
        }
        self.program.validate_provenance()?;
        self.program.validate_rounding()?;
        self.program.validate_effective_ranges()?;
        self.diagnostics = normalize_parameter_duplicates(&mut self.program, path, options)?;
        // A derived-metadata consistency check, as in format 2, without the
        // retired fast-path rule sets: every format-3 artifact was compiled
        // under this engine's analysis.
        if self.metadata != compiled_metadata(&self.program)? {
            return Err(invalid_artifact_contract(
                path,
                "metadata does not match the compiled program",
            ));
        }
        let model = self.program.to_program()?;
        crate::relation_typing::check_program(&model).map_err(|report| {
            CompileError::RelationTyping {
                path: path.to_string(),
                report,
            }
        })?;
        // Compared as JSON so a value that deserializes to the same thing
        // but is written differently is refused too.
        let interface =
            crate::interface::derive_from_model(&model, &self.program.input_declarations)?;
        let derived = serde_json::to_value(&interface).map_err(CompileError::SerializeArtifact)?;
        if derived != *stored_interface {
            return Err(invalid_artifact_contract(
                path,
                "program.interface does not match the interface this engine derives from the embedded program",
            ));
        }
        self.interface = Some(interface);
        Ok(self)
    }

    /// The format-2 checks the default loader ran before format 3,
    /// unchanged.
    fn check_format_2(
        mut self,
        path: &str,
        options: CompileOptions,
        fill_absent_catalog: bool,
        typing: RelationTypingGate,
    ) -> Result<Self, CompileError> {
        if self.artifact_format_version != LEGACY_FORMAT_2 {
            return Err(CompileError::LegacyArtifactFormat {
                path: path.to_string(),
                found: self.artifact_format_version,
            });
        }
        self.program.validate_provenance()?;
        crate::selected_year::validate(&self.program)?;
        self.program.validate_rounding()?;
        self.program.validate_effective_ranges()?;
        self.diagnostics = normalize_parameter_duplicates(&mut self.program, path, options)?;
        // Fill an absent catalog only now, from the NORMALIZED program:
        // reconstruction runs `to_program()`, which rejects the compatible
        // duplicates normalization just collapsed. Doing this earlier turned
        // published artifacts carrying such duplicates (us-tn-snap) into load
        // failures.
        if fill_absent_catalog {
            self.metadata.input_catalog = compiled_input_catalog(&self.program)?;
        }
        // This is a derived-metadata consistency check: it proves the metadata
        // agrees with the embedded program, not that either payload is untampered.
        let expected_metadata = compiled_metadata(&self.program)?;
        if self.metadata != expected_metadata {
            // `fast_path` describes the compiling engine's fast mode, so it is
            // also accepted as computed under a retired rule set. The stored
            // copy is kept: unit aggregation digests the loaded artifact's
            // serialization, which must not change on load.
            let retired = (self.metadata.evaluation_order == expected_metadata.evaluation_order
                && self.metadata.input_catalog == expected_metadata.input_catalog)
                .then(|| retired_fast_path_rules(&self.program, &self.metadata.fast_path))
                .flatten();
            let Some(retired) = retired else {
                return Err(invalid_artifact_contract(
                    path,
                    "metadata does not match the compiled program",
                ));
            };
            self.diagnostics.push(stale_fast_path_diagnostic(
                &self.program,
                path,
                self.engine_version.as_deref(),
                retired,
            ));
        }
        if typing == RelationTypingGate::Enforce {
            crate::relation_typing::check_program(&self.program.to_program()?).map_err(
                |report| CompileError::LegacyArtifactRelationTyping {
                    path: path.to_string(),
                    report,
                },
            )?;
        }
        Ok(self)
    }

    pub fn from_rulespec_str(source: &str) -> Result<Self, CompileError> {
        Self::from_rulespec_str_with_options(source, CompileOptions::default())
    }

    pub fn from_rulespec_str_with_options(
        source: &str,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        if crate::rulespec::looks_like_rulespec_yaml(source) {
            let outcome = crate::rulespec::lower_rulespec_str_with_options(
                source,
                crate::rulespec::RuleSpecLoweringOptions::default(),
            )
            .map_err(|error| CompileError::RuleSpec {
                path: "<memory>".to_string(),
                error,
            })?;
            return Self::compile_rulespec_outcome(outcome, "<memory>", options);
        }
        if crate::rulespec::has_top_level_rules_key(source) {
            return Err(CompileError::AmbiguousRuleSpecYaml {
                path: "<memory>".to_string(),
            });
        }
        Err(CompileError::RuleSpec {
            path: "<memory>".to_string(),
            error: crate::rulespec::RuleSpecError::MissingDiscriminator,
        })
    }

    /// Compile the module at `root_target` (canonical form, for example
    /// `us:statutes/7/2015/e`), resolving every module through a
    /// host-supplied [`crate::source::ModuleSource`]. The pure counterpart of
    /// [`Self::from_rulespec_file`]: no filesystem or environment access.
    pub fn from_rulespec_with_source(
        root_target: &str,
        source: &dyn crate::source::ModuleSource,
    ) -> Result<Self, CompileError> {
        Self::from_rulespec_with_source_and_options(root_target, source, CompileOptions::default())
    }

    pub fn from_rulespec_with_source_and_options(
        root_target: &str,
        source: &dyn crate::source::ModuleSource,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        let outcome = crate::rulespec::load_rulespec_with_source_with_options(
            root_target,
            source,
            crate::rulespec::RuleSpecLoweringOptions::default(),
        )
        .map_err(|error| CompileError::RuleSpec {
            path: crate::rulespec::module_target_for_error(root_target),
            error,
        })?;
        Self::compile_rulespec_outcome(outcome, root_target, options)
    }

    #[cfg(feature = "fs")]
    pub fn from_rulespec_file(
        path: impl AsRef<Path>,
        roots: &crate::rulespec::CanonicalRuleSpecRoots,
    ) -> Result<Self, CompileError> {
        Self::from_rulespec_file_with_options(path, roots, CompileOptions::default())
    }

    #[cfg(feature = "fs")]
    pub fn from_rulespec_file_with_options(
        path: impl AsRef<Path>,
        roots: &crate::rulespec::CanonicalRuleSpecRoots,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        let p = path.as_ref();
        let outcome = crate::rulespec::load_rulespec_file_with_options(
            p,
            roots,
            crate::rulespec::RuleSpecLoweringOptions::default(),
        )
        .map_err(|error| CompileError::RuleSpec {
            path: p.display().to_string(),
            error,
        })?;
        Self::compile_rulespec_outcome(outcome, &p.display().to_string(), options)
    }

    /// Compile an originless RuleSpec composition emitted by `axiom-compose`.
    #[cfg(feature = "fs")]
    pub fn from_composed_rulespec_file(
        path: impl AsRef<Path>,
        roots: &crate::rulespec::CanonicalRuleSpecRoots,
    ) -> Result<Self, CompileError> {
        Self::from_composed_rulespec_file_with_options(path, roots, CompileOptions::default())
    }

    /// Compile an originless RuleSpec composition with explicit compatibility
    /// options.
    #[cfg(feature = "fs")]
    pub fn from_composed_rulespec_file_with_options(
        path: impl AsRef<Path>,
        roots: &crate::rulespec::CanonicalRuleSpecRoots,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        let p = path.as_ref();
        let outcome = crate::rulespec::load_composed_rulespec_file_with_options(
            p,
            roots,
            crate::rulespec::RuleSpecLoweringOptions::default(),
        )
        .map_err(|error| CompileError::RuleSpec {
            path: p.display().to_string(),
            error,
        })?;
        Self::compile_rulespec_outcome(outcome, &p.display().to_string(), options)
    }

    pub fn from_json_str(source: &str) -> Result<Self, CompileError> {
        Self::from_json_str_with_options(source, CompileOptions::default())
    }

    /// [`Self::from_json_str`] using `path` in diagnostics (for single-read file loaders).
    pub fn from_json_str_named(source: &str, path: &str) -> Result<Self, CompileError> {
        Self::from_json_source(source, path, CompileOptions::default())
    }

    pub fn from_json_str_with_options(
        source: &str,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        Self::from_json_source(source, "<memory>", options)
    }

    #[cfg(feature = "fs")]
    pub fn from_json_file(path: impl AsRef<Path>) -> Result<Self, CompileError> {
        Self::from_json_file_with_options(path, CompileOptions::default())
    }

    #[cfg(feature = "fs")]
    pub fn from_json_file_with_options(
        path: impl AsRef<Path>,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        let path = path.as_ref();
        let source = fs::read_to_string(path).map_err(|error| CompileError::ReadArtifactFile {
            path: path.display().to_string(),
            error,
        })?;
        Self::from_json_source(&source, &path.display().to_string(), options)
    }

    #[cfg(feature = "fs")]
    pub fn from_json_file_verified(
        path: impl AsRef<Path>,
        expected_sha256: &str,
    ) -> Result<Self, CompileError> {
        Self::from_json_file_with_options_verified(path, CompileOptions::default(), expected_sha256)
    }

    #[cfg(feature = "fs")]
    pub fn from_json_file_with_options_verified(
        path: impl AsRef<Path>,
        options: CompileOptions,
        expected_sha256: &str,
    ) -> Result<Self, CompileError> {
        let path = path.as_ref();
        let shown = path.display().to_string();
        let expected = validate_expected_sha256(expected_sha256, &shown)?;
        let bytes = fs::read(path).map_err(|error| CompileError::ReadArtifactFile {
            path: shown.clone(),
            error,
        })?;
        verify_bytes_sha256(&bytes, &expected, &shown)?;
        let source = String::from_utf8(bytes).map_err(|error| CompileError::ReadArtifactFile {
            path: shown.clone(),
            error: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        })?;
        Self::from_json_source(&source, &shown, options)
    }

    #[cfg(feature = "fs")]
    pub fn write_json_file(&self, path: impl AsRef<Path>) -> Result<(), CompileError> {
        let path = path.as_ref();
        let json = serde_json::to_string_pretty(self).map_err(CompileError::SerializeArtifact)?;
        fs::write(path, json).map_err(|error| CompileError::WriteArtifactFile {
            path: path.display().to_string(),
            error,
        })
    }

    /// The default loader: format 3 only. A missing version is a parse
    /// error, as before format 3; any other version is refused with a
    /// message naming the older side.
    fn from_json_source(
        source: &str,
        path: &str,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        let value = parse_artifact_json(source, path)?;
        let Some(found) = declared_format(&value) else {
            return Err(deserialize_artifact::<Self>(value, path)
                .err()
                .unwrap_or_else(|| {
                    invalid_artifact_contract(path, "artifact_format_version must be an integer")
                }));
        };
        if found != ARTIFACT_FORMAT_VERSION {
            return Err(CompileError::UnsupportedArtifactFormatVersion {
                path: path.to_string(),
                found,
                supported: ARTIFACT_FORMAT_VERSION,
                artifact_engine_version: value
                    .get("engine_version")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            });
        }
        validate_format_3_shape(&value, path)?;
        validate_raw_artifact_contract(&value, path)?;
        let stored_interface = value["program"]["interface"].clone();
        let artifact: Self = deserialize_artifact(value, path)?;
        // Validate the deserialized expressions before walking the program.
        artifact.program.check_expressions()?;
        artifact.check_format_3(path, options, &stored_interface)
    }

    /// The format-2 compatibility loader. It reads format 2 only, with every
    /// format-2 dialect tolerance the default loader had before format 3: a
    /// null `program.extends`, an absent `metadata.input_catalog` (filled
    /// from the program after duplicate parameters are normalized), an
    /// absent `engine_version`, `metadata.fast_path` computed under a retired
    /// rule set (kept, with a `stale_fast_path_metadata` diagnostic), and the
    /// relation typing gate with its pointer to `migrate artifact`. It
    /// refuses a format-2 payload carrying `program.interface`,
    /// `program.input_declarations`, `engine_build` or `source_closure`.
    ///
    /// The result is still format 2: `artifact_format_version` is 2 and
    /// `interface`, `engine_build` and `source_closure` are `None`, so nothing
    /// downstream can mistake it for a format-3 artifact. It serializes as
    /// the format-2 loader's result did, except where a dialect is
    /// normalized.
    pub fn from_legacy_format_2_json_str(source: &str) -> Result<Self, CompileError> {
        Self::from_legacy_format_2_json_str_with_options(source, CompileOptions::default())
    }

    /// [`Self::from_legacy_format_2_json_str`] using `path` in diagnostics (for single-read file loaders).
    pub fn from_legacy_format_2_json_str_named(
        source: &str,
        path: &str,
    ) -> Result<Self, CompileError> {
        Self::from_format_2_source(
            source,
            path,
            CompileOptions::default(),
            RelationTypingGate::Enforce,
        )
    }

    pub fn from_legacy_format_2_json_str_with_options(
        source: &str,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        Self::from_format_2_source(source, "<memory>", options, RelationTypingGate::Enforce)
    }

    /// [`Self::from_legacy_format_2_json_str`] for a file.
    #[cfg(feature = "fs")]
    pub fn from_legacy_format_2_json_file(path: impl AsRef<Path>) -> Result<Self, CompileError> {
        Self::from_legacy_format_2_json_file_with_options(path, CompileOptions::default())
    }

    #[cfg(feature = "fs")]
    pub fn from_legacy_format_2_json_file_with_options(
        path: impl AsRef<Path>,
        options: CompileOptions,
    ) -> Result<Self, CompileError> {
        let path = path.as_ref();
        let source = fs::read_to_string(path).map_err(|error| CompileError::ReadArtifactFile {
            path: path.display().to_string(),
            error,
        })?;
        Self::from_format_2_source(
            &source,
            &path.display().to_string(),
            options,
            RelationTypingGate::Enforce,
        )
    }

    /// [`Self::from_legacy_format_2_json_file`] with pre-parse SHA-256 verification.
    #[cfg(feature = "fs")]
    pub fn from_legacy_format_2_json_file_verified(
        path: impl AsRef<Path>,
        expected_sha256: &str,
    ) -> Result<Self, CompileError> {
        Self::from_legacy_format_2_json_file_with_options_verified(
            path,
            CompileOptions::default(),
            expected_sha256,
        )
    }

    #[cfg(feature = "fs")]
    pub fn from_legacy_format_2_json_file_with_options_verified(
        path: impl AsRef<Path>,
        options: CompileOptions,
        expected_sha256: &str,
    ) -> Result<Self, CompileError> {
        let path = path.as_ref();
        let shown = path.display().to_string();
        let expected = validate_expected_sha256(expected_sha256, &shown)?;
        let bytes = fs::read(path).map_err(|error| CompileError::ReadArtifactFile {
            path: shown.clone(),
            error,
        })?;
        verify_bytes_sha256(&bytes, &expected, &shown)?;
        let source = String::from_utf8(bytes).map_err(|error| CompileError::ReadArtifactFile {
            path: shown.clone(),
            error: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        })?;
        Self::from_format_2_source(&source, &shown, options, RelationTypingGate::Enforce)
    }

    /// Load a format-2 artefact without the mandatory relation typing gate,
    /// so the migration tool can type an artefact the loader would reject.
    /// Every other contract check still runs.
    pub(crate) fn from_json_str_for_relation_migration(
        source: &str,
        path: &str,
    ) -> Result<Self, CompileError> {
        Self::from_format_2_source(
            source,
            path,
            CompileOptions::default(),
            RelationTypingGate::DeferToMigration,
        )
    }

    /// Format 2, with every dialect tolerance the default loader had before
    /// format 3.
    fn from_format_2_source(
        source: &str,
        path: &str,
        options: CompileOptions,
        typing: RelationTypingGate,
    ) -> Result<Self, CompileError> {
        let value = parse_artifact_json(source, path)?;
        if let Some(found) = declared_format(&value)
            && found != LEGACY_FORMAT_2
        {
            return Err(CompileError::LegacyArtifactFormat {
                path: path.to_string(),
                found,
            });
        }
        reject_format_3_additions(&value, path)?;
        validate_raw_artifact_contract(&value, path)?;
        // Absence, not emptiness. `#[serde(default)]` cannot tell an omitted
        // catalog from an explicit `[]`, and the two must not be treated alike:
        // an artifact that never carried the field is readable, while one
        // asserting an empty catalog over a program with inputs is making a
        // false claim the consistency check below has to catch. The fill
        // itself happens inside `check_format_2`, AFTER duplicate
        // normalization: reconstructing the catalog needs `to_program()`,
        // which rejects the compatible duplicates normalization exists to
        // collapse (published us-tn-snap carries them).
        let catalog_absent = value
            .get("metadata")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|metadata| !metadata.contains_key("input_catalog"));
        let artifact: Self = deserialize_artifact(value, path)?;
        // Validate the deserialized expressions before walking the program.
        artifact.program.check_expressions()?;
        artifact.check_format_2(path, options, catalog_absent, typing)
    }

    /// Resolve each rule's and parameter's `corpus_citation_path` to a
    /// `source_url` through a corpus provision index, filling only entries
    /// whose `source_url` is not already set (an inline URL always wins).
    /// Returns how many URLs were filled. Purely a lookup over the given
    /// index — no network, no clock — so the same artifact plus the same
    /// provisions always produce byte-identical output.
    pub fn resolve_source_urls(&mut self, provisions: &CorpusProvisionIndex) -> usize {
        let mut resolved = 0;
        let mut fill = |citation_path: &Option<String>, source_url: &mut Option<String>| {
            if source_url.is_some() {
                return;
            }
            let Some(url) = citation_path
                .as_deref()
                .and_then(|citation_path| provisions.source_url(citation_path))
            else {
                return;
            };
            *source_url = Some(url.to_string());
            resolved += 1;
        };
        for parameter in &mut self.program.parameters {
            fill(&parameter.corpus_citation_path, &mut parameter.source_url);
        }
        for table in &mut self.program.interval_tables {
            fill(&table.corpus_citation_path, &mut table.source_url);
        }
        for derived in &mut self.program.derived {
            fill(&derived.corpus_citation_path, &mut derived.source_url);
        }
        resolved
    }
}

const DUPLICATE_PARAMETER_DIAGNOSTIC: &str = "duplicate_parameter_name";
fn normalize_parameter_duplicates(
    program: &mut ProgramSpec,
    path: &str,
    options: CompileOptions,
) -> Result<Vec<CompileDiagnostic>, CompileError> {
    let mut normalized: Vec<IndexedParameterSpec> = Vec::with_capacity(program.parameters.len());
    let mut positions = BTreeMap::<String, usize>::new();
    let mut diagnostics = Vec::new();

    for parameter in std::mem::take(&mut program.parameters) {
        let Some(position) = positions.get(&parameter.name).copied() else {
            positions.insert(parameter.name.clone(), normalized.len());
            normalized.push(parameter);
            continue;
        };

        let existing = &mut normalized[position];
        let declaration = parameter_declaration_label(&parameter);
        if let Some(reason) = incompatible_parameter_reason(existing, &parameter) {
            return Err(CompileError::ConflictingParameterDeclarations {
                path: path.to_string(),
                name: parameter.name,
                declaration,
                reason,
            });
        }
        if options.strict_namespaces {
            return Err(CompileError::DuplicateParameterDeclaration {
                path: path.to_string(),
                name: parameter.name,
                declaration,
            });
        }

        diagnostics.push(CompileDiagnostic {
            code: DUPLICATE_PARAMETER_DIAGNOSTIC,
            path: path.to_string(),
            message: format!(
                "duplicate parameter `{}` declarations ({declaration}) are currently compatible and were merged; merge them into one declaration or rename one. Strict namespace mode treats this warning as an error",
                parameter.name,
            ),
        });
        existing.versions.extend(parameter.versions);
        existing.versions.sort_by(|left, right| {
            left.effective_from
                .cmp(&right.effective_from)
                .then_with(|| left.effective_to.cmp(&right.effective_to))
        });
        existing.versions.dedup();
    }

    program.parameters = normalized;
    Ok(diagnostics)
}

fn parameter_declaration_label(parameter: &IndexedParameterSpec) -> String {
    parameter.id.as_deref().map_or_else(
        || "no retained public id".to_string(),
        |id| format!("retained public id `{id}`"),
    )
}

fn incompatible_parameter_reason(
    existing: &IndexedParameterSpec,
    duplicate: &IndexedParameterSpec,
) -> Option<String> {
    for (field, matches) in [
        ("public id", existing.id == duplicate.id),
        ("unit", existing.unit == duplicate.unit),
        ("index slot", existing.indexed_by == duplicate.indexed_by),
        ("source", existing.source == duplicate.source),
        ("source URL", existing.source_url == duplicate.source_url),
        (
            "corpus citation path",
            existing.corpus_citation_path == duplicate.corpus_citation_path,
        ),
    ] {
        if !matches {
            return Some(format!("declarations disagree on {field}"));
        }
    }

    for left in &existing.versions {
        for right in &duplicate.versions {
            if parameter_versions_overlap(left, right) && left.values != right.values {
                return Some(format!(
                    "overlapping version ranges {} and {} assign different values",
                    parameter_version_interval(left),
                    parameter_version_interval(right)
                ));
            }
        }
    }
    None
}

fn parameter_versions_overlap(left: &ParameterVersionSpec, right: &ParameterVersionSpec) -> bool {
    left.effective_to
        .is_none_or(|end| right.effective_from <= end)
        && right
            .effective_to
            .is_none_or(|end| left.effective_from <= end)
}

fn parameter_version_interval(version: &ParameterVersionSpec) -> String {
    format!(
        "{}..{}",
        version.effective_from,
        version
            .effective_to
            .map_or_else(|| "open".to_string(), |date| date.to_string())
    )
}

fn compiled_metadata(program: &ProgramSpec) -> Result<CompiledProgramMetadata, CompileError> {
    Ok(CompiledProgramMetadata {
        evaluation_order: evaluation_order(program)?,
        fast_path: fast_path_metadata(program),
        input_catalog: compiled_input_catalog(program)?,
    })
}

fn compiled_input_catalog(
    program: &ProgramSpec,
) -> Result<Vec<CompiledInputCatalogEntry>, crate::spec::SpecError> {
    // This deterministic catalog describes accepted runtime input names and
    // slots. It is not a source manifest and contains no source paths or hashes.
    Ok(program
        .to_program()?
        .input_catalog()
        .into_iter()
        .map(|(slot, request_names)| {
            let canonical_request_name = canonical_request_name(&slot, &request_names).to_string();
            CompiledInputCatalogEntry {
                slot,
                canonical_request_name,
                request_names,
            }
        })
        .collect())
}

/// The catalog's preferred request name for `slot`: the bare slot when it is
/// one of the names, else the first of them.
pub(crate) fn canonical_request_name<'a>(slot: &str, request_names: &'a [String]) -> &'a str {
    request_names
        .iter()
        .find(|request_name| request_name.as_str() == slot)
        .or_else(|| request_names.first())
        .expect("every discovered input slot has an owning request name")
}

/// Read an artifact's JSON with the loader's nesting budget,
/// [`MAX_JSON_DEPTH`], so every artifact `compile` writes loads.
fn parse_artifact_json(source: &str, path: &str) -> Result<serde_json::Value, CompileError> {
    crate::json::from_str(source).map_err(|error| CompileError::DeserializeArtifact {
        path: path.to_string(),
        error,
    })
}

fn deserialize_artifact<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
    path: &str,
) -> Result<T, CompileError> {
    serde_json::from_value(value).map_err(|error| CompileError::DeserializeArtifact {
        path: path.to_string(),
        error,
    })
}

/// The artifact's declared format, when it is a `u32`.
fn declared_format(value: &serde_json::Value) -> Option<u32> {
    value
        .get("artifact_format_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
}

/// The keys format 3 closes or requires, checked on the raw JSON before it
/// is read: a closed top-level key set; `engine_version`, `engine_build`,
/// `program.interface` and `metadata.input_catalog` present; and
/// `program.extends` refused outright, null included.
fn validate_format_3_shape(value: &serde_json::Value, path: &str) -> Result<(), CompileError> {
    let Some(artifact) = value.as_object() else {
        return Err(invalid_artifact_contract(
            path,
            "an artifact is a JSON object",
        ));
    };
    if let Some(key) = artifact
        .keys()
        .find(|key| !FORMAT_3_KEYS.contains(&key.as_str()))
    {
        return Err(invalid_artifact_contract(
            path,
            format!(
                "unknown top-level key `{}`; format 3 has only {}",
                crate::spec::bounded_for_error(key),
                FORMAT_3_KEYS
                    .iter()
                    .map(|key| format!("`{key}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    let object = |key: &str| artifact.get(key).and_then(serde_json::Value::as_object);
    if !artifact
        .get("engine_version")
        .is_some_and(serde_json::Value::is_string)
    {
        return Err(invalid_artifact_contract(
            path,
            "format 3 requires `engine_version`, a string",
        ));
    }
    if object("engine_build").is_none() {
        return Err(invalid_artifact_contract(
            path,
            "format 3 requires `engine_build`, an object",
        ));
    }
    if artifact.contains_key("source_closure") && object("source_closure").is_none() {
        return Err(invalid_artifact_contract(
            path,
            "`source_closure` is an object when present",
        ));
    }
    let Some(program) = object("program") else {
        return Err(invalid_artifact_contract(
            path,
            "format 3 requires `program`",
        ));
    };
    if program.contains_key("extends") {
        return Err(invalid_artifact_contract(
            path,
            "program.extends was removed; compose before compilation",
        ));
    }
    if !program
        .get("interface")
        .is_some_and(serde_json::Value::is_object)
    {
        return Err(invalid_artifact_contract(
            path,
            "format 3 requires `program.interface`, an object",
        ));
    }
    if !object("metadata").is_some_and(|metadata| metadata.contains_key("input_catalog")) {
        return Err(invalid_artifact_contract(
            path,
            "format 3 requires `metadata.input_catalog`",
        ));
    }
    Ok(())
}

/// A format-2 payload carrying one of format 3's additions is neither
/// format, so the compatibility loader refuses it rather than drop the
/// addition.
fn reject_format_3_additions(value: &serde_json::Value, path: &str) -> Result<(), CompileError> {
    let carried = ["engine_build", "source_closure"]
        .into_iter()
        .find(|key| value.get(key).is_some())
        .or_else(|| {
            let program = value.get("program")?;
            [
                ("interface", "program.interface"),
                ("input_declarations", "program.input_declarations"),
                ("interval_tables", "program.interval_tables"),
            ]
            .into_iter()
            .find(|(key, _)| program.get(key).is_some())
            .map(|(_, location)| location)
        });
    match carried {
        Some(key) => Err(invalid_artifact_contract(
            path,
            format!("a format-2 artifact cannot carry `{key}`, which only format 3 has"),
        )),
        None => Ok(()),
    }
}

fn validate_raw_artifact_contract(
    value: &serde_json::Value,
    path: &str,
) -> Result<(), CompileError> {
    if let Some(program) = value.get("program").and_then(serde_json::Value::as_object) {
        // `extends` carries unresolved inheritance, which is what the hard cut
        // removed. A null is not inheritance: engines on the v0.1 maintenance
        // line serialize the field unconditionally, so every artifact they built
        // says `"extends": null` while being fully composed. Rejecting on the
        // key rather than on a value locks out artifacts that satisfy the
        // contract — which is why released v0.2.0 cannot load any published
        // artifact today.
        if program
            .get("extends")
            .is_some_and(|extends| !extends.is_null())
        {
            return Err(invalid_artifact_contract(
                path,
                "program.extends was removed; compose before compilation",
            ));
        }
        if program
            .get("module")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|module| module.contains_key("id"))
        {
            return Err(invalid_artifact_contract(
                path,
                "program.module.id was removed; canonical source target is the sole identity",
            ));
        }
    }
    // A column the next check would report as a malformed citation.
    if let Some(program) = value.get("program") {
        check_artifact_column_names(program).map_err(crate::spec::SpecError::from)?;
    }
    validate_raw_provenance_value(value, path)
}

fn validate_raw_provenance_value(
    value: &serde_json::Value,
    path: &str,
) -> Result<(), CompileError> {
    match value {
        serde_json::Value::Object(mapping) => {
            if mapping.contains_key("corpus_citation_paths") {
                return Err(invalid_artifact_contract(
                    path,
                    "plural corpus_citation_paths was removed",
                ));
            }
            if let Some(citation_path) = mapping.get("corpus_citation_path") {
                let Some(citation_path) = citation_path.as_str() else {
                    return Err(invalid_artifact_contract(
                        path,
                        "corpus_citation_path must be a string",
                    ));
                };
                if !crate::rulespec::is_canonical_corpus_citation_path(citation_path) {
                    return Err(invalid_artifact_contract(
                        path,
                        format!(
                            "non-canonical corpus_citation_path `{}`",
                            crate::spec::bounded_for_error(citation_path)
                        ),
                    ));
                }
            }
            if let Some(digest) = mapping.get("source_sha256") {
                let Some(digest) = digest.as_str() else {
                    return Err(invalid_artifact_contract(
                        path,
                        "source_sha256 must be a string",
                    ));
                };
                if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err(invalid_artifact_contract(
                        path,
                        format!(
                            "invalid source_sha256 `{}`",
                            crate::spec::bounded_for_error(digest)
                        ),
                    ));
                }
            }
            if let Some(verification) = mapping.get("source_verification") {
                let Some(verification) = verification.as_object() else {
                    return Err(invalid_artifact_contract(
                        path,
                        "source_verification must be an exact mapping",
                    ));
                };
                if !verification.contains_key("corpus_citation_path")
                    || verification.keys().any(|key| {
                        !matches!(
                            key.as_str(),
                            "corpus_citation_path" | "source_sha256" | "upstream_source_check"
                        )
                    })
                {
                    return Err(invalid_artifact_contract(
                        path,
                        "source_verification requires one singular corpus_citation_path and permits only optional source_sha256 and upstream_source_check metadata",
                    ));
                }
            }
            for nested in mapping.values() {
                validate_raw_provenance_value(nested, path)?;
            }
        }
        serde_json::Value::Array(sequence) => {
            for nested in sequence {
                validate_raw_provenance_value(nested, path)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn invalid_artifact_contract(path: &str, message: impl Into<String>) -> CompileError {
    CompileError::InvalidArtifactContract {
        path: path.to_string(),
        message: message.into(),
    }
}

/// An index of corpus provision records, mapping a `citation_path` (the join
/// key modules declare as `source_verification.corpus_citation_path`) to the
/// provision's `source_url`. Built from the JSONL provision files published
/// in axiom-corpus (`data/corpus/provisions/**/*.jsonl`); records without a
/// `citation_path` or `source_url` are skipped. When the same citation path
/// appears more than once, the record loaded later wins, so loading dated
/// snapshot files in sorted order keeps the newest snapshot's URL —
/// deterministically, since the input order alone decides.
#[derive(Clone, Debug, Default)]
pub struct CorpusProvisionIndex {
    urls: BTreeMap<String, String>,
}

/// The subset of a corpus provision record the join reads. Every other field
/// in the JSONL record is ignored.
#[derive(Deserialize)]
struct ProvisionRecord {
    #[serde(default)]
    citation_path: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
}

impl CorpusProvisionIndex {
    /// The `source_url` recorded for `citation_path`, if any.
    pub fn source_url(&self, citation_path: &str) -> Option<&str> {
        self.urls.get(citation_path).map(String::as_str)
    }

    /// Number of citation paths with a resolvable URL.
    pub fn len(&self) -> usize {
        self.urls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.urls.is_empty()
    }

    /// Add every record in a JSONL provisions document. `path` names the
    /// document for error reporting only. Blank lines are skipped; a line
    /// that is not a JSON object is an error.
    pub fn add_jsonl_str(&mut self, text: &str, path: &str) -> Result<(), CompileError> {
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let record: ProvisionRecord =
                serde_json::from_str(line).map_err(|error| CompileError::ParseProvisionRecord {
                    path: path.to_string(),
                    line: index + 1,
                    error,
                })?;
            let (Some(citation_path), Some(source_url)) = (record.citation_path, record.source_url)
            else {
                continue;
            };
            self.urls.insert(citation_path, source_url);
        }
        Ok(())
    }

    /// Add provision records from `path`: a JSONL file, or a directory
    /// scanned recursively for `*.jsonl` files in sorted path order (so a
    /// directory of dated snapshots loads deterministically, newest last).
    #[cfg(feature = "fs")]
    pub fn add_path(&mut self, path: impl AsRef<Path>) -> Result<(), CompileError> {
        let path = path.as_ref();
        let read_error = |error: std::io::Error| CompileError::ReadProvisionsFile {
            path: path.display().to_string(),
            error,
        };
        if path.is_dir() {
            let mut files = Vec::new();
            collect_jsonl_files(path, &mut files).map_err(read_error)?;
            files.sort();
            for file in files {
                self.add_path(&file)?;
            }
            return Ok(());
        }
        let text = fs::read_to_string(path).map_err(read_error)?;
        self.add_jsonl_str(&text, &path.display().to_string())
    }

    /// Add one corpus provisions JSONL file after verifying its raw bytes against `expected_sha256`.
    #[cfg(feature = "fs")]
    pub fn add_path_verified(
        &mut self,
        path: impl AsRef<Path>,
        expected_sha256: &str,
    ) -> Result<(), CompileError> {
        let path = path.as_ref();
        let shown = path.display().to_string();
        let expected = validate_expected_sha256(expected_sha256, &shown)?;
        let read_error = |error: std::io::Error| CompileError::ReadProvisionsFile {
            path: shown.clone(),
            error,
        };
        if path.is_dir() {
            return Err(read_error(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cannot verify a directory against a single-file SHA-256 digest",
            )));
        }
        let bytes = fs::read(path).map_err(read_error)?;
        verify_bytes_sha256(&bytes, &expected, &shown)?;
        let text = String::from_utf8(bytes).map_err(|error| {
            read_error(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        })?;
        self.add_jsonl_str(&text, &shown)
    }

    /// Build an index from `paths`, each a JSONL file or a directory of
    /// them, loaded in the order given.
    #[cfg(feature = "fs")]
    pub fn from_paths(
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Self, CompileError> {
        let mut index = Self::default();
        for path in paths {
            index.add_path(path)?;
        }
        Ok(index)
    }
}

/// Compute the lowercase 64-character hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    crate::digest::sha256_hex(bytes)
}

/// Validate and normalize an expected 64-character hexadecimal SHA-256 pin.
///
/// Trims surrounding whitespace and normalizes ASCII uppercase hex to lowercase
/// so caller-supplied CLI/env pins are accepted uniformly without silently
/// ignoring malformed values.
pub fn validate_expected_sha256(expected_sha256: &str, path: &str) -> Result<String, CompileError> {
    crate::digest::normalize_sha256(expected_sha256).ok_or_else(|| {
        CompileError::InvalidExpectedSha256 {
            path: path.to_string(),
            value: crate::spec::bounded_for_error(expected_sha256),
        }
    })
}

/// Verify raw bytes against a 64-character hexadecimal SHA-256 digest before parsing.
///
/// Accepts surrounding whitespace and ASCII uppercase hex (normalized via
/// [`validate_expected_sha256`]).
pub fn verify_bytes_sha256(
    bytes: &[u8],
    expected_sha256: &str,
    path: &str,
) -> Result<(), CompileError> {
    let expected = validate_expected_sha256(expected_sha256, path)?;
    let actual = crate::digest::sha256_hex(bytes);
    if actual != expected {
        return Err(CompileError::ChecksumMismatch {
            path: path.to_string(),
            expected,
            actual,
        });
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn collect_jsonl_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_jsonl_files(&path, files)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            files.push(path);
        }
    }
    Ok(())
}

/// Check that a program's derived-rule and relation-derivation graphs are
/// closed and acyclic, as compilation does, including cycles routed through
/// derived relations. The evaluators recurse through this graph, so a request
/// carrying a raw `ProgramSpec` must pass this check before execution; a
/// cycle would otherwise recurse until the stack overflows.
pub(crate) fn validate_dependency_graph(program: &ProgramSpec) -> Result<(), CompileError> {
    evaluation_order(program).map(|_| ())
}

#[cfg(test)]
mod evaluation_order_reference;
#[cfg(test)]
mod evaluation_order_tests;

fn evaluation_order(program: &ProgramSpec) -> Result<Vec<String>, CompileError> {
    let mut derived_names = HashSet::new();
    for derived in &program.derived {
        if !derived_names.insert(derived.name.clone()) {
            return Err(CompileError::DuplicateDerivedRule {
                name: derived.name.clone(),
            });
        }
    }
    validate_relation_derivation_graph(program)?;
    let relation_dependencies = relation_derivation_dependencies(program, &derived_names)?;

    // Kahn's algorithm over the rules and the derived relations they count or
    // sum over. A rule waits for each rule it reads and for each such
    // relation; a relation waits for the rules its predicate reads. One node
    // per relation keeps the graph linear in the program: copying the
    // relation's predicate rules into every rule that aggregates over it cost
    // (aggregating rules) x (predicate rules) edges.
    let rule_positions = program
        .derived
        .iter()
        .enumerate()
        .map(|(position, derived)| (derived.name.as_str(), position))
        .collect::<HashMap<_, _>>();
    // rule_readers[x]: the rules that read rule x directly.
    let mut rule_readers = vec![Vec::new(); program.derived.len()];
    // predicate_readers[x]: the relations whose predicate reads rule x.
    let mut predicate_readers = vec![Vec::new(); program.derived.len()];
    let mut rule_waiting = vec![0_usize; program.derived.len()];
    // A relation whose predicate reads no rule never waits, so it gets no node.
    let mut relation_nodes = HashMap::new();
    let mut relation_waiting = Vec::new();
    for (relation, rules) in &relation_dependencies {
        if rules.is_empty() {
            continue;
        }
        let node = relation_waiting.len();
        relation_nodes.insert(relation.as_str(), node);
        relation_waiting.push(rules.len());
        for rule in rules {
            // Every rule a predicate reads exists: checked above.
            predicate_readers[rule_positions[rule.as_str()]].push(node);
        }
    }
    // relation_aggregators[r]: the rules that count or sum over relation r.
    let mut relation_aggregators = vec![Vec::new(); relation_waiting.len()];

    for (position, derived) in program.derived.iter().enumerate() {
        let (dependencies, aggregated_relations) = derived_dependencies(derived);
        // The smallest, so a rule with several unknown dependencies always
        // reports the same one. The rules a relation's predicate reads were
        // checked above, so they cannot be it.
        if let Some(dependency) = dependencies
            .iter()
            .filter(|dependency| !derived_names.contains(*dependency))
            .min()
        {
            return Err(CompileError::UnknownDerivedDependency {
                derived: derived.name.clone(),
                dependency: dependency.clone(),
            });
        }
        for dependency in &dependencies {
            rule_readers[rule_positions[dependency.as_str()]].push(position);
        }
        rule_waiting[position] = dependencies.len();
        // Base and unknown relations wait for nothing.
        for relation in &aggregated_relations {
            if let Some(&node) = relation_nodes.get(relation.as_str()) {
                relation_aggregators[node].push(position);
                rule_waiting[position] += 1;
            }
        }
    }

    let mut ready = program
        .derived
        .iter()
        .zip(&rule_waiting)
        .filter_map(|(derived, waiting)| (*waiting == 0).then_some(derived.name.as_str()))
        .collect::<BTreeSet<&str>>();
    let mut order = Vec::with_capacity(program.derived.len());

    while let Some(name) = ready.pop_first() {
        order.push(name.to_string());
        let position = rule_positions[name];
        let mut satisfy = |rule: usize| {
            rule_waiting[rule] -= 1;
            if rule_waiting[rule] == 0 {
                ready.insert(program.derived[rule].name.as_str());
            }
        };
        for &reader in &rule_readers[position] {
            satisfy(reader);
        }
        // A relation is satisfied the moment its last predicate rule is
        // ordered, so each rule becomes ready exactly when the last rule it
        // waits on, directly or through a relation, is ordered: the ready set,
        // and so the order, is the one the rule-to-rule graph gave.
        for &relation in &predicate_readers[position] {
            relation_waiting[relation] -= 1;
            if relation_waiting[relation] == 0 {
                for &aggregator in &relation_aggregators[relation] {
                    satisfy(aggregator);
                }
            }
        }
    }

    if order.len() != program.derived.len() {
        let cycle = program
            .derived
            .iter()
            .zip(&rule_waiting)
            .filter_map(|(derived, waiting)| (*waiting > 0).then_some(derived.name.as_str()))
            .collect::<BTreeSet<&str>>()
            .into_iter()
            .collect::<Vec<&str>>()
            .join(", ");
        return Err(CompileError::CyclicDependency { cycle });
    }

    // Published programs retain the exact order above. Atom programs were
    // unreadable by earlier engines; their order additionally follows atom
    // targets and their source/predicate dependencies in the combined graph.
    let atom_order = reject_relation_routed_cycles(program, &rule_readers)?;
    Ok(atom_order.unwrap_or(order))
}

/// Refuse a rule that depends on itself through derived relations: `e`
/// counts over `R`, and `R`'s membership depends on `e` through its predicate,
/// its source relation, or a relation its predicate names (by
/// `relation_member`, `count_related` or `sum_related`). The order above
/// follows only a derived relation's own predicate, so such a cycle passed it
/// and the evaluators recursed until the stack overflowed. This walks one
/// graph of rules and derived relations; every version of a rule counts, as it
/// does above. Base relations depend on nothing, so a program without derived
/// relations has no such cycle. For programs using atoms, this same walk
/// returns the smallest-ready-rule order through all these relation edges.
/// Other programs keep their published metadata order exactly.
///
/// `rule_readers[x]` lists, by position, the rules that read rule `x`
/// directly: the rule-to-rule edges of the order above. That order also makes
/// a rule wait for the rules read by the predicate of a relation it counts or
/// sums over; each such wait is a path through that relation here, so
/// leaving it out changes no verdict.
fn reject_relation_routed_cycles(
    program: &ProgramSpec,
    rule_readers: &[Vec<usize>],
) -> Result<Option<Vec<String>>, CompileError> {
    if program
        .relations
        .iter()
        .all(|relation| relation.derivation.is_none())
    {
        return Ok(None);
    }
    // Nodes are rules, then derived relations, by position. Rules and
    // relations have separate namespaces.
    let rule_nodes = program
        .derived
        .iter()
        .enumerate()
        .map(|(index, derived)| (derived.name.as_str(), index))
        .collect::<HashMap<_, _>>();
    let derived_relations = program
        .relations
        .iter()
        .filter(|relation| relation.derivation.is_some())
        .collect::<Vec<_>>();
    let relation_nodes = derived_relations
        .iter()
        .enumerate()
        .map(|(offset, relation)| (relation.name.as_str(), program.derived.len() + offset))
        .collect::<HashMap<_, _>>();
    let node_count = program.derived.len() + derived_relations.len();
    let rule_index = |name: &str| rule_nodes.get(name).copied();
    let relation_index = |name: &str| relation_nodes.get(name).copied();

    // dependents[x] lists the nodes that depend on node x.
    let mut dependents = vec![Vec::new(); node_count];
    let mut incoming = vec![0_usize; node_count];
    let mut has_atoms = false;
    let mut atom_extra_edges = Vec::new();
    let mut add_edge = |dependency: Option<usize>, dependent: usize| {
        if let Some(dependency) = dependency {
            dependents[dependency].push(dependent);
            incoming[dependent] += 1;
        }
    };
    for (dependency, readers) in rule_readers.iter().enumerate() {
        for &reader in readers {
            add_edge(Some(dependency), reader);
        }
    }
    for (index, derived) in program.derived.iter().enumerate() {
        let mut relations = HashSet::new();
        for semantics in std::iter::once(&derived.semantics)
            .chain(derived.versions.iter().map(|version| &version.semantics))
        {
            has_atoms |= match semantics {
                DerivedSemanticsSpec::Scalar { expr } => {
                    collect_relation_members_from_scalar(expr, &mut relations)
                }
                DerivedSemanticsSpec::Judgment { expr } => {
                    collect_relation_members_from_judgment(expr, &mut relations)
                }
            };
        }
        // The frozen relation-member collector treats `only_related` as a
        // leaf. New atom programs use every relation read in their graph;
        // keep those extra ordering edges out of the legacy rule order.
        let (_, aggregated_relations) = derived_dependencies(derived);
        for relation in aggregated_relations.difference(&relations) {
            if let Some(dependency) = relation_index(relation) {
                atom_extra_edges.push((dependency, index));
            }
        }
        for relation in relations {
            add_edge(relation_index(&relation), index);
        }
    }
    for (offset, relation) in derived_relations.iter().enumerate() {
        let index = program.derived.len() + offset;
        let derivation = relation.derivation.as_ref().expect("derived relation");
        let mut rules = HashSet::new();
        let mut aggregated_relations = HashSet::new();
        collect_judgment_dependencies(&derivation.predicate, &mut rules, &mut aggregated_relations);
        for rule in rules {
            add_edge(rule_index(&rule), index);
        }
        let mut relations = HashSet::new();
        has_atoms |= collect_relation_members_from_judgment(&derivation.predicate, &mut relations);
        // A path step reads a relation's members, as an atom does.
        has_atoms |= derivation.source_path.is_some();
        relations.extend(derivation.source_relations().map(str::to_string));
        for relation in aggregated_relations.difference(&relations) {
            if let Some(dependency) = relation_index(relation) {
                atom_extra_edges.push((dependency, index));
            }
        }
        for source in relations {
            add_edge(relation_index(&source), index);
        }
    }
    if has_atoms {
        for (dependency, dependent) in atom_extra_edges {
            add_edge(Some(dependency), dependent);
        }
    }

    let atom_order = if has_atoms {
        let rule_count = program.derived.len();
        let mut ready_relations = (rule_count..node_count)
            .filter(|&node| incoming[node] == 0)
            .collect::<Vec<_>>();
        let mut ready_rules = program
            .derived
            .iter()
            .enumerate()
            .filter_map(|(index, derived)| (incoming[index] == 0).then_some(derived.name.as_str()))
            .collect::<BTreeSet<_>>();
        let mut order = Vec::with_capacity(rule_count);
        loop {
            // Relation nodes are transparent to the published rule order.
            // Satisfy all of them before choosing the smallest ready rule.
            let node = if let Some(relation) = ready_relations.pop() {
                relation
            } else if let Some(name) = ready_rules.pop_first() {
                order.push(name.to_string());
                rule_nodes[name]
            } else {
                break;
            };
            for &dependent in &dependents[node] {
                incoming[dependent] -= 1;
                if incoming[dependent] == 0 {
                    if dependent < rule_count {
                        ready_rules.insert(program.derived[dependent].name.as_str());
                    } else {
                        ready_relations.push(dependent);
                    }
                }
            }
        }
        Some(order)
    } else {
        // Preserve the linear legacy cycle check as well as the old order;
        // qualified reads and term comparisons alone do not select new order.
        let mut ready = (0..node_count)
            .filter(|&node| incoming[node] == 0)
            .collect::<Vec<_>>();
        while let Some(node) = ready.pop() {
            for &dependent in &dependents[node] {
                incoming[dependent] -= 1;
                if incoming[dependent] == 0 {
                    ready.push(dependent);
                }
            }
        }
        None
    };
    let cycle = program
        .derived
        .iter()
        .enumerate()
        .filter(|(index, _)| incoming[*index] > 0)
        .map(|(_, derived)| derived.name.as_str())
        .collect::<BTreeSet<_>>();
    if cycle.is_empty() {
        // An unused relation cycle has no blocked rule to name. The legacy
        // relation walk already rejects its cycles; atom programs add the
        // complete relation-read graph, including `only_related`, here.
        if has_atoms {
            let relations = derived_relations
                .iter()
                .enumerate()
                .filter(|(offset, _)| incoming[program.derived.len() + *offset] > 0)
                .map(|(_, relation)| relation.name.as_str())
                .collect::<BTreeSet<_>>();
            if !relations.is_empty() {
                return Err(CompileError::CyclicRelationDependency {
                    cycle: relations.into_iter().collect::<Vec<_>>().join(", "),
                });
            }
        }
        return Ok(atom_order);
    }
    Err(CompileError::CyclicDependency {
        cycle: cycle.into_iter().collect::<Vec<_>>().join(", "),
    })
}

/// What a fast-path analysis reports as a blocker. Artifacts record the
/// analysis of the engine that compiled them, so every rule set an earlier
/// engine stamped into v2 artifacts stays listed in [`RETIRED_FAST_PATH_RULES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FastPathRules {
    /// Report `sum_related` over a related derived value. Fast mode declined
    /// it until it began running relation aggregations row by row on the
    /// explain interpreter (#201).
    sum_related_over_derived: bool,
}

/// This engine's analysis.
const FAST_PATH_RULES: FastPathRules = FastPathRules {
    sum_related_over_derived: false,
};

/// A rule set earlier engines stamped into v2 artifacts, and what fast mode
/// has gained since.
struct RetiredFastPathRules {
    rules: FastPathRules,
    superseded_because: &'static str,
}

/// Every retired rule set, newest first. Each must reproduce byte for byte
/// the `fast_path` an earlier engine wrote, so changing a blocker message or
/// the traversal order means adding an entry here, never editing one.
const RETIRED_FAST_PATH_RULES: &[RetiredFastPathRules] = &[RetiredFastPathRules {
    // v0.1.1, v0.1.2 and v0.2.0 through v0.2.2, and main before this set was
    // retired.
    rules: FastPathRules {
        sum_related_over_derived: true,
    },
    superseded_because: "fast mode answers `sum_related` over related derived values, running relation aggregations row by row on the explain interpreter",
}];

const STALE_FAST_PATH_DIAGNOSTIC: &str = "stale_fast_path_metadata";

fn fast_path_metadata(program: &ProgramSpec) -> FastPathMetadata {
    fast_path_metadata_under(program, FAST_PATH_RULES)
}

fn fast_path_metadata_under(program: &ProgramSpec, rules: FastPathRules) -> FastPathMetadata {
    let blockers = program
        .derived
        .iter()
        .flat_map(|derived| derived_fast_blockers(derived, rules))
        .collect::<Vec<_>>();

    FastPathMetadata {
        strategy: "generic_bulk".to_string(),
        compatible: blockers.is_empty(),
        blockers,
    }
}

fn derived_fast_blockers(derived: &DerivedSpec, rules: FastPathRules) -> Vec<String> {
    let mut blockers = Vec::new();
    collect_fast_blockers_from_semantics(&derived.name, rules, &derived.semantics, &mut blockers);
    for version in &derived.versions {
        collect_fast_blockers_from_semantics(
            &derived.name,
            rules,
            &version.semantics,
            &mut blockers,
        );
    }
    blockers
}

/// The retired rule set under which `stored` was computed for `program`, if
/// any. Metadata this engine would compute itself never reaches here.
fn retired_fast_path_rules(
    program: &ProgramSpec,
    stored: &FastPathMetadata,
) -> Option<&'static RetiredFastPathRules> {
    RETIRED_FAST_PATH_RULES
        .iter()
        .find(|retired| fast_path_metadata_under(program, retired.rules) == *stored)
}

fn stale_fast_path_diagnostic(
    program: &ProgramSpec,
    path: &str,
    engine_version: Option<&str>,
    retired: &RetiredFastPathRules,
) -> CompileDiagnostic {
    let current = fast_path_metadata(program);
    let stored = fast_path_metadata_under(program, retired.rules);
    let rules = program
        .derived
        .iter()
        .filter(|derived| {
            derived_fast_blockers(derived, retired.rules)
                != derived_fast_blockers(derived, FAST_PATH_RULES)
        })
        .map(|derived| format!("`{}`", derived.name))
        .collect::<Vec<_>>()
        .join(", ");
    let compiler = engine_version.map_or_else(
        || "an earlier engine, which did not record its version".to_string(),
        |version| format!("engine {version}"),
    );
    CompileDiagnostic {
        code: STALE_FAST_PATH_DIAGNOSTIC,
        path: path.to_string(),
        message: format!(
            "metadata.fast_path was computed by {compiler} ({} blockers, compatible: {}). Since then {}, so this engine lists {} blockers (compatible: {}) and no longer lists the retired blocker for {rules}. The stored metadata is kept unchanged so the artifact's bytes and digests stay stable; execution never reads it. Recompile with this engine to refresh it",
            stored.blockers.len(),
            stored.compatible,
            retired.superseded_because,
            current.blockers.len(),
            current.compatible,
        ),
    }
}

fn collect_fast_blockers_from_semantics(
    derived_name: &str,
    rules: FastPathRules,
    semantics: &DerivedSemanticsSpec,
    blockers: &mut Vec<String>,
) {
    match semantics {
        DerivedSemanticsSpec::Scalar { expr } => {
            collect_fast_blockers_from_scalar_expr(derived_name, rules, expr, blockers);
        }
        DerivedSemanticsSpec::Judgment { expr } => {
            collect_fast_blockers_from_judgment_expr(derived_name, rules, expr, blockers);
        }
    }
}

fn collect_fast_blockers_from_scalar_expr(
    derived_name: &str,
    rules: FastPathRules,
    expr: &ScalarExprSpec,
    blockers: &mut Vec<String>,
) {
    match expr {
        ScalarExprSpec::InputForYear { .. } => blockers.push(format!(
            "{derived_name}: selected-year input requires Explain"
        )),
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::Input { .. }
        | ScalarExprSpec::InputOrElse { .. }
        | ScalarExprSpec::Derived { .. } => {}
        // Fast mode runs relation aggregations on the explain interpreter, so
        // nothing inside one blocks it (a date result falls back at run time).
        ScalarExprSpec::OnlyRelated { .. }
        | ScalarExprSpec::CountRelated { .. }
        | ScalarExprSpec::ExtremeRelated { .. }
        | ScalarExprSpec::SingleRelated { .. } => {}
        // A qualified read is valid only inside a derived relation's
        // predicate, which fast mode runs on the explain interpreter; a rule
        // body holding one is refused (`relation_role_outside_scope`).
        ScalarExprSpec::RoleInput { .. } | ScalarExprSpec::RoleDerived { .. } => {}
        ScalarExprSpec::ParameterLookup { index, .. }
        | ScalarExprSpec::IntervalTable { input: index, .. } => {
            collect_fast_blockers_from_scalar_expr(derived_name, rules, index, blockers);
        }
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => {
            for item in items {
                collect_fast_blockers_from_scalar_expr(derived_name, rules, item, blockers);
            }
        }
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right } => {
            collect_fast_blockers_from_scalar_expr(derived_name, rules, left, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, right, blockers);
        }
        ScalarExprSpec::Ceil { value } | ScalarExprSpec::Floor { value } => {
            collect_fast_blockers_from_scalar_expr(derived_name, rules, value, blockers);
        }
        ScalarExprSpec::CalendarYearsToMonths { years } => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not yet support calendar_years_to_months; explain mode and the generic dense path do"
            ));
            collect_fast_blockers_from_scalar_expr(derived_name, rules, years, blockers);
        }
        ScalarExprSpec::PeriodStart | ScalarExprSpec::PeriodEnd => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not yet support period_start / period_end; explain mode and the generic dense path do"
            ));
        }
        ScalarExprSpec::DateAddDays { date, days } => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not yet support date_add_days; explain mode and the generic dense path do"
            ));
            collect_fast_blockers_from_scalar_expr(derived_name, rules, date, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, days, blockers);
        }
        ScalarExprSpec::DateAddMonths { date, months } => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not yet support date_add_months; explain mode and the generic dense path do"
            ));
            collect_fast_blockers_from_scalar_expr(derived_name, rules, date, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, months, blockers);
        }
        ScalarExprSpec::DateAddYears { date, years } => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not yet support date_add_years; explain mode and the generic dense path do"
            ));
            collect_fast_blockers_from_scalar_expr(derived_name, rules, date, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, years, blockers);
        }
        ScalarExprSpec::DaysBetween { from, to } => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not yet support days_between; explain mode and the generic dense path do"
            ));
            collect_fast_blockers_from_scalar_expr(derived_name, rules, from, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, to, blockers);
        }
        ScalarExprSpec::SumRelated { value, .. } => {
            // Fast mode runs relation aggregations on the explain interpreter,
            // so nothing inside one blocks it.
            if rules.sum_related_over_derived
                && matches!(value, RelatedValueRefSpec::Derived { .. })
            {
                blockers.push(format!(
                    "{derived_name}: fast mode does not yet support sum_related over related derived values"
                ));
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_fast_blockers_from_judgment_expr(derived_name, rules, condition, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, then_expr, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, else_expr, blockers);
        }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            collect_fast_blockers_from_scalar_expr(derived_name, rules, subject, blockers);
            for pattern in patterns {
                collect_fast_blockers_from_scalar_expr(derived_name, rules, pattern, blockers);
            }
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            blockers.push(format!(
                "{derived_name}: bulk fast mode does not support over-periods reductions; use the dense lifetime execution surface"
            ));
            collect_fast_blockers_from_scalar_expr(derived_name, rules, value, blockers);
            if let Some(n) = n {
                collect_fast_blockers_from_scalar_expr(derived_name, rules, n, blockers);
            }
        }
    }
}

fn collect_fast_blockers_from_judgment_expr(
    derived_name: &str,
    rules: FastPathRules,
    expr: &JudgmentExprSpec,
    blockers: &mut Vec<String>,
) {
    match expr {
        JudgmentExprSpec::Comparison { left, right, .. } => {
            collect_fast_blockers_from_scalar_expr(derived_name, rules, left, blockers);
            collect_fast_blockers_from_scalar_expr(derived_name, rules, right, blockers);
        }
        JudgmentExprSpec::Derived { .. }
        | JudgmentExprSpec::RoleDerived { .. }
        | JudgmentExprSpec::RelationMember { .. }
        | JudgmentExprSpec::RelationAtom { .. }
        | JudgmentExprSpec::SameEntity { .. } => {}
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            for item in items {
                collect_fast_blockers_from_judgment_expr(derived_name, rules, item, blockers);
            }
        }
        JudgmentExprSpec::Exists { body: item, .. } | JudgmentExprSpec::Not { item } => {
            collect_fast_blockers_from_judgment_expr(derived_name, rules, item, blockers);
        }
    }
}

fn validate_relation_derivation_graph(program: &ProgramSpec) -> Result<(), CompileError> {
    let relation_names = program
        .relations
        .iter()
        .map(|relation| relation.name.clone())
        .collect::<HashSet<String>>();
    // Ordered, so the unknown dependency or cycle reported is the same on
    // every run.
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for relation in &program.relations {
        let Some(derivation) = &relation.derivation else {
            continue;
        };
        let mut dependencies = HashSet::new();
        dependencies.extend(derivation.source_relations().map(str::to_string));
        collect_relation_members_from_judgment(&derivation.predicate, &mut dependencies);
        let dependencies = dependencies.into_iter().collect::<BTreeSet<String>>();

        for dependency in &dependencies {
            if !relation_names.contains(dependency) {
                return Err(CompileError::UnknownRelationDependency {
                    relation: relation.name.clone(),
                    dependency: dependency.clone(),
                });
            }
        }
        graph.insert(relation.name.clone(), dependencies);
    }

    detect_relation_cycle(&graph)?;

    // The membership walk skips only_related. Check those reads separately
    // so existing cycle diagnostics and the published rule order stay intact.
    let mut added_read = false;
    for relation in &program.relations {
        let Some(derivation) = &relation.derivation else {
            continue;
        };
        let mut reads = HashSet::new();
        collect_judgment_dependencies(&derivation.predicate, &mut HashSet::new(), &mut reads);
        let dependencies = graph.get_mut(&relation.name).expect("derived relation");
        for read in reads {
            added_read |= dependencies.insert(read);
        }
    }
    if added_read {
        detect_relation_cycle(&graph).map_err(|error| match error {
            CompileError::CyclicRelationDependency { cycle } => {
                CompileError::CyclicRelationDependency {
                    cycle: format!("{cycle} (via only_related)"),
                }
            }
            other => other,
        })?;
    }
    Ok(())
}

/// Depth-first search of the derived-relation graph for a cycle, with an
/// explicit stack so a long chain of relations cannot overflow the call
/// stack. Relations are visited in name order and each relation's
/// dependencies in name order; on meeting a relation already on the current
/// path, the error names every relation on that path, sorted.
fn detect_relation_cycle(graph: &BTreeMap<String, BTreeSet<String>>) -> Result<(), CompileError> {
    // Nodes are derived relations by position in name order; each keeps its
    // dependencies that are themselves derived relations, in name order.
    let index = graph
        .keys()
        .enumerate()
        .map(|(position, name)| (name.as_str(), position))
        .collect::<HashMap<_, _>>();
    let dependencies = graph
        .values()
        .map(|dependencies| {
            dependencies
                .iter()
                .filter_map(|dependency| index.get(dependency.as_str()).copied())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let names = graph.keys().collect::<Vec<_>>();

    let mut on_path = vec![false; names.len()];
    let mut finished = vec![false; names.len()];
    // The current path: each relation with the next dependency to follow.
    let mut path = Vec::<(usize, usize)>::new();
    for root in 0..names.len() {
        if finished[root] {
            continue;
        }
        on_path[root] = true;
        path.push((root, 0));
        while let Some((node, next)) = path.last_mut() {
            let node = *node;
            let Some(&dependency) = dependencies[node].get(*next) else {
                on_path[node] = false;
                finished[node] = true;
                path.pop();
                continue;
            };
            *next += 1;
            if finished[dependency] {
                continue;
            }
            if on_path[dependency] {
                let mut cycle = path
                    .iter()
                    .map(|&(member, _)| names[member].as_str())
                    .collect::<Vec<_>>();
                cycle.sort_unstable();
                return Err(CompileError::CyclicRelationDependency {
                    cycle: cycle.join(", "),
                });
            }
            on_path[dependency] = true;
            path.push((dependency, 0));
        }
    }
    Ok(())
}

fn relation_derivation_dependencies(
    program: &ProgramSpec,
    derived_names: &HashSet<String>,
) -> Result<HashMap<String, HashSet<String>>, CompileError> {
    let mut dependencies_by_relation = HashMap::new();
    for relation in &program.relations {
        let Some(derivation) = &relation.derivation else {
            continue;
        };
        let mut dependencies = HashSet::new();
        collect_judgment_dependencies(
            &derivation.predicate,
            &mut dependencies,
            &mut HashSet::new(),
        );
        // The smallest name, so a predicate naming several unknown rules
        // always reports the same one.
        if let Some(dependency) = dependencies
            .iter()
            .filter(|dependency| !derived_names.contains(*dependency))
            .min()
        {
            return Err(CompileError::UnknownDerivedDependency {
                derived: relation.name.clone(),
                dependency: dependency.clone(),
            });
        }
        dependencies_by_relation.insert(relation.name.clone(), dependencies);
    }
    Ok(dependencies_by_relation)
}

/// The rules a derived rule reads, and the relations it counts or sums over,
/// across its semantics and every version's.
fn derived_dependencies(derived: &crate::spec::DerivedSpec) -> (HashSet<String>, HashSet<String>) {
    let mut dependencies = HashSet::new();
    let mut aggregated_relations = HashSet::new();
    match &derived.semantics {
        DerivedSemanticsSpec::Scalar { expr } => {
            collect_scalar_dependencies(expr, &mut dependencies, &mut aggregated_relations);
        }
        DerivedSemanticsSpec::Judgment { expr } => {
            collect_judgment_dependencies(expr, &mut dependencies, &mut aggregated_relations);
        }
    }
    for version in &derived.versions {
        match &version.semantics {
            DerivedSemanticsSpec::Scalar { expr } => {
                collect_scalar_dependencies(expr, &mut dependencies, &mut aggregated_relations);
            }
            DerivedSemanticsSpec::Judgment { expr } => {
                collect_judgment_dependencies(expr, &mut dependencies, &mut aggregated_relations);
            }
        }
    }
    (dependencies, aggregated_relations)
}

/// Every relation that evaluating `rules` could read, in any version and on any
/// branch: one that a rule they reach reads, or that the source or predicate of
/// such a derived relation reads.
pub(crate) fn relations_reached(program: &ProgramSpec, mut rules: Vec<String>) -> HashSet<String> {
    let derived = program.derived.iter();
    let mut unvisited = derived
        .map(|rule| (rule.name.as_str(), rule))
        .collect::<HashMap<_, _>>();
    let mut derivations = program
        .relations
        .iter()
        .filter_map(|relation| Some((relation.name.as_str(), relation.derivation.as_ref()?)))
        .collect::<HashMap<_, _>>();
    let mut reached = HashSet::new();
    while let Some(rule) = rules.pop() {
        let Some(rule) = unvisited.remove(rule.as_str()) else {
            continue;
        };
        let (dependencies, relations) = derived_dependencies(rule);
        rules.extend(dependencies);
        let mut relations = relations.into_iter().collect::<Vec<_>>();
        while let Some(relation) = relations.pop() {
            if let Some(derivation) = derivations.remove(relation.as_str()) {
                let (mut dependencies, mut read) = (HashSet::new(), HashSet::new());
                collect_judgment_dependencies(&derivation.predicate, &mut dependencies, &mut read);
                collect_relation_members_from_judgment(&derivation.predicate, &mut read);
                rules.extend(dependencies);
                relations.extend(read);
                relations.extend(derivation.source_relations().map(str::to_string));
            }
            reached.insert(relation);
        }
    }
    reached
}

fn collect_scalar_dependencies(
    expr: &ScalarExprSpec,
    dependencies: &mut HashSet<String>,
    aggregated_relations: &mut HashSet<String>,
) {
    match expr {
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::InputForYear { .. }
        | ScalarExprSpec::Input { .. }
        | ScalarExprSpec::InputOrElse { .. } => {}
        ScalarExprSpec::OnlyRelated { relation, .. } => {
            aggregated_relations.insert(relation.clone());
        }
        ScalarExprSpec::CountRelated {
            relation,
            where_clause,
            ..
        } => {
            aggregated_relations.insert(relation.clone());
            if let Some(predicate) = where_clause {
                collect_judgment_dependencies(predicate, dependencies, aggregated_relations);
            }
        }
        // A rule read through a term is a dependency like an unqualified
        // one: the order walk and the cycle check see it either way.
        ScalarExprSpec::Derived { name } | ScalarExprSpec::RoleDerived { name, .. } => {
            dependencies.insert(name.clone());
        }
        ScalarExprSpec::RoleInput { .. } => {}
        ScalarExprSpec::ParameterLookup { index, .. }
        | ScalarExprSpec::IntervalTable { input: index, .. } => {
            collect_scalar_dependencies(index, dependencies, aggregated_relations);
        }
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => {
            for item in items {
                collect_scalar_dependencies(item, dependencies, aggregated_relations);
            }
        }
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right } => {
            collect_scalar_dependencies(left, dependencies, aggregated_relations);
            collect_scalar_dependencies(right, dependencies, aggregated_relations);
        }
        ScalarExprSpec::Ceil { value }
        | ScalarExprSpec::Floor { value }
        | ScalarExprSpec::CalendarYearsToMonths { years: value } => {
            collect_scalar_dependencies(value, dependencies, aggregated_relations);
        }
        ScalarExprSpec::PeriodStart | ScalarExprSpec::PeriodEnd => {}
        ScalarExprSpec::DateAddDays { date, days } => {
            collect_scalar_dependencies(date, dependencies, aggregated_relations);
            collect_scalar_dependencies(days, dependencies, aggregated_relations);
        }
        ScalarExprSpec::DateAddMonths { date, months } => {
            collect_scalar_dependencies(date, dependencies, aggregated_relations);
            collect_scalar_dependencies(months, dependencies, aggregated_relations);
        }
        ScalarExprSpec::DateAddYears { date, years } => {
            collect_scalar_dependencies(date, dependencies, aggregated_relations);
            collect_scalar_dependencies(years, dependencies, aggregated_relations);
        }
        ScalarExprSpec::DaysBetween { from, to } => {
            collect_scalar_dependencies(from, dependencies, aggregated_relations);
            collect_scalar_dependencies(to, dependencies, aggregated_relations);
        }
        ScalarExprSpec::SumRelated {
            value,
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::ExtremeRelated {
            value,
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::SingleRelated {
            value,
            relation,
            where_clause,
            ..
        } => {
            aggregated_relations.insert(relation.clone());
            if let RelatedValueRefSpec::Derived { name } = value {
                dependencies.insert(name.clone());
            }
            if let Some(predicate) = where_clause {
                collect_judgment_dependencies(predicate, dependencies, aggregated_relations);
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_judgment_dependencies(condition, dependencies, aggregated_relations);
            collect_scalar_dependencies(then_expr, dependencies, aggregated_relations);
            collect_scalar_dependencies(else_expr, dependencies, aggregated_relations);
        }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            collect_scalar_dependencies(subject, dependencies, aggregated_relations);
            for pattern in patterns {
                collect_scalar_dependencies(pattern, dependencies, aggregated_relations);
            }
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            collect_scalar_dependencies(value, dependencies, aggregated_relations);
            if let Some(n) = n {
                collect_scalar_dependencies(n, dependencies, aggregated_relations);
            }
        }
    }
}

fn collect_judgment_dependencies(
    expr: &JudgmentExprSpec,
    dependencies: &mut HashSet<String>,
    aggregated_relations: &mut HashSet<String>,
) {
    match expr {
        JudgmentExprSpec::Comparison { left, right, .. } => {
            collect_scalar_dependencies(left, dependencies, aggregated_relations);
            collect_scalar_dependencies(right, dependencies, aggregated_relations);
        }
        JudgmentExprSpec::Derived { name } | JudgmentExprSpec::RoleDerived { name, .. } => {
            dependencies.insert(name.clone());
        }
        JudgmentExprSpec::RelationMember { .. } | JudgmentExprSpec::SameEntity { .. } => {}
        JudgmentExprSpec::RelationAtom { relation, .. } => {
            aggregated_relations.insert(relation.clone());
        }
        JudgmentExprSpec::Exists { relation, body, .. } => {
            aggregated_relations.insert(relation.clone());
            collect_judgment_dependencies(body, dependencies, aggregated_relations);
        }
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            for item in items {
                collect_judgment_dependencies(item, dependencies, aggregated_relations);
            }
        }
        JudgmentExprSpec::Not { item } => {
            collect_judgment_dependencies(item, dependencies, aggregated_relations);
        }
    }
}

/// Collect relation reads with the frozen legacy membership walk, and report
/// whether an atom occurs. Use `|=` below so every child is still visited.
fn collect_relation_members_from_scalar(
    expr: &ScalarExprSpec,
    relations: &mut HashSet<String>,
) -> bool {
    let mut has_atom = false;
    match expr {
        ScalarExprSpec::Literal { .. }
        | ScalarExprSpec::InputForYear { .. }
        | ScalarExprSpec::Input { .. }
        | ScalarExprSpec::InputOrElse { .. }
        | ScalarExprSpec::Derived { .. }
        | ScalarExprSpec::RoleInput { .. }
        | ScalarExprSpec::RoleDerived { .. }
        | ScalarExprSpec::PeriodStart
        | ScalarExprSpec::PeriodEnd => {}
        ScalarExprSpec::ParameterLookup { index, .. }
        | ScalarExprSpec::IntervalTable { input: index, .. }
        | ScalarExprSpec::Ceil { value: index }
        | ScalarExprSpec::Floor { value: index }
        | ScalarExprSpec::CalendarYearsToMonths { years: index } => {
            has_atom |= collect_relation_members_from_scalar(index, relations);
        }
        ScalarExprSpec::Add { items }
        | ScalarExprSpec::Max { items }
        | ScalarExprSpec::Min { items } => {
            for item in items {
                has_atom |= collect_relation_members_from_scalar(item, relations);
            }
        }
        ScalarExprSpec::Sub { left, right }
        | ScalarExprSpec::Mul { left, right }
        | ScalarExprSpec::Div { left, right } => {
            has_atom |= collect_relation_members_from_scalar(left, relations);
            has_atom |= collect_relation_members_from_scalar(right, relations);
        }
        ScalarExprSpec::DateAddDays { date, days } => {
            has_atom |= collect_relation_members_from_scalar(date, relations);
            has_atom |= collect_relation_members_from_scalar(days, relations);
        }
        ScalarExprSpec::DateAddMonths { date, months } => {
            has_atom |= collect_relation_members_from_scalar(date, relations);
            has_atom |= collect_relation_members_from_scalar(months, relations);
        }
        ScalarExprSpec::DateAddYears { date, years } => {
            has_atom |= collect_relation_members_from_scalar(date, relations);
            has_atom |= collect_relation_members_from_scalar(years, relations);
        }
        ScalarExprSpec::DaysBetween { from, to } => {
            has_atom |= collect_relation_members_from_scalar(from, relations);
            has_atom |= collect_relation_members_from_scalar(to, relations);
        }
        ScalarExprSpec::OnlyRelated { .. } => {}
        ScalarExprSpec::CountRelated {
            relation,
            where_clause,
            ..
        } => {
            relations.insert(relation.clone());
            if let Some(where_clause) = where_clause {
                has_atom |= collect_relation_members_from_judgment(where_clause, relations);
            }
        }
        ScalarExprSpec::SumRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::ExtremeRelated {
            relation,
            where_clause,
            ..
        }
        | ScalarExprSpec::SingleRelated {
            relation,
            where_clause,
            ..
        } => {
            relations.insert(relation.clone());
            if let Some(where_clause) = where_clause {
                has_atom |= collect_relation_members_from_judgment(where_clause, relations);
            }
        }
        ScalarExprSpec::If {
            condition,
            then_expr,
            else_expr,
        } => {
            has_atom |= collect_relation_members_from_judgment(condition, relations);
            has_atom |= collect_relation_members_from_scalar(then_expr, relations);
            has_atom |= collect_relation_members_from_scalar(else_expr, relations);
        }
        ScalarExprSpec::NoMatch { subject, patterns } => {
            has_atom |= collect_relation_members_from_scalar(subject, relations);
            for pattern in patterns {
                has_atom |= collect_relation_members_from_scalar(pattern, relations);
            }
        }
        ScalarExprSpec::OverPeriods { value, n, .. } => {
            has_atom |= collect_relation_members_from_scalar(value, relations);
            if let Some(n) = n {
                has_atom |= collect_relation_members_from_scalar(n, relations);
            }
        }
    }
    has_atom
}

fn collect_relation_members_from_judgment(
    expr: &JudgmentExprSpec,
    relations: &mut HashSet<String>,
) -> bool {
    let mut has_atom = false;
    match expr {
        JudgmentExprSpec::Comparison { left, right, .. } => {
            has_atom |= collect_relation_members_from_scalar(left, relations);
            has_atom |= collect_relation_members_from_scalar(right, relations);
        }
        JudgmentExprSpec::Derived { .. }
        | JudgmentExprSpec::RoleDerived { .. }
        | JudgmentExprSpec::SameEntity { .. } => {}
        JudgmentExprSpec::RelationMember { relation, .. } => {
            relations.insert(relation.clone());
        }
        JudgmentExprSpec::RelationAtom { relation, .. } => {
            relations.insert(relation.clone());
            has_atom = true;
        }
        JudgmentExprSpec::Exists { relation, body, .. } => {
            relations.insert(relation.clone());
            collect_relation_members_from_judgment(body, relations);
            has_atom = true;
        }
        JudgmentExprSpec::And { items }
        | JudgmentExprSpec::Or { items }
        | JudgmentExprSpec::ExactlyOne { items } => {
            for item in items {
                has_atom |= collect_relation_members_from_judgment(item, relations);
            }
        }
        JudgmentExprSpec::Not { item } => {
            has_atom |= collect_relation_members_from_judgment(item, relations);
        }
    }
    has_atom
}

#[cfg(feature = "fs")]
pub fn compile_program_file_to_json(
    program_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    roots: &crate::rulespec::CanonicalRuleSpecRoots,
) -> Result<CompiledProgramArtifact, CompileError> {
    compile_program_file_to_json_with_options(
        program_path,
        output_path,
        roots,
        CompileOptions::default(),
    )
}

#[cfg(feature = "fs")]
pub fn compile_program_file_to_json_with_options(
    program_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    roots: &crate::rulespec::CanonicalRuleSpecRoots,
    options: CompileOptions,
) -> Result<CompiledProgramArtifact, CompileError> {
    let p = program_path.as_ref();
    let artifact = CompiledProgramArtifact::from_rulespec_file_with_options(p, roots, options)?;
    artifact.write_json_file(output_path)?;
    Ok(artifact)
}

#[cfg(feature = "fs")]
pub fn compile_composed_program_file_to_json(
    program_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    roots: &crate::rulespec::CanonicalRuleSpecRoots,
) -> Result<CompiledProgramArtifact, CompileError> {
    compile_composed_program_file_to_json_with_options(
        program_path,
        output_path,
        roots,
        CompileOptions::default(),
    )
}

#[cfg(feature = "fs")]
pub fn compile_composed_program_file_to_json_with_options(
    program_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    roots: &crate::rulespec::CanonicalRuleSpecRoots,
    options: CompileOptions,
) -> Result<CompiledProgramArtifact, CompileError> {
    let artifact = CompiledProgramArtifact::from_composed_rulespec_file_with_options(
        program_path,
        roots,
        options,
    )?;
    artifact.write_json_file(output_path)?;
    Ok(artifact)
}

pub fn compile_summary_lines(artifact: &CompiledProgramArtifact) -> BTreeMap<String, String> {
    let mut lines = BTreeMap::new();
    lines.insert(
        "artifact_format_version".to_string(),
        artifact.artifact_format_version.to_string(),
    );
    if let Some(engine_version) = &artifact.engine_version {
        lines.insert("engine_version".to_string(), engine_version.clone());
    }
    if let Some(engine_build) = &artifact.engine_build {
        lines.insert("engine_build".to_string(), engine_build.to_string());
    }
    if let Some(source_closure) = &artifact.source_closure {
        lines.insert(
            "source_closure_digest".to_string(),
            source_closure.digest.clone(),
        );
        lines.insert(
            "source_closure_modules".to_string(),
            source_closure.modules.len().to_string(),
        );
    }
    if let Some(interface) = &artifact.interface {
        lines.insert(
            "interface_entities".to_string(),
            interface.entities.len().to_string(),
        );
        lines.insert(
            "interface_inputs".to_string(),
            interface.inputs.len().to_string(),
        );
        lines.insert(
            "interface_relations".to_string(),
            interface.relations.len().to_string(),
        );
        if !interface.interval_tables.is_empty() {
            lines.insert(
                "interface_interval_tables".to_string(),
                interface.interval_tables.len().to_string(),
            );
        }
    }
    lines.insert(
        "derived_outputs".to_string(),
        artifact.program.derived.len().to_string(),
    );
    lines.insert(
        "evaluation_order".to_string(),
        artifact.metadata.evaluation_order.join(", "),
    );
    lines.insert(
        "fast_path_strategy".to_string(),
        artifact.metadata.fast_path.strategy.clone(),
    );
    lines.insert(
        "fast_path_compatible".to_string(),
        artifact.metadata.fast_path.compatible.to_string(),
    );
    if !artifact.metadata.fast_path.blockers.is_empty() {
        lines.insert(
            "fast_path_blockers".to_string(),
            artifact.metadata.fast_path.blockers.join(" | "),
        );
    }
    if !artifact.inferred_inputs.is_empty() {
        let count = artifact.inferred_inputs.len().to_string();
        lines.insert("inferred_inputs".to_string(), count);
    }
    for (index, input) in artifact.inferred_inputs.iter().enumerate() {
        lines.insert(
            format!("inferred_input_{:03}", index + 1),
            input.to_string(),
        );
    }
    for (index, diagnostic) in artifact.diagnostics.iter().enumerate() {
        lines.insert(format!("warning_{:03}", index + 1), diagnostic.to_string());
    }
    lines
}

#[cfg(test)]
mod namespace_ratchet_tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{CompileError, CompileOptions, CompiledProgramArtifact, compile_summary_lines};
    use crate::source::{ModuleSource, SourceError};
    use crate::spec::ProgramSpec;

    struct TestSource(BTreeMap<String, String>);

    impl ModuleSource for TestSource {
        fn load(&self, target: &str) -> Result<Option<String>, SourceError> {
            Ok(self.0.get(target).cloned())
        }
    }

    fn imported_duplicate_source(second_value: i64) -> TestSource {
        let modules = [
            (
                "us-tn:policies/test/root",
                r#"
format: rulespec/v1
imports:
  - us-tn:policies/test/older
  - us-tn:policies/test/newer
rules: []
"#
                .to_string(),
            ),
            (
                "us-tn:policies/test/older",
                r#"
format: rulespec/v1
rules:
  - name: certification_months
    kind: parameter
    dtype: Count
    versions:
      - effective_from: 2022-12-01
        formula: "4"
"#
                .to_string(),
            ),
            (
                "us-tn:policies/test/newer",
                format!(
                    r#"
format: rulespec/v1
rules:
  - name: certification_months
    kind: parameter
    dtype: Count
    versions:
      - effective_from: 2023-02-15
        formula: "{second_value}"
"#
                ),
            ),
        ]
        .into_iter()
        .map(|(target, text)| (target.to_string(), text))
        .collect();
        TestSource(modules)
    }

    fn duplicate_parameters(first_value: i64, second_value: i64) -> ProgramSpec {
        serde_json::from_value(json!({
            "parameters": [
                {
                    "id": "us-tn:policies/dhs/snap/test#certification_months",
                    "name": "certification_months",
                    "unit": null,
                    "versions": [{
                        "effective_from": "2022-12-01",
                        "values": {"0": {"kind": "integer", "value": first_value}}
                    }]
                },
                {
                    "id": "us-tn:policies/dhs/snap/test#certification_months",
                    "name": "certification_months",
                    "unit": null,
                    "versions": [{
                        "effective_from": "2023-02-15",
                        "values": {"0": {"kind": "integer", "value": second_value}}
                    }]
                }
            ]
        }))
        .expect("test program spec is valid")
    }

    #[test]
    fn compatible_duplicate_parameters_are_merged_in_default_mode() {
        let artifact = CompiledProgramArtifact::compile(duplicate_parameters(4, 4))
            .expect("published compatible duplicates use the default-mode ratchet");

        assert_eq!(artifact.program.parameters.len(), 1);
        assert_eq!(artifact.program.parameters[0].versions.len(), 2);
        assert_eq!(artifact.diagnostics.len(), 1);
        assert_eq!(artifact.diagnostics[0].code, "duplicate_parameter_name");
        assert!(
            artifact.diagnostics[0]
                .message
                .contains("merge them into one declaration or rename one")
        );
        assert!(
            compile_summary_lines(&artifact)
                .get("warning_001")
                .is_some_and(|warning| warning.contains("<program>"))
        );

        let serialized = serde_json::to_value(&artifact).expect("artifact serializes");
        assert!(
            serialized.get("diagnostics").is_none(),
            "diagnostics must not alter the executable artifact contract"
        );
    }

    #[test]
    fn compatible_duplicate_parameters_are_errors_in_strict_namespace_mode() {
        let error = CompiledProgramArtifact::compile_with_options(
            duplicate_parameters(4, 4),
            CompileOptions {
                strict_namespaces: true,
                ..CompileOptions::default()
            },
        )
        .expect_err("strict namespace mode rejects compatible duplicate declarations");

        assert!(matches!(
            error,
            CompileError::DuplicateParameterDeclaration { ref name, .. }
                if name == "certification_months"
        ));
        assert!(
            error
                .to_string()
                .contains("merge its declarations into one parameter or rename one")
        );
    }

    #[test]
    fn conflicting_duplicate_parameters_are_errors_by_default() {
        let error = CompiledProgramArtifact::compile(duplicate_parameters(4, 99))
            .expect_err("conflicting values must never be resolved by shadow order");

        assert!(matches!(
            error,
            CompileError::ConflictingParameterDeclarations { ref name, .. }
                if name == "certification_months"
        ));
        assert!(error.to_string().contains("assign different values"));
    }

    #[test]
    fn artifact_loading_applies_the_same_default_and_strict_ratchet() {
        let artifact = CompiledProgramArtifact::compile(duplicate_parameters(4, 4))
            .expect("default compilation normalizes duplicates");
        let mut value = serde_json::to_value(&artifact).expect("artifact serializes");
        let duplicate = value["program"]["parameters"][0].clone();
        value["program"]["parameters"]
            .as_array_mut()
            .expect("parameters is an array")
            .push(duplicate);
        let source = serde_json::to_string(&value).expect("test artifact serializes");

        let loaded = CompiledProgramArtifact::from_json_str(&source)
            .expect("default artifact loading normalizes compatible duplicates");
        assert_eq!(loaded.program.parameters.len(), 1);
        assert_eq!(loaded.diagnostics.len(), 1);

        let error = CompiledProgramArtifact::from_json_str_with_options(
            &source,
            CompileOptions {
                strict_namespaces: true,
                ..CompileOptions::default()
            },
        )
        .expect_err("strict artifact loading rejects the duplicate");
        assert!(matches!(
            error,
            CompileError::DuplicateParameterDeclaration { .. }
        ));
    }

    #[test]
    fn imported_rulespec_duplicates_use_the_default_and_strict_ratchet() {
        let source = imported_duplicate_source(4);
        let artifact =
            CompiledProgramArtifact::from_rulespec_with_source("us-tn:policies/test/root", &source)
                .expect("default mode merges the imported compatible declarations");

        assert_eq!(artifact.program.parameters.len(), 1);
        assert_eq!(artifact.program.parameters[0].versions.len(), 2);
        assert_eq!(artifact.diagnostics.len(), 1);
        assert!(
            artifact.diagnostics[0]
                .message
                .contains("us-tn:policies/test/")
        );

        let strict_error = CompiledProgramArtifact::from_rulespec_with_source_and_options(
            "us-tn:policies/test/root",
            &source,
            CompileOptions {
                strict_namespaces: true,
                ..CompileOptions::default()
            },
        )
        .expect_err("strict namespace mode rejects the imported duplicate");
        assert!(matches!(
            strict_error,
            CompileError::DuplicateParameterDeclaration { .. }
        ));

        let conflict_error = CompiledProgramArtifact::from_rulespec_with_source(
            "us-tn:policies/test/root",
            &imported_duplicate_source(99),
        )
        .expect_err("conflicting imported values fail even in default mode");
        assert!(matches!(
            conflict_error,
            CompileError::ConflictingParameterDeclarations { .. }
        ));
    }
}

#[cfg(test)]
mod wire_tests {
    use super::{ArtifactProgramWireRef, CompiledProgramArtifact};

    /// Every in-repo RuleSpec fixture that compiles: the sources of the
    /// frozen format-2 artifacts under `tests/fixtures/artifacts/format2/`.
    pub(crate) const RULESPEC_FIXTURES: [&str; 22] = [
        "tests/fixtures/artifacts/nz_best_start_carer_sum.rulespec.yaml",
        "tests/fixtures/artifacts/related_derived_sums.rulespec.yaml",
        "tests/fixtures/only_related.yaml",
        "tests/fixtures/rulespec/other/family_allowance/rules.yaml",
        "tests/fixtures/rulespec/other/flat_tax/rules.yaml",
        "tests/fixtures/rulespec/rounding/snap_allotment.yaml",
        "tests/fixtures/rulespec/ssi/2021/249/regulation/71/rules.yaml",
        "tests/fixtures/rulespec/ssi/2021/249/regulation/79/rules.yaml",
        "tests/fixtures/rulespec/ukpga/1988/50/section/21/rules.yaml",
        "tests/fixtures/rulespec/ukpga/1992/14/section/11/rules.yaml",
        "tests/fixtures/rulespec/ukpga/1998/39/section/1/rules.yaml",
        "tests/fixtures/rulespec/ukpga/2007/3/rules.yaml",
        "tests/fixtures/rulespec/ukpga/2008/30/section/3/rules.yaml",
        "tests/fixtures/rulespec/ukpga/2010/4/section/18B/rules.yaml",
        "tests/fixtures/rulespec/ukpga/2013/29/section/99/rules.yaml",
        "tests/fixtures/rulespec/ukpga/2014/19/section/4/rules.yaml",
        "tests/fixtures/rulespec/uksi/1987/1967/regulation/15/rules.yaml",
        "tests/fixtures/rulespec/uksi/2006/965/regulation/2/rules.yaml",
        "tests/fixtures/rulespec/uksi/2013/376/rules.yaml",
        "tests/fixtures/rulespec/uksi/2026/148/rules.yaml",
        "tests/fixtures/selected_year_input.yaml",
        "tests/fixtures/unit_derivation/nz_best_start_gross.rulespec.yaml",
    ];

    fn compile_fixture(fixture: &str) -> CompiledProgramArtifact {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
        let source = std::fs::read_to_string(&path).expect("fixture is readable");
        CompiledProgramArtifact::from_rulespec_str(&source).expect("fixture compiles")
    }

    /// The wire struct without an interface serializes byte for byte as
    /// `ProgramSpec` does, compact and pretty, for every fixture; with one,
    /// the artifact's `program` is that object plus `interface`.
    #[test]
    fn the_wire_program_without_an_interface_serializes_as_program_spec() {
        for fixture in RULESPEC_FIXTURES {
            let artifact = compile_fixture(fixture);
            let wire = ArtifactProgramWireRef::new(&artifact.program, None);
            assert_eq!(
                serde_json::to_string(&wire).unwrap(),
                serde_json::to_string(&artifact.program).unwrap(),
                "{fixture}"
            );
            assert_eq!(
                serde_json::to_string_pretty(&wire).unwrap(),
                serde_json::to_string_pretty(&artifact.program).unwrap(),
                "{fixture}"
            );
            let mut value = serde_json::to_value(&artifact).unwrap();
            let program = value["program"].as_object_mut().unwrap();
            let interface = program.remove("interface").expect("compile derives it");
            assert_eq!(
                interface,
                serde_json::to_value(artifact.interface.as_ref().unwrap()).unwrap(),
                "{fixture}"
            );
            assert_eq!(
                value["program"],
                serde_json::to_value(&artifact.program).unwrap(),
                "{fixture}"
            );
        }
    }

    /// Every compile derives the interface of the program it emits, and the
    /// artifact reads it back from `program.interface`.
    #[test]
    fn compile_always_derives_the_interface() {
        for fixture in RULESPEC_FIXTURES {
            let artifact = compile_fixture(fixture);
            assert_eq!(
                artifact.interface,
                Some(crate::interface::derive_interface(&artifact.program).unwrap()),
                "{fixture}"
            );
            let reread: CompiledProgramArtifact =
                serde_json::from_str(&serde_json::to_string(&artifact).unwrap()).unwrap();
            assert_eq!(reread.interface, artifact.interface, "{fixture}");
        }
        let artifact = CompiledProgramArtifact::compile(crate::spec::ProgramSpec::default())
            .expect("an empty program compiles");
        assert_eq!(
            artifact.interface,
            Some(crate::interface::ProgramInterface {
                entities: Vec::new(),
                inputs: Vec::new(),
                relations: Vec::new(),
                interval_tables: vec![],
            })
        );
    }
}

#[cfg(test)]
mod relation_cycle_tests {
    use std::collections::{BTreeMap, BTreeSet, HashSet};

    use proptest::collection::{btree_set, vec};
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner};

    use super::{CompileError, detect_relation_cycle};

    /// The recursive search [`detect_relation_cycle`] replaced, kept as the
    /// reference for which cycle is reported.
    fn reference_detect(graph: &BTreeMap<String, BTreeSet<String>>) -> Result<(), CompileError> {
        fn visit(
            relation: &str,
            graph: &BTreeMap<String, BTreeSet<String>>,
            visiting: &mut HashSet<String>,
            visited: &mut HashSet<String>,
        ) -> Result<(), CompileError> {
            if visited.contains(relation) {
                return Ok(());
            }
            if !visiting.insert(relation.to_string()) {
                let mut cycle = visiting.iter().cloned().collect::<Vec<String>>();
                cycle.sort();
                return Err(CompileError::CyclicRelationDependency {
                    cycle: cycle.join(", "),
                });
            }
            if let Some(dependencies) = graph.get(relation) {
                for dependency in dependencies {
                    if graph.contains_key(dependency) {
                        visit(dependency, graph, visiting, visited)?;
                    }
                }
            }
            visiting.remove(relation);
            visited.insert(relation.to_string());
            Ok(())
        }
        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();
        for relation in graph.keys() {
            visit(relation, graph, &mut visiting, &mut visited)?;
        }
        Ok(())
    }

    /// A derived-relation graph over up to nine relations whose dependencies
    /// name other relations or a data relation outside the graph.
    fn graph() -> impl Strategy<Value = BTreeMap<String, BTreeSet<String>>> {
        (1_usize..10).prop_flat_map(|size| {
            let dependency = prop_oneof![
                6 => (0..size).prop_map(|index| format!("r{index}")),
                1 => Just("base".to_string()),
            ];
            vec(btree_set(dependency, 0..3), size).prop_map(|dependencies| {
                dependencies
                    .into_iter()
                    .enumerate()
                    .map(|(index, dependencies)| (format!("r{index}"), dependencies))
                    .collect()
            })
        })
    }

    fn outcome(result: Result<(), CompileError>) -> Result<(), String> {
        result.map_err(|error| error.to_string())
    }

    #[test]
    fn iterative_search_reports_what_the_recursive_search_reported() {
        let mut runner = TestRunner::new_with_rng(
            Config {
                cases: 4000,
                failure_persistence: None,
                ..Config::default()
            },
            TestRng::from_seed(RngAlgorithm::ChaCha, &[11; 32]),
        );
        let cycles = std::cell::Cell::new(0_usize);
        runner
            .run(&graph(), |graph| {
                let expected = outcome(reference_detect(&graph));
                cycles.set(cycles.get() + usize::from(expected.is_err()));
                let actual = outcome(detect_relation_cycle(&graph));
                if actual != expected {
                    return Err(TestCaseError::fail(format!(
                        "iterative {actual:?}, recursive {expected:?}, graph {graph:?}"
                    )));
                }
                Ok(())
            })
            .unwrap();
        assert!(cycles.get() > 1000, "only {} cyclic graphs", cycles.get());
    }

    #[test]
    fn a_long_chain_is_searched_without_recursing_per_link() {
        // Names ascend toward the data relation, so the first relation in name
        // order heads the whole chain; 50,000 links overflowed the recursion.
        let links = 50_000;
        let mut graph = (0..links)
            .map(|link| {
                let source = if link + 1 < links {
                    format!("rel{:07}", link + 1)
                } else {
                    "base".to_string()
                };
                (format!("rel{link:07}"), BTreeSet::from([source]))
            })
            .collect::<BTreeMap<_, _>>();
        assert!(detect_relation_cycle(&graph).is_ok());

        // Closing the chain into a loop reports every relation on it.
        graph.insert(
            format!("rel{:07}", links - 1),
            BTreeSet::from(["rel0000000".to_string()]),
        );
        let Err(CompileError::CyclicRelationDependency { cycle }) = detect_relation_cycle(&graph)
        else {
            panic!("a closed chain is a cycle");
        };
        assert_eq!(cycle.split(", ").count(), links);
    }
}
