use std::env;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;

use axiom_rules_engine::api::{
    CompiledExecutionRequest, ExecutionRequest, RelationBinding, execute_compiled_request,
    execute_request,
};
use axiom_rules_engine::compile::{
    ARTIFACT_FORMAT_VERSION, CompileError, CompileOptions, CompiledProgramArtifact,
    CorpusProvisionIndex, EngineBuild, LEGACY_ARTIFACT_FORMATS, compile_summary_lines,
    validate_expected_sha256, verify_bytes_sha256,
};
use axiom_rules_engine::lifetime_api::{
    LifetimeApiError, MAX_ARTIFACT_BYTES, MAX_REQUEST_BYTES, execute_lifetime_wire_request,
    parse_lifetime_artifact, parse_lifetime_wire_request,
};
use axiom_rules_engine::migrate::{ManualSite, RewritePlan, plan_rewrites};
use axiom_rules_engine::rulespec::CanonicalRuleSpecRoots;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopLevelCommand {
    Compile,
    CompileComposed,
    Run,
    RunCompiled,
    RunLifetime,
    #[cfg(feature = "unit-derivation")]
    CompileUnitAggregation,
    #[cfg(feature = "unit-derivation")]
    RunUnitAggregation,
    EmitSchemas,
    Migrate,
    Capabilities,
    Version,
    Help,
}

#[derive(Clone, Copy, Debug)]
struct CommandMetadata {
    command: TopLevelCommand,
    name: &'static str,
    aliases: &'static [&'static str],
    description: &'static [&'static str],
}

const TOP_LEVEL_COMMANDS: &[CommandMetadata] = &[
    CommandMetadata {
        command: TopLevelCommand::Compile,
        name: "compile",
        aliases: &[],
        description: &[
            "Compile an atomic RuleSpec module inside a canonical country",
            "checkout into a program artifact.",
        ],
    },
    CommandMetadata {
        command: TopLevelCommand::CompileComposed,
        name: "compile-composed",
        aliases: &[],
        description: &[
            "Compile an originless `module.kind: composition` produced by",
            "axiom-compose.",
        ],
    },
    CommandMetadata {
        command: TopLevelCommand::Run,
        name: "run",
        aliases: &[],
        description: &["Execute a self-contained JSON request on stdin."],
    },
    CommandMetadata {
        command: TopLevelCommand::RunCompiled,
        name: "run-compiled",
        aliases: &[],
        description: &["Execute a compiled artifact against a JSON request on stdin."],
    },
    CommandMetadata {
        command: TopLevelCommand::RunLifetime,
        name: "run-lifetime",
        aliases: &[],
        description: &["Execute aligned period batches with exact Decimal lifetime reductions."],
    },
    #[cfg(feature = "unit-derivation")]
    CommandMetadata {
        command: TopLevelCommand::CompileUnitAggregation,
        name: "compile-unit-aggregation",
        aliases: &[],
        description: &[
            "Compile and register an experimental typed aggregation artifact",
            "(unit-derivation feature only).",
        ],
    },
    #[cfg(feature = "unit-derivation")]
    CommandMetadata {
        command: TopLevelCommand::RunUnitAggregation,
        name: "run-unit-aggregation",
        aliases: &[],
        description: &[
            "Run a registered experimental aggregation artifact against JSON",
            "(unit-derivation feature only).",
        ],
    },
    CommandMetadata {
        command: TopLevelCommand::EmitSchemas,
        name: "emit-schemas",
        aliases: &[],
        description: &["Write JSON Schemas for the wire types (schema feature only)."],
    },
    CommandMetadata {
        command: TopLevelCommand::Migrate,
        name: "migrate",
        aliases: &[],
        description: &[
            "Corpus-migration tooling; `migrate scan <path>...` inventories",
            "hand-expanded exactly-one patterns (#152); `migrate artifact`",
            "types the relations of an artifact compiled before relation",
            "entity typing became mandatory.",
        ],
    },
    CommandMetadata {
        command: TopLevelCommand::Capabilities,
        name: "capabilities",
        aliases: &[],
        description: &[
            "Print, as JSON, the engine version and build, the artifact",
            "format the loader reads and the older formats it reads on",
            "request. Semver alone cannot answer whether an artifact will",
            "load; this can.",
        ],
    },
    CommandMetadata {
        command: TopLevelCommand::Version,
        name: "version",
        aliases: &["--version"],
        description: &["Print the engine version."],
    },
    CommandMetadata {
        command: TopLevelCommand::Help,
        name: "help",
        aliases: &["--help", "-h"],
        description: &["Print this message."],
    },
];

fn recognize_top_level_command(name: &str) -> Option<TopLevelCommand> {
    TOP_LEVEL_COMMANDS
        .iter()
        .find(|metadata| metadata.name == name || metadata.aliases.contains(&name))
        .map(|metadata| metadata.command)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = utf8_args()?.into_iter().peekable();
    if let Some(command_name) = args.next() {
        let Some(command) = recognize_top_level_command(&command_name) else {
            return Err(format!("unknown command `{command_name}`\n\n{}", top_usage()).into());
        };
        match command {
            TopLevelCommand::Version => {
                if wants_only_help(&mut args, "version")? {
                    println!("usage: axiom-rules-engine version\n\nPrint the engine version.");
                    return Ok(());
                }
                println!("{}", version_line());
                return Ok(());
            }
            TopLevelCommand::Capabilities => {
                if wants_only_help(&mut args, "capabilities")? {
                    println!(
                        "usage: axiom-rules-engine capabilities\n\nPrint, as JSON, the engine version and build and the artifact formats it reads."
                    );
                    return Ok(());
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "engine_version": env!("CARGO_PKG_VERSION"),
                        "engine_build": EngineBuild::current(),
                        "artifact_format_version": ARTIFACT_FORMAT_VERSION,
                        // Read only when the caller asks, through the
                        // format-2 compatibility loader.
                        "legacy_artifact_formats": LEGACY_ARTIFACT_FORMATS,
                        // A format-2 artifact whose executed relations
                        // declare no slot kinds loads in engines without
                        // `relation_entity_typing` and is refused by engines
                        // with it (`migrate artifact` types it). An artifact
                        // that uses `min`/`max`/`only` over related entities
                        // (`extreme_related`, `single_related`) loads only in
                        // engines listing `related_min_max_only`. Engines
                        // with `artifact_interface` write and check
                        // `program.interface`.
                        // `relation_roles` supports predicate terms, qualified
                        // reads, parameters, atoms, term comparisons,
                        // bounded exists and paths. `lifetime_calculation`
                        // reads `calendar_years_to_months`, nests reductions
                        // in a top-N count and runs `run-lifetime` (wire v1
                        // and v2).
                        "capabilities": ["relation_entity_typing", "related_min_max_only", "artifact_interface", "relation_roles", "lifetime_calculation"],
                    }))?
                );
                return Ok(());
            }
            TopLevelCommand::Help => {
                if is_help_flag(&command_name) && args.peek().is_some() {
                    return Err(format!("`{command_name}` takes no other arguments").into());
                }
                let arg_count = args.len();
                if let Some(flag) = args.find(|arg| is_help_flag(arg)) {
                    help_alone("help", &flag, arg_count)?;
                }
                println!("{}", top_usage());
                return Ok(());
            }
            TopLevelCommand::Compile => return run_compile(args.collect(), false),
            TopLevelCommand::CompileComposed => return run_compile(args.collect(), true),
            TopLevelCommand::Run => return run_request(args.collect()),
            TopLevelCommand::RunCompiled => return run_compiled(args.collect()),
            TopLevelCommand::RunLifetime => return run_lifetime(args.collect()),
            #[cfg(feature = "unit-derivation")]
            TopLevelCommand::CompileUnitAggregation => {
                return run_compile_unit_aggregation(args.collect());
            }
            #[cfg(feature = "unit-derivation")]
            TopLevelCommand::RunUnitAggregation => return run_unit_aggregation(args.collect()),
            TopLevelCommand::EmitSchemas => return run_emit_schemas(args.collect()),
            TopLevelCommand::Migrate => return run_migrate(args.collect()),
        }
    }

    run_request(Vec::new())
}

