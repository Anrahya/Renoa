use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::{Duration, SystemTime},
};

use renoa_control::{Coordinator, PasskeyBootstrapToken, PeerIdentity, TaskSpec};
use renoa_protocol::{PrincipalId, SurfaceRef, TargetRef};
use renoa_rcp_wire::{EnrollmentToken, NodeId, TaskId};
use serde::Serialize;
use uuid::Uuid;

#[path = "renoa-coordinator/pair_device.rs"]
mod pair_device;
#[path = "renoa-coordinator/serve.rs"]
mod serve;

const USAGE: &str = "usage:
  renoa-coordinator serve <renoa-home> <port> <passkey-rp-id> <passkey-origin> [<control-room-directory>]
  renoa-coordinator pair-device <renoa-home> <origin> [<principal-id>] [--json]
  renoa-coordinator bootstrap-passkey <renoa-home> <principal-id>
  renoa-coordinator pair-browser <renoa-home> <principal-id>
  renoa-coordinator revoke-browser-logins <renoa-home> <principal-id>
  renoa-coordinator enroll-surface <renoa-home> <principal-id> <surface>
  renoa-coordinator enroll-node <renoa-home> <node-id> <owner-principal-id>
  renoa-coordinator create-task <renoa-home> <task-id> <principal-id> <node-id> <target>";
const ENROLLMENT_LIFETIME: Duration = Duration::from_mins(5);
const BROWSER_SETUP_LIFETIME: Duration = Duration::from_mins(30);

enum Operation {
    PairDevice {
        database: PathBuf,
        args: pair_device::PairDeviceArgs,
    },
    PairBrowser {
        database: PathBuf,
        principal_id: PrincipalId,
    },
    Serve {
        database: PathBuf,
        port: u16,
        passkey_rp_id: String,
        passkey_origin: String,
        control_room: Option<PathBuf>,
    },
    BootstrapPasskey {
        database: PathBuf,
        principal_id: PrincipalId,
    },
    RevokeBrowserLogins {
        database: PathBuf,
        principal_id: PrincipalId,
    },
    EnrollSurface {
        database: PathBuf,
        principal_id: PrincipalId,
        surface: SurfaceRef,
    },
    EnrollNode {
        database: PathBuf,
        node_id: NodeId,
        owner: PrincipalId,
    },
    CreateTask {
        database: PathBuf,
        task: TaskSpec,
    },
}

impl Operation {
    fn parse(mut arguments: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let _program = arguments.next();
        let operation = arguments.next().ok_or_else(|| USAGE.to_owned())?;
        let database = arguments
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| USAGE.to_owned())?;
        let home = renoa_home::RenoaHome::at(database).map_err(|error| error.to_string())?;
        let database = home.coordinator_database();

