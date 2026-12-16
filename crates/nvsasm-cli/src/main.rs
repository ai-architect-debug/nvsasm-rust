use clap::{Parser, Subcommand};
use nvsasm_core::{
    compare,
    control::ControlCode,
    elf::Cubin,
    encode::InstructionEncoder,
    model::ModelDatabase,
    syntax::{parse_instruction, ParsedInstruction},
    target::{Backend, Target},
};
use std::{
    error::Error,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use tempfile::NamedTempFile;

const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "nvsasm",
    version,
    about = "Ampere+ cubin tools and SM80/SM86 single-instruction encoding (not a whole-file assembler)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate and inspect a CUDA ELF64 cubin. No ISA coverage is implied.
    Inspect { input: PathBuf },
    /// Parse one SASS instruction into typed operands and model features.
    Parse {
        instruction: String,
        #[arg(long)]
        target: Target,
        #[arg(long, default_value="0", value_parser=parse_pc)]
        pc: u64,
    },
    /// Encode one SM80/SM86 instruction with explicit controls. Output is 16 bytes, not a cubin.
    Encode {
        instruction: String,
        #[arg(long)]
        target: Target,
        #[arg(long)]
        database: PathBuf,
        #[arg(long)]
        control: ControlCode,
        #[arg(long, default_value="0", value_parser=parse_pc)]
        pc: u64,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Compare every byte, including headers, padding, and trailer (exit 1 on mismatch).
    Compare {
        expected: PathBuf,
        actual: PathBuf,
        /// Write a new JSON report; existing files are never overwritten.
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Replay the validated original container verbatim. NOT instruction assembly.
    Replay {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Optional backend check; a suffix aliases its base backend.
        #[arg(long)]
        target: Option<Target>,
    },
    /// Encode scheduling text; only SM80/SM86 packing is validated at present.
    Control {
        text: ControlCode,
        #[arg(long, default_value = "sm80")]
        target: Target,
    },
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("input must be a regular file".into());
    }
    if file.metadata()?.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 256 MiB limit".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err("input exceeds 256 MiB limit".into());
    }
    Ok(bytes)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    // Atomic no-clobber publication: protects input, reports and existing outputs,
    // including aliases/symlinks and races, without a destructive --force option.
    temporary.persist_noclobber(path)?;
    Ok(())
}

fn parse_pc(text: &str) -> Result<u64, String> {
    text.strip_prefix("0x")
        .map_or_else(|| text.parse::<u64>(), |s| u64::from_str_radix(s, 16))
        .map_err(|e| e.to_string())
}

fn parsed_json(p: &ParsedInstruction) -> serde_json::Value {
    serde_json::json!({"backend":p.backend.to_string(),"opcode":p.opcode,"key":p.key,"pc":format!("0x{:x}",p.pc),
        "values":p.values.iter().map(|v|format!("{v:#x}")).collect::<Vec<_>>(),"modifiers":p.modifiers,
        "operands":p.operands.iter().map(|o|serde_json::json!({"kind":format!("{:?}",o.kind),"spelling":o.spelling,"form":o.form,
            "values":o.values.iter().map(|v|format!("{v:#x}")).collect::<Vec<_>>(),"modifiers":o.modifiers})).collect::<Vec<_>>()})
}

