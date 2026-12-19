//! Owner Host control calls the coordinator relays to this node.
//!
//! Calls run beside the node's own work and never hold up its publication
//! loop. A call outlives neither its connection nor the node: the owner's
//! browser retries a change under the same operation identity, and the Host
//! answers from the receipt it recorded. A call whose handler panics is never
//! answered, so the coordinator's deadline ends it.

use std::sync::Arc;

use renoa_protocol::PrincipalId;
use renoa_rcp_wire::{ClientMessage, HostMethod, MAX_APPLICATION_MESSAGE_BYTES};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{bridge::NodeRuntime, host_control::Reply, node_log};

pub(super) struct IncomingCall {
    pub(super) call_id: Uuid,
    pub(super) principal_id: PrincipalId,
    pub(super) method: HostMethod,
    pub(super) path: String,
    pub(super) body: Option<String>,
}

pub(super) struct HostCalls {
    runtime: Arc<NodeRuntime>,
    /// Pre-serialized `ClientMessage::CompleteHostCall` JSON frames that already
    /// passed the WebSocket message size check, avoiding a second serialization.
    running: JoinSet<Option<String>>,
}

impl HostCalls {
    pub(super) fn new(runtime: Arc<NodeRuntime>) -> Self {
        Self {
            runtime,
            running: JoinSet::new(),
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.running.is_empty()
    }

    pub(super) fn start(&mut self, call: IncomingCall) {
        let runtime = Arc::clone(&self.runtime);
        self.running.spawn(async move {
            let reply = runtime
                .host_control
                .handle(
                    call.principal_id,
                    call.method,
                    &call.path,
                    call.body.as_deref(),
                )
                .await;
            answer(call.call_id, reply)
        });
    }

    /// The next finished call's pre-serialized JSON frame. Only polled while a call runs.
    pub(super) async fn finished(&mut self) -> Option<String> {
        match self.running.join_next().await? {
            Ok(message) => message,
            Err(error) => {
                node_log::event(
                    "error",
                    "host_call_failed",
                    &serde_json::json!({ "error": error.to_string() }),
                );
                None
            }
        }
    }
}

/// The pre-serialized answer frame, or a fixed one when the real answer cannot
/// be relayed. Serializing once avoids re-encoding up-to-1 MiB bodies on send.
fn answer(call_id: Uuid, reply: Reply) -> Option<String> {
    let message = ClientMessage::CompleteHostCall {
        call_id,
        status: reply.status,
        body: reply.body,
    };
    match serde_json::to_string(&message) {
        Ok(encoded) if encoded.len() <= MAX_APPLICATION_MESSAGE_BYTES => Some(encoded),
        _ => {
            let reply = Reply::too_large();
            match serde_json::to_string(&ClientMessage::CompleteHostCall {
                call_id,
                status: reply.status,
                body: reply.body,
            }) {
                Ok(encoded) => Some(encoded),
                Err(error) => {
                    node_log::event(
                        "error",
                        "host_call_encode_failed",
                        &serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                    );
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_too_large_for_one_message_is_replaced_by_a_fixed_one() {
        let large = Reply {
            status: 200,
            body: "x".repeat(MAX_APPLICATION_MESSAGE_BYTES),
        };
        let encoded = answer(Uuid::new_v4(), large).expect("fallback answer frame");
        assert!(encoded.len() <= MAX_APPLICATION_MESSAGE_BYTES);
        let ClientMessage::CompleteHostCall { status, body, .. } =
            serde_json::from_str(&encoded).expect("valid wire JSON")
        else {
            panic!("an answer is a completion");
        };
        assert_eq!(status, 502);
        assert!(body.contains("host_reply_too_large"));

        let fits = Reply {
            status: 200,
            body: "{}".to_owned(),
        };
        let encoded = answer(Uuid::new_v4(), fits).expect("normal answer frame");
        let ClientMessage::CompleteHostCall { status, body, .. } =
            serde_json::from_str(&encoded).expect("valid wire JSON")
        else {
            panic!("an answer is a completion");
        };
        assert_eq!((status, body.as_str()), (200, "{}"));
    }
}
