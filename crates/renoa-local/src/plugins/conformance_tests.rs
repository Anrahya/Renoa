use std::{fs, path::Path, process::Command};

use serde_json::json;
use tempfile::tempdir;

#[test]
fn an_mcp_fixed_location_with_the_wrong_kind_is_reported_and_isolated() {
    let directory = tempdir().expect("temporary plugin fixture");
    fs::write(
        directory.path().join("plugin.json"),
        serde_json::to_vec(&json!({
            "$schema": super::inspect::PLUGIN_SCHEMA,
            "name": "wrong-mcp-kind"
        }))
        .expect("encode manifest"),
    )
    .expect("write manifest");
    fs::create_dir(directory.path().join("mcp.json")).expect("create invalid MCP directory");
    fs::write(directory.path().join("mcp.json/server.json"), b"{}").expect("write nested fixture");

    let inspection = super::inspect::inspect(directory.path())
        .expect("wrong optional component kind must not reject the package")
        .inspection;

    assert!(inspection.mcp_servers().is_empty());
    assert!(inspection.notices().iter().any(|notice| {
        notice.component() == "mcp" && notice.reason().contains("not a real file")
    }));
}

#[test]
fn the_first_party_google_drive_package_is_a_supported_agent_plugin() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/google-drive");
    let inspection = super::inspect::inspect(&root)
        .expect("inspect the repository Google Drive package")
        .inspection;

    assert_eq!(inspection.metadata().name(), "renoa.google-drive");
    assert_eq!(inspection.metadata().version(), Some("0.1.0"));
    assert_eq!(
        inspection.digest(),
        "6bba1577cd76622829c00ee8c00aca52f209aa067c0dcfd493bbfc0bad5f5a2c"
    );
    assert!(inspection.notices().is_empty());
    let [server] = inspection.mcp_servers() else {
        panic!("Google Drive package must expose exactly one supported MCP server");
    };
    assert_eq!(server.id(), "drive");
    assert_eq!(server.endpoint(), "https://drive.renoa.live/mcp");
    assert!(server.request_headers().is_empty());
}

#[test]
fn the_first_party_browse_package_is_a_supported_stdio_agent_plugin() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/browse");
    let inspection = super::inspect::inspect(&root)
        .expect("inspect the repository browse package")
        .inspection;

    assert_eq!(inspection.metadata().name(), "renoa.browse");
    assert_eq!(inspection.metadata().version(), Some("0.2.0"));
    assert!(
        inspection.notices().is_empty(),
        "unexpected notices: {:?}",
        inspection.notices()
    );
    let [server] = inspection.mcp_servers() else {
        panic!("browse package must expose exactly one supported MCP server");
    };
    assert_eq!(server.id(), "browse");
    assert!(crate::mcp::is_stdio_endpoint(server.endpoint()));
    assert!(server.request_headers().is_empty());
    let stdio = server.stdio().expect("browse server uses stdio transport");
    assert_eq!(stdio.command, "sh");
    assert_eq!(
        stdio.args,
        vec!["${PLUGIN_ROOT}/browse.sh".to_owned(), "mcp".to_owned()]
    );
    let env = |name: &str| stdio.env.get(name).map(String::as_str);
    assert_eq!(env("OPENCODE_BROWSER_AUTO_UPDATE"), Some("on"));
    assert_eq!(env("OPENCODE_BROWSER_HOME"), Some("${PLUGIN_DATA}/browse"));
    assert_eq!(stdio.cwd, None);

    let launcher = root.join("browse.sh");
    assert!(launcher.is_file(), "browse launcher script must exist");
    let syntax = Command::new("sh")
        .arg("-n")
        .arg(&launcher)
        .output()
        .expect("check browse.sh POSIX shell syntax");
    assert!(
        syntax.status.success(),
        "browse.sh syntax error: {}",
        String::from_utf8_lossy(&syntax.stderr)
    );

    // The setup guide points at the same self-updating binary and home dir.
    let skill = std::fs::read_to_string(root.join("skills/browse/SKILL.md")).expect("read skill");
    assert!(skill.contains("OPENCODE_BROWSER_AUTO_UPDATE=on"));
    assert!(skill.contains("$OPENCODE_BROWSER_HOME/bin/browse"));
    assert!(
        !skill.contains("@opencode/browse@"),
        "browse skill must not pin an npx package version"
    );

    let captured_skill =
        crate::skills::package::capture(&root.join("skills/browse"), Some("browse"))
            .expect("capture browse plugin skill");
    assert_eq!(captured_skill.metadata.name, "browse");
}

#[cfg(unix)]
#[test]
fn the_browse_launcher_execs_installed_binary_with_clean_stdio_and_rejects_invalid_home() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Stdio;

    let launcher = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/browse/browse.sh");
    let dir = tempdir().expect("temporary browse home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    let stub = bin_dir.join("browse");
    fs::write(
        &stub,
        "#!/bin/sh\nprintf 'ARGS=%s STDIN=%s\\n' \"$*\" \"$(cat)\"\n",
    )
    .expect("write browse stub");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod stub");

    let mut child = Command::new("sh")
        .arg(&launcher)
        .args(["mcp", "--probe"])
        .env("OPENCODE_BROWSER_HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn browse launcher");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"json-rpc-frame")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for browse launcher");
    assert!(
        output.status.success(),
        "launcher failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "ARGS=mcp --probe STDIN=json-rpc-frame\n"
    );
    assert!(output.stderr.is_empty(), "unexpected stderr output");

    let missing_home = Command::new("sh")
        .arg(&launcher)
        .arg("mcp")
        .env_remove("OPENCODE_BROWSER_HOME")
        .output()
        .expect("run launcher without OPENCODE_BROWSER_HOME");
    assert!(!missing_home.status.success());

    let relative_home = Command::new("sh")
        .arg(&launcher)
        .arg("mcp")
        .env("OPENCODE_BROWSER_HOME", "relative/browse")
        .output()
        .expect("run launcher with relative OPENCODE_BROWSER_HOME");
    assert!(!relative_home.status.success());
    assert!(
        String::from_utf8_lossy(&relative_home.stderr).contains("must be an absolute path"),
        "expected absolute-path error, got: {}",
        String::from_utf8_lossy(&relative_home.stderr)
    );
}
