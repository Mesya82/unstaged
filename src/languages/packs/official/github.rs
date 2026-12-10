use std::{io::Read, time::Duration};

use serde::Deserialize;
use ureq::{
    Agent, Body,
    http::{Response, header::LOCATION},
    tls::{RootCerts, TlsConfig},
};
use url::Url;

use crate::repository::Result;

const REPOSITORY: &str = "Mesya82/unstaged";
const RELEASES_LIMIT: u64 = 2 * 1024 * 1024;
const REDIRECT_LIMIT: usize = 3;

#[derive(Deserialize)]
pub(super) struct Release {
    pub(super) tag_name: String,
    pub(super) draft: bool,
    pub(super) published_at: Option<String>,
    pub(super) assets: Vec<Asset>,
}

#[derive(Deserialize)]
pub(super) struct Asset {
    pub(super) name: String,
    pub(super) size: u64,
    pub(super) digest: Option<String>,
    pub(super) state: String,
}

pub(super) fn agent() -> Agent {
    #[allow(deprecated, reason = "Reuse the ring provider already linked by GPUI.")]
    let provider = rustls::crypto::ring::default_provider().into();
    Agent::config_builder()
        .max_redirects(0)
        .https_only(true)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_body(Some(Duration::from_secs(5)))
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(provider)
                .build(),
        )
        .build()
        .into()
}

pub(super) fn releases(agent: &Agent) -> Result<Vec<Release>> {
    // shortcut: the 20 most recent releases, add pagination if pack releases routinely fall outside this window.
    let url = Url::parse(&format!(
        "https://api.github.com/repos/{REPOSITORY}/releases?per_page=20"
    ))
    .expect("official releases URL");
    let response = get(agent, url, "application/vnd.github+json")?;
    let bytes = read_bounded(response, RELEASES_LIMIT)?;
    serde_json::from_slice(&bytes).map_err(|error| format!("Invalid GitHub release list. {error}"))
}

pub(super) fn asset_url(tag: &str, filename: &str) -> Url {
    let mut url = Url::parse(&format!(
        "https://github.com/{REPOSITORY}/releases/download"
    ))
    .expect("official release download URL");
    url.path_segments_mut()
        .expect("official URL supports paths")
        .extend([tag, filename]);
    url
}

pub(super) fn get(agent: &Agent, mut url: Url, accept: &str) -> Result<Response<Body>> {
    for redirects in 0..=REDIRECT_LIMIT {
        if !allowed_url(&url) {
            return Err("GitHub redirected the request to an unexpected address.".into());
        }
        let response = agent
            .get(url.as_str())
            .header(
                "User-Agent",
                concat!("Unstaged/", env!("CARGO_PKG_VERSION")),
            )
            .header("Accept", accept)
            .call()
            .map_err(|error| format!("Could not reach GitHub. {error}"))?;
        if response.status().as_u16() == 200 {
            return Ok(response);
        }
        if response.status().is_redirection() && redirects < REDIRECT_LIMIT {
            url = response
                .headers()
                .get(LOCATION)
                .and_then(|location| location.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .ok_or("GitHub returned an invalid redirect.")?;
            continue;
        }
        let status = response.status().as_u16();
        return Err(format!(
            "GitHub could not complete the request (HTTP {status})."
        ));
    }
    unreachable!("redirect loop always returns on its final request")
}

pub(super) fn read_bounded(response: Response<Body>, max_bytes: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the GitHub response. {error}"))?;
    if bytes.len() as u64 > max_bytes {
        return Err("The GitHub response is larger than expected.".into());
    }
    Ok(bytes)
}

fn allowed_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "api.github.com"
                    | "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

#[cfg(test)]
#[test]
fn follows_only_https_github_release_hosts() {
    for (url, allowed) in [
        (
            "https://api.github.com/repos/Mesya82/unstaged/releases",
            true,
        ),
        (
            "https://release-assets.githubusercontent.com/asset?signature=123",
            true,
        ),
        ("http://github.com/download", false),
        ("https://github.com.example.com/download", false),
        ("https://github.com@127.0.0.1/download", false),
        ("https://test@github.com/download", false),
        ("https://github.com:8080/download", false),
    ] {
        assert_eq!(allowed_url(&Url::parse(url).unwrap()), allowed, "{url}");
    }
}
