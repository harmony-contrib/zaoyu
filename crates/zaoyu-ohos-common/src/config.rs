//! System theme and locale reading helpers for OpenHarmony abilities.

/// System color scheme preference reported by the OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemTheme {
    Dark,
    Light,
}

/// Snapshot of system theme and language reported by an ability.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemConfig {
    pub theme: Option<SystemTheme>,
    pub language: Option<String>,
}

/// Normalize a raw locale string (`zh_Hans_CN` -> `zh-Hans-CN`), returning `None` if empty.
pub fn normalized_language_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.replace('_', "-"))
}

/// Returns `true` when `tag` starts with the Chinese primary language subtag (`zh`).
pub fn is_chinese_locale(tag: &str) -> bool {
    let trimmed = tag.trim();
    trimmed.eq_ignore_ascii_case("zh")
        || trimmed.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("zh-") || prefix.eq_ignore_ascii_case("zh_"))
}

/// Returns `true` when `tag` explicitly denotes Traditional Chinese (`zh-Hant`, `zh-TW`, `zh-HK`, `zh-MO`).
pub fn is_traditional_chinese(tag: &str) -> bool {
    let Some(normalized) = normalized_language_tag(tag) else {
        return false;
    };
    if !is_chinese_locale(&normalized) {
        return false;
    }
    normalized.split('-').skip(1).any(|sub| {
        sub.eq_ignore_ascii_case("hant")
            || sub.eq_ignore_ascii_case("tw")
            || sub.eq_ignore_ascii_case("hk")
            || sub.eq_ignore_ascii_case("mo")
    })
}

#[cfg(target_env = "ohos")]
pub fn read_system_config(ability: &openharmony_ability::OpenHarmonyApp) -> SystemConfig {
    let cfg = ability.config();
    let theme = match cfg.color_mode {
        openharmony_ability::ColorMode::Dark => Some(SystemTheme::Dark),
        openharmony_ability::ColorMode::Light => Some(SystemTheme::Light),
        _ => None,
    };
    let language = normalized_language_tag(&cfg.language).or_else(|| sys_locale::get_locale().and_then(|s| normalized_language_tag(&s)));
    SystemConfig { theme, language }
}

/// Returns `true` when the ability reports dark mode or has no preference set.
#[cfg(target_env = "ohos")]
pub fn prefers_dark(ability: &openharmony_ability::OpenHarmonyApp) -> bool {
    !matches!(ability.config().color_mode, openharmony_ability::ColorMode::Light)
}

/// Map the ability's current color mode to an `egui::Theme`.
#[cfg(target_env = "ohos")]
pub fn system_egui_theme(ability: &openharmony_ability::OpenHarmonyApp) -> Option<egui::Theme> {
    match ability.config().color_mode {
        openharmony_ability::ColorMode::Dark => Some(egui::Theme::Dark),
        openharmony_ability::ColorMode::Light => Some(egui::Theme::Light),
        _ => None,
    }
}

/// Return the ability's normalized system language tag, falling back to `sys-locale`.
#[cfg(target_env = "ohos")]
pub fn system_language(ability: &openharmony_ability::OpenHarmonyApp) -> Option<String> {
    read_system_config(ability).language
}

/// Return the ability's language list (falling back to `sys-locale::get_locales()`).
#[cfg(target_env = "ohos")]
pub fn system_languages(ability: &openharmony_ability::OpenHarmonyApp) -> Vec<String> {
    match normalized_language_tag(&ability.config().language) {
        Some(lang) => vec![lang],
        None => sys_locale::get_locales().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_chinese_locale, is_traditional_chinese, normalized_language_tag};

    #[test]
    fn normalizes_and_classifies_locales() {
        assert_eq!(normalized_language_tag("  "), None);
        assert_eq!(normalized_language_tag("zh_Hans_CN").as_deref(), Some("zh-Hans-CN"));
        assert!(is_chinese_locale("zh"));
        assert!(is_chinese_locale("zh-CN"));
        assert!(is_chinese_locale("ZH_Hans_CN"));
        assert!(!is_chinese_locale("en-US"));
        assert!(!is_chinese_locale("zhx-CN"));
        assert!(is_traditional_chinese("zh-Hant-TW"));
        assert!(is_traditional_chinese("zh_HK"));
        assert!(!is_traditional_chinese("zh-Hans-CN"));
    }
}
