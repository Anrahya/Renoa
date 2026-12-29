use std::{
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use renoa_agent::{Tool, ToolError};
use renoa_agent_loop::{AgentToolBinding, ToolConcurrency};
use renoa_kernel::EffectRecovery;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    bash::Bash,
    deadline::{DEFAULT_TOOL_DEADLINE, DeadlineTool},
    file_tools::{EditFile, ReadFile, WriteFile},
    ripgrep::Ripgrep,
    search::{Find, Grep},
    tool_error::io_error,
};

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum LocalWorkspaceError {
    #[error("workspace path is not a directory: {0}")]
    NotDirectory(PathBuf),
    #[error("workspace path cannot be resolved: {0}")]
    Unavailable(#[source] io::Error),
    #[error("ripgrep (`rg`) is required but was not found on PATH")]
    RipgrepUnavailable,
    #[error("ripgrep cannot be inspected: {0}")]
    RipgrepInspection(#[source] io::Error),
    #[error("the resolved `rg` executable did not report a valid ripgrep version")]
    InvalidRipgrepVersion,
}

/// A canonical local directory exposed through a small coding-tool set.
pub struct LocalWorkspace {
    root: Arc<PathBuf>,
    binding_id: String,
    ripgrep: Arc<Ripgrep>,
    network_secrets: Option<Arc<crate::network_secrets::NetworkSecrets>>,
}

impl LocalWorkspace {
    /// Opens one existing directory as the fixed root for every tool call.
    ///
    /// # Errors
    ///
    /// Returns an error when the path cannot be canonicalized or is not a directory.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, LocalWorkspaceError> {
        let root = std::fs::canonicalize(root).map_err(LocalWorkspaceError::Unavailable)?;
        if !root.is_dir() {
            return Err(LocalWorkspaceError::NotDirectory(root));
        }
        let ripgrep = Arc::new(Ripgrep::discover()?);
        Ok(Self {
            binding_id: hex_sha256(root.as_os_str().as_encoded_bytes()),
            root: Arc::new(root),
            ripgrep,
            network_secrets: None,
        })
    }

    pub(crate) fn with_network_secrets(
        mut self,
        network_secrets: Arc<crate::network_secrets::NetworkSecrets>,
    ) -> Self {
        self.network_secrets = Some(network_secrets);
        self
    }

    pub(crate) fn root(&self) -> &Path {
        self.root.as_ref()
    }

    /// Creates the concrete local tool bindings for the kernel agent loop.
    #[must_use]
    pub fn kernel_tool_bindings(&self) -> Vec<AgentToolBinding> {
        self.selected_kernel_tool_bindings(None)
    }

    pub(crate) fn selected_kernel_tool_bindings(
        &self,
        selected: Option<&std::collections::BTreeSet<String>>,
    ) -> Vec<AgentToolBinding> {
        self.tools()
            .into_iter()
            .filter(|binding| {
                selected.is_none_or(|names| names.contains(&binding.tool.spec().name))
            })
            .map(|binding| {
                let (recovery, concurrency) = match binding.recovery {
                    LocalRecovery::SafeToReplay => {
                        (EffectRecovery::SafeToReplay, ToolConcurrency::ParallelSafe)
                    }
                    LocalRecovery::NeverReplay => {
                        (EffectRecovery::NeverReplay, ToolConcurrency::Exclusive)
                    }
                };
                AgentToolBinding::new(binding.id, binding.tool, recovery)
                    .with_concurrency(concurrency)
            })
            .collect()
    }

    fn tool_binding_id(&self, tool: &str) -> String {
        format!("renoa-local/{tool}/{}", self.binding_id)
    }

    fn tools(&self) -> Vec<LocalToolBinding> {
        let mut tools = vec![
            LocalToolBinding {
                id: self.tool_binding_id("read-file-v3-deadline-120s"),
                tool: Arc::new(DeadlineTool::new(
                    Arc::new(ReadFile::new(Arc::clone(&self.root))),
                    DEFAULT_TOOL_DEADLINE,
                    false,
                )),
                recovery: LocalRecovery::SafeToReplay,
            },
            LocalToolBinding {
                id: self.tool_binding_id("edit-file-v3-atomic-deadline-120s"),
                tool: Arc::new(DeadlineTool::new(
                    Arc::new(EditFile::new(Arc::clone(&self.root))),
                    DEFAULT_TOOL_DEADLINE,
                    false,
                )),
                recovery: LocalRecovery::NeverReplay,
            },
            LocalToolBinding {
                id: self.tool_binding_id("write-file-v3-atomic-deadline-120s"),
                tool: Arc::new(DeadlineTool::new(
                    Arc::new(WriteFile::new(Arc::clone(&self.root))),
                    DEFAULT_TOOL_DEADLINE,
                    false,
                )),
                recovery: LocalRecovery::NeverReplay,
            },
            LocalToolBinding {
                id: self.tool_binding_id("bash-v3"),
                tool: Arc::new(Bash::with_network_secrets(
                    Arc::clone(&self.root),
                    self.network_secrets.clone(),
                )),
                recovery: LocalRecovery::NeverReplay,
            },
            LocalToolBinding {
                id: format!(
                    "renoa-local/grep-v3-deadline-120s/{}/rg-{}",
                    self.binding_id,
                    self.ripgrep.revision()
                ),
                tool: Arc::new(DeadlineTool::new(
                    Arc::new(Grep::new(Arc::clone(&self.root), Arc::clone(&self.ripgrep))),
                    DEFAULT_TOOL_DEADLINE,
                    false,
                )),
                recovery: LocalRecovery::SafeToReplay,
            },
            LocalToolBinding {
                id: format!(
                    "renoa-local/find-v3-deadline-120s/{}/rg-{}",
                    self.binding_id,
                    self.ripgrep.revision()
                ),
                tool: Arc::new(DeadlineTool::new(
                    Arc::new(Find::new(Arc::clone(&self.root), Arc::clone(&self.ripgrep))),
                    DEFAULT_TOOL_DEADLINE,
                    false,
                )),
                recovery: LocalRecovery::SafeToReplay,
            },
        ];
        for operation in [
            crate::git_repository::tools::Operation::Changes,
            crate::git_repository::tools::Operation::Diff,
            crate::git_repository::tools::Operation::Show,
        ] {
            let tool =
                crate::git_repository::tools::GitTool::new(Arc::clone(&self.root), operation);
            tools.push(LocalToolBinding {
                id: self.tool_binding_id(&format!("{}-v1", tool.spec().name)),
                tool: Arc::new(DeadlineTool::new(
                    Arc::new(tool),
                    DEFAULT_TOOL_DEADLINE,
                    false,
                )),
                recovery: LocalRecovery::SafeToReplay,
            });
        }
        tools
    }
}

struct LocalToolBinding {
    id: String,
    tool: Arc<dyn Tool>,
    recovery: LocalRecovery,
}

#[derive(Clone, Copy)]
enum LocalRecovery {
    SafeToReplay,
    NeverReplay,
}

pub(crate) fn hex_sha256(bytes: &[u8]) -> String {
    encode_sha256_hex(&Sha256::digest(bytes))
}

/// Streams SHA-256 over `reader` using a fixed 64 KiB buffer, returning
/// `(bytes_read, lowercase_hex_digest)` without buffering whole files in RAM.
pub(crate) fn stream_sha256(mut reader: impl io::Read) -> io::Result<(u64, String)> {
    const CHUNK_BYTES: usize = 64 * 1024;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
        let read_u64 =
            u64::try_from(read).map_err(|_| io::Error::other("hashed stream chunk exceeds u64"))?;
        total = total
            .checked_add(read_u64)
            .ok_or_else(|| io::Error::other("hashed stream length overflow"))?;
    }
    Ok((total, encode_sha256_hex(&hasher.finalize())))
}