        match operation.to_str() {
            Some("pair-device") => Ok(Self::PairDevice {
                database,
                args: pair_device::parse_args(arguments)?,
            }),
            Some("pair-browser") => {
                let principal_id =
                    PrincipalId::from_uuid(uuid_argument(&mut arguments, "principal id")?);
                no_more_arguments(arguments)?;
                Ok(Self::PairBrowser {
                    database,
                    principal_id,
                })
            }
            Some("revoke-browser-logins") => {
                let principal_id =
                    PrincipalId::from_uuid(uuid_argument(&mut arguments, "principal id")?);
                no_more_arguments(arguments)?;
                Ok(Self::RevokeBrowserLogins {
                    database,
                    principal_id,
                })
            }
            Some("serve") => {
                let port = arguments
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .ok_or_else(|| USAGE.to_owned())?
                    .parse::<u16>()
                    .map_err(|_| "port must be an integer from 0 through 65535".to_owned())?;
                let passkey_rp_id = string_argument(&mut arguments)?;
                let passkey_origin = string_argument(&mut arguments)?;
                let control_room = arguments.next().map(PathBuf::from);
                if control_room
                    .as_ref()
                    .is_some_and(|path| !path.is_absolute())
                {
                    return Err("the Control Room directory must be an absolute path".to_owned());
                }
                no_more_arguments(arguments)?;
                Ok(Self::Serve {
                    database,
                    port,
                    passkey_rp_id,
                    passkey_origin,
                    control_room,
                })
            }
            Some("bootstrap-passkey") => {
                let principal_id =
                    PrincipalId::from_uuid(uuid_argument(&mut arguments, "principal id")?);
                no_more_arguments(arguments)?;
                Ok(Self::BootstrapPasskey {
                    database,
                    principal_id,
                })
            }
            Some("enroll-surface") => {
                let principal_id =
                    PrincipalId::from_uuid(uuid_argument(&mut arguments, "principal id")?);
                let surface = arguments
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .map(SurfaceRef::new)
                    .ok_or_else(|| USAGE.to_owned())?;
                no_more_arguments(arguments)?;
                Ok(Self::EnrollSurface {
                    database,
                    principal_id,
                    surface,
                })
            }
            Some("enroll-node") => {
                let node_id = NodeId::from_uuid(uuid_argument(&mut arguments, "node id")?);
                let owner =
                    PrincipalId::from_uuid(uuid_argument(&mut arguments, "owner principal id")?);
                no_more_arguments(arguments)?;
                Ok(Self::EnrollNode {
                    database,
                    node_id,
                    owner,
                })
            }
            Some("create-task") => Self::parse_create_task(database, arguments),
            _ => Err(USAGE.to_owned()),
        }
    }

    fn parse_create_task(
        database: PathBuf,
        mut arguments: impl Iterator<Item = OsString>,
    ) -> Result<Self, String> {
        let task_id = TaskId::from_uuid(uuid_argument(&mut arguments, "task id")?);
        let principal_id = PrincipalId::from_uuid(uuid_argument(&mut arguments, "principal id")?);
        let node_id = NodeId::from_uuid(uuid_argument(&mut arguments, "node id")?);
        let target = arguments
            .next()
            .and_then(|value| value.into_string().ok())
            .map(TargetRef::new)
            .ok_or_else(|| USAGE.to_owned())?;
        no_more_arguments(arguments)?;
        Ok(Self::CreateTask {
            database,
            task: TaskSpec {
                task_id,
                principal_id,
                node_id,
                target,
            },
        })
    }
}

fn string_argument(arguments: &mut impl Iterator<Item = OsString>) -> Result<String, String> {
    arguments
        .next()
        .and_then(|value| value.into_string().ok())
        .ok_or_else(|| USAGE.to_owned())
}

fn uuid_argument(
    arguments: &mut impl Iterator<Item = OsString>,
    name: &str,
) -> Result<Uuid, String> {
    arguments
        .next()
        .and_then(|value| value.into_string().ok())
        .ok_or_else(|| USAGE.to_owned())?
        .parse()
        .map_err(|_| format!("{name} must be a UUID"))
}

fn no_more_arguments(mut arguments: impl Iterator<Item = OsString>) -> Result<(), String> {
    if arguments.next().is_some() {
        return Err(USAGE.to_owned());
    }
    Ok(())
}

