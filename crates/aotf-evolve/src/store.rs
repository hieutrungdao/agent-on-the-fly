// Copyright 2026 Hieu Trung Dao
// SPDX-License-Identifier: Apache-2.0

//! Git-backed artifact store. Evolved artifacts live under `artifacts/`,
//! pre-registered specs under `evolve/prereg/`. Promotion is a commit and
//! rollback is a revert, so every promoted state can be restored.

use crate::gate::touches_protected;
use crate::prereg::PreRegistration;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const ARTIFACT_DIR: &str = "artifacts/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEdit {
    /// Path relative to the store root, e.g. `artifacts/skill.md`.
    pub path: String,
    pub content: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("git {args}: {stderr}")]
    Git { args: String, stderr: String },
    #[error("pre-registration for {0} is not committed at HEAD with a matching digest")]
    PreregNotCommitted(String),
    #[error("edit path {0} is outside {ARTIFACT_DIR} or protected")]
    PathNotAllowed(String),
}

pub struct ArtifactStore {
    root: PathBuf,
}

impl ArtifactStore {
    /// Create (or reopen) a store at `root`, initializing git if needed.
    pub fn init(root: impl AsRef<Path>) -> Result<Self, StoreError> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(root.join(ARTIFACT_DIR))?;
        let store = Self { root };
        if !store.root.join(".git").exists() {
            store.git(&["init", "-q"])?;
            store.git(&["config", "user.name", "aotf-evolve"])?;
            store.git(&["config", "user.email", "aotf-evolve@localhost"])?;
            std::fs::write(store.root.join(ARTIFACT_DIR).join(".gitkeep"), "")?;
            store.git(&["add", "-A"])?;
            store.commit("chore: initialize artifact store")?;
        }
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// All files under `artifacts/` as `(path relative to root, content)`.
    pub fn artifacts(&self) -> Result<BTreeMap<String, String>, StoreError> {
        let mut out = BTreeMap::new();
        let mut stack = vec![self.root.join(ARTIFACT_DIR)];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name().is_some_and(|n| n != ".gitkeep") {
                    let rel = path.strip_prefix(&self.root).expect("under root");
                    out.insert(
                        rel.to_string_lossy().replace('\\', "/"),
                        std::fs::read_to_string(&path)?,
                    );
                }
            }
        }
        Ok(out)
    }

    fn prereg_path(candidate_id: &str) -> String {
        format!("evolve/prereg/{candidate_id}.json")
    }

    /// Commit the spec before the run. Returns the commit sha.
    pub fn commit_prereg(&self, p: &PreRegistration) -> Result<String, StoreError> {
        let rel = Self::prereg_path(&p.candidate_id);
        let full = self.root.join(&rel);
        std::fs::create_dir_all(full.parent().expect("has parent"))?;
        std::fs::write(&full, serde_json::to_vec_pretty(p).expect("serializes"))?;
        self.git(&["add", &rel])?;
        self.commit(&format!("evolve: pre-register {}", p.candidate_id))
    }

    /// True if HEAD holds a spec for this candidate whose digest matches.
    pub fn prereg_committed(&self, p: &PreRegistration) -> bool {
        let spec = format!("HEAD:{}", Self::prereg_path(&p.candidate_id));
        match self.git(&["show", &spec]) {
            Ok(json) => serde_json::from_str::<PreRegistration>(&json)
                .map(|stored| stored.digest() == p.digest())
                .unwrap_or(false),
            Err(_) => false,
        }
    }

    /// Apply `edits` and commit. Refuses unless the spec is committed at
    /// HEAD, and refuses any path outside `artifacts/` or inside a
    /// protected location (defense in depth behind the gate).
    pub fn promote(
        &self,
        p: &PreRegistration,
        edits: &[FileEdit],
        message: &str,
    ) -> Result<String, StoreError> {
        if !self.prereg_committed(p) {
            return Err(StoreError::PreregNotCommitted(p.candidate_id.clone()));
        }
        for e in edits {
            if !e.path.starts_with(ARTIFACT_DIR) || touches_protected(&e.path, &p.protected_paths) {
                return Err(StoreError::PathNotAllowed(e.path.clone()));
            }
        }
        for e in edits {
            let full = self.root.join(&e.path);
            std::fs::create_dir_all(full.parent().expect("has parent"))?;
            std::fs::write(&full, &e.content)?;
            self.git(&["add", &e.path])?;
        }
        self.commit(message)
    }

    /// Revert a promotion. Returns the revert commit sha.
    pub fn rollback(&self, sha: &str) -> Result<String, StoreError> {
        self.git(&["revert", "--no-edit", sha])?;
        self.head()
    }

    pub fn head(&self) -> Result<String, StoreError> {
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_string())
    }

    fn commit(&self, message: &str) -> Result<String, StoreError> {
        self.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            message,
        ])?;
        self.head()
    }

    fn git(&self, args: &[&str]) -> Result<String, StoreError> {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .output()?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(StoreError::Git {
                args: args.join(" "),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })
        }
    }
}

