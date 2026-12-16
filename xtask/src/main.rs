use clap::{Parser, Subcommand};
use nvsasm_core::{
    compare::sha256,
    model::{parse_integer, EncodingModel, ModelDatabase, ModelError, SCHEMA_VERSION},
};
use serde::Serialize;
use std::{
    error::Error,
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(about = "Local development checks; not an assembly coverage claim")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check exact model arithmetic against imported feature-vector evidence.
    VerifyModels { database: PathBuf },
    /// Record immutable input digests. Refuses to replace an existing manifest.
    Snapshot {
        #[arg(short, long)]
        output: PathBuf,
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
    },
}

#[derive(Serialize)]
struct SnapshotEntry {
    path: PathBuf,
    length: u64,
    sha256: String,
}

fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    match cli.command {
        Command::Snapshot { output, inputs } => {
            let mut rows = Vec::new();
            for path in inputs {
                let bytes = fs::read(&path)?;
                rows.push(SnapshotEntry {
                    path,
                    length: bytes.len() as u64,
                    sha256: sha256(&bytes),
                });
            }
            let parent = output
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut tmp, &rows)?;
            tmp.write_all(b"\n")?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(output)?;
            println!("Recorded {} input digests (not a test result).", rows.len());
        }
        Command::VerifyModels { database } => {
            let mut data = Vec::new();
            File::open(database)?
                .take(64 * 1024 * 1024 + 1)
                .read_to_end(&mut data)?;
            if data.len() > 64 * 1024 * 1024 {
                return Err("database exceeds 64 MiB limit".into());
            }
            let db: ModelDatabase = serde_json::from_slice(&data)?;
            if db.schema_version != SCHEMA_VERSION
                || db.parser_abi != "cuassembler-feature-vector-v1"
            {
                return Err("unsupported database schema/parser ABI".into());
            }
            let (mut verified_models, mut verified_records, mut quarantined, mut failures) =
                (0, 0, 0, 0);
            let mut identities = std::collections::HashSet::new();
            for record in &db.models {
                if !identities.insert((record.model.backend.sm(), record.model.key.as_str())) {
                    return Err("duplicate model identity".into());
                }
                let model = match EncodingModel::compile(&record.model) {
                    Ok(model) => model,
                    Err(ModelError::Conflicted(_)) => {
                        quarantined += 1;
                        continue;
                    }
                    Err(error) => {
                        eprintln!("{}: {error}", record.model.key);
                        failures += 1;
                        continue;
                    }
                };
                if record.evidence.is_empty() {
                    eprintln!("{}: no evidence", model.key());
                    failures += 1;
                    continue;
                }
                let before = failures;
                for (index, evidence) in record.evidence.iter().enumerate() {
                    let values = evidence
                        .values
                        .iter()
                        .map(|s| parse_integer(s))
                        .collect::<Result<Vec<_>, _>>()?;
                    let expected = parse_integer(&evidence.expected)?;
                    match model.encode(&values, &evidence.modifiers) {
                        Ok(actual) if expected == actual.into() => verified_records += 1,
                        result => {
                            failures += 1;
                            eprintln!(
                                "{} record {index}: expected {}, got {result:?}",
                                model.key(),
                                evidence.expected
                            );
                        }
                    }
                }
                if failures == before {
                    verified_models += 1;
                }
            }
            println!("Models: {}; verified models: {verified_models}; verified feature records: {verified_records}; quarantined models: {quarantined}; failures: {failures}", db.models.len());
            println!("Source SHA-256: {}", db.source_sha256);
            println!("Arithmetic evidence only: SASS parsing and full instruction/cubin equality remain untested.");
            if failures != 0 || verified_records == 0 {
                return Err("model verification failed or no records verified".into());
            }
            if quarantined > 0 {
                println!("PARTIAL: conflicted models are excluded and are not counted as passes.");
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
