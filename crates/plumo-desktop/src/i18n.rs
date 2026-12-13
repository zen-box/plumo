//! Desktop translations. English literals double as keys and fallback text.

use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::LazyLock};

type Messages = HashMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Locale {
    ZhCn,
    En,
    ZhTw,
    Ja,
    Ko,
    De,
    Fr,
    Es,
    Pt,
    Ru,
}

impl Default for Locale {
    fn default() -> Self {
        Self::detect()
    }
}

impl Locale {
    pub const ALL: [Self; 10] = [
        Self::ZhCn,
        Self::En,
        Self::ZhTw,
        Self::Ja,
        Self::Ko,
        Self::De,
        Self::Fr,
        Self::Es,
        Self::Pt,
        Self::Ru,
    ];

    pub fn detect() -> Self {
        Self::from_tag(&sys_locale::get_locale().unwrap_or_default())
    }

    fn from_tag(tag: &str) -> Self {
        let tag = tag.trim().to_ascii_lowercase();
        let mut parts = tag.split(['-', '_', '.', '@']);
        match parts.next().unwrap_or_default() {
            "" => Self::ZhCn,
            "zh" => {
                for part in parts {
                    match part {
                        "hans" => return Self::ZhCn,
                        "hant" | "tw" | "hk" | "mo" => return Self::ZhTw,
                        _ => {}
                    }
                }
                Self::ZhCn
            }
            "ja" => Self::Ja,
            "ko" => Self::Ko,
            "de" => Self::De,
            "fr" => Self::Fr,
            "es" => Self::Es,
            "pt" => Self::Pt,
            "ru" => Self::Ru,
            _ => Self::En,
        }
    }

    pub fn toggle(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    fn metadata(self) -> (&'static str, &'static str) {
        match self {
            Self::ZhCn => ("zh-CN", "简体中文"),
            Self::En => ("en", "English"),
            Self::ZhTw => ("zh-TW", "繁體中文"),
            Self::Ja => ("ja", "日本語"),
            Self::Ko => ("ko", "한국어"),
            Self::De => ("de", "Deutsch"),
            Self::Fr => ("fr", "Français"),
            Self::Es => ("es", "Español"),
            Self::Pt => ("pt", "Português"),
            Self::Ru => ("ru", "Русский"),
        }
    }

    pub fn code(self) -> &'static str {
        self.metadata().0
    }

    pub fn native_name(self) -> &'static str {
        self.metadata().1
    }

    pub fn apply(self) {
        gpui_kit::component::set_locale(self.code());
    }

    fn messages(self) -> Option<&'static Messages> {
        macro_rules! catalog {
            ($file:literal) => {{
                static DATA: LazyLock<Messages> = LazyLock::new(|| {
                    serde_json::from_str(include_str!(concat!("i18n/", $file, ".json")))
                        .unwrap_or_default()
                });
                Some(&*DATA)
            }};
        }
        match self {
            Self::ZhCn | Self::En => None,
            Self::ZhTw => catalog!("zh-TW"),
            Self::Ja => catalog!("ja"),
            Self::Ko => catalog!("ko"),
            Self::De => catalog!("de"),
            Self::Fr => catalog!("fr"),
            Self::Es => catalog!("es"),
            Self::Pt => catalog!("pt"),
            Self::Ru => catalog!("ru"),
        }
    }

    pub fn t<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        if self == Self::ZhCn {
            return zh;
        }
        self.messages()
            .and_then(|messages| messages.get(en))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(en)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_tags_and_preferences() {
        for tag in ["zh-Hant", "zh_HK.UTF-8", "zh-TW", "zh-MO"] {
            assert_eq!(Locale::from_tag(tag), Locale::ZhTw);
        }
        assert_eq!(Locale::from_tag("zh-Hans-HK"), Locale::ZhCn);
        assert_eq!(Locale::from_tag("pt_BR"), Locale::Pt);
        assert_eq!(Locale::from_tag("nl-NL"), Locale::En);
        assert_eq!(
            serde_json::from_str::<Locale>(r#""zh-cn""#).unwrap(),
            Locale::ZhCn
        );
        assert_eq!(
            serde_json::from_str::<Locale>(r#""en""#).unwrap(),
            Locale::En
        );
        for locale in Locale::ALL {
            assert_eq!(Locale::from_tag(locale.code()), locale);
        }
    }

    #[test]
    fn catalog_keys_and_fallback() {
        let reference = Locale::Ja.messages().unwrap();
        assert!(reference.contains_key("Sync failed"));
        assert_eq!(Locale::ZhCn.t("设置", "Settings"), "设置");
        for locale in Locale::ALL {
            let Some(data) = locale.messages() else {
                continue;
            };
            assert_eq!(data.len(), reference.len(), "{locale:?}");
            assert!(
                reference
                    .keys()
                    .all(|key| data.get(key).is_some_and(|v| !v.is_empty()))
            );
            assert_eq!(locale.t("未知", "missing"), "missing");
            assert_ne!(locale.t("设置", "Settings"), "Settings");
        }
    }
}
