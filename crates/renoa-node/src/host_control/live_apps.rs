//! Owner Host control routes for live apps (`GET /v1/host/apps`,
//! `POST /v1/host/apps/{name}/stop`).

use renoa_local::{AppError, Apps, LiveApp};
use renoa_protocol::PrincipalId;
use serde::Serialize;
use serde_json::json;

use super::{
    gateway_link,
    reply::{BAD_REQUEST, NOT_FOUND, Reply, UNAVAILABLE, log},
};

const FORBIDDEN: u16 = 403;

#[derive(Serialize)]
struct LiveAppView<'a> {
    #[serde(flatten)]
    app: &'a LiveApp,
    path: String,
    /// `<origin><path>`; omitted while the site gateway is not turned on.
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

fn app_view<'a>(app: &'a LiveApp, origin: Option<&str>) -> LiveAppView<'a> {
    let path = format!("/apps/{}/", app.name);
    LiveAppView {
        app,
        url: gateway_link(origin, &path),
        path,
    }
}

pub(super) async fn list(apps: &Apps, principal: PrincipalId, origin: Option<&str>) -> Reply {
    match apps.list(Some(principal.as_uuid())).await {
        Ok(list) => {
            let views: Vec<_> = list.iter().map(|app| app_view(app, origin)).collect();
            Reply::json(&json!({ "apps": views }))
        }
        Err(error) => failure(&error),
    }
}

pub(super) async fn stop(
    apps: &Apps,
    principal: PrincipalId,
    name: &str,
    origin: Option<&str>,
) -> Reply {
    match apps.stop_for(name, Some(principal.as_uuid())).await {
        Ok(app) => Reply::json(&app_view(&app, origin)),
        Err(error) => failure(&error),
    }
}

fn failure(error: &AppError) -> Reply {
    match error {
        AppError::InvalidName | AppError::InvalidFolder(_) | AppError::InvalidCommand => {
            Reply::failure(BAD_REQUEST, "invalid_request", &error.to_string())
        }
        AppError::NotFound => Reply::failure(NOT_FOUND, "app_not_found", &error.to_string()),
        AppError::PermissionDenied => Reply::failure(FORBIDDEN, "forbidden", &error.to_string()),
        AppError::NoAvailablePort
        | AppError::SupervisorUnavailable(_)
        | AppError::StartupFailed { .. }
        | AppError::Failed { .. } => {
            log("apps", &error.to_string());
            Reply::failure(UNAVAILABLE, "apps_unavailable", &error.to_string())
        }
        _ => {
            log("apps", &error.to_string());
            Reply::failure(
                UNAVAILABLE,
                "apps_unavailable",
                "The Host could not update live apps.",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use renoa_local::{AppState, LiveApp};

    use super::{LiveAppView, app_view};

    fn app() -> LiveApp {
        LiveApp {
            name: "demo".to_owned(),
            agent_id: "00000000-0000-0000-0000-000000000000".to_owned(),
            source_folder: "dist".to_owned(),
            command: "python -m http.server".to_owned(),
            port: 20001,
            state: AppState::Running,
            failure_reason: None,
            updated_at_ms: 0,
            last_active_ms: 0,
        }
    }

    #[test]
    fn a_configured_origin_builds_the_full_gateway_link() {
        let app = app();
        let view: LiveAppView<'_> = app_view(&app, Some("https://sites.example.com"));
        assert_eq!(view.path, "/apps/demo/");
        assert_eq!(
            view.url.as_deref(),
            Some("https://sites.example.com/apps/demo/")
        );
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(
            json["url"].as_str(),
            Some("https://sites.example.com/apps/demo/")
        );
    }

    #[test]
    fn an_origin_with_a_trailing_slash_never_doubles_it() {
        let app = app();
        let view: LiveAppView<'_> = app_view(&app, Some("https://sites.example.com/"));
        assert_eq!(
            view.url.as_deref(),
            Some("https://sites.example.com/apps/demo/")
        );
    }

    #[test]
    fn no_origin_omits_the_url_field() {
        let app = app();
        for origin in [None, Some(""), Some("/")] {
            let view: LiveAppView<'_> = app_view(&app, origin);
            assert_eq!(view.url, None, "{origin:?}");
            let json = serde_json::to_value(&view).expect("json");
            assert!(json.get("url").is_none(), "{origin:?}: {json}");
        }
    }
}
