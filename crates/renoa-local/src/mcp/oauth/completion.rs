use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{
    OAuthCoordinator, adapter_may_have_dispatched, process,
    process::OAuthResult,
    relay_http::relay_unavailable,
    resolution::{ensure_local_state_unchanged, unknown},
    secret_store::OAuthSecretBundle,
    store::{OAuthFlow, OAuthPhase, OAuthReceipt},
};
use crate::mcp::{
    McpAdapterError, McpCredentialHeader, McpHostError, McpOAuthError, McpOutcomeCertainty,
    McpRemoteFailure,
};

impl OAuthCoordinator {
    pub(super) async fn recover_exchange(
        &self,
        endpoint: &str,
        credential_id: &str,
        flow: OAuthFlow,
        bundle: OAuthSecretBundle,
        current_operation_id: &str,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, McpHostError> {
        if bundle.pending_callback.is_some() {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(
                &flow.connection_id,
                "authorization-code exchange has no durable terminal result",
            ));
        }
        if let Ok(OAuthResult::Authorized {
            authorization,
            state,
            ..
        }) = process::token(
            self.adapter()?,
            endpoint,
            &bundle.adapter_state,
            cancellation.clone(),
        )
        .await
        {
            ensure_local_state_unchanged(&bundle.adapter_state, &state)?;
            self.complete_authorized(
                &flow,
                credential_id,
                current_operation_id,
                authorization,
                state,
                cancellation,
            )
            .await
        } else {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            Err(unknown(
                &flow.connection_id,
                "authorization-code exchange has no durable terminal result",
            ))
        }
    }

