//! A `renoa.memory` note pass as a command of the conversation it reviews,
//! and the bookkeeping a conversation's own turns give the pass: see
//! `plugins::host::memory::note_pass`.

use std::sync::Arc;

use renoa_agent::ContentBlock;
use renoa_agent_loop::AgentCommand;
use renoa_kernel::{CommandId, CommandStanding, Runtime};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{AgentSession, execution::SessionCommand, memory_job::Unwatched};
use crate::{
    LocalHostError, LocalTurnOutcome,
    plugins::{
        PluginError,
        host::{
            memory::note_pass::{self, SessionRef},
            owner::heartbeat,
        },
    },
    session::PromptAdmission,
};

/// A pass's frozen message and the person whose conversation it reviews.
pub(super) struct NotePass {
    pub(super) content: Vec<ContentBlock>,
    pub(super) principal: Uuid,
}

/// A receipted heartbeat turn with full agent tool access.
pub(super) struct HeartbeatTurn {
    pub(super) content: Vec<ContentBlock>,
    pub(super) principal: Option<Uuid>,
}

impl AgentSession {
    /// Runs the note pass frozen under `request_id` with `prompt` for
    /// `principal`, or replays or settles the one already admitted under it.
    /// `cancellation` stops it: the kernel cancels an in-flight model call,
    /// and a pass cancelled before admission is never admitted.
    ///
    /// # Errors
    ///
    /// Returns request coordination, runtime resolution, admission, or
    /// execution failures; the pass's command may then be unfinished.
    pub(crate) async fn execute_note_pass(
        &self,
        request_id: Uuid,
        prompt: &str,
        principal: Uuid,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalHostError> {
        self.execute(
            request_id,
            SessionCommand::NotePass(NotePass {
                content: vec![ContentBlock::text(prompt)],
                principal,
            }),
            Arc::new(Unwatched),
            cancellation,
        )
        .await
    }

    /// Runs a receipted heartbeat turn under `request_id` with full tool access.
    pub(crate) async fn execute_heartbeat(
        &self,
        request_id: Uuid,
        prompt: &str,
        principal: Option<Uuid>,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalHostError> {
        self.execute(
            request_id,
            SessionCommand::Heartbeat(HeartbeatTurn {
                content: vec![ContentBlock::text(prompt)],
                principal,
            }),
            Arc::new(Unwatched),
            cancellation,
        )
        .await
    }

    /// Reads whether `command` is already admitted and/or finished in this
    /// session's kernel journal.
    pub(crate) fn command_standing(
        &self,
        command: CommandId,
    ) -> Result<CommandStanding, LocalHostError> {
        Ok(self.kernel.command_standing(command)?)
    }

    /// Admits a receipted prompt, with no time or context, or resumes the
    /// command already admitted under `command_id`, and drives it.
    pub(super) async fn admit_receipted(
        &self,
        command_id: CommandId,
        content: Vec<ContentBlock>,
        runtime: &Runtime,
        cancellation: CancellationToken,
    ) -> Result<LocalTurnOutcome, LocalHostError> {
        let command = match self.kernel.prompt_admission(command_id, &content)? {
            PromptAdmission::Admitted(command) => command,
            PromptAdmission::New { .. } => AgentCommand::receipted(content),
        };
        Ok(self
            .kernel
            .execute_prompt(command_id, command, runtime, cancellation)
            .await?)
    }

    /// Closes any stale background command (note pass or heartbeat) in this
    /// session, returning the first failure.
    pub(crate) async fn close_stale_background_checked(&self) -> Result<(), PluginError> {
        note_pass::close_stale(self).await?;
        heartbeat::close_stale(self).await
    }

    /// Closes any stale background command (note pass or heartbeat) a stopped
    /// process left in this conversation, so the kernel admits the next command.
    pub(super) async fn close_stale_background(&self) {
        if let Err(error) = note_pass::close_stale(self).await {
            note_pass::unrecorded(self.id, &error);
        }
        if let Err(error) = heartbeat::close_stale(self).await {
            renoa_telemetry::event(
                "renoa.host",
                "warn",
                "heartbeat_stale_unclosed",
                &serde_json::json!({ "session_id": self.id, "error": error.to_string() }),
            );
        }
    }

    /// After the person's message `request_id` ran: once the kernel admitted
    /// it, counts its characters, received at the time `said` carries,
    /// toward this conversation's unreviewed text, asks again when its pass
    /// is due, and restarts its quiet spell. A message the kernel refused
    /// counts for nothing, so one sent again counts once.
    pub(super) async fn note_message(&self, request_id: Uuid, said: (usize, i64), principal: Uuid) {
        let command = CommandId::from_uuid(request_id);
        match self.kernel.command_standing(command) {
            Ok(standing) if standing.admitted => {}
            Ok(_) => return,
            Err(error) => {
                note_pass::unrecorded(self.id, &PluginError::Invalid(error.to_string()));
                return;
            }
        }
        let at = self.pass_ref();
        let rhythm_db = at.database.clone();
        let rhythm_agent = at.agent;
        let rhythm_ms = said.1;
        let rhythm = tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
            if !crate::host::owner_rhythm::within_future_skew(
                rhythm_ms,
                jiff::Timestamp::now().as_millisecond(),
            ) {
                return Ok(());
            }
            let db = crate::host::catalog::open_verified(&rhythm_db)?;
            crate::host::owner_rhythm::record_owner_message(
                &db,
                rhythm_agent,
                request_id,
                rhythm_ms,
            )
        })
        .await;
        if let Err(error) = rhythm.map_err(PluginError::from).flatten() {
            renoa_telemetry::event(
                "renoa.host",
                "warn",
                "owner_activity_unrecorded",
                &serde_json::json!({ "session_id": self.id, "error": error.to_string() }),
            );
        }
        let first = tokio::task::spawn_blocking(move || note_pass::first_followed(&at)).await;
        // The journal is read only for the first message the pass follows;
        // one that cannot be read counts as earlier turns, so nothing is
        // noted twice.
        let earlier = match first {
            Ok(Ok(true)) => {
                let kernel = Arc::clone(&self.kernel);
                tokio::task::spawn_blocking(move || kernel.history())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .is_none_or(|turns| turns.iter().any(|turn| turn.command_id != command))
            }
            Ok(Ok(false)) => false,
            unread => {
                self.log_unrecorded(unread.map(|first| first.map(drop)));
                return;
            }
        };
        let at = self.pass_ref();
        let recorded = tokio::task::spawn_blocking(move || {
            note_pass::message(&at, principal, request_id, said, earlier)
        })
        .await;
        let followed = match recorded {
            Ok(Ok(followed)) => followed,
            other => {
                self.log_unrecorded(other.map(|inner| inner.map(drop)));
                false
            }
        };
        if followed {
            let at = self.pass_ref();
            let ended = tokio::task::spawn_blocking(move || note_pass::turn_ended(&at)).await;
            self.log_unrecorded(ended);
        }
    }