fn run_request(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut relation_binding = None;
    let arg_count = args.len();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--relation-binding" => {
                relation_binding = Some(parse_relation_binding(option_value(
                    "--relation-binding",
                    iter.next(),
                )?)?)
            }
            "--help" | "-h" => {
                help_alone("run", &arg, arg_count)?;
                println!("{RUN_USAGE}");
                return Ok(());
            }
            _ => return Err(format!("unknown run argument `{arg}`").into()),
        }
    }

    // Reading a request from stdin is the documented pipeline entry point, but a person who
    // runs the bare binary got `EOF while parsing a value at line 1 column 0`, which reads as
    // a crash rather than as "I expected JSON on stdin". Only consume stdin when it is
    // actually piped (#120).
    if io::stdin().is_terminal() {
        println!("{}", top_usage());
        return Ok(());
    }

    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let mut request = ExecutionRequest::from_json_str(&input)?;
    if let Some(policy) = relation_binding {
        request.relation_binding = policy;
    }
    warn_lenient_relation_binding(request.relation_binding);
    let response = execute_request(request)?;
    println!("{}", serde_json::to_string_pretty(&response)?);
    Ok(())
}

/// For a command that takes no arguments: whether its arguments are a lone
/// `--help` or `-h`. It refuses any other argument, before the flag or after
/// it, rather than ignoring it.
fn wants_only_help(
    args: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
    command: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let help = args.next_if(|arg| arg == "--help" || arg == "-h").is_some();
    if args.next().is_some() {
        return Err(format!("`{command}` takes no arguments").into());
    }
    Ok(help)
}

/// The arguments after the program name. `env::args` panics on an argument
/// that is not valid UTF-8; this refuses it with an error instead.
fn utf8_args() -> Result<Vec<String>, String> {
    env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| format!("argument {arg:?} is not valid UTF-8"))
        })
        .collect()
}

