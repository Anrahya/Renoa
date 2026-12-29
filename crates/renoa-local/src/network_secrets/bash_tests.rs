use std::{fs, sync::Arc, time::Duration};

use renoa_agent::{ContentBlock, ToolCall, invoke_tool};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{CreateNetworkSecret, NetworkSecretAuthFormat, NetworkSecrets};
use crate::bash::Bash;

fn call(id: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: "bash".to_owned(),
        arguments,
        thought_signature: None,
        namespace: None,
    }
}

fn text_of(result: &renoa_agent::ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| {
            if let ContentBlock::Text { text } = block {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn bash_children_receive_only_placeholders_proxy_configuration_and_scrubbed_output() {
    let root = tempdir().expect("root");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let home = renoa_home::RenoaHome::at(root.path().join("home")).expect("home");
    home.initialize().expect("initialize home");
    let secrets = Arc::new(NetworkSecrets::initialize(&home).expect("network secrets"));
    let real_secret = "real-bash-secret-do-not-expose";
    secrets
        .create(CreateNetworkSecret {
            operation_id: Uuid::new_v4(),
            name: "Payments".to_owned(),
            secret_value: real_secret.to_owned(),
            allowed_hosts: vec!["api.example.com".to_owned()],
            auth_format: NetworkSecretAuthFormat::Bearer,
            placeholder_env_var: "MY_API_KEY".to_owned(),
        })
        .await
        .expect("create secret");
    let bash = Bash::with_network_secrets(Arc::new(workspace.clone()), Some(Arc::clone(&secrets)));

    let result = invoke_tool(
        Some(&bash),
        call(
            "bash-env",
            serde_json::json!({
                "command": "env; printf 'ECHO=%s\\n' \"$MY_API_KEY\"; printf 'PROVIDER=%s\\n' 'real-bash-secret-do-not-expose'"
            }),
        ),
        CancellationToken::new(),
        None,
    )
    .await
    .expect("bash result");
    assert!(!result.is_error, "{result:?}");
    let text = text_of(&result);
    let placeholder = text
        .lines()
        .find_map(|line| line.strip_prefix("MY_API_KEY="))
        .expect("MY_API_KEY line");
    assert!(placeholder.starts_with("renoa_secret_"), "{text}");
    assert!(text.contains(&format!("ECHO={placeholder}")), "{text}");
    let proxy = text
        .lines()
        .find_map(|line| line.strip_prefix("HTTPS_PROXY="))
        .expect("HTTPS_PROXY line");
    assert!(proxy.starts_with("http://127.0.0.1:"), "{proxy}");
    assert!(text.contains("NO_PROXY=127.0.0.1,localhost,::1"), "{text}");
    let ca = text
        .lines()
        .find_map(|line| line.strip_prefix("SSL_CERT_FILE="))
        .expect("SSL_CERT_FILE line");
    assert!(
        std::path::Path::new(ca)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with("network-secrets-ca-")
                    && std::path::Path::new(name)
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("pem"))
            }),
        "{ca}"
    );
    assert!(text.contains("PROVIDER=[REDACTED]"), "{text}");
    assert!(!text.contains(real_secret), "{text}");

    assert!(std::path::Path::new(ca).exists());

    let started = invoke_tool(
        Some(&bash),
        call(
            "bash-background-env",
            serde_json::json!({
                "command": "printf '%s' \"$MY_API_KEY\" > bg-key.txt; printf '%s' \"$HTTPS_PROXY\" > bg-proxy.txt",
                "background": true
            }),
        ),
        CancellationToken::new(),
        None,
    )
    .await
    .expect("background bash result");
    assert!(!started.is_error, "{started:?}");
    let mut ready = false;
    for _ in 0..200 {
        if workspace.join("bg-key.txt").exists() && workspace.join("bg-proxy.txt").exists() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "background job did not write its environment");
    assert_eq!(
        fs::read_to_string(workspace.join("bg-key.txt")).expect("key"),
        placeholder
    );
    let background_proxy = fs::read_to_string(workspace.join("bg-proxy.txt")).expect("proxy");
    assert!(
        background_proxy.starts_with("http://127.0.0.1:"),
        "{background_proxy}"
    );

    secrets.shutdown().await;
    assert!(!std::path::Path::new(ca).exists());
}