fn encode_sha256_hex(digest: &[u8]) -> String {
    use std::fmt::Write as _;

    digest
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            write!(output, "{byte:02x}").expect("writing to String cannot fail");
            output
        })
}

pub(crate) async fn existing_file(root: &Path, requested: &str) -> Result<PathBuf, ToolError> {
    let path = existing_path(root, requested).await?;
    if !path.is_file() {
        return Err(ToolError::invalid_input("path must name a file"));
    }
    Ok(path)
}

pub(crate) async fn existing_path(root: &Path, requested: &str) -> Result<PathBuf, ToolError> {
    let requested = relative_path(requested)?;
    let path = tokio::fs::canonicalize(root.join(requested))
        .await
        .map_err(|error| io_error("resolve path", &error, false))?;
    if !path.starts_with(root) {
        return Err(ToolError::permission_denied("path escapes the workspace"));
    }
    Ok(path)
}

pub(crate) async fn existing_directory(root: &Path, requested: &str) -> Result<PathBuf, ToolError> {
    let path = existing_path(root, requested).await?;
    if !path.is_dir() {
        return Err(ToolError::invalid_input("path must name a directory"));
    }
    Ok(path)
}

pub(crate) fn ensure_visible_search_path(
    root: &Path,
    requested: &str,
    resolved: &Path,
) -> Result<(), ToolError> {
    let resolved = resolved
        .strip_prefix(root)
        .map_err(|_| ToolError::permission_denied("search path escapes the workspace"))?;
    if has_hidden_component(Path::new(requested)) || has_hidden_component(resolved) {
        return Err(ToolError::invalid_input(
            "grep and find skip hidden paths by default; set include_hidden to inspect hidden files",
        ));
    }
    Ok(())
}