fn version_line() -> String {
    format!("axiom-rules-engine {}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    #[cfg(feature = "unit-derivation")]
    use super::TopLevelCommand;
    use super::{
        COMPILE_USAGE, TOP_LEVEL_COMMANDS, recognize_top_level_command, top_usage, version_line,
    };

    #[test]
    fn version_line_uses_package_version() {
        assert_eq!(version_line(), "axiom-rules-engine 0.3.0");
    }

    /// Registration is the sole command-name inventory: recognition and rendered help
    /// must agree for every feature-enabled entry and alias.
    #[test]
    fn top_level_command_metadata_drives_recognition_and_help() {
        let usage = top_usage();
        let mut names = BTreeSet::new();
        for metadata in TOP_LEVEL_COMMANDS {
            assert!(
                names.insert(metadata.name),
                "duplicate top-level command name `{}`",
                metadata.name
            );
            assert_eq!(
                recognize_top_level_command(metadata.name),
                Some(metadata.command)
            );
            assert!(
                usage.lines().any(|line| {
                    line.trim_start().split_whitespace().next() == Some(metadata.name)
                }),
                "top-level usage does not list `{}`",
                metadata.name
            );
            for alias in metadata.aliases {
                assert!(names.insert(alias), "duplicate top-level alias `{alias}`");
                assert_eq!(recognize_top_level_command(alias), Some(metadata.command));
            }
        }
    }

    #[test]
    fn unit_aggregation_registration_matches_the_feature_gate() {
        let usage = top_usage();
        #[cfg(feature = "unit-derivation")]
        {
            assert_eq!(
                recognize_top_level_command("compile-unit-aggregation"),
                Some(TopLevelCommand::CompileUnitAggregation)
            );
            assert_eq!(
                recognize_top_level_command("run-unit-aggregation"),
                Some(TopLevelCommand::RunUnitAggregation)
            );
            assert!(usage.contains("  compile-unit-aggregation"));
            assert!(usage.contains("  run-unit-aggregation  "));
        }
        #[cfg(not(feature = "unit-derivation"))]
        {
            assert_eq!(
                recognize_top_level_command("compile-unit-aggregation"),
                None
            );
            assert_eq!(recognize_top_level_command("run-unit-aggregation"), None);
            assert!(!usage.contains("compile-unit-aggregation"));
            assert!(!usage.contains("run-unit-aggregation"));
        }
    }

    /// The two usage strings serve different levels; the top-level one must not simply be
    /// the compile-specific text, which is what made `--help` useless before (#120).
    #[test]
    fn top_usage_is_distinct_from_compile_usage() {
        let usage = top_usage();
        assert_ne!(usage, COMPILE_USAGE);
        assert!(usage.starts_with("axiom-rules-engine — RuleSpec compiler and runtime"));
    }
}

const TOP_USAGE_HEADER: &str = "\
axiom-rules-engine — RuleSpec compiler and runtime

usage: axiom-rules-engine <command> [options]
       axiom-rules-engine < request.json

commands:\n";

const TOP_USAGE_FOOTER: &str = "\
Run `axiom-rules-engine <command> --help` for the options of a specific command.

With no command and a piped stdin, a self-contained JSON `ExecutionRequest` is read
from stdin and its response written to stdout:

  axiom-rules-engine run < request.json
  axiom-rules-engine run-compiled --artifact compiled.json < request.json

Relation tuple kind mismatches are errors by default. Both requests accept
\"relation_binding\": \"lenient\"; run and run-compiled also accept
--relation-binding lenient. The selected policy is echoed in response metadata.

Note: the released v0.1.1 binary has a different compile interface from this one —
its `compile` takes only --program and --output, and it has no `compile-composed`.
See docs/install.md.";

fn top_usage() -> String {
    let mut usage = String::from(TOP_USAGE_HEADER);
    for metadata in TOP_LEVEL_COMMANDS {
        usage.push_str("  ");
        usage.push_str(metadata.name);
        let padding = if metadata.name.len() < 18 {
            18 - metadata.name.len()
        } else {
            2
        };
        usage.push_str(&" ".repeat(padding));
        usage.push_str(metadata.description[0]);
        usage.push('\n');
        for continuation in &metadata.description[1..] {
            usage.push_str("                    ");
            usage.push_str(continuation);
            usage.push('\n');
        }
    }
    usage.push('\n');
    usage.push_str(TOP_USAGE_FOOTER);
    usage
}

const COMPILE_USAGE: &str = "\
usage: axiom-rules-engine compile --program <absolute rules.yaml> --rulespec-root <absolute rulespec-cc> [--rulespec-root <absolute rulespec-cc>]... --output <compiled.json> [--strict | --strict-keys | --strict-inputs] [--corpus-provisions <path> [--corpus-provisions-sha256 <64-hex>]]...
       axiom-rules-engine compile-composed --program <absolute composition.yaml> --rulespec-root <absolute rulespec-cc> [--rulespec-root <absolute rulespec-cc>]... --output <compiled.json> [--strict | --strict-keys | --strict-inputs] [--corpus-provisions <path> [--corpus-provisions-sha256 <64-hex>]]...

  --program <path>            `compile`: atomic module inside a configured root.
                              `compile-composed`: originless, external
                              `module.kind: composition` output from
                              axiom-compose with canonical imports only.
  --rulespec-root <path>      Required, repeatable exact canonical country
                              checkout named rulespec-<country>. This is the
                              sole filesystem import authority.
  --output <path>             Where to write the compiled artifact JSON.
  --strict                    Both --strict-keys and --strict-inputs.
  --strict-keys               Fail, and write no artifact, on anything the
                              compile would otherwise print as a warning, such
                              as a key the reader does not know. One stays a
                              warning, unknown_relation_argument_entity: a
                              correct module can name a kind that no rule uses.
  --strict-inputs             Fail, and write no artifact, on anything the
                              compile would otherwise list as an inferred input:
                              a name that a formula reads as an input and no
                              `inputs:` block declares.
  --corpus-provisions <path>  Optional, repeatable. A corpus provisions JSONL
                              file, or a directory scanned recursively for
                              *.jsonl files in sorted path order. Each record's
                              citation_path -> source_url mapping resolves the
                              source_url of every rule/parameter whose origin
                              module declares that corpus_citation_path and
                              that has no inline source_url. When the same
                              citation path appears more than once, the record
                              loaded later wins. Purely a compile-time lookup:
                              same inputs always produce a byte-identical
                              artifact.
  --corpus-provisions-sha256 <64-hex>
                              Optional SHA-256 pin immediately following a
                              `--corpus-provisions <file>` argument; verifies
                              the raw JSONL bytes before parsing.";

fn run_compile(args: Vec<String>, composed: bool) -> Result<(), Box<dyn std::error::Error>> {
    let mut program_path: Option<PathBuf> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut rulespec_roots: Vec<PathBuf> = Vec::new();
    let mut provisions_entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut pending_provisions_sha256: Vec<(Option<usize>, String)> = Vec::new();
    let mut last_was_provisions = false;
    let mut options = CompileOptions::default();

    let command = if composed {
        "compile-composed"
    } else {
        "compile"
    };
    let arg_count = args.len();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--program" => {
                program_path = option_value("--program", iter.next())?.map(PathBuf::from);
                last_was_provisions = false;
            }
            "--output" => {
                output_path = option_value("--output", iter.next())?.map(PathBuf::from);
                last_was_provisions = false;
            }
            "--rulespec-root" => {
                rulespec_roots.push(
                    option_value("--rulespec-root", iter.next())?
                        .map(PathBuf::from)
                        .ok_or("`--rulespec-root` requires a path argument")?,
                );
                last_was_provisions = false;
            }
            "--strict" => {
                options = CompileOptions::strict();
                last_was_provisions = false;
            }
            "--strict-keys" => {
                // Given with either of the others, this adds to it.
                options = CompileOptions {
                    strict_inputs: options.strict_inputs,
                    ..CompileOptions::strict_keys()
                };
                last_was_provisions = false;
            }
            "--strict-inputs" => {
                options.strict_inputs = true;
                last_was_provisions = false;
            }
            "--corpus-provisions" => {
                provisions_entries.push((
                    option_value("--corpus-provisions", iter.next())?
                        .map(PathBuf::from)
                        .ok_or("`--corpus-provisions` requires a path argument")?,
                    None,
                ));
                last_was_provisions = true;
            }
            "--corpus-provisions-sha256" => {
                let sha = option_value("--corpus-provisions-sha256", iter.next())?
                    .ok_or("`--corpus-provisions-sha256` requires a 64-hex SHA-256 argument")?;
                let target_index = if last_was_provisions {
                    provisions_entries.len().checked_sub(1)
                } else {
                    None
                };
                pending_provisions_sha256.push((target_index, sha));
                last_was_provisions = false;
            }
            "--help" | "-h" => {
                help_alone(command, &arg, arg_count)?;
                println!("{COMPILE_USAGE}");
                return Ok(());
            }
            _ => {
                return Err(format!("unknown compile argument `{arg}`\n{COMPILE_USAGE}").into());
            }
        }
    }

    for (target_index, sha) in pending_provisions_sha256 {
        let Some(idx) = target_index else {
            return Err(
                "`--corpus-provisions-sha256` must immediately follow a `--corpus-provisions <path>` argument"
                    .into(),
            );
        };
        let normalized =
            validate_expected_sha256(&sha, &provisions_entries[idx].0.display().to_string())?;
        if provisions_entries[idx].1.replace(normalized).is_some() {
            return Err(format!(
                "`--corpus-provisions-sha256` specified more than once for `{}`",
                provisions_entries[idx].0.display()
            )
            .into());
        }
    }

    let program_path =
        program_path.ok_or("missing required `--program /path/to/rules` argument")?;
    let output_path =
        output_path.ok_or("missing required `--output /path/to/compiled.json` argument")?;

    let rulespec_roots = CanonicalRuleSpecRoots::new(&rulespec_roots)?;
    let mut artifact = if composed {
        CompiledProgramArtifact::from_composed_rulespec_file_with_options(
            &program_path,
            &rulespec_roots,
            options,
        )?
    } else {
        CompiledProgramArtifact::from_rulespec_file_with_options(
            &program_path,
            &rulespec_roots,
            options,
        )?
    };
    if !provisions_entries.is_empty() {
        let mut provisions = CorpusProvisionIndex::default();
        for (path, expected_sha256) in &provisions_entries {
            match expected_sha256.as_deref() {
                Some(expected) => provisions.add_path_verified(path, expected)?,
                None => provisions.add_path(path)?,
            }
        }
        let resolved = artifact.resolve_source_urls(&provisions);
        println!("corpus_provisions_indexed: {}", provisions.len());
        println!("corpus_source_urls_resolved: {resolved}");
    }
    artifact.write_json_file(&output_path)?;
    println!("compiled_program: {}", output_path.display());
    for (key, value) in compile_summary_lines(&artifact) {
        println!("{key}: {value}");
    }
    Ok(())
}

const RUN_USAGE: &str = "\
usage: axiom-rules-engine run [--relation-binding strict|lenient] < request.json

Execute a self-contained ExecutionRequest. Relation tuple kind mismatches are
errors by default. The flag overrides the request's relation_binding field.
Lenient execution retains mismatched tuples and reports the policy in metadata
and on stderr.";

const RUN_COMPILED_USAGE: &str = "\
usage: axiom-rules-engine run-compiled --artifact <compiled.json> [--artifact-sha256 <64-hex>] [--relation-binding strict|lenient] [--accept-artifact-format 2] < request.json

Execute a CompiledExecutionRequest. Relation tuple kind mismatches are errors by
default. The flag overrides the request's relation_binding field. Lenient
execution retains mismatched tuples and reports the policy in metadata and on
stderr.

The artifact must be format 3. --accept-artifact-format 2 also reads a
format-2 artifact, unchanged, through the format-2 compatibility loader, with a
notice on stderr.";

/// Parse `--accept-artifact-format`'s value: the one older format this
/// engine reads through a compatibility loader.
fn parse_accept_artifact_format(value: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    match value.as_deref() {
        Some(format) if LEGACY_ARTIFACT_FORMATS.iter().any(|legacy| legacy.to_string() == format) => {
            Ok(())
        }
        Some(other) => Err(format!(
            "`--accept-artifact-format` accepts only 2, the format this engine reads through its compatibility loader (it reads format {ARTIFACT_FORMAT_VERSION} by default); got `{other}`"
        )
        .into()),
        None => Err("missing `--accept-artifact-format` value; use 2".into()),
    }
}

