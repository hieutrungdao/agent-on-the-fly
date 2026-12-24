// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotf-gatekeeper` — the safety enforcement subprocess.
//!
//! Listens on a Unix domain socket; speaks line-delimited JSON-RPC 2.0; on
//! every gate decision, writes one append-only audit entry. The walking
//! skeleton serves a single method, [`methods::GATE_EVALUATE`].

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use aotf_gatekeeper::process_line;
use aotf_storage::Storage;
use clap::Parser;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

#[derive(Parser, Debug)]
#[command(version, about = "AOTF safety gatekeeper")]
struct Cli {
    /// Unix domain socket path to listen on.
    #[arg(long)]
    socket: PathBuf,
    /// SQLite audit-log database path.
    #[arg(long)]
    audit_db: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,aotf_gatekeeper=debug".into()),
        )
        .json()
        .init();

    let cli = Cli::parse();

    let storage = Arc::new(
        Storage::open(&cli.audit_db)
            .with_context(|| format!("open audit db at {:?}", cli.audit_db))?,
    );

    if let Some(parent) = cli.socket.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create socket parent {parent:?}"))?;
        }
    }
    let _ = std::fs::remove_file(&cli.socket);
    let listener =
        UnixListener::bind(&cli.socket).with_context(|| format!("bind socket {:?}", cli.socket))?;
    tracing::info!(socket = %cli.socket.display(), "gatekeeper listening");

    loop {
        let (stream, _addr) = listener.accept().await?;
        let storage = Arc::clone(&storage);
        tokio::spawn(async move {
            if let Err(e) = handle_connection(stream, storage).await {
                tracing::warn!(error = %e, "gatekeeper connection error");
            }
        });
    }
}

async fn handle_connection(stream: UnixStream, storage: Arc<Storage>) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = process_line(&line, &storage);
        let mut bytes = serde_json::to_vec(&resp)?;
        bytes.push(b'\n');
        write_half.write_all(&bytes).await?;
    }
    Ok(())
}
