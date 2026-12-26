use std::{
    ffi::OsString,
    io::{self, IsTerminal as _, Write as _},
    path::PathBuf,
    time::SystemTime,
};

use renoa_control::{
    Coordinator, DEVICE_PAIRING_LIFETIME, DevicePairingToken, QrMatrix, pairing_uri,
    parse_pairing_origin,
};
use renoa_protocol::PrincipalId;
use serde::Serialize;

use super::{USAGE, write_json};

pub(super) struct PairDeviceArgs {
    pub(super) origin: String,
    pub(super) principal_id: Option<PrincipalId>,
    pub(super) json: bool,
}

pub(super) fn parse_args(
    arguments: impl Iterator<Item = OsString>,
) -> Result<PairDeviceArgs, String> {
    let mut origin = None;
    let mut principal_id = None;
    let mut json = false;
    for raw in arguments {
        let arg = raw.into_string().map_err(|_| USAGE.to_owned())?;
        if arg == "--json" {
            if json {
                return Err(USAGE.to_owned());
            }
            json = true;
        } else if origin.is_none() {
            origin = Some(parse_pairing_origin(&arg).map_err(|error| error.to_string())?);
        } else if principal_id.is_none() {
            let uuid = arg
                .parse()
                .map_err(|_| "principal id must be a UUID".to_owned())?;
            principal_id = Some(PrincipalId::from_uuid(uuid));
        } else {
            return Err(USAGE.to_owned());
        }
    }
    let Some(origin) = origin else {
        return Err(USAGE.to_owned());
    };
    Ok(PairDeviceArgs {
        origin,
        principal_id,
        json,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DevicePairingJson {
    uri: String,
    origin: String,
    token: DevicePairingToken,
    expires_at_ms: i64,
}

pub(super) async fn run(database: PathBuf, args: PairDeviceArgs) -> Result<(), String> {
    let coordinator = Coordinator::open(database).map_err(|error| error.to_string())?;
    let principal_id = match args.principal_id {
        Some(id) => id,
        None => coordinator
            .sole_principal()
            .await
            .map_err(|error| error.to_string())?,
    };
    let now = SystemTime::now();
    let expires_at = now
        .checked_add(DEVICE_PAIRING_LIFETIME)
        .ok_or_else(|| "device pairing expiry overflow".to_owned())?;
    let (token, expires_at_ms) = coordinator
        .create_device_pairing(principal_id, expires_at)
        .await
        .map_err(|error| error.to_string())?;
    let uri = pairing_uri(&args.origin, &token).map_err(|error| error.to_string())?;
    if args.json {
        return write_json(&DevicePairingJson {
            uri,
            origin: args.origin,
            token,
            expires_at_ms,
        });
    }
    let qr = QrMatrix::encode(&uri).map_err(|error| error.to_string())?;
    let mut stdout = io::stdout().lock();
    let ansi = stdout.is_terminal();
    writeln!(stdout, "Scan with Renoa or your phone camera:")
        .and_then(|()| writeln!(stdout))
        .and_then(|()| write!(stdout, "{}", qr.render_terminal(ansi)))
        .and_then(|()| writeln!(stdout))
        .and_then(|()| writeln!(stdout, "Link: {uri}"))
        .and_then(|()| writeln!(stdout, "Expires in 5 minutes (single use)."))
        .and_then(|()| stdout.flush())
        .map_err(|error| format!("failed to write output: {error}"))
}