fn notice_legacy_artifact(shown: &str) {
    eprintln!(
        "notice[legacy_artifact_format]: reading `{shown}` as artifact format 2 through the format-2 compatibility loader; recompile it with this engine for format {ARTIFACT_FORMAT_VERSION}"
    );
}

/// Load a compiled artifact: format 3, or format 2 through the
/// compatibility loader when the caller accepts it, optionally verifying
/// its raw bytes against `expected_sha256` in a single read before parsing.
fn load_artifact(
    path: &std::path::Path,
    accept_format_2: bool,
    expected_sha256: Option<&str>,
) -> Result<CompiledProgramArtifact, Box<dyn std::error::Error>> {
    let shown = path.display().to_string();
    let expected = expected_sha256
        .map(|pin| validate_expected_sha256(pin, &shown))
        .transpose()?;
    let bytes = std::fs::read(path).map_err(|error| CompileError::ReadArtifactFile {
        path: shown.clone(),
        error,
    })?;
    if let Some(expected) = expected.as_deref() {
        verify_bytes_sha256(&bytes, expected, &shown)?;
    }
    let source = String::from_utf8(bytes).map_err(|error| CompileError::ReadArtifactFile {
        path: shown.clone(),
        error: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
    })?;
    match CompiledProgramArtifact::from_json_str_named(&source, &shown) {
        Err(CompileError::UnsupportedArtifactFormatVersion { found: 2, .. }) if accept_format_2 => {
            notice_legacy_artifact(&shown);
            Ok(CompiledProgramArtifact::from_legacy_format_2_json_str_named(&source, &shown)?)
        }
        loaded => Ok(loaded?),
    }
}

fn read_utf8_file_maybe_verified(
    path: &std::path::Path,
    expected_sha256: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    let shown = path.display().to_string();
    let expected = expected_sha256
        .map(|pin| validate_expected_sha256(pin, &shown))
        .transpose()?;
    let bytes =
        std::fs::read(path).map_err(|error| format!("failed to read `{shown}`: {error}"))?;
    if let Some(expected) = expected.as_deref() {
        verify_bytes_sha256(&bytes, expected, &shown)?;
    }
    String::from_utf8(bytes)
        .map_err(|error| format!("failed to decode `{shown}` as UTF-8: {error}").into())
}

fn record_once(
    slot: &mut Option<String>,
    value: String,
    flag: &str,
    duplicate_error: &mut Option<String>,
) {
    if slot.replace(value).is_some() && duplicate_error.is_none() {
        *duplicate_error = Some(format!("`{flag}` specified more than once"));
    }
}

fn parse_relation_binding(
    value: Option<String>,
) -> Result<RelationBinding, Box<dyn std::error::Error>> {
    match value.as_deref() {
        Some("strict") => Ok(RelationBinding::Strict),
        Some("lenient") => Ok(RelationBinding::Lenient),
        Some(other) => {
            Err(format!("invalid relation binding `{other}`; use `strict` or `lenient`").into())
        }
        None => Err("missing `--relation-binding` value; use `strict` or `lenient`".into()),
    }
}

fn warn_lenient_relation_binding(policy: RelationBinding) {
    if policy == RelationBinding::Lenient {
        eprintln!(
            "warning[lenient_relation_binding]: relation_binding is lenient; mismatched relation tuples are accepted without reordering"
        );
    }
}

const RUN_LIFETIME_USAGE: &str = "\
usage: axiom-rules-engine run-lifetime --artifact <compiled.json> [--artifact-sha256 <64-hex>]

Read one lifetime-request/v1 or lifetime-request/v2 JSON request from stdin; Decimal only.";

fn run_lifetime(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    // Help follows the other commands' rules, through the same helpers: a
    // lone `--help` or `-h` prints usage and exits 0; a help flag is never
    // `--artifact`'s value, wherever `--artifact` stands; and beside other
    // arguments it is refused. These are plain-text refusals, before any
    // JSON request handling, which checks every other argument.
    let arg_count = args.len();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--artifact" || arg == "--artifact-sha256" {
            option_value(arg, iter.next().cloned())?;
        } else if is_help_flag(arg) {
            help_alone("run-lifetime", arg, arg_count)?;
            println!("{RUN_LIFETIME_USAGE}");
            return Ok(());
        }
    }
    let execute = || -> Result<(), LifetimeApiError> {
        let mut artifact_path: Option<&str> = None;
        let mut artifact_sha256: Option<&str> = None;
        let mut idx = 0usize;
        while idx < args.len() {
            match args[idx].as_str() {
                "--artifact" => {
                    if artifact_path.is_some()
                        || idx + 1 >= args.len()
                        || args[idx + 1].starts_with("--")
                    {
                        return Err(LifetimeApiError::invalid(
                            "arguments",
                            "expected --artifact <compiled.json> [--artifact-sha256 <64-hex>]",
                        ));
                    }
                    artifact_path = Some(args[idx + 1].as_str());
                    idx += 2;
                }
                "--artifact-sha256" => {
                    if artifact_sha256.is_some()
                        || idx + 1 >= args.len()
                        || args[idx + 1].starts_with("--")
                    {
                        return Err(LifetimeApiError::invalid(
                            "arguments",
                            "expected --artifact <compiled.json> [--artifact-sha256 <64-hex>]",
                        ));
                    }
                    artifact_sha256 = Some(args[idx + 1].as_str());
                    idx += 2;
                }
                _ => {
                    return Err(LifetimeApiError::invalid(
                        "arguments",
                        "expected --artifact <compiled.json> [--artifact-sha256 <64-hex>]",
                    ));
                }
            }
        }
        let Some(artifact_path) = artifact_path else {
            return Err(LifetimeApiError::invalid(
                "arguments",
                "expected --artifact <compiled.json> [--artifact-sha256 <64-hex>]",
            ));
        };
        let expected_sha256 = artifact_sha256
            .map(|pin| {
                validate_expected_sha256(pin, artifact_path)
                    .map_err(|error| LifetimeApiError::invalid("artifact", error.to_string()))
            })
            .transpose()?;
        let file = std::fs::File::open(artifact_path)
            .map_err(|error| LifetimeApiError::invalid("artifact", error.to_string()))?;
        let artifact_bytes = read_lifetime_input_bytes(file, MAX_ARTIFACT_BYTES, "artifact")?;
        if let Some(expected) = expected_sha256.as_deref() {
            verify_bytes_sha256(&artifact_bytes, expected, artifact_path)
                .map_err(|error| LifetimeApiError::invalid("artifact", error.to_string()))?;
        }
        let artifact_source = String::from_utf8(artifact_bytes)
            .map_err(|error| LifetimeApiError::invalid("artifact", error.to_string()))?;
        let artifact = parse_lifetime_artifact(&artifact_source)?;
        let request = parse_lifetime_wire_request(&read_lifetime_input(
            io::stdin().lock(),
            MAX_REQUEST_BYTES,
            "request",
        )?)?;
        let response = execute_lifetime_wire_request(artifact, request)?;
        println!("{}", serde_json::to_string_pretty(&response)?);
        Ok(())
    };
    execute().map_err(|error| {
        serde_json::to_string(&error.diagnostic())
            .expect("diagnostic is JSON")
            .into()
    })
}

fn read_lifetime_input_bytes(
    reader: impl Read,
    limit: usize,
    field: &str,
) -> Result<Vec<u8>, LifetimeApiError> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| LifetimeApiError::invalid(field, error.to_string()))?;
    if bytes.len() > limit {
        return Err(LifetimeApiError::invalid(field, "input exceeds byte limit"));
    }
    Ok(bytes)
}

