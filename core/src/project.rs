//! Project links and the policy for interpreting GitHub's latest stable release.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

pub const WEBSITE: &str = "https://momentstays.linofish.com/";
pub const REPOSITORY: &str = "https://github.com/LinoFish/MomentStays";
pub const ISSUE_TRACKER: &str = "https://github.com/LinoFish/MomentStays/issues";
pub const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/LinoFish/MomentStays/releases/latest";

#[derive(Deserialize)]
pub(crate) struct ReleaseResponse {
    installed_version: String,
    http_status: u16,
    rate_limit_remaining: Option<String>,
    retry_after: Option<String>,
    body: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum ReleaseCheck {
    InvalidResponse,
    NoStableRelease,
    RateLimited,
    ServiceUnavailable,
    Current { release: Release },
    LocalNewer { release: Release },
    UpdateAvailable { release: Release },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Release {
    version: String,
    url: String,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

#[derive(Deserialize)]
struct GitHubError {
    message: String,
}

/// Compare dotted numeric product versions, with an optional v prefix and
/// SemVer suffixes. Only a stable remote version reaches the comparison.
fn version(value: &str) -> Option<(Vec<u64>, bool)> {
    let valid_suffix = |suffix: &str| {
        suffix.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    };
    let value = value.strip_prefix(['v', 'V']).unwrap_or(value);
    let (without_build, build) = value.split_once('+').unwrap_or((value, ""));
    let (numbers, prerelease) = without_build
        .split_once('-')
        .map_or((without_build, None), |(n, p)| (n, Some(p)));
    if (value.contains('+') && !valid_suffix(build))
        || prerelease.is_some_and(|suffix| !valid_suffix(suffix))
    {
        return None;
    }
    let mut parts: Vec<u64> = numbers
        .split('.')
        .map(|part| {
            if part.bytes().all(|byte| byte.is_ascii_digit()) {
                part.parse().ok()
            } else {
                None
            }
        })
        .collect::<Option<_>>()?;
    // 2.2 and 2.2.0 denote the same version.
    while parts.last() == Some(&0) {
        parts.pop();
    }
    Some((parts, prerelease.is_none()))
}

pub(crate) fn check_latest(input: ReleaseResponse) -> ReleaseCheck {
    match input.http_status {
        200 => {}
        404 => return ReleaseCheck::NoStableRelease,
        429 => return ReleaseCheck::RateLimited,
        403 if input.rate_limit_remaining.as_deref() == Some("0")
            || input.retry_after.is_some()
            || serde_json::from_str::<GitHubError>(&input.body)
                .is_ok_and(|error| error.message.to_ascii_lowercase().contains("rate limit")) =>
        {
            return ReleaseCheck::RateLimited;
        }
        _ => return ReleaseCheck::ServiceUnavailable,
    }
    let Ok(remote) = serde_json::from_str::<GitHubRelease>(&input.body) else {
        return ReleaseCheck::InvalidResponse;
    };
    if remote.draft || remote.prerelease {
        return ReleaseCheck::NoStableRelease;
    }
    let (Some(remote_version), Some(installed_version)) =
        (version(&remote.tag_name), version(&input.installed_version))
    else {
        return ReleaseCheck::InvalidResponse;
    };
    if !remote_version.1 {
        return ReleaseCheck::NoStableRelease;
    }

    // The validated tag is a single URL path segment. Build the link from our
    // official repository so response fields cannot choose a different site.
    let release = Release {
        version: remote.tag_name.trim_start_matches(['v', 'V']).into(),
        url: format!("{REPOSITORY}/releases/tag/{}", remote.tag_name),
    };
    match remote_version.cmp(&installed_version) {
        Ordering::Equal => ReleaseCheck::Current { release },
        Ordering::Less => ReleaseCheck::LocalNewer { release },
        Ordering::Greater => ReleaseCheck::UpdateAvailable { release },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(installed_version: &str, http_status: u16, body: &str) -> ReleaseCheck {
        check_latest(ReleaseResponse {
            installed_version: installed_version.into(),
            http_status,
            rate_limit_remaining: None,
            retry_after: None,
            body: body.into(),
        })
    }

    fn stable(tag: &str) -> String {
        json!({
            "tag_name": tag, "draft": false, "prerelease": false,
            "html_url": "https://example.com/untrusted"
        })
        .to_string()
    }

    #[test]
    fn compares_numeric_segments_and_uses_the_official_release_url() {
        assert_eq!(
            check("2.9.9", 200, &stable("v2.10.0")),
            ReleaseCheck::UpdateAvailable {
                release: Release {
                    version: "2.10.0".into(),
                    url: format!("{REPOSITORY}/releases/tag/v2.10.0"),
                },
            }
        );
        assert!(matches!(
            check("v2.10", 200, &stable("V2.10.0+mac")),
            ReleaseCheck::Current { .. }
        ));
        assert!(matches!(
            check("2.10.0", 200, &stable("2.9.9")),
            ReleaseCheck::LocalNewer { .. }
        ));
        assert!(matches!(
            check("2.10.0-rc.1", 200, &stable("v2.10.0")),
            ReleaseCheck::UpdateAvailable { .. }
        ));
    }

    #[test]
    fn excludes_drafts_and_prereleases() {
        for (draft, prerelease) in [(true, false), (false, true)] {
            let body = json!({"tag_name": "v3.0", "draft": draft, "prerelease": prerelease});
            assert_eq!(
                check("2.2.3", 200, &body.to_string()),
                ReleaseCheck::NoStableRelease
            );
        }
        assert_eq!(
            check("2.2.3", 200, &stable("v3.0-rc.1")),
            ReleaseCheck::NoStableRelease
        );
        assert_eq!(check("2.2.3", 404, ""), ReleaseCheck::NoStableRelease);
    }

    #[test]
    fn handles_malformed_data_and_http_errors() {
        for body in ["not JSON", "{}", &stable("v2..3"), &stable("v2.3+../x")] {
            assert_eq!(check("2.2.3", 200, body), ReleaseCheck::InvalidResponse);
        }
        assert_eq!(
            check("", 200, &stable("v2.2.3")),
            ReleaseCheck::InvalidResponse
        );
        assert_eq!(check("2.2.3", 429, ""), ReleaseCheck::RateLimited);
        assert_eq!(
            check("2.2.3", 403, r#"{"message":"Secondary rate limit"}"#),
            ReleaseCheck::RateLimited
        );
        for status in [403, 503] {
            assert_eq!(check("2.2.3", status, ""), ReleaseCheck::ServiceUnavailable);
        }
        for (rate_limit_remaining, retry_after) in [(Some("0"), None), (None, Some("60"))] {
            assert_eq!(
                check_latest(ReleaseResponse {
                    installed_version: "2.2.3".into(),
                    http_status: 403,
                    rate_limit_remaining: rate_limit_remaining.map(str::to_owned),
                    retry_after: retry_after.map(str::to_owned),
                    body: String::new(),
                }),
                ReleaseCheck::RateLimited
            );
        }
    }
}
