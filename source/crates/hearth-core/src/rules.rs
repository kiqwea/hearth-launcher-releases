//! Правила из JSON версий Mojang: «эта библиотека или аргумент только для Windows»,
//! «только для демо-режима» и т. п.
//!
//! Логика как у официального лаунчера: если правил нет, разрешено. Если есть,
//! по умолчанию запрещено, и каждое подходящее правило перезаписывает решение
//! своим `action`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Allow,
    Disallow,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Rule {
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<OsRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct OsRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
}

/// Включённые «фичи» запуска. Всё, что здесь не указано, считается выключенным
/// (демо-режим, quickPlay в одиночные миры и Realms нам не нужны).
#[derive(Clone, Debug, Default)]
pub struct Features {
    pub custom_resolution: bool,
    /// Запуск сразу на сервер (1.20+).
    pub quick_play_multiplayer: bool,
}

impl Features {
    fn get(&self, name: &str) -> bool {
        match name {
            "has_custom_resolution" => self.custom_resolution,
            "is_quick_play_multiplayer" => self.quick_play_multiplayer,
            _ => false,
        }
    }
}

/// Имя ОС в терминах Mojang.
pub const OS_NAME: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "osx"
} else {
    "linux"
};

/// Платформа, для которой проверяются правила: ОС, архитектура и `os.version`
/// в терминах Mojang.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
    pub version: &'static str,
}

/// Платформа, на которой работает лаунчер.
pub(crate) const HOST: Platform = Platform {
    os: OS_NAME,
    arch: if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x86_64"
    },
    // Так Java на Windows 10/11 отвечает на `os.version`. На macOS правила с версией
    // есть только у старого LWJGL 2 («запретить на 10.5.x»): пустая строка под них
    // не подходит, и это верно для любого современного мака.
    version: if cfg!(windows) { "10.0" } else { "" },
};

pub fn allowed(rules: Option<&[Rule]>, features: &Features) -> bool {
    allowed_on(rules, features, &HOST)
}

pub(crate) fn allowed_on(rules: Option<&[Rule]>, features: &Features, platform: &Platform) -> bool {
    let Some(rules) = rules else { return true };
    if rules.is_empty() {
        return true;
    }
    let mut allow = false;
    for rule in rules {
        if matches(rule, features, platform) {
            allow = rule.action == Action::Allow;
        }
    }
    allow
}

fn matches(rule: &Rule, features: &Features, platform: &Platform) -> bool {
    if let Some(os) = &rule.os {
        if let Some(name) = &os.name {
            if name != platform.os {
                return false;
            }
        }
        if let Some(arch) = &os.arch {
            if arch != platform.arch {
                return false;
            }
        }
        if let Some(pattern) = &os.version {
            let ok = regex_lite::Regex::new(pattern)
                .map(|re| re.is_match(platform.version))
                .unwrap_or(false);
            if !ok {
                return false;
            }
        }
    }
    if let Some(wanted) = &rule.features {
        if wanted.iter().any(|(name, value)| features.get(name) != *value) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(json: &str) -> Vec<Rule> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn no_rules_means_allowed() {
        assert!(allowed(None, &Features::default()));
    }

    #[cfg(windows)]
    #[test]
    fn os_rules() {
        let f = Features::default();
        assert!(allowed(Some(&rules(r#"[{"action":"allow","os":{"name":"windows"}}]"#)), &f));
        assert!(!allowed(Some(&rules(r#"[{"action":"allow","os":{"name":"osx"}}]"#)), &f));
        // Старый формат LWJGL 2: «всем, кроме macOS».
        assert!(allowed(
            Some(&rules(r#"[{"action":"allow"},{"action":"disallow","os":{"name":"osx"}}]"#)),
            &f
        ));
        assert!(allowed(
            Some(&rules(r#"[{"action":"allow","os":{"name":"windows","version":"^10\\."}}]"#)),
            &f
        ));
    }

    const MAC_ARM: Platform = Platform { os: "osx", arch: "arm64", version: "" };

    /// Библиотеки и аргументы из JSON 1.20.1: на маке берём обе сборки natives-macos
    /// (LWJGL сам выбирает arm64 по архитектуре), Windows-сборки и x86-флаги — нет.
    #[test]
    fn mac_arm64_rules() {
        let f = Features::default();
        let osx = rules(r#"[{"action":"allow","os":{"name":"osx"}}]"#);
        assert!(allowed_on(Some(&osx), &f, &MAC_ARM));
        let win = rules(r#"[{"action":"allow","os":{"name":"windows"}}]"#);
        assert!(!allowed_on(Some(&win), &f, &MAC_ARM));
        let x86 = rules(r#"[{"action":"allow","os":{"arch":"x86"}}]"#);
        assert!(!allowed_on(Some(&x86), &f, &MAC_ARM));
        let arm = rules(r#"[{"action":"allow","os":{"name":"osx","arch":"arm64"}}]"#);
        assert!(allowed_on(Some(&arm), &f, &MAC_ARM));
        // LWJGL 2: «всем, кроме OS X 10.5» — современному маку можно.
        let old = rules(r#"[{"action":"allow"},{"action":"disallow","os":{"name":"osx","version":"^10\\.5\\.\\d$"}}]"#);
        assert!(allowed_on(Some(&old), &f, &MAC_ARM));
        // LWJGL 2 natives: «всем, кроме osx» — на маке нельзя.
        let not_mac = rules(r#"[{"action":"allow"},{"action":"disallow","os":{"name":"osx"}}]"#);
        assert!(!allowed_on(Some(&not_mac), &f, &MAC_ARM));
    }

    #[test]
    fn feature_rules() {
        let demo = rules(r#"[{"action":"allow","features":{"is_demo_user":true}}]"#);
        assert!(!allowed(Some(&demo), &Features::default()));
        let res = rules(r#"[{"action":"allow","features":{"has_custom_resolution":true}}]"#);
        assert!(!allowed(Some(&res), &Features::default()));
        assert!(allowed(Some(&res), &Features { custom_resolution: true, ..Features::default() }));
    }
}
