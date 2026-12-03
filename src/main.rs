use clap::Parser;
use container_port_collision_scanner::formats::{self, Format};
use container_port_collision_scanner::{parse, scan, Container, Finding};
use std::collections::BTreeMap;
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Find host port collisions between containers.
#[derive(Parser)]
#[command(name = "port-collisions", version, about)]
struct Args {
    /// Input files: the tool's JSON list, `docker inspect` output, Compose files, or Kubernetes manifests.
    /// Containers from every file are checked together, as if they ran on one host.
    #[arg(required = true)]
    files: Vec<PathBuf>,

    /// Input format for every file: auto, json, docker, compose, or kubernetes
    #[arg(long, default_value = "auto")]
    format: String,

    /// Env file with KEY=VALUE lines used for ${VAR} substitution in Compose files (repeatable; later files
    /// win). As in Compose, a variable set in the process environment overrides the env file.
    #[arg(long = "env-file")]
    env_files: Vec<PathBuf>,
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn load(args: &Args) -> Result<Vec<Container>, String> {
    let forced = match args.format.as_str() {
        "auto" => None,
        name => Some(Format::from_name(name).ok_or_else(|| {
            format!("unknown --format {name:?}; use auto, json, docker, compose, or kubernetes")
        })?),
    };
    // Compose precedence: the shell environment wins over env files, and a later env file wins over an earlier one.
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    for env_file in &args.env_files {
        let parsed = formats::parse_env_file(&read(env_file)?)
            .map_err(|e| format!("{}: {e}", env_file.display()))?;
        vars.extend(parsed);
    }
    vars.extend(std::env::vars());
    let mut all = Vec::new();
    for path in &args.files {
        let text = read(path)?;
        let format = match forced {
            Some(f) => f,
            None => formats::detect(&text).map_err(|e| format!("{}: {e}", path.display()))?,
        };
        let found = match format {
            Format::Json => parse(&text),
            Format::DockerInspect => formats::parse_docker_inspect(&text),
            Format::Compose => formats::parse_compose(&text, &vars),
            Format::Kubernetes => formats::parse_kubernetes(&text),
        };
        let found = found.map_err(|e| {
            if args.files.len() > 1 {
                format!("{}: {e}", path.display())
            } else {
                e
            }
        })?;
        all.extend(found);
    }
    Ok(all)
}

fn main() -> ExitCode {
    let args = Args::parse();
    let containers = match load(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("port-collisions: {e}");
            return ExitCode::from(2);
        }
    };
    let findings = scan(&containers);
    let collisions = findings
        .iter()
        .filter(|f| matches!(f, Finding::Collision { .. }))
        .count();
    match write_report(&findings, collisions) {
        Ok(()) => {}
        // A reader that stops early (`| head`) is not an error; the exit code still reports the result.
        Err(e) if e.kind() == ErrorKind::BrokenPipe => {}
        Err(e) => {
            eprintln!("port-collisions: cannot write the report: {e}");
            return ExitCode::from(2);
        }
    }
    if collisions > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn write_report(findings: &[Finding], collisions: usize) -> std::io::Result<()> {
    let mut out = BufWriter::new(std::io::stdout().lock());
    let warnings = findings
        .iter()
        .filter(|f| matches!(f, Finding::Privileged { .. }))
        .count();
    for f in findings {
        match f {
            Finding::Collision {
                host_port,
                protocol,
                first,
                second,
            } => writeln!(
                out,
                "error: {protocol} host port {host_port} is published by both {first} and {second}"
            )?,
            Finding::Privileged {
                container,
                host_port,
            } => writeln!(
                out,
                "warning: {container} publishes privileged host port {host_port}"
            )?,
        }
    }
    writeln!(
        out,
        "{collisions} collision{}, {warnings} warning{}",
        if collisions == 1 { "" } else { "s" },
        if warnings == 1 { "" } else { "s" }
    )?;
    out.flush()
}
