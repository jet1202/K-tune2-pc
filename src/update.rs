//! New version check against the GitHub releases of K-tune (pre-releases are ignored).

use serde_json::Value;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/virtual-ict-lab/K-tune2-pc/releases/latest";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub struct Release {
    /// Without the leading "v", e.g. "0.6.0".
    pub version: String,
    /// Release page.
    pub url: String,
}

/// The latest release when it is newer than this build.
pub fn check() -> Result<Option<Release>, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build();
    let v: Value = agent
        .get(LATEST)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "K-tune")
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let url = v["html_url"].as_str().unwrap_or_default().to_string();
    if version.is_empty() || !url.starts_with("https://github.com/") {
        return Ok(None);
    }
    Ok(newer(&version, &current()).then_some(Release { version, url }))
}

/// This build's version. Debug builds can pretend to be older (KTUNE_PRETEND_VERSION) to try
/// the notice.
fn current() -> String {
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("KTUNE_PRETEND_VERSION") {
        return v;
    }
    CURRENT.to_string()
}

fn parts(v: &str) -> Vec<u64> {
    // "1.2.3-beta" -> [1, 2, 3]
    v.split(['-', '+']).next().unwrap_or_default().split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// True when version `a` is newer than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    let (mut x, mut y) = (parts(a), parts(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare() {
        assert!(newer("0.5.2", "0.5.1"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.99.0"));
        assert!(!newer("0.5.1", "0.5.1"));
        assert!(!newer("0.5.0", "0.5.1"));
        assert!(!newer("0.5.1-beta", "0.5.1"));
    }
}
