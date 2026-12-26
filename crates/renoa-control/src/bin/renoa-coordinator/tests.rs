use std::path::Path;

use super::*;

fn serve(control_room: Option<&str>) -> Result<Operation, String> {
    let home = tempfile::tempdir().expect("home directory");
    let mut arguments: Vec<OsString> = vec!["renoa-coordinator".into(), "serve".into()];
    arguments.push(home.path().into());
    arguments.extend(["7818", "localhost", "http://localhost"].map(OsString::from));
    arguments.extend(control_room.map(OsString::from));
    Operation::parse(arguments.into_iter())
}

#[test]
fn the_control_room_directory_is_optional_and_must_be_absolute() {
    assert!(matches!(
        serve(None),
        Ok(Operation::Serve {
            control_room: None,
            ..
        })
    ));
    assert!(matches!(
        serve(Some("/opt/renoa/control-room")),
        Ok(Operation::Serve { control_room: Some(path), .. })
            if path == Path::new("/opt/renoa/control-room")
    ));
    assert!(serve(Some("control-room")).is_err());
}

#[test]
fn pair_device_parses_origin_optional_principal_and_json_flag() {
    let home = tempfile::tempdir().expect("home directory");
    let principal = PrincipalId::new();

    let parsed = Operation::parse(
        [
            OsString::from("renoa-coordinator"),
            OsString::from("pair-device"),
            home.path().into(),
            OsString::from("https://renoa.live/"),
        ]
        .into_iter(),
    )
    .expect("origin only");
    assert!(matches!(
        parsed,
        Operation::PairDevice { args, .. }
            if args.origin == "https://renoa.live" && args.principal_id.is_none() && !args.json
    ));

    let with_principal = Operation::parse(
        [
            OsString::from("renoa-coordinator"),
            OsString::from("pair-device"),
            home.path().into(),
            OsString::from("https://renoa.live"),
            OsString::from(principal.to_string()),
            OsString::from("--json"),
        ]
        .into_iter(),
    )
    .expect("origin, principal, json");
    assert!(matches!(
        with_principal,
        Operation::PairDevice { args, .. }
            if args.origin == "https://renoa.live" && args.principal_id == Some(principal) && args.json
    ));

    let insecure = Operation::parse(
        [
            OsString::from("renoa-coordinator"),
            OsString::from("pair-device"),
            home.path().into(),
            OsString::from("http://renoa.live"),
        ]
        .into_iter(),
    );
    assert!(insecure.is_err());
}