    /// The messages of `command`, a receipted pass's included, read off the
    /// executor.
    ///
    /// # Errors
    ///
    /// Returns durable history corruption or storage failures.
    pub(crate) async fn command_messages(
        &self,
        command: Uuid,
    ) -> Result<Vec<renoa_agent::Message>, LocalHostError> {
        let command = CommandId::from_uuid(command);
        let kernel = Arc::clone(&self.kernel);
        let messages = tokio::task::spawn_blocking(move || kernel.all_messages()).await??;
        Ok(messages
            .into_iter()
            .filter(|entry| entry.command_id == command)
            .map(|entry| entry.message)
            .collect())
    }

    /// This conversation, as the pass's bookkeeping needs it.
    pub(crate) fn pass_ref(&self) -> SessionRef {
        SessionRef {
            database: self.host.database.clone(),
            data_directory: self.host.home.path().to_path_buf(),
            agent: self.agent,
            session: self.id,
            workspace: self.workspace.clone(),
        }
    }

    /// Marks done the open asks made in this session before `said_at`. A
    /// failure is reported and left: the next message closes them.
    pub(super) async fn answer_asks(&self, command_id: CommandId, said_at: i64) {
        let database = self.host.database.clone();
        let session = renoa_kernel::SessionId::from_uuid(self.id);
        let answered = tokio::task::spawn_blocking(move || {
            crate::host::feed::answer_asks(&database, session, command_id, said_at)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|answered| answered);
        if let Err(error) = answered {
            renoa_telemetry::event(
                "renoa.host",
                "warn",
                "owner_asks_unanswered",
                &serde_json::json!({ "command_id": command_id, "error": error }),
            );
        }
    }

    /// Records a budgeted `next_session` nudge once its command is admitted.
    /// Idempotent per `command_id`; a failure only warns so the turn proceeds.
    pub(super) async fn record_surfaced_nudge(
        &self,
        command_id: CommandId,
        nudge: crate::plugins::host::message_context::SurfacedNudge,
    ) {
        if !self
            .kernel
            .command_standing(command_id)
            .is_ok_and(|standing| standing.admitted)
        {
            return;
        }
        let database = self.host.database.clone();
        let recorded = tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
            let db = crate::host::catalog::open_verified(&database)?;
            crate::plugins::host::memory::nudge_budget::record_surfaced(
                &db,
                nudge.principal,
                &nudge.nudge_id,
                &nudge.local_day,
                command_id,
                nudge.observed_at_ms,
            )
        })
        .await;
        if let Err(error) = recorded.map_err(PluginError::from).flatten() {
            renoa_telemetry::event(
                "renoa.host",
                "warn",
                "nudge_surface_unrecorded",
                &serde_json::json!({ "command_id": command_id, "error": error.to_string() }),
            );
        }
    }

    fn log_unrecorded(&self, recorded: Result<Result<(), PluginError>, tokio::task::JoinError>) {
        if let Err(error) = recorded.map_err(PluginError::from).flatten() {
            note_pass::unrecorded(self.id, &error);
        }
    }
}
