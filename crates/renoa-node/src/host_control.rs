//! The owner's control of the Host, answered by the node that executes it.
//!
//! The coordinator authenticates the owner and relays each call as a method
//! and a path under `/v1/host`; this module is the only place the operations,
//! their paths and their body limits are named. A change is retried by the
//! caller under the `operation_id` the Host records a receipt for, so a call
//! lost on the way is recovered, not repeated.

mod agents;
mod appearance;
mod apps;
mod automations;
mod dictation;
mod discord;
mod feed;
mod heartbeat;
mod library;
mod live_apps;
mod main_agent;
mod memory;
mod owner_authorize;
mod profile;
mod reply;
mod secrets;
mod shares;
mod sites;
mod uploads;

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use renoa_discord::DiscordControl;
use renoa_local::{HostObserver, Library, LocalHost, Shares, Sites, Uploads};
use renoa_protocol::PrincipalId;
use renoa_rcp_wire::HostMethod;

use crate::{bridge::NodeError, node_store::NodeStore};
use reply::{BAD_REQUEST, METHOD_NOT_ALLOWED, NOT_FOUND, UNAVAILABLE, decode, log};

pub(crate) use reply::Reply;

/// Builds the full gateway link `<origin><path>` for one published site or
/// live app, trimming any trailing slash from `origin` so the join never
/// doubles it; `None` when no non-empty origin is configured.
pub(super) fn gateway_link(origin: Option<&str>, path: &str) -> Option<String> {
    let origin = origin?.trim_end_matches('/');
    (!origin.is_empty()).then(|| format!("{origin}{path}"))
}

/// Most operations take a short JSON object.
const BODY_LIMIT: usize = 4096;
/// Agent creation and a profile edit carry instructions and documents.
const LARGE_BODY_LIMIT: usize = 64 * 1024;

pub(crate) struct HostControl {
    host: Arc<LocalHost>,
    observer: HostObserver,
    dictation: dictation::DictationControl,
    discord: DiscordControl,
    /// Which task each Host session is, for the items that name one.
    tasks: NodeStore,
    uploads: Uploads,
    shares: Shares,
    sites: Sites,
    apps: renoa_local::Apps,
    library: Library,
    owner_authorizations: owner_authorize::OwnerAuthorizations,
}

#[derive(Debug, PartialEq, Eq)]
enum Operation {
    Observe,
    AgentOptions,
    AgentDefinition(String),
    AgentCreate,
    AppearanceRead(String),
    PictureRead(String),
    PictureSet(String),
    HeartbeatRead(String),
    HeartbeatSet(String),
    AppsList(String),
    AppSet(String, String),
    AppAuthorize(String, String),
    ProfileRead,
    ProfileReplace,
    MemoryRead,
    DictationToken,
    DiscordStatus,
    DiscordInspect,
    DiscordConnect,
    DiscordChannels,
    DiscordBind,
    AutomationEnabled(String),
    AutomationRun(String),
    MainAgentSet,
    FeedList(Option<String>),
    FeedSee,
    FeedDismiss(String),
    UploadStart(String),
    UploadPart(String, String),
    ShareDescribe(String),
    SharePart(String, String),
    SitesList,
    SiteUnpublish(String),
    LiveAppsList,
    LiveAppStop(String),
    LibraryList(Option<String>),
    LibraryGet(String),
    LibraryUpsert(String),
    LibraryPatch(String),
    LibraryDelete(String),
    SecretsList,
    SecretsCreate,
    SecretsDelete(String),
}

