// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf` — the user-facing CLI. Walking-skeleton commands:
//! - `aotf init` — create `~/.aotf/config.toml` and `.aotf-watch/` in CWD.
//! - `aotf watch` — spawn `aotfd` and stream its logs until ctrl-c.
//! - `aotf audit ls` — open the audit DB read-only and print recent entries.
//! - `aotf doctor` — check toolchain prerequisites and runtime paths.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod commands;
mod paths;
mod pre_push;

#[derive(Parser, Debug)]
#[command(
    name = "aotf",
    version,
    about = "Agent on the Fly — proactive multi-agent SDLC companion"
)]
struct Cli {
    /// Override the runtime directory (defaults to `~/.aotf/run`).
    #[arg(long, global = true)]
    runtime_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Initialize an AOTF workspace in the current directory.
    Init,
    /// Spawn the daemon and stream its logs to this terminal until ctrl-c.
    Watch {
        /// Directory the daemon should watch (defaults to `./.aotf-watch`).
        #[arg(long, default_value = ".aotf-watch")]
        dir: PathBuf,
        /// Docker container id to follow for stdout/stderr error lines.
        /// Repeat the flag to watch multiple containers.
        #[arg(long = "watch-docker-container", value_name = "CONTAINER_ID")]
        docker_container: Vec<String>,
    },
    /// Audit log inspection.
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
    /// Query the decision log (diagnose results, FR-21).
    Decisions {
        /// Only show decisions newer than this duration (e.g. 30s, 5m, 2h, 1d).
        #[arg(long)]
        since: Option<String>,
        /// Maximum number of entries to print (default: 20).
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Apply an autonomous fix for a finding (5-gate engine, scaffolded).
    Fix {
        /// Finding id to fix.
        finding_id: String,
        /// Non-interactive mode; required outside a TTY.
        #[arg(long, alias = "yes")]
        non_interactive: bool,
        /// Allow applying a fix whose confidence is below the configured floor.
        #[arg(long)]
        override_confidence: bool,
        /// Allow a multi-file diff (escalates gatekeeper tier).
        #[arg(long)]
        override_blast_radius: bool,
    },
    /// Diagnose a finding or run pre-push risk assessment (stub in v0.0.2-alpha).
    Diagnose {
        /// Run as a git pre-push hook entry point. Mutually exclusive with `finding_id`.
        #[arg(long)]
        pre_push: bool,
        /// Finding id to diagnose. Required when `--pre-push` is absent.
        finding_id: Option<String>,
    },
    /// Roll back a fix to its rollback ref tag (regardless of merge state).
    Rollback {
        /// Finding id whose fix to roll back.
        finding_id: String,
    },
    /// Check toolchain prerequisites and runtime paths.
    Doctor,
}

#[derive(Subcommand, Debug)]
enum AuditCommand {
    /// List recent audit entries (newest first).
    Ls {
        /// Maximum number of entries to print (default: 20).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only show entries with id > since.
        #[arg(long)]
        since: Option<u64>,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,aotf=info".into()),
        )
        .with_target(false)
        .compact()
        .init();

    let cli = Cli::parse();
    let runtime = cli.runtime_dir.unwrap_or_else(paths::default_runtime_dir);

    match cli.command {
        Command::Init => commands::init::run(&runtime),
        Command::Watch {
            dir,
            docker_container,
        } => {
            // Watch is foreground & blocking; run inside a tokio runtime.
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(commands::watch::run(&runtime, &dir, &docker_container))
        }
        Command::Audit {
            command: AuditCommand::Ls { limit, since },
        } => commands::audit::ls(&runtime, limit, since),
        Command::Decisions { since, limit } => commands::decisions::run(&runtime, since, limit),
        Command::Fix {
            finding_id,
            non_interactive,
            override_confidence,
            override_blast_radius,
        } => commands::fix::run(
            &runtime,
            &finding_id,
            commands::fix::FixOptions {
                non_interactive,
                override_confidence,
                override_blast_radius,
                verify_command: None,
            },
        ),
        Command::Diagnose {
            pre_push,
            finding_id,
        } => commands::diagnose::run(&runtime, pre_push, finding_id),
        Command::Rollback { finding_id } => commands::rollback::run(&runtime, &finding_id),
        Command::Doctor => commands::doctor::run(&runtime),
    }
}
