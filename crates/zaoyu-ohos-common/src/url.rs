//! Safe external URL validation and OpenHarmony `UrlPlugin` dispatch.

/// Returns `true` for HTTP, HTTPS, and `mailto:` URLs only.
pub fn is_allowed_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://") || trimmed.starts_with("http://") || trimmed.starts_with("mailto:")
}

/// Open an external HTTP/HTTPS/mailto URL via OpenHarmony's `UrlPlugin` asynchronously.
#[cfg(target_env = "ohos")]
pub fn open_url(ability: &openharmony_ability::OpenHarmonyApp, url: &str) -> Result<(), String> {
    open_url_reporting(ability, url, |error| log::warn!("Open URL failed: {error}"))
}

/// Open an external URL asynchronously, invoking `on_error` if the bridge returns an error.
#[cfg(target_env = "ohos")]
pub fn open_url_reporting(
    ability: &openharmony_ability::OpenHarmonyApp,
    url: &str,
    on_error: impl FnOnce(String) + Send + 'static,
) -> Result<(), String> {
    use winit::platform::ohos::{plugins::url::UrlExt as _, task};

    let trimmed = url.trim();
    if !is_allowed_url(trimmed) {
        return Err("Only HTTP, HTTPS and mailto links can be opened".into());
    }
    let future = ability.open_url(trimmed);
    task::spawn(async move {
        if let Err(error) = future.await {
            on_error(error.to_string());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_allowed_url;

    #[test]
    fn allows_only_http_https_and_mailto() {
        assert!(is_allowed_url("https://example.com"));
        assert!(is_allowed_url("http://example.com/docs"));
        assert!(is_allowed_url("mailto:support@example.com"));
        assert!(!is_allowed_url("file:///etc/passwd"));
        assert!(!is_allowed_url("javascript:alert(1)"));
        assert!(!is_allowed_url(""));
    }
}