    pub(super) async fn recover_completed_begin(
        &self,
        endpoint: &str,
        credential_id: &str,
        flow: OAuthFlow,
        bundle: OAuthSecretBundle,
        current_operation_id: &str,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, McpHostError> {
        if let Ok(OAuthResult::Authorized {
            authorization,
            state,
            ..
        }) = process::token(
            self.adapter()?,
            endpoint,
            &bundle.adapter_state,
            cancellation.clone(),
        )
        .await
        {
            ensure_local_state_unchanged(&bundle.adapter_state, &state)?;
            self.complete_authorized(
                &flow,
                credential_id,
                current_operation_id,
                authorization,
                state,
                cancellation,
            )
            .await
        } else {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            Err(unknown(
                &flow.connection_id,
                "OAuth begin has no matching durable redirect or terminal credential",
            ))
        }
    }

    pub(super) async fn replay_receipt(
        &self,
        connection_id: &str,
        endpoint: &str,
        credential_id: &str,
        operation_id: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<McpCredentialHeader>, McpHostError> {
        let Some(receipt) = self.flows.receipt(connection_id, operation_id).await? else {
            return Ok(None);
        };
        match receipt {
            OAuthReceipt::Authorized => {
                let Some(bundle) = self
                    .secrets
                    .load(credential_id, cancellation.clone())
                    .await?
                else {
                    return Err(McpOAuthError::ReceiptUnavailable(connection_id.to_owned()).into());
                };
                match process::token(
                    self.adapter()?,
                    endpoint,
                    &bundle.adapter_state,
                    cancellation,
                )
                .await?
                {
                    OAuthResult::Authorized {
                        authorization,
                        state,
                        ..
                    } => {
                        ensure_local_state_unchanged(&bundle.adapter_state, &state)?;
                        self.delete_owned_flow(connection_id, operation_id).await?;
                        Ok(Some(authorization))
                    }
                    OAuthResult::Failed { failure, state } => {
                        ensure_local_state_unchanged(&bundle.adapter_state, &state)?;
                        Err(McpAdapterError::Remote(failure).into())
                    }
                    OAuthResult::Redirect { .. } | OAuthResult::RefreshRequired { .. } => {
                        Err(McpOAuthError::ReceiptUnavailable(connection_id.to_owned()).into())
                    }
                }
            }
            OAuthReceipt::RemoteFailure => {
                Err(McpOAuthError::ReceiptFailure(connection_id.to_owned()).into())
            }
            OAuthReceipt::CallbackRejected { error } => {
                if let Some(flow) = self.flows.load(connection_id).await?
                    && self
                        .flows
                        .receipt(connection_id, &flow.operation_id)
                        .await?
                        .is_some_and(|receipt| {
                            receipt
                                == (OAuthReceipt::CallbackRejected {
                                    error: error.clone(),
                                })
                        })
                {
                    self.acknowledge_relay_callback(&flow, &cancellation)
                        .await?;
                    self.flows.delete(connection_id).await?;
                }
                Err(McpOAuthError::CallbackRejected(error).into())
            }
            OAuthReceipt::AuthorizationRequired => {
                Err(McpOAuthError::AuthorizationRequired(connection_id.to_owned()).into())
            }
        }
    }

    pub(super) async fn complete_authorized(
        &self,
        flow: &OAuthFlow,
        credential_id: &str,
        current_operation_id: &str,
        authorization: McpCredentialHeader,
        state: Value,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, McpHostError> {
        if let Err(error) = self
            .secrets
            .store(credential_id, &OAuthSecretBundle::new(state), cancellation)
            .await
        {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(&flow.connection_id, &error.to_string()));
        }
        if let Err(error) = self
            .record_receipt_pair(
                &flow.connection_id,
                &flow.operation_id,
                current_operation_id,
                &OAuthReceipt::Authorized,
            )
            .await
        {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(&flow.connection_id, &error.to_string()));
        }
        self.flows.delete(&flow.connection_id).await?;
        Ok(authorization)
    }

    pub(super) async fn complete_failure(
        &self,
        flow: &OAuthFlow,
        credential_id: &str,
        current_operation_id: &str,
        failure: McpRemoteFailure,
        state: Value,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, McpHostError> {
        if let Err(error) = self
            .secrets
            .store(credential_id, &OAuthSecretBundle::new(state), cancellation)
            .await
        {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(&flow.connection_id, &error.to_string()));
        }
        if failure.certainty() == McpOutcomeCertainty::Unknown {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
        } else {
            let receipt = OAuthReceipt::RemoteFailure;
            if let Err(error) = self
                .record_receipt_pair(
                    &flow.connection_id,
                    &flow.operation_id,
                    current_operation_id,
                    &receipt,
                )
                .await
            {
                self.mark_unknown(&flow.connection_id, &flow.operation_id)
                    .await?;
                return Err(unknown(&flow.connection_id, &error.to_string()));
            }
            self.flows.delete(&flow.connection_id).await?;
        }
        Err(McpAdapterError::Remote(failure).into())
    }

    pub(super) async fn complete_authorization_required(
        &self,
        flow: &OAuthFlow,
        credential_id: &str,
        current_operation_id: &str,
        state: Value,
        cancellation: CancellationToken,
    ) -> Result<McpCredentialHeader, McpHostError> {
        if let Err(error) = self
            .secrets
            .store(credential_id, &OAuthSecretBundle::new(state), cancellation)
            .await
        {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(&flow.connection_id, &error.to_string()));
        }
        if let Err(error) = self
            .record_receipt_pair(
                &flow.connection_id,
                &flow.operation_id,
                current_operation_id,
                &OAuthReceipt::AuthorizationRequired,
            )
            .await
        {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(&flow.connection_id, &error.to_string()));
        }
        self.flows.delete(&flow.connection_id).await?;
        Err(McpOAuthError::AuthorizationRequired(flow.connection_id.clone()).into())
    }

    pub(super) async fn persist_callback_rejection(
        &self,
        flow: &OAuthFlow,
        current_operation_id: &str,
        error: &str,
    ) -> Result<(), McpHostError> {
        if let Err(receipt_error) = self
            .record_receipt_pair(
                &flow.connection_id,
                &flow.operation_id,
                current_operation_id,
                &OAuthReceipt::CallbackRejected {
                    error: error.to_owned(),
                },
            )
            .await
        {
            self.mark_unknown(&flow.connection_id, &flow.operation_id)
                .await?;
            return Err(unknown(&flow.connection_id, &receipt_error.to_string()));
        }
        Ok(())
    }

    pub(super) async fn record_refresh_failure(
        &self,
        connection_id: &str,
        operation_id: &str,
    ) -> Result<(), McpHostError> {
        self.flows
            .put_receipt(connection_id, operation_id, &OAuthReceipt::RemoteFailure)
            .await
    }

    async fn record_receipt_pair(
        &self,
        connection_id: &str,
        original_operation_id: &str,
        current_operation_id: &str,
        receipt: &OAuthReceipt,
    ) -> Result<(), McpHostError> {
        self.flows
            .put_receipt(connection_id, original_operation_id, receipt)
            .await?;
        if current_operation_id != original_operation_id {
            self.flows
                .put_receipt(connection_id, current_operation_id, receipt)
                .await?;
        }
        Ok(())
    }

    async fn delete_owned_flow(
        &self,
        connection_id: &str,
        operation_id: &str,
    ) -> Result<(), McpHostError> {
        if self.flows.load(connection_id).await?.is_some_and(|flow| {
            flow.operation_id == operation_id && flow.phase != OAuthPhase::Unknown
        }) {
            self.flows.delete(connection_id).await?;
        }
        Ok(())
    }
}