fn read_lifetime_input(
    reader: impl Read,
    limit: usize,
    field: &str,
) -> Result<String, LifetimeApiError> {
    let mut source = String::new();
    reader
        .take(limit as u64 + 1)
        .read_to_string(&mut source)
        .map_err(|error| LifetimeApiError::invalid(field, error.to_string()))?;
    if source.len() > limit {
        return Err(LifetimeApiError::invalid(field, "input exceeds byte limit"));
    }
    Ok(source)
}

fn is_help_flag(arg: &str) -> bool {
    arg == "--help" || arg == "-h"
}

/// An option-parsing command prints its usage for a help flag only when the
/// flag is its one argument. Beside any other argument, before or after it,
/// the flag is refused, so a command never prints usage and silently drops
/// the rest (#290).
fn help_alone(
    command: &str,
    flag: &str,
    arg_count: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    if arg_count == 1 {
        Ok(())
    } else {
        Err(format!("`{command} {flag}` takes no other arguments").into())
    }
}

/// The value that follows `option`. A help flag is never a value: taken as
/// one, `emit-schemas --out --help` wrote the schemas into `./--help/` (#290).
fn option_value(
    option: &str,
    value: Option<String>,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match value {
        Some(value) if is_help_flag(&value) => {
            Err(format!("`{option}` takes a value, not `{value}`").into())
        }
        value => Ok(value),
    }
}

fn run_compiled(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut artifact_path: Option<PathBuf> = None;
    let mut artifact_sha256: Option<String> = None;
    let mut duplicate_pin_error: Option<String> = None;
    let mut relation_binding = None;
    let mut accept_format_2 = false;

    let arg_count = args.len();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--relation-binding" => {
                relation_binding = Some(parse_relation_binding(option_value(
                    "--relation-binding",
                    iter.next(),
                )?)?)
            }
            "--accept-artifact-format" => {
                parse_accept_artifact_format(option_value(
                    "--accept-artifact-format",
                    iter.next(),
                )?)?;
                accept_format_2 = true;
            }
            "--help" | "-h" => {
                help_alone("run-compiled", &arg, arg_count)?;
                println!("{RUN_COMPILED_USAGE}");
                return Ok(());
            }
            "--artifact" => {
                artifact_path = option_value("--artifact", iter.next())?.map(PathBuf::from);
            }
            "--artifact-sha256" => {
                let value = option_value("--artifact-sha256", iter.next())?
                    .ok_or("`--artifact-sha256` requires a 64-hex SHA-256 argument")?;
                record_once(
                    &mut artifact_sha256,
                    value,
                    "--artifact-sha256",
                    &mut duplicate_pin_error,
                );
            }
            _ => {
                return Err(format!("unknown run-compiled argument `{arg}`").into());
            }
        }
    }

    if let Some(error) = duplicate_pin_error {
        return Err(error.into());
    }
    let artifact_path =
        artifact_path.ok_or("missing required `--artifact /path/to/compiled.json` argument")?;
    let artifact = load_artifact(&artifact_path, accept_format_2, artifact_sha256.as_deref())?;

    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let mut request: CompiledExecutionRequest = serde_json::from_str(&input)?;
    if let Some(policy) = relation_binding {
        request.relation_binding = policy;
    }
    warn_lenient_relation_binding(request.relation_binding);
    let response = execute_compiled_request(artifact, request)?;
    println!("{}", serde_json::to_string_pretty(&response)?);
    Ok(())
}

#[cfg(feature = "unit-derivation")]
const COMPILE_UNIT_AGGREGATION_USAGE: &str = "\
usage: axiom-rules-engine compile-unit-aggregation --plan <plan.yaml> [--plan-sha256 <64-hex>] --source-artifact <compiled-program.json> [--source-artifact-sha256 <64-hex>] --output <compiled-aggregation.json> [--accept-artifact-format 2]

The authoring YAML is accepted only at this compile boundary. The output is a
canonically digested experimental artifact containing a production-validated
source program and phase-two program; run-unit-aggregation accepts only that
compiled artifact. The source artifact must be format 3;
--accept-artifact-format 2 also reads a format-2 source artifact, unchanged,
through the format-2 compatibility loader, with a notice on stderr.";

#[cfg(feature = "unit-derivation")]
fn run_compile_unit_aggregation(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut plan_path: Option<PathBuf> = None;
    let mut plan_sha256: Option<String> = None;
    let mut source_artifact_path: Option<PathBuf> = None;
    let mut source_artifact_sha256: Option<String> = None;
    let mut duplicate_pin_error: Option<String> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut accept_format_2 = false;
    let arg_count = args.len();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--accept-artifact-format" => {
                parse_accept_artifact_format(option_value(
                    "--accept-artifact-format",
                    iter.next(),
                )?)?;
                accept_format_2 = true;
            }
            "--plan" => {
                plan_path = Some(PathBuf::from(
                    option_value("--plan", iter.next())?
                        .ok_or("`--plan` requires a path argument")?,
                ));
            }
            "--plan-sha256" => {
                let value = option_value("--plan-sha256", iter.next())?
                    .ok_or("`--plan-sha256` requires a 64-hex SHA-256 argument")?;
                record_once(
                    &mut plan_sha256,
                    value,
                    "--plan-sha256",
                    &mut duplicate_pin_error,
                );
            }
            "--output" => {
                output_path = Some(PathBuf::from(
                    option_value("--output", iter.next())?
                        .ok_or("`--output` requires a path argument")?,
                ));
            }
            "--source-artifact" => {
                source_artifact_path = Some(PathBuf::from(
                    option_value("--source-artifact", iter.next())?
                        .ok_or("`--source-artifact` requires a path argument")?,
                ));
            }
            "--source-artifact-sha256" => {
                let value = option_value("--source-artifact-sha256", iter.next())?
                    .ok_or("`--source-artifact-sha256` requires a 64-hex SHA-256 argument")?;
                record_once(
                    &mut source_artifact_sha256,
                    value,
                    "--source-artifact-sha256",
                    &mut duplicate_pin_error,
                );
            }
            "--help" | "-h" => {
                help_alone("compile-unit-aggregation", &arg, arg_count)?;
                println!("{COMPILE_UNIT_AGGREGATION_USAGE}");
                return Ok(());
            }
            _ => {
                return Err(format!(
                    "unknown compile-unit-aggregation argument `{arg}`\n{COMPILE_UNIT_AGGREGATION_USAGE}"
                )
                .into());
            }
        }
    }
    if let Some(error) = duplicate_pin_error {
        return Err(error.into());
    }
    let plan_path = plan_path.ok_or("missing required `--plan /path/to/plan.yaml` argument")?;
    let source_artifact_path = source_artifact_path
        .ok_or("missing required `--source-artifact /path/to/compiled-program.json` argument")?;
    let output_path = output_path
        .ok_or("missing required `--output /path/to/compiled-aggregation.json` argument")?;
    let source = read_utf8_file_maybe_verified(&plan_path, plan_sha256.as_deref())?;
    let source_artifact = load_artifact(
        &source_artifact_path,
        accept_format_2,
        source_artifact_sha256.as_deref(),
    )?;
    let mut registry =
        axiom_rules_engine::unit_derivation::UnitDerivationDocumentRegistry::default();
    let artifact = registry.register_aggregation_source_with_loading(
        &source,
        &source_artifact,
        axiom_rules_engine::unit_derivation::EmbeddedArtifactLoading {
            accept_legacy_format_2: accept_format_2,
        },
    )?;
    std::fs::write(&output_path, artifact.to_json_pretty()?)?;
    println!("compiled_unit_aggregation: {}", output_path.display());
    println!("plan: {}", artifact.plan_id());
    println!("plan_digest: {}", artifact.plan_digest);
    Ok(())
}