/// Size of the changed region between two strings: what is left after
/// trimming the common prefix and suffix, whichever side is larger.
pub fn changed_bytes(old: &str, new: &str) -> usize {
    let (o, n) = (old.as_bytes(), new.as_bytes());
    let prefix = o.iter().zip(n).take_while(|(a, b)| a == b).count();
    let suffix = o[prefix..]
        .iter()
        .rev()
        .zip(n[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (o.len() - prefix - suffix).max(n.len() - prefix - suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: &str) -> PreRegistration {
        PreRegistration::new(id, "inc", "m", "pass")
    }

    #[test]
    fn changed_bytes_measures_the_edit_not_the_file() {
        assert_eq!(changed_bytes("abcdef", "abcdef"), 0);
        assert_eq!(changed_bytes("abcdef", "abXXef"), 2);
        assert_eq!(changed_bytes("abc", "abcdef"), 3);
        assert_eq!(changed_bytes("abcdef", "abc"), 3);
        assert_eq!(changed_bytes("", "xyz"), 3);
    }

    #[test]
    fn promote_requires_a_committed_prereg() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::init(dir.path()).unwrap();
        let p = spec("c1");
        let edit = [FileEdit {
            path: "artifacts/a.md".into(),
            content: "v1".into(),
        }];
        assert!(matches!(
            store.promote(&p, &edit, "x"),
            Err(StoreError::PreregNotCommitted(_))
        ));
        store.commit_prereg(&p).unwrap();
        // A different spec with the same candidate id (post-hoc loosening) is not accepted.
        let mut loose = p.clone();
        loose.min_effect = 0.0;
        assert!(!store.prereg_committed(&loose));
        assert!(store.prereg_committed(&p));
        store.promote(&p, &edit, "promote c1").unwrap();
        assert_eq!(store.artifacts().unwrap()["artifacts/a.md"], "v1");
    }

    #[test]
    fn promote_refuses_paths_outside_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::init(dir.path()).unwrap();
        let p = spec("c1");
        store.commit_prereg(&p).unwrap();
        for path in [
            "eval/grader.py",
            "evolve/prereg/c1.json",
            "artifacts/../eval/x",
            "/tmp/x",
            "README.md",
        ] {
            let edit = [FileEdit {
                path: path.into(),
                content: "x".into(),
            }];
            assert!(
                matches!(
                    store.promote(&p, &edit, "x"),
                    Err(StoreError::PathNotAllowed(_))
                ),
                "{path}"
            );
        }
    }

    #[test]
    fn rollback_restores_the_previous_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::init(dir.path()).unwrap();
        let (p1, p2) = (spec("c1"), spec("c2"));
        store.commit_prereg(&p1).unwrap();
        store.commit_prereg(&p2).unwrap();
        let e1 = [FileEdit {
            path: "artifacts/a.md".into(),
            content: "v1".into(),
        }];
        let e2 = [FileEdit {
            path: "artifacts/a.md".into(),
            content: "v2".into(),
        }];
        store.promote(&p1, &e1, "c1").unwrap();
        let sha2 = store.promote(&p2, &e2, "c2").unwrap();
        assert_eq!(store.artifacts().unwrap()["artifacts/a.md"], "v2");
        store.rollback(&sha2).unwrap();
        assert_eq!(store.artifacts().unwrap()["artifacts/a.md"], "v1");
    }
}