/// Every operation at a path, by method. The one table of the Host's control
/// surface; a path it does not list is unknown.
fn operations_at(segments: &[&str]) -> Vec<(HostMethod, Operation)> {
    use HostMethod::{Delete, Get, Post, Put};
    use Operation as Op;
    match segments {
        [] => vec![(Get, Op::Observe)],
        ["agents", "options"] => vec![(Get, Op::AgentOptions)],
        ["agents", id] => vec![(Get, Op::AgentDefinition((*id).to_owned()))],
        ["agents"] => vec![(Post, Op::AgentCreate)],
        ["agents", id, "appearance"] => vec![(Get, Op::AppearanceRead((*id).to_owned()))],
        ["agents", id, "picture"] => vec![
            (Get, Op::PictureRead((*id).to_owned())),
            (Put, Op::PictureSet((*id).to_owned())),
        ],
        ["agents", id, "heartbeat"] => vec![
            (Get, Op::HeartbeatRead((*id).to_owned())),
            (Put, Op::HeartbeatSet((*id).to_owned())),
        ],
        ["agents", id, "apps"] => vec![(Get, Op::AppsList((*id).to_owned()))],
        ["agents", id, "apps", connection, "enabled"] => {
            vec![(Post, Op::AppSet((*id).to_owned(), (*connection).to_owned()))]
        }
        ["agents", id, "apps", connection, "authorize"] => vec![(
            Post,
            Op::AppAuthorize((*id).to_owned(), (*connection).to_owned()),
        )],
        ["profile"] => vec![(Get, Op::ProfileRead), (Put, Op::ProfileReplace)],
        ["memory"] => vec![(Get, Op::MemoryRead)],
        ["dictation", "token"] => vec![(Post, Op::DictationToken)],
        ["discord"] => vec![(Get, Op::DiscordStatus)],
        ["discord", "inspection"] => vec![(Post, Op::DiscordInspect)],
        ["discord", "connection"] => vec![(Post, Op::DiscordConnect)],
        ["discord", "channels"] => vec![(Get, Op::DiscordChannels)],
        ["discord", "bindings"] => vec![(Post, Op::DiscordBind)],
        ["automations", id, "enabled"] => vec![(Post, Op::AutomationEnabled((*id).to_owned()))],
        ["automations", id, "run"] => vec![(Post, Op::AutomationRun((*id).to_owned()))],
        ["main-agent"] => vec![(Post, Op::MainAgentSet)],
        ["feed"] => vec![(Get, Op::FeedList(None))],
        ["feed", "before", sequence] => vec![(Get, Op::FeedList(Some((*sequence).to_owned())))],
        ["feed", "seen"] => vec![(Post, Op::FeedSee)],
        ["feed", "items", id, "dismissal"] => vec![(Post, Op::FeedDismiss((*id).to_owned()))],
        ["uploads", id] => vec![(Put, Op::UploadStart((*id).to_owned()))],
        ["uploads", id, "parts", index] => {
            vec![(Put, Op::UploadPart((*id).to_owned(), (*index).to_owned()))]
        }
        ["shares", id] => vec![(Get, Op::ShareDescribe((*id).to_owned()))],
        ["shares", id, "parts", index] => {
            vec![(Get, Op::SharePart((*id).to_owned(), (*index).to_owned()))]
        }
        ["sites"] => vec![(Get, Op::SitesList)],
        ["sites", name, "unpublish"] => vec![(Post, Op::SiteUnpublish((*name).to_owned()))],
        ["apps"] => vec![(Get, Op::LiveAppsList)],
        ["apps", name, "stop"] => vec![(Post, Op::LiveAppStop((*name).to_owned()))],
        ["library"] => vec![(Get, Op::LibraryList(None))],
        ["library", "after", cursor] if !matches!(*cursor, "patch" | "delete") => {
            vec![(Get, Op::LibraryList(Some((*cursor).to_owned())))]
        }
        ["library", slug] => vec![
            (Get, Op::LibraryGet((*slug).to_owned())),
            (Put, Op::LibraryUpsert((*slug).to_owned())),
        ],
        ["library", slug, "patch"] => vec![(Post, Op::LibraryPatch((*slug).to_owned()))],
        ["library", slug, "delete"] => vec![(Post, Op::LibraryDelete((*slug).to_owned()))],
        ["secrets"] => vec![(Get, Op::SecretsList), (Post, Op::SecretsCreate)],
        ["secrets", id] => vec![(Delete, Op::SecretsDelete((*id).to_owned()))],
        _ => Vec::new(),
    }
}

fn resolve(method: HostMethod, path: &str) -> Result<Operation, Reply> {
    let not_found = || {
        Reply::failure(
            NOT_FOUND,
            "not_found",
            "This address is not part of the Host's control.",
        )
    };
    let rest = path.strip_prefix("/v1/host").ok_or_else(not_found)?;
    let segments: Vec<&str> = if rest.is_empty() {
        Vec::new()
    } else {
        rest.strip_prefix('/')
            .ok_or_else(not_found)?
            .split('/')
            .collect()
    };
    let operations = operations_at(&segments);
    if operations.is_empty() {
        return Err(not_found());
    }
    operations
        .into_iter()
        .find_map(|(allowed, operation)| (allowed == method).then_some(operation))
        .ok_or_else(|| {
            Reply::failure(
                METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "This address does not accept that method.",
            )
        })
}

fn reject_delete_body(method: HostMethod, body: Option<&str>) -> Result<(), Reply> {
    if matches!(method, HostMethod::Delete) && body.is_some() {
        return Err(Reply::failure(
            BAD_REQUEST,
            "invalid_request",
            "A GET or DELETE call has no body; send body null.",
        ));
    }
    Ok(())
}