#[cfg(feature = "unit-derivation")]
const UNIT_AGGREGATION_USAGE: &str = "\
usage: axiom-rules-engine run-unit-aggregation --artifact <compiled-aggregation.json> [--artifact-sha256 <64-hex>] --enable-experimental-unit-derivation [--accept-artifact-format 2] < request.json

This command is compiled only with the off-by-default `unit-derivation` Cargo
feature. The explicit runtime switch is also mandatory. Raw plan sidecars are
not executable; the artifact must pass the experimental document registry and
the embedded production phase-two artifact loader. Its embedded artifacts must
be format 3; --accept-artifact-format 2 also reads format-2 embedded artifacts
through the format-2 compatibility loader, with a notice on stderr.";

#[cfg(feature = "unit-derivation")]
fn run_unit_aggregation(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut artifact_path: Option<PathBuf> = None;
    let mut artifact_sha256: Option<String> = None;
    let mut duplicate_pin_error: Option<String> = None;
    let mut enabled = false;
    let mut accept_format_2 = false;
    let arg_count = args.len();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--accept-artifact-format" => {
                parse_accept_artifact_format(option_value(
                    "--accept-artifact-format",
                    iter.next(),
                )?)?;
                accept_format_2 = true;
            }
            "--artifact" => {
                artifact_path = Some(PathBuf::from(
                    option_value("--artifact", iter.next())?
                        .ok_or("`--artifact` requires a path argument")?,
                ));
            }
            "--artifact-sha256" => {
                let value = option_value("--artifact-sha256", iter.next())?
                    .ok_or("`--artifact-sha256` requires a 64-hex SHA-256 argument")?;
                record_once(
                    &mut artifact_sha256,
                    value,
                    "--artifact-sha256",
                    &mut duplicate_pin_error,
                );
            }
            "--enable-experimental-unit-derivation" => enabled = true,
            "--help" | "-h" => {
                help_alone("run-unit-aggregation", &arg, arg_count)?;
                println!("{UNIT_AGGREGATION_USAGE}");
                return Ok(());
            }
            _ => {
                return Err(format!(
                    "unknown run-unit-aggregation argument `{arg}`\n{UNIT_AGGREGATION_USAGE}"
                )
                .into());
            }
        }
    }
    if let Some(error) = duplicate_pin_error {
        return Err(error.into());
    }
    if !enabled {
        return Err(
            "unit derivation is disabled; pass --enable-experimental-unit-derivation explicitly"
                .into(),
        );
    }
    let artifact_path = artifact_path
        .ok_or("missing required `--artifact /path/to/compiled-aggregation.json` argument")?;
    let artifact_source =
        read_utf8_file_maybe_verified(&artifact_path, artifact_sha256.as_deref())?;
    let mut registry =
        axiom_rules_engine::unit_derivation::UnitDerivationDocumentRegistry::default();
    let plan_id = {
        let artifact = registry.register_aggregation_json_with_loading(
            &artifact_source,
            axiom_rules_engine::unit_derivation::EmbeddedArtifactLoading {
                accept_legacy_format_2: accept_format_2,
            },
        )?;
        if artifact.source_artifact.artifact_format_version == 2
            || artifact.phase_two_artifact.artifact_format_version == 2
        {
            notice_legacy_artifact(&artifact_path.display().to_string());
        }
        artifact.plan_id().to_string()
    };
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let request: axiom_rules_engine::unit_derivation::AggregationRequest =
        serde_json::from_str(&input)?;
    let config = axiom_rules_engine::unit_derivation::UnitDerivationConfig {
        enabled: true,
        ..Default::default()
    };
    let result = registry.execute_aggregation(&plan_id, &request, &config)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

/// `emit-schemas --out <dir>`: write the published JSON Schemas into `<dir>`.
/// The checked-in `schemas/` directory is the golden copy; the
/// `schemas_are_current` test regenerates in memory and fails on any drift, so
/// this subcommand is a convenience for refreshing that directory, not the
/// source of truth.
fn run_emit_schemas(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut out_dir: Option<PathBuf> = None;
    let arg_count = args.len();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--out" => {
                out_dir = option_value("--out", iter.next())?.map(PathBuf::from);
            }
            "--help" | "-h" => {
                help_alone("emit-schemas", &arg, arg_count)?;
                println!(
                    "usage: axiom-rules-engine emit-schemas --out <dir>\n\nWrite JSON Schemas for the wire types into <dir>."
                );
                return Ok(());
            }
            // Without schema support, preserve the feature error for
            // unknown arguments as well as ordinary generation requests.
            _ if !cfg!(feature = "schema") => continue,
            _ => {
                return Err(format!("unknown emit-schemas argument `{arg}`").into());
            }
        }
    }
    write_schemas(out_dir)
}

#[cfg(not(feature = "schema"))]
fn write_schemas(_: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    Err("`emit-schemas` needs a build with the `schema` feature: \
         cargo build --features schema"
        .into())
}

#[cfg(feature = "schema")]
fn write_schemas(out_dir: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = out_dir.ok_or("missing required `--out /path/to/schemas` argument")?;
    let written = axiom_rules_engine::schema::write_all_to_dir(&out_dir)?;
    for path in written {
        println!("wrote {}", path.display());
    }
    Ok(())
}

fn migrate_usage() -> String {
    format!(
        "usage: migrate scan [--json] <file-or-dir>... | migrate apply [--json] [--write] <file-or-dir>... | {MIGRATE_ARTIFACT_USAGE}"
    )
}