fn run(cli: Cli) -> Result<ExitCode, Box<dyn Error>> {
    match cli.command {
        Command::Parse {
            instruction,
            target,
            pc,
        } => {
            let parsed = parse_instruction(&instruction, target.backend(), pc)?;
            println!("{}", serde_json::to_string_pretty(&parsed_json(&parsed))?);
        }
        Command::Encode {
            instruction,
            target,
            database,
            control,
            pc,
            output,
        } => {
            if File::open(&database)?.metadata()?.len() > 64 * 1024 * 1024 {
                return Err("database exceeds 64 MiB limit".into());
            }
            let data = read_bounded(&database)?;
            if data.len() > 64 * 1024 * 1024 {
                return Err("database exceeds 64 MiB limit".into());
            }
            let db: ModelDatabase = serde_json::from_slice(&data)?;
            let encoder = InstructionEncoder::from_database(&db, target.backend())?;
            let result = encoder.encode(&instruction, pc, control)?;
            if let Some(path) = output {
                write_new(&path, &result.bytes())?;
            }
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"parsed":parsed_json(&result.parsed),
                "payload":format!("0x{:032x}",result.payload),"word":format!("0x{:032x}",result.word),
                "little_endian_hex":format!("{:032x}",result.word.swap_bytes()),
                "control":control.to_string(),"independently_encoded_instructions":1,"whole_cubin":false})
                )?
            );
        }
        Command::Inspect { input } => {
            let bytes = read_bounded(&input)?;
            let cubin = Cubin::parse(&bytes)?;
            let backend = Backend::from_elf_header(cubin.header())?;
            println!("CUDA ELF64 little-endian; backend {backend}; structural inspection only, no instruction validation");
            println!("{} bytes; SHA-256 {}", bytes.len(), compare::sha256(&bytes));
            println!(
                "toolkit ELF version {}; flags 0x{:08x}; {} sections; {} segments",
                cubin.header().version,
                cubin.header().flags,
                cubin.sections().len(),
                cubin.segments().len()
            );
            for section in cubin.sections() {
                // Debug formatting escapes arbitrary section-name bytes for terminals.
                let name = String::from_utf8_lossy(cubin.section_name(section.index)?);
                println!(
                    "[{:>3}] {:?} kind=0x{:x} offset=0x{:x} size=0x{:x}{}",
                    section.index,
                    name,
                    section.kind,
                    section.offset,
                    section.size,
                    if section.is_executable() {
                        " executable"
                    } else {
                        ""
                    }
                );
            }
        }
        Command::Compare {
            expected,
            actual,
            report,
        } => {
            let a = read_bounded(&expected)?;
            let b = read_bounded(&actual)?;
            let result = compare::compare(&a, &b);
            if let Some(path) = report {
                let mut json = serde_json::to_vec_pretty(&result)?;
                json.push(b'\n');
                write_new(&path, &json)?;
            }
            println!(
                "{}: {} vs {} bytes; {} differing byte positions",
                if result.equal { "EQUAL" } else { "MISMATCH" },
                a.len(),
                b.len(),
                result.differing_bytes
            );
            println!("expected SHA-256 {}", result.expected_sha256);
            println!("actual   SHA-256 {}", result.actual_sha256);
            if let Some(diff) = result.first_difference {
                println!(
                    "first difference at 0x{:x}: expected {:?}, actual {:?}",
                    diff.offset, diff.expected, diff.actual
                );
                for (label, bytes) in [("expected", a.as_slice()), ("actual", b.as_slice())] {
                    if let Ok(cubin) = Cubin::parse(bytes) {
                        println!("{label} region: {}", cubin.region_at(diff.offset));
                    }
                }
            }
            return Ok(if result.equal {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        Command::Replay {
            input,
            output,
            target,
        } => {
            let bytes = read_bounded(&input)?;
            let cubin = Cubin::parse(&bytes)?;
            let backend = Backend::from_elf_header(cubin.header())?;
            if target.is_some_and(|t| t.backend() != backend) {
                return Err(format!("requested backend disagrees with cubin {backend}").into());
            }
            write_new(&output, cubin.bytes())?;
            println!(
                "REPLAY ONLY: {} bytes copied unchanged; SHA-256 {}",
                bytes.len(),
                compare::sha256(&bytes)
            );
            println!("Independently encoded instructions: 0. This is not a SASS assembly result.");
        }
        Command::Control { text, target } => {
            let word = text.insert(0, target.backend())?;
            println!(
                "{text}; bits=0x{:05x}; positioned=0x{word:032x}",
                text.bits()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
