use std::{fs, path::Path};

use super::{HostInitialization, LocalHost, LocalHostError};
use crate::ModelProvider;

/// One Host data root whose `sessions` root is a symbolic link to a directory
/// in a separate tree, which is the escape this module must refuse.
fn a_symlinked_sessions_root() -> (tempfile::TempDir, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("fixture");
    let elsewhere = tempfile::tempdir().expect("escape target");
    let root = directory.path();
    fs::write(root.join("model.mjs"), "// fixture\n").expect("model");
    fs::write(root.join("auth.sqlite"), "").expect("auth boundary");
    fs::create_dir(root.join("data")).expect("data root");
    let link_target = elsewhere.path().join("linked-sessions");
    fs::create_dir(&link_target).expect("link target");
    std::os::unix::fs::symlink(&link_target, root.join("data/sessions")).expect("link sessions");
    (directory, elsewhere)
}

fn assemble(root: &Path) -> Result<LocalHost, LocalHostError> {
    LocalHost::assemble(HostInitialization {
        data_directory: root.join("data"),
        bridge: root.join("model.mjs"),
        providers: vec![ModelProvider::Xai],
        initial_provider: ModelProvider::Xai,
        initial_model: "fixture".to_owned(),
        initial_reasoning: None,
        credential_store: root.join("auth.sqlite"),
        mcp_adapter: None,
        mcp_registry_adapter: None,
        shared_plugin_registry: None,
        global_skill_source: None,
        oauth_relay: None,
        code_mode: None,
        site_origin: None,
    })
}

/// A `sessions` root that is a symbolic link would make the configured session
/// root the link target, so assembly refuses it and creates nothing through the
/// link.
#[test]
fn a_symlinked_sessions_root_is_refused() {
    let (directory, elsewhere) = a_symlinked_sessions_root();
    let Err(error) = assemble(directory.path()) else {
        panic!("a symlinked sessions root is refused");
    };
    assert!(
        matches!(&error, LocalHostError::Configuration(message) if message.contains("symbolic link")),
        "unexpected error: {error}"
    );
    assert!(
        fs::read_dir(elsewhere.path().join("linked-sessions"))
            .expect("link target")
            .next()
            .is_none(),
        "assembly must not write through the link"
    );
    assert!(
        !directory.path().join("data/state/host.sqlite3").exists(),
        "a refused assembly must leave no catalog behind"
    );
}

/// The document root of every created agent is the sessions root's parent, so a
/// `sessions` link that assembly accepted would publish documents under the
/// link target instead of refusing the Host.
#[tokio::test]
async fn a_symlinked_sessions_root_publishes_no_agent_documents_outside_the_data_root() {
    let (directory, elsewhere) = a_symlinked_sessions_root();
    let Err(error) = assemble(directory.path()) else {
        panic!("a symlinked sessions root is refused before it can host an agent");
    };
    assert!(
        error.to_string().contains("symbolic link"),
        "unexpected error: {error}"
    );
    assert!(
        !elsewhere.path().join("agents").exists(),
        "no agent document root may exist outside the Host data root"
    );
}