/// `migrate scan <file-or-dir>...`: inventory hand-expanded exactly-one
/// patterns across RuleSpec sources. Detection lowers each module through the
/// real loader and walks the serialized spec (see `migrate`); files that do
/// not lower standalone are reported as unscanned, never as pattern-free.
fn run_migrate(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let arg_count = args.len();
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("scan") => {}
        Some("apply") => return run_migrate_apply(args.collect()),
        Some("artifact") => return run_migrate_artifact(args.collect()),
        Some(flag @ ("--help" | "-h")) => {
            help_alone("migrate", flag, arg_count)?;
            println!("{MIGRATE_HELP}");
            return Ok(());
        }
        Some(other) => return Err(format!("unknown migrate subcommand `{other}`").into()),
        None => return Err(migrate_usage().into()),
    }
    let mut json = false;
    let mut roots: Vec<PathBuf> = Vec::new();
    let arg_count = args.len();
    for arg in args {
        if arg == "--json" {
            json = true;
        } else if is_help_flag(&arg) {
            help_alone("migrate scan", &arg, arg_count)?;
            println!("{MIGRATE_SCAN_USAGE}");
            return Ok(());
        } else {
            roots.push(PathBuf::from(arg));
        }
    }
    if roots.is_empty() {
        return Err("usage: migrate scan [--json] <file-or-dir>...".into());
    }

    let mut files: Vec<PathBuf> = Vec::new();
    for root in &roots {
        collect_yaml_files(root, &mut files)?;
    }
    files.sort();

    let mut hits: Vec<(String, axiom_rules_engine::migrate::ExpandedExactlyOne)> = Vec::new();
    let mut unscanned: Vec<(String, String)> = Vec::new();
    let mut scanned = 0usize;
    for file in &files {
        let source = std::fs::read_to_string(file)?;
        if !source.contains("format: rulespec/v1") {
            continue;
        }
        let shown = file.display().to_string();
        match axiom_rules_engine::migrate::scan_source(&source) {
            Ok(found) => {
                scanned += 1;
                for hit in found {
                    hits.push((shown.clone(), hit));
                }
            }
            Err(error) => unscanned.push((shown, error.to_string())),
        }
    }

    if json {
        let payload = serde_json::json!({
            "scanned_modules": scanned,
            "hits": hits
                .iter()
                .map(|(file, hit)| serde_json::json!({
                    "file": file,
                    "rule": hit.rule,
                    "site": hit.site,
                    "arity": hit.arity,
                    "idiom": hit.idiom,
                }))
                .collect::<Vec<_>>(),
            "unscanned": unscanned
                .iter()
                .map(|(file, error)| serde_json::json!({"file": file, "error": error}))
                .collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    for (file, hit) in &hits {
        println!(
            "{file}: rule `{}` {} (arity {}, {})",
            hit.rule, hit.site, hit.arity, hit.idiom
        );
    }
    println!(
        "scanned {scanned} modules: {} hand-expanded exactly-one site(s), {} unscanned",
        hits.len(),
        unscanned.len(),
    );
    for (file, error) in &unscanned {
        eprintln!("unscanned {file}: {error}");
    }
    Ok(())
}

const MIGRATE_SCAN_USAGE: &str = "\
usage: axiom-rules-engine migrate scan [--json] <file-or-dir>...

Inventory hand-expanded exactly-one patterns across RuleSpec sources. Each
module is lowered through the real loader; a file that does not lower on its
own is reported as unscanned, never as pattern-free. Writes nothing.";

const MIGRATE_APPLY_USAGE: &str = "\
usage: axiom-rules-engine migrate apply [--json] [--write] <file-or-dir>...

Rewrite each detected hand-expanded exactly-one site to `exactly_one(...)`,
after the engine shows the old and new formulas agree on every assignment of
their bases and a rescan finds the pattern gone. A dry run by default;
--write saves the rewritten files.";

const MIGRATE_HELP: &str = "\
usage: axiom-rules-engine migrate scan [--json] <file-or-dir>...
       axiom-rules-engine migrate apply [--json] [--write] <file-or-dir>...
       axiom-rules-engine migrate artifact --artifact <compiled.json> [--artifact-sha256 <64-hex>] [--output <typed.json>] [--relation-entities <relation>=<Kind>,<Kind>]... [--json]

Corpus-migration tooling. Run `axiom-rules-engine migrate <subcommand> --help`
for a subcommand's usage.";

/// Recursively collect `.yaml` sources under `root`, skipping companion test
/// files and dot-directories.
fn collect_yaml_files(
    root: &std::path::Path,
    files: &mut Vec<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    if root.is_file() {
        files.push(root.to_path_buf());
        return Ok(());
    }
    let named = |error: io::Error| format!("{}: {error}", root.display());
    for entry in std::fs::read_dir(root).map_err(named)? {
        let path = entry.map_err(named)?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_yaml_files(&path, files)?;
        } else if name.ends_with(".yaml") && !name.ends_with(".test.yaml") {
            files.push(path);
        }
    }
    Ok(())
}

const MIGRATE_ARTIFACT_USAGE: &str = "migrate artifact --artifact <compiled.json> [--artifact-sha256 <64-hex>] [--output <typed.json>] [--relation-entities <relation>=<Kind>,<Kind>]... [--json]";

/// `migrate artifact`: type the relations of a compiled artifact that the
/// loader refuses under mandatory relation entity typing. Without
/// `--output` it reports what it would change and writes nothing.
fn run_migrate_artifact(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut artifact_path: Option<PathBuf> = None;
    let mut artifact_sha256: Option<String> = None;
    let mut duplicate_pin_error: Option<String> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut overrides = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut json = false;
    let arg_count = args.len();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--artifact" => {
                artifact_path = option_value("--artifact", args.next())?.map(PathBuf::from)
            }
            "--artifact-sha256" => {
                let value = option_value("--artifact-sha256", args.next())?
                    .ok_or("`--artifact-sha256` requires a 64-hex SHA-256 argument")?;
                record_once(
                    &mut artifact_sha256,
                    value,
                    "--artifact-sha256",
                    &mut duplicate_pin_error,
                );
            }
            "--output" => output_path = option_value("--output", args.next())?.map(PathBuf::from),
            "--json" => json = true,
            "--help" | "-h" => {
                help_alone("migrate artifact", &arg, arg_count)?;
                println!(
                    "usage: axiom-rules-engine {MIGRATE_ARTIFACT_USAGE}\n\nType the relations of a compiled artifact that the loader refuses under\nmandatory relation entity typing. Without --output it reports what it would\nchange and writes nothing."
                );
                return Ok(());
            }
            "--relation-entities" => {
                let value = option_value("--relation-entities", args.next())?
                    .ok_or_else(|| format!("usage: {MIGRATE_ARTIFACT_USAGE}"))?;
                let (relation, kinds) = value.split_once('=').ok_or_else(|| {
                    format!("--relation-entities expects <relation>=<Kind>,<Kind>, got `{value}`")
                })?;
                let kinds = kinds
                    .split(',')
                    .map(|kind| kind.trim().to_string())
                    .collect::<Vec<_>>();
                if relation.is_empty() || kinds.iter().any(String::is_empty) {
                    return Err(format!(
                        "--relation-entities expects <relation>=<Kind>,<Kind>, got `{value}`"
                    )
                    .into());
                }
                if overrides.insert(relation.to_string(), kinds).is_some() {
                    return Err(format!("--relation-entities repeats relation `{relation}`").into());
                }
            }
            other => {
                return Err(format!(
                    "unknown migrate artifact argument `{other}`\n\nusage: {MIGRATE_ARTIFACT_USAGE}"
                )
                .into());
            }
        }
    }
    if let Some(error) = duplicate_pin_error {
        return Err(error.into());
    }
    let artifact_path = artifact_path.ok_or_else(|| format!("usage: {MIGRATE_ARTIFACT_USAGE}"))?;
    let shown = artifact_path.display().to_string();
    let source = read_utf8_file_maybe_verified(&artifact_path, artifact_sha256.as_deref())?;
    let migration =
        axiom_rules_engine::migrate::migrate_artifact_relation_typing(&source, &shown, &overrides)?;
    if let Some(output_path) = &output_path {
        std::fs::write(
            output_path,
            format!("{}\n", serde_json::to_string_pretty(&migration.artifact)?),
        )?;
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "artifact": shown,
                "output": output_path.as_ref().map(|path| path.display().to_string()),
                "changes": migration.changes,
            }))?
        );
    } else {
        if migration.changes.is_empty() {
            println!("{shown}: every executed relation is already entity-typed; nothing to change");
        }
        for change in &migration.changes {
            println!(
                "{shown}: relation `{}` slot kinds [{}] -> [{}] ({})",
                change.relation,
                change.previous.join(", "),
                change.slot_entities.join(", "),
                change.source
            );
        }
        match &output_path {
            Some(path) => println!("wrote {}", path.display()),
            None => println!("dry run: pass --output <typed.json> to write the typed artifact"),
        }
    }
    Ok(())
}