impl HostControl {
    /// Binds the control to the Host this node executes.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host's catalog cannot be observed or its
    /// installation root is invalid.
    pub(crate) fn open(host: Arc<LocalHost>, tasks: NodeStore) -> Result<Self, NodeError> {
        let root = host.home().path();
        let observer = HostObserver::open(root)
            .map_err(|error| NodeError::Configuration(error.to_string()))?;
        let dictation = dictation::DictationControl::open(root)?;
        let discord = DiscordControl::open(root)
            .map_err(|error| NodeError::Configuration(error.to_string()))?;
        let uploads = Uploads::open(host.home());
        let shares = Shares::open(host.home());
        let sites = Sites::open(host.home());
        let apps = renoa_local::Apps::open(host.home());
        let library = Library::open(host.home());
        Ok(Self {
            host,
            observer,
            dictation,
            discord,
            tasks,
            uploads,
            shares,
            sites,
            apps,
            library,
            owner_authorizations: owner_authorize::OwnerAuthorizations::default(),
        })
    }

    /// Ties owner-initiated authorization watches to this node's shutdown and
    /// drain signals.
    pub(crate) fn attach_watch_lifecycle(
        &self,
        shutdown: CancellationToken,
        drain: CancellationToken,
    ) {
        self.owner_authorizations.set_lifecycle(shutdown, drain);
    }

    /// Cancels and joins every pending owner-initiated authorization watch.
    pub(crate) async fn stop_owner_authorizations(&self) {
        self.owner_authorizations.stop().await;
    }