#[derive(Serialize)]
struct EnrollmentCreated {
    token: EnrollmentToken,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyBootstrapCreated {
    token: PasskeyBootstrapToken,
    expires_at_ms: i64,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("renoa-coordinator: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let operation = Operation::parse(env::args_os())?;
    let database = match &operation {
        Operation::PairDevice { database, .. }
        | Operation::PairBrowser { database, .. }
        | Operation::RevokeBrowserLogins { database, .. }
        | Operation::Serve { database, .. }
        | Operation::BootstrapPasskey { database, .. }
        | Operation::EnrollSurface { database, .. }
        | Operation::EnrollNode { database, .. }
        | Operation::CreateTask { database, .. } => database,
    };
    let root = database
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| "coordinator database has no home".to_owned())?;
    renoa_home::RenoaHome::at(root)
        .and_then(|home| home.initialize())
        .map_err(|error| error.to_string())?;
    match operation {
        Operation::PairDevice { database, args } => pair_device::run(database, args).await,
        Operation::PairBrowser {
            database,
            principal_id,
        } => {
            let expires_at = SystemTime::now() + BROWSER_SETUP_LIFETIME;
            let token = renoa_control::BrowserSessions::open(database)
                .map_err(|error| error.to_string())?
                .create_pairing(principal_id, expires_at)
                .await
                .map_err(|error| error.to_string())?;
            let expires_at_ms = u64::try_from(
                expires_at
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_err(|error| error.to_string())?
                    .as_millis(),
            )
            .map_err(|error| error.to_string())?;
            write_json(&serde_json::json!({"token":token,"expiresAtMs":expires_at_ms}))
        }
        Operation::Serve {
            database,
            port,
            passkey_rp_id,
            passkey_origin,
            control_room,
        } => {
            serve::run(
                database,
                port,
                &passkey_rp_id,
                &passkey_origin,
                control_room.as_deref(),
            )
            .await
        }
        Operation::BootstrapPasskey {
            database,
            principal_id,
        } => create_passkey_bootstrap(database, principal_id).await,
        Operation::RevokeBrowserLogins {
            database,
            principal_id,
        } => {
            renoa_control::BrowserSessions::open(database)
                .map_err(|error| error.to_string())?
                .revoke(principal_id)
                .await
                .map_err(|error| error.to_string())?;
            write_json(&serde_json::json!({"revoked":true}))
        }
        Operation::EnrollSurface {
            database,
            principal_id,
            surface,
        } => {
            create_enrollment(
                database,
                PeerIdentity::Surface {
                    principal_id,
                    surface,
                },
            )
            .await
        }
        Operation::EnrollNode {
            database,
            node_id,
            owner,
        } => create_node_enrollment(database, node_id, owner).await,
        Operation::CreateTask { database, task } => create_task(database, task).await,
    }
}

async fn create_passkey_bootstrap(
    database: PathBuf,
    principal_id: PrincipalId,
) -> Result<(), String> {
    let coordinator = Coordinator::open(database).map_err(|error| error.to_string())?;
    let expires_at = SystemTime::now() + BROWSER_SETUP_LIFETIME;
    let token = coordinator
        .create_passkey_bootstrap(principal_id, expires_at)
        .await
        .map_err(|error| error.to_string())?;
    let expires_at_ms = i64::try_from(
        expires_at
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| "passkey bootstrap expiry predates Unix time".to_owned())?
            .as_millis(),
    )
    .map_err(|_| "passkey bootstrap expiry exceeds supported time".to_owned())?;
    write_json(&PasskeyBootstrapCreated {
        token,
        expires_at_ms,
    })
}

async fn create_enrollment(database: PathBuf, peer: PeerIdentity) -> Result<(), String> {
    let coordinator = Coordinator::open(database).map_err(|error| error.to_string())?;
    let token = coordinator
        .create_enrollment(peer, SystemTime::now() + ENROLLMENT_LIFETIME)
        .await
        .map_err(|error| error.to_string())?;
    write_json(&EnrollmentCreated { token })
}

async fn create_node_enrollment(
    database: PathBuf,
    node_id: NodeId,
    owner: PrincipalId,
) -> Result<(), String> {
    let coordinator = Coordinator::open(database).map_err(|error| error.to_string())?;
    let token = coordinator
        .create_node_enrollment(node_id, owner, SystemTime::now() + ENROLLMENT_LIFETIME)
        .await
        .map_err(|error| error.to_string())?;
    write_json(&EnrollmentCreated { token })
}

async fn create_task(database: PathBuf, task: TaskSpec) -> Result<(), String> {
    Coordinator::open(database)
        .map_err(|error| error.to_string())?
        .create_task(task)
        .await
        .map_err(|error| error.to_string())
}

fn write_json(value: &impl Serialize) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)
        .map_err(|error| format!("failed to serialize output: {error}"))?;
    writeln!(stdout).map_err(|error| format!("failed to write output: {error}"))?;
    stdout
        .flush()
        .map_err(|error| format!("failed to flush output: {error}"))
}

#[cfg(test)]
#[path = "renoa-coordinator/tests.rs"]
mod tests;