fn has_hidden_component(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(component, Component::Normal(name) if name.as_encoded_bytes().starts_with(b"."))
    })
}

pub(crate) async fn writable_path(root: &Path, requested: &str) -> Result<PathBuf, ToolError> {
    let requested = relative_path(requested)?;
    let candidate = root.join(requested);
    match tokio::fs::symlink_metadata(&candidate).await {
        Ok(_) => return existing_path(root, requested.to_string_lossy().as_ref()).await,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error("inspect path", &error, false)),
    }
    let parent = candidate
        .parent()
        .ok_or_else(|| ToolError::invalid_input("file path has no parent directory"))?;
    let parent = tokio::fs::canonicalize(parent)
        .await
        .map_err(|error| io_error("resolve parent directory", &error, false))?;
    if !parent.starts_with(root) {
        return Err(ToolError::permission_denied("path escapes the workspace"));
    }
    let name = candidate
        .file_name()
        .ok_or_else(|| ToolError::invalid_input("path must name a file"))?;
    Ok(parent.join(name))
}

pub(crate) fn relative_path(requested: &str) -> Result<&Path, ToolError> {
    let path = Path::new(requested);
    if requested.is_empty()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::Prefix(_)
                    | std::path::Component::RootDir
                    | std::path::Component::ParentDir
            )
        })
    {
        return Err(ToolError::invalid_input(
            "path must stay relative to the workspace",
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_sha256_matches_hex_sha256_across_chunk_boundaries() {
        struct InterruptOnce<'a> {
            inner: io::Cursor<&'a [u8]>,
            interrupted: bool,
        }
        impl io::Read for InterruptOnce<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "eintr"));
                }
                self.inner.read(buf)
            }
        }

        for len in [0usize, 1, 65_535, 65_536, 65_537, 200_000] {
            let payload: Vec<u8> = (0..len)
                .map(|i| u8::try_from((i * 37 + 13) & 0xff).expect("masked byte fits u8"))
                .collect();
            let (read, digest) = stream_sha256(InterruptOnce {
                inner: io::Cursor::new(&payload),
                interrupted: false,
            })
            .expect("stream_sha256");
            assert_eq!(read, len as u64, "byte count for len={len}");
            assert_eq!(digest, hex_sha256(&payload), "digest for len={len}");
        }
    }

    #[test]
    fn read_only_workspace_tools_are_parallel_safe_and_mutating_tools_are_exclusive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = LocalWorkspace::open(dir.path()).expect("open workspace");
        let bindings = workspace.kernel_tool_bindings();
        let by_name: std::collections::BTreeMap<&str, ToolConcurrency> = bindings
            .iter()
            .map(|binding| (binding.tool_name(), binding.concurrency()))
            .collect();
        for parallel in [
            "read_file",
            "grep",
            "find",
            "git_changes",
            "git_diff",
            "git_show",
        ] {
            assert_eq!(
                by_name.get(parallel),
                Some(&ToolConcurrency::ParallelSafe),
                "{parallel} should be ParallelSafe"
            );
        }
        for exclusive in ["edit_file", "write_file", "bash"] {
            assert_eq!(
                by_name.get(exclusive),
                Some(&ToolConcurrency::Exclusive),
                "{exclusive} must remain Exclusive"
            );
        }
    }
}
