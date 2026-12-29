//! Published static sites listed and unpublished through the owner's Host
//! routes; the site gateway serves them.

use renoa_local::{PublishedSite, SiteError, Sites};
use renoa_protocol::PrincipalId;
use serde::Serialize;
use serde_json::json;

use super::{
    gateway_link,
    reply::{BAD_REQUEST, NOT_FOUND, Reply, UNAVAILABLE, log},
};

/// One published site as its owner sees it, with the full gateway link when
/// the gateway origin is configured.
#[derive(Serialize)]
struct SiteView<'a> {
    #[serde(flatten)]
    site: &'a PublishedSite,
    /// `<origin><path>`; omitted while the site gateway is not turned on.
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

fn site_view<'a>(site: &'a PublishedSite, origin: Option<&str>) -> SiteView<'a> {
    SiteView {
        site,
        url: gateway_link(origin, &site.path),
    }
}

pub(super) async fn list(sites: &Sites, principal: PrincipalId, origin: Option<&str>) -> Reply {
    match sites.list(principal.as_uuid()).await {
        Ok(list) => {
            let views: Vec<_> = list.iter().map(|site| site_view(site, origin)).collect();
            Reply::json(&json!({ "sites": views }))
        }
        Err(error) => failure(&error),
    }
}

pub(super) async fn unpublish(sites: &Sites, principal: PrincipalId, name: &str) -> Reply {
    match sites.unpublish(principal.as_uuid(), name).await {
        Ok(unpublished) => Reply::json(&json!({ "name": name, "unpublished": unpublished })),
        Err(error) => failure(&error),
    }
}

fn failure(error: &SiteError) -> Reply {
    match error {
        SiteError::InvalidName => {
            Reply::failure(BAD_REQUEST, "invalid_request", &error.to_string())
        }
        SiteError::NotFound => Reply::failure(NOT_FOUND, "site_not_found", &error.to_string()),
        _ => {
            log("sites", &error.to_string());
            Reply::failure(
                UNAVAILABLE,
                "host_unavailable",
                "The published site could not be read. Try again in a moment.",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SiteView, site_view};

    fn site() -> renoa_local::PublishedSite {
        renoa_local::PublishedSite {
            name: "demo".to_owned(),
            agent_id: "00000000-0000-0000-0000-000000000000".to_owned(),
            source_folder: "dist".to_owned(),
            file_count: 3,
            total_bytes: 12,
            published_at_ms: 0,
            path: "/sites/demo/".to_owned(),
        }
    }

    #[test]
    fn a_configured_origin_builds_the_full_gateway_link() {
        let site = site();
        let view: SiteView<'_> = site_view(&site, Some("https://sites.example.com"));
        assert_eq!(
            view.url.as_deref(),
            Some("https://sites.example.com/sites/demo/")
        );
        let json = serde_json::to_value(&view).expect("json");
        assert_eq!(
            json["url"].as_str(),
            Some("https://sites.example.com/sites/demo/")
        );
    }

    #[test]
    fn an_origin_with_a_trailing_slash_never_doubles_it() {
        let site = site();
        let view: SiteView<'_> = site_view(&site, Some("https://sites.example.com/"));
        assert_eq!(
            view.url.as_deref(),
            Some("https://sites.example.com/sites/demo/")
        );
    }

    #[test]
    fn no_origin_omits_the_url_field() {
        let site = site();
        for origin in [None, Some(""), Some("/")] {
            let view: SiteView<'_> = site_view(&site, origin);
            assert_eq!(view.url, None, "{origin:?}");
            let json = serde_json::to_value(&view).expect("json");
            assert!(json.get("url").is_none(), "{origin:?}: {json}");
        }
    }
}