/// `migrate apply [--json] [--write] <file-or-dir>...`: rewrite detected
/// hand-expanded exactly-one sites to `exactly_one(...)`, gating every
/// rewrite on engine-executed behavioral equivalence over all 2^n base
/// assignments plus a rescan proving the pattern is gone. Dry-run by
/// default; `--write` saves, once every file has been read and planned.
/// Sites with non-fact bases, and formulas whose text can't be edited
/// safely, are reported for hands and left untouched.
fn run_migrate_apply(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut json = false;
    let mut write = false;
    let mut roots: Vec<PathBuf> = Vec::new();
    let arg_count = args.len();
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--write" => write = true,
            "--help" | "-h" => {
                help_alone("migrate apply", &arg, arg_count)?;
                println!("{MIGRATE_APPLY_USAGE}");
                return Ok(());
            }
            other => roots.push(PathBuf::from(other)),
        }
    }
    if roots.is_empty() {
        return Err("usage: migrate apply [--json] [--write] <file-or-dir>...".into());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    for root in &roots {
        collect_yaml_files(root, &mut files)?;
    }
    files.sort();
    // A folder and a file inside it can both be named.
    files.dedup();

    let mut reports: Vec<serde_json::Value> = Vec::new();
    let mut rewritten: Vec<(&PathBuf, String)> = Vec::new();
    let mut gated_ok = 0usize;
    let mut manual_total = 0usize;
    for file in &files {
        let shown = file.display().to_string();
        let original =
            std::fs::read_to_string(file).map_err(|error| format!("{shown}: {error}"))?;
        if !original.contains("format: rulespec/v1") {
            continue;
        }
        let mut source = original.clone();
        let mut pending = match plan_rewrites(&source) {
            Ok(result) => result,
            Err(error) => {
                reports.push(serde_json::json!({
                    "file": shown, "unscanned": error.to_string(),
                }));
                continue;
            }
        };
        loop {
            let (plans, mut manual) = pending;
            // Take the first plan whose text can be edited. A later pass tries
            // the others again: an anchor is free once its aliases are gone.
            let mut rewrite = None;
            for plan in &plans {
                let version_index: usize = plan
                    .site
                    .trim_start_matches("versions[")
                    .trim_end_matches("].expr")
                    .parse()
                    .map_err(|_| format!("{shown}: unparseable site `{}`", plan.site))?;
                match axiom_rules_engine::migrate::edit_version_formula(
                    &source,
                    &plan.rule,
                    version_index,
                    &plan.replacement,
                ) {
                    Ok(next) => {
                        rewrite = Some((plan, version_index, next));
                        break;
                    }
                    Err(reason) => manual.push(ManualSite {
                        rule: plan.rule.clone(),
                        site: plan.site.clone(),
                        arity: plan.arity,
                        idiom: plan.idiom,
                        reason: reason.to_string(),
                    }),
                }
            }
            let Some((plan, version_index, next)) = rewrite else {
                manual_total += manual.len();
                reports.extend(manual.iter().map(|site| {
                    serde_json::json!({
                        "file": shown, "rule": site.rule, "site": site.site,
                        "manual": site.reason, "idiom": site.idiom,
                    })
                }));
                break;
            };
            let old_formula = axiom_rules_engine::migrate::extract_version_formula(
                &source,
                &plan.rule,
                version_index,
            )
            .ok_or_else(|| format!("{shown}: cannot locate formula for `{}`", plan.rule))?;
            let gate = axiom_rules_engine::migrate::gate_rewrite(
                &old_formula,
                &plan.replacement,
                &plan.bases,
            )
            .map_err(|error| format!("{shown}: gate failed for `{}`: {error}", plan.rule))?;
            if !(gate.outcomes_match && gate.rescan_clean) {
                return Err(format!(
                    "{shown}: gate REFUSED `{}` ({} assignments, outcomes_match={}, rescan_clean={})",
                    plan.rule, gate.assignments, gate.outcomes_match, gate.rescan_clean
                )
                .into());
            }
            gated_ok += 1;
            reports.push(serde_json::json!({
                "file": shown, "rule": plan.rule, "site": plan.site,
                "idiom": plan.idiom, "arity": plan.arity,
                "replacement": plan.replacement,
                "gate": {"assignments": gate.assignments, "outcomes_match": true, "rescan_clean": true},
            }));
            pending = check_rewrite(&source, &next, plans.len())
                .map_err(|error| format!("{shown}: {} ({}): {error}", plan.rule, plan.idiom))?;
            source = next;
        }
        if source != original {
            if write {
                // The rename in `write_migration` would replace a read-only file.
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(file)
                    .map_err(|error| format!("{shown}: cannot write: {error}"))?;
            }
            rewritten.push((file, source));
        }
    }
    let rewritten_files = rewritten.len();

    if write {
        let mut saved: Vec<String> = Vec::new();
        for (file, source) in &rewritten {
            let shown = file.display().to_string();
            write_migration(file, |out| out.write_all(source.as_bytes())).map_err(|error| {
                let saved = if saved.is_empty() {
                    "none".to_string()
                } else {
                    saved.join(", ")
                };
                format!("{shown}: {error}\nfiles already saved: {saved}")
            })?;
            saved.push(shown);
        }
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "mode": if write { "write" } else { "dry-run" },
                "rewrites_gated": gated_ok,
                "files_rewritten": rewritten_files,
                "manual_sites": manual_total,
                "reports": reports,
            }))?
        );
        return Ok(());
    }
    for report in &reports {
        println!("{report}");
    }
    println!(
        "{}: {gated_ok} rewrite(s) across {rewritten_files} file(s), {manual_total} manual site(s)",
        if write { "written" } else { "dry-run" },
    );
    Ok(())
}

fn check_rewrite(
    source: &str,
    next: &str,
    remaining: usize,
) -> Result<(Vec<RewritePlan>, Vec<ManualSite>), String> {
    if source == next {
        return Err("rewrite left text unchanged".into());
    }
    // Planning lowers the entire module again, including on the last pass.
    let pending =
        plan_rewrites(next).map_err(|error| format!("cannot replan rewritten module: {error}"))?;
    // Strict descent bounds successful edits by the initial plan length.
    if pending.0.len() >= remaining {
        return Err("rewrite did not reduce the plan".into());
    }
    Ok(pending)
}

fn write_migration(
    file: &std::path::Path,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    use std::fs;

    let target = file.canonicalize()?;
    let permissions = target.metadata()?.permissions();
    let temp = target.with_file_name(format!(".migrate-{}.tmp", std::process::id()));
    let mut output = fs::File::create_new(&temp)?;
    let result = (|| {
        output.set_permissions(permissions)?;
        write(&mut output)?;
        output.sync_all()?;
        drop(output);
        fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[test]
fn rewrite_guards() {
    let module = "format: rulespec/v1
rules:
  - name: gate
    kind: derived
    entity: Household
    dtype: Judgment
    versions:
      - effective_from: 2026-01-01
        formula: (a and not b) or (not a and b)
";
    let error = |next: &str, count| check_rewrite(module, next, count).unwrap_err();
    assert!(error(module, 1).contains("unchanged"));
    assert!(error("rules: [", 1).contains("replan"));
    assert!(error(&format!("{module}\n"), 1).contains("reduce"));
}

#[test]
fn failed_migration_write_preserves_original() {
    use std::fs;

    let dir = env::temp_dir().join(format!("migration-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("module.yaml");
    fs::write(&path, "original").unwrap();
    let result = write_migration(&path, |out| {
        out.write_all(b"partial")?;
        Err(io::Error::other("injected write failure"))
    });
    assert_eq!(result.unwrap_err().to_string(), "injected write failure");
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_dir_all(dir).unwrap();
}