    /// Answers one relayed call. `principal` is the owner the coordinator
    /// authenticated for the node; a body cannot name another.
    pub(crate) async fn handle(
        &self,
        principal: PrincipalId,
        method: HostMethod,
        path: &str,
        body: Option<&str>,
    ) -> Reply {
        let operation = match resolve(method, path) {
            Ok(operation) => operation,
            Err(reply) => return reply,
        };
        if let Err(reply) = reject_delete_body(method, body) {
            return reply;
        }
        // A Host replaced under a running node is never served as the old one.
        if self.host.host_id().await.ok() != Some(self.observer.host_id()) {
            return Reply::failure(
                UNAVAILABLE,
                "host_unavailable",
                "Host records are temporarily unavailable. Showing the last received state.",
            );
        }
        self.run(operation, principal, body)
            .await
            .unwrap_or_else(|reply| reply)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive dispatch table owns every Host operation"
    )]
    async fn run(
        &self,
        operation: Operation,
        principal: PrincipalId,
        body: Option<&str>,
    ) -> Result<Reply, Reply> {
        let host = self.host.as_ref();
        let host_id = self.observer.host_id();
        Ok(match operation {
            Operation::Observe => self.observe().await,
            Operation::AgentOptions => agents::options(host).await,
            Operation::AgentDefinition(id) => agents::definition(host, &id).await,
            Operation::AgentCreate => {
                let request = decode(
                    body,
                    LARGE_BODY_LIMIT,
                    "Send a valid agent creation request.",
                )?;
                agents::create(host, host_id, principal, request).await
            }
            Operation::AppearanceRead(id) => appearance::read(host, &id).await,
            Operation::PictureRead(id) => appearance::picture(host, &id).await,
            Operation::PictureSet(id) => {
                let change = decode(
                    body,
                    appearance::PICTURE_BODY_LIMIT,
                    appearance::PICTURE_HINT,
                )?;
                appearance::set_picture(host, &id, change).await
            }
            Operation::HeartbeatRead(id) => heartbeat::read(host, &id).await,
            Operation::HeartbeatSet(id) => {
                let change = decode(
                    body,
                    BODY_LIMIT,
                    "Send an operation ID and heartbeat_hours, 0 to 24, as JSON.",
                )?;
                heartbeat::set(host, &id, change).await
            }
            Operation::AppsList(id) => apps::list(host, &id).await,
            Operation::AppSet(id, connection) => {
                let switch = decode(
                    body,
                    BODY_LIMIT,
                    "Send the state you want as JSON, such as {\"enabled\": false}.",
                )?;
                apps::set(host, &id, &connection, switch).await
            }
            Operation::AppAuthorize(id, connection) => {
                apps::authorize(
                    Arc::clone(&self.host),
                    &self.owner_authorizations,
                    &id,
                    &connection,
                )
                .await
            }
            Operation::ProfileRead => profile::read(host, principal).await,
            Operation::MemoryRead => memory::read(host, principal).await,
            Operation::DictationToken => dictation::token(&self.dictation).await,
            Operation::ProfileReplace => {
                let edit = decode(
                    body,
                    LARGE_BODY_LIMIT,
                    "Send the profile's expected_revision and its complete new content as JSON.",
                )?;
                profile::replace(host, principal, edit).await
            }
            Operation::DiscordStatus => discord::status(&self.discord),
            Operation::DiscordChannels => discord::channels(&self.discord).await,
            Operation::DiscordInspect => {
                let request = decode(body, BODY_LIMIT, DISCORD_HINT)?;
                discord::inspect(&self.discord, request).await
            }
            Operation::DiscordConnect => {
                let request = decode(body, BODY_LIMIT, DISCORD_HINT)?;
                discord::connect(&self.discord, host, request).await
            }
            Operation::DiscordBind => {
                let request = decode(body, BODY_LIMIT, DISCORD_HINT)?;
                discord::bind(&self.discord, host, request).await
            }
            Operation::AutomationEnabled(id) => {
                let request = decode(
                    body,
                    BODY_LIMIT,
                    "Send an operation ID, expected revision, and enabled state as JSON.",
                )?;
                automations::set_enabled(host, host_id, principal, &id, request).await
            }
            Operation::AutomationRun(id) => {
                let request = decode(body, BODY_LIMIT, "Send an operation ID as JSON.")?;
                automations::run_now(host, host_id, principal, &id, request).await
            }
            Operation::FeedList(before) => feed::list(host, &self.tasks, before.as_deref()).await,
            Operation::FeedSee => {
                let seen = decode(
                    body,
                    BODY_LIMIT,
                    "Send the newest feed sequence you have seen as JSON, such as {\"through\": 120}.",
                )?;
                feed::see(host, seen).await
            }
            Operation::FeedDismiss(id) => feed::dismiss(host, &id).await,
            Operation::UploadStart(id) => {
                let start = decode(body, BODY_LIMIT, uploads::START_HINT)?;
                uploads::start(&self.uploads, principal, &id, start).await
            }
            Operation::UploadPart(id, index) => {
                let part = decode(body, uploads::PART_BODY_LIMIT, uploads::PART_HINT)?;
                uploads::put_part(&self.uploads, principal, &id, &index, part).await
            }
            Operation::ShareDescribe(id) => shares::describe(&self.shares, principal, &id).await,
            Operation::SharePart(id, n) => shares::part(&self.shares, principal, &id, &n).await,
            Operation::SitesList => sites::list(&self.sites, principal, host.site_origin()).await,
            Operation::SiteUnpublish(name) => sites::unpublish(&self.sites, principal, &name).await,
            Operation::LiveAppsList => {
                live_apps::list(&self.apps, principal, host.site_origin()).await
            }
            Operation::LiveAppStop(name) => {
                live_apps::stop(&self.apps, principal, &name, host.site_origin()).await
            }
            Operation::LibraryList(cursor) => {
                library::list(&self.library, principal, cursor.as_deref()).await
            }
            Operation::LibraryGet(slug) => library::get(&self.library, principal, &slug).await,
            Operation::LibraryUpsert(slug) => {
                let request = decode(body, library::UPSERT_BODY_LIMIT, library::UPSERT_HINT)?;
                library::upsert(&self.library, principal, &slug, request).await
            }
            Operation::LibraryPatch(slug) => {
                let request = decode(body, LARGE_BODY_LIMIT, library::PATCH_HINT)?;
                library::patch(&self.library, principal, &slug, request).await
            }
            Operation::LibraryDelete(slug) => {
                let request = decode(body, BODY_LIMIT, library::DELETE_HINT)?;
                library::delete(&self.library, principal, &slug, request).await
            }
            Operation::MainAgentSet => {
                let change = decode(
                    body,
                    BODY_LIMIT,
                    "Send an operation ID, expected revision, and agent ID as JSON.",
                )?;
                main_agent::set(host, host_id, principal, change).await
            }
            Operation::SecretsList => secrets::list(host).await,
            Operation::SecretsCreate => secrets::create(host, body).await,
            Operation::SecretsDelete(id) => secrets::delete(host, &id).await,
        })
    }

    async fn observe(&self) -> Reply {
        match self.observer.snapshot().await {
            Ok(snapshot) => Reply::json(&snapshot),
            Err(error) => {
                log("observation", &error.to_string());
                Reply::failure(
                    UNAVAILABLE,
                    "host_unavailable",
                    "Host records are temporarily unavailable. Showing the last received state.",
                )
            }
        }
    }
}

const DISCORD_HINT: &str = "Send a valid Discord request.";

#[cfg(test)]
mod tests;
