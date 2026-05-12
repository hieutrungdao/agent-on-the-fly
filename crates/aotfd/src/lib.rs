// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! `aotfd` library surface — re-exported by the binary, also used by
//! integration tests.

pub mod config;
pub mod dedup;
pub mod diagnose_dispatch;
pub mod ipc_server;
pub mod rate_limit;
pub mod watcher;

#[cfg(feature = "docker")]
pub mod watcher_docker;