/// How long cleanup waits for a relay acknowledgement before leaving the
/// reservation to expire; the local flow row and secret bundle are removed
/// before this request starts.
const CLEANUP_ACK_BOUND: Duration = Duration::from_secs(2);

impl OAuthCoordinator {
    /// Removes a saved flow, its pending secret bundle and its relay
    /// reservation when it is waiting on a person. A flow whose exchange may
    /// have dispatched is kept unless `include_dispatched` is true (an explicit
    /// restart abandons it).
    pub(super) async fn abandon_saved_flow(
        &self,
        connection_id: &str,
        operation_id: &str,
        credential_id: Option<&str>,
        include_dispatched: bool,
    ) -> Result<(), McpHostError> {
        let Some(flow) = self.flows.load(connection_id).await? else {
            return Ok(());
        };
        if flow.operation_id != operation_id {
            return Ok(());
        }
        if !include_dispatched
            && !matches!(
                flow.phase,
                OAuthPhase::BeginInFlight
                    | OAuthPhase::AwaitingCallback
                    | OAuthPhase::CallbackReady
            )
        {
            return Ok(());
        }
        let mut first_error = self.flows.delete(&flow.connection_id).await.err();
        if let Some(credential_id) = credential_id
            && let Err(error) = self.secrets.delete(credential_id).await
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        let token = CancellationToken::new();
        let acknowledged = match tokio::time::timeout(
            CLEANUP_ACK_BOUND,
            self.acknowledge_relay_callback(&flow, &token),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(relay_unavailable(
                "callback acknowledgement timed out during cleanup",
            )),
        };
        if first_error.is_none()
            && let Err(error) = acknowledged
        {
            first_error = Some(error);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Logs cleanup trouble for a flow that failed before any callback could
    /// be used, keeping the original failure as the answer.
    pub(super) async fn cleanup_failed_flow(&self, flow: &OAuthFlow, credential_id: Option<&str>) {
        if let Err(error) = self.flows.delete(&flow.connection_id).await {
            cleanup_warning("flow cleanup delete failed", &error);
        }
        if let Some(credential_id) = credential_id
            && let Err(error) = self.secrets.delete(credential_id).await
        {
            cleanup_warning("flow cleanup secret delete failed", &error);
        }
        self.acknowledge_unused_callback(flow).await;
    }

    /// Handles an adapter `oauth_begin` failure: one that may have dispatched
    /// marks the flow unknown (never retried blindly), while an early failure
    /// removes the flow row and relay reservation; either way the relay
    /// reservation is released.
    pub(super) async fn fail_begin(
        &self,
        flow: &OAuthFlow,
        credential_id: Option<&str>,
        error: McpAdapterError,
    ) -> Result<McpHostError, McpHostError> {
        if !adapter_may_have_dispatched(&error) {
            self.cleanup_failed_flow(flow, credential_id).await;
            return Ok(error.into());
        }
        self.mark_unknown(&flow.connection_id, &flow.operation_id)
            .await?;
        self.acknowledge_unused_callback(flow).await;
        Ok(unknown(&flow.connection_id, &error.to_string()))
    }

    /// Marks a begin that returned an impossible refresh-only result unknown
    /// and releases its relay reservation.
    pub(super) async fn fail_refresh_only(
        &self,
        flow: &OAuthFlow,
    ) -> Result<McpHostError, McpHostError> {
        self.mark_unknown(&flow.connection_id, &flow.operation_id)
            .await?;
        self.acknowledge_unused_callback(flow).await;
        Ok(unknown(
            &flow.connection_id,
            "OAuth begin returned an impossible refresh-only result",
        ))
    }

    /// Releases the relay reservation of a flow that completed or failed in
    /// the adapter before any person was asked to answer it.
    pub(super) async fn acknowledge_unused_callback(&self, flow: &OAuthFlow) {
        let token = CancellationToken::new();
        match tokio::time::timeout(
            CLEANUP_ACK_BOUND,
            self.acknowledge_relay_callback(flow, &token),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => cleanup_warning("unused callback acknowledgement failed", &error),
            Err(_) => cleanup_warning(
                "unused callback acknowledgement timed out",
                &relay_unavailable("timed out"),
            ),
        }
    }
}

fn cleanup_warning(reason: &str, error: &McpHostError) {
    renoa_telemetry::event(
        "renoa.host",
        "warn",
        "oauth_flow_cleanup_failed",
        &serde_json::json!({ "reason": reason, "error": error.to_string() }),
    );
}
