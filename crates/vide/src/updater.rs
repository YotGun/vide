//! Manual "check for updates": asks GitHub for the latest published release and compares it with
//! the running version. Nothing is downloaded or installed; an available update is surfaced as a
//! link to its release page. Runs only when the user clicks the button — vide makes no network
//! requests on its own.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/YotGun/vide/releases/latest";
/// Release pages must live under this prefix; anything else from the API is ignored.
const RELEASES_PAGE: &str = "https://github.com/YotGun/vide/releases";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    Available {
        version: String,
        url: String,
    },
    /// The repository has no published (non-draft, non-prerelease) release yet.
    NoReleases,
}

/// Blocking; call from a background thread.
pub fn check() -> Result<UpdateStatus, String> {
    // *ring* is deprecated in rustls only for lacking post-quantum key exchange, which doesn't
    // matter for reading public release metadata; it keeps cmake/NASM out of every build.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        // GitHub rejects requests without a User-Agent. Only the version is sent.
        .user_agent(format!("vide/{CURRENT_VERSION}"))
        .build()
        .into();
    let mut resp = agent
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("network error: {e}"))?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Ok(UpdateStatus::NoReleases),
        403 | 429 => return Err("GitHub rate limit reached, try again later".into()),
        s => return Err(format!("GitHub returned HTTP {s}")),
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("could not read response: {e}"))?;
    evaluate(&body, CURRENT_VERSION)
}

/// Compares a `releases/latest` API response against `current`.
fn evaluate(body: &str, current: &str) -> Result<UpdateStatus, String> {
    let json: Value = serde_json::from_str(body).map_err(|e| format!("invalid response: {e}"))?;
    let tag = json
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or("response has no tag_name")?;
    if json.get("draft").and_then(Value::as_bool) == Some(true)
        || json.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        // `releases/latest` never returns these, but don't offer one if it ever does.
        return Ok(UpdateStatus::UpToDate);
    }
    let latest = parse_version(tag).ok_or_else(|| format!("unrecognised release tag {tag:?}"))?;
    let running =
        parse_version(current).ok_or_else(|| format!("bad running version {current:?}"))?;
    if latest <= running {
        return Ok(UpdateStatus::UpToDate);
    }
    let url = json
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with(&format!("{RELEASES_PAGE}/")))
        .map_or_else(|| format!("{RELEASES_PAGE}/latest"), str::to_string);
    Ok(UpdateStatus::Available {
        version: latest.to_string(),
        url,
    })
}

fn parse_version(s: &str) -> Option<semver::Version> {
    let s = s.trim();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    semver::Version::parse(s).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/YotGun/vide/releases/tag/{tag}","draft":false,"prerelease":false,"assets":[]}}"#
        )
    }

    #[test]
    fn newer_release_is_offered_with_its_page() {
        assert_eq!(
            evaluate(&release("v0.3.0"), "0.2.0"),
            Ok(UpdateStatus::Available {
                version: "0.3.0".into(),
                url: "https://github.com/YotGun/vide/releases/tag/v0.3.0".into(),
            })
        );
    }

    #[test]
    fn compares_numerically_not_lexically() {
        assert!(matches!(
            evaluate(&release("v0.10.0"), "0.9.1"),
            Ok(UpdateStatus::Available { .. })
        ));
        assert_eq!(
            evaluate(&release("v0.9.1"), "0.10.0"),
            Ok(UpdateStatus::UpToDate)
        );
    }

    #[test]
    fn same_or_older_is_up_to_date() {
        assert_eq!(
            evaluate(&release("v0.2.0"), "0.2.0"),
            Ok(UpdateStatus::UpToDate)
        );
        assert_eq!(
            evaluate(&release("0.1.5"), "0.2.0"),
            Ok(UpdateStatus::UpToDate)
        );
    }

    #[test]
    fn tag_without_v_prefix_is_accepted() {
        assert!(matches!(
            evaluate(&release("1.0.0"), "0.2.0"),
            Ok(UpdateStatus::Available { .. })
        ));
    }

    #[test]
    fn malformed_tag_or_body_is_an_error() {
        assert!(evaluate(&release("nightly"), "0.2.0").is_err());
        assert!(evaluate("not json", "0.2.0").is_err());
        assert!(evaluate(r#"{"name":"x"}"#, "0.2.0").is_err());
    }

    #[test]
    fn foreign_release_url_falls_back_to_repo_page() {
        let body = r#"{"tag_name":"v9.0.0","html_url":"https://evil.example/vide"}"#;
        assert_eq!(
            evaluate(body, "0.2.0"),
            Ok(UpdateStatus::Available {
                version: "9.0.0".into(),
                url: "https://github.com/YotGun/vide/releases/latest".into(),
            })
        );
    }

    /// Hits the real GitHub API: `cargo test -p vide updater -- --ignored`.
    #[test]
    #[ignore = "network"]
    fn live_check_completes() {
        let r = check();
        eprintln!("live update check: {r:?}");
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn prerelease_is_never_offered() {
        let body = r#"{"tag_name":"v9.0.0","prerelease":true}"#;
        assert_eq!(evaluate(body, "0.2.0"), Ok(UpdateStatus::UpToDate));
    }
}
