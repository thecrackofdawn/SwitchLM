use std::path::{Path, PathBuf};

use crate::config::{AppConfig, SafeguardsJudge, SecretStore, SAFEGUARDS_MODEL_JUDGE_ENABLED};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("parse error: {0}")]
    Parse(#[from] serde_json::Error),
}

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join("app_config.json")
}

pub fn load(dir: &Path) -> Result<AppConfig, StoreError> {
    let path = config_path(dir);
    let mut cfg = if !path.exists() {
        AppConfig::default()
    } else {
        serde_json::from_str(&std::fs::read_to_string(path)?)?
    };
    normalize_disabled_safeguards_judge(&mut cfg, SAFEGUARDS_MODEL_JUDGE_ENABLED);
    Ok(cfg)
}

pub fn save(dir: &Path, cfg: &AppConfig) -> Result<(), StoreError> {
    if !dir.exists() {
        std::fs::create_dir_all(dir)?;
    }
    let path = config_path(dir);
    let text = serde_json::to_string_pretty(cfg)?;
    std::fs::write(path, text)?;
    Ok(())
}

/// One-time migration: move any plaintext `usage_creds.secret_access_key` from `app_config.json`
/// into the OS keyring, then rewrite the config without the field. Idempotent (no-op when no SK
/// is present). Runs before `load` so the `AppState` never holds a plaintext SK.
///
/// The SK is read at the raw-JSON level because `UsageCreds.secret_access_key` is `#[serde(skip)]`
/// (never deserialized into the struct) - this is the only place that consumes legacy plaintext SKs.
pub fn migrate_usage_sk_to_keyring(dir: &Path, secrets: &dyn SecretStore) -> Result<(), StoreError> {
    let path = config_path(dir);
    if !path.exists() {
        return Ok(());
    }
    let text = std::fs::read_to_string(&path)?;
    let mut root: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Ok(()), // malformed config: let `load` surface the real error
    };
    let Some(providers) = root.get_mut("providers").and_then(|v| v.as_array_mut()) else {
        return Ok(());
    };
    let mut changed = false;
    for p in providers.iter_mut() {
        let id = p
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let Some(creds) = p.get_mut("usage_creds").and_then(|c| c.as_object_mut()) else {
            continue;
        };
        if let Some(sk_val) = creds.remove("secret_access_key") {
            // Removing the field is a config cleanup whether or not it held a real SK.
            changed = true;
            if let Some(sk) = sk_val.as_str().filter(|s| !s.is_empty()) {
                if let Err(e) = secrets.set_usage_sk(&id, sk) {
                    tracing::warn!("usage_sk migration: keyring set failed for {id}: {e}");
                }
            }
        }
    }
    if changed {
        let cleaned = serde_json::to_string_pretty(&root)?;
        std::fs::write(path, cleaned)?;
    }
    Ok(())
}

/// Fill `vendor` for legacy providers that lack it. Legacy configs used the vendor slug as the
/// provider `id`, so `vendor = id` is exactly correct and touches nothing else (no keyring, no FK).
/// Idempotent: once `vendor` is non-empty it is left alone. Returns whether any provider changed.
pub fn normalize_legacy_vendors(cfg: &mut crate::config::AppConfig) -> bool {
    let mut changed = false;
    for p in &mut cfg.providers {
        if p.vendor.is_empty() {
            p.vendor = p.id.clone();
            changed = true;
        } else if p.vendor == "bailian-token" {
            // Vendor slug rename (阿里云百炼 → 千问): remap legacy configs so an existing provider
            // keeps working. Provider ids + keyring entries are keyed by opaque id, not vendor.
            p.vendor = "qianwen-token".into();
            changed = true;
        }
    }
    changed
}

/// 模型判定暂时禁用期间(`SAFEGUARDS_MODEL_JUDGE_ENABLED == false`),把 served / specified 归一为
/// builtin:存量配置与新装默认值都只会落到内置规则。只改内存,不回写磁盘(下次任意保存自然落盘)。
/// 开关打开时原样保留。返回是否有改动。原因与替代方案见 `SAFEGUARDS_MODEL_JUDGE_ENABLED`。
pub fn normalize_disabled_safeguards_judge(
    cfg: &mut crate::config::AppConfig,
    model_judge_enabled: bool,
) -> bool {
    if model_judge_enabled || cfg.settings.safeguards_judge == SafeguardsJudge::Builtin {
        return false;
    }
    cfg.settings.safeguards_judge = SafeguardsJudge::Builtin;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MemoryStore, PlanUsageDisplay, Provider, SafeguardsJudge, SafeguardsMode, SecretStore, Settings};
    use tempfile::tempdir;

    #[test]
    fn save_then_load_roundtrips() {
        let dir = tempdir().unwrap();
        // 往返保真用 builtin 验证:served 会被 load 归一成 builtin(模型判定暂时停用,spec §15)。
        let cfg = AppConfig {
            settings: Settings { port: 7000, autostart: true, usage_refresh_interval_secs: 60, log_level: "info".into(), secret_store_fallback: None, request_recording: false, background_destroy: false, sync_claude_context: false, auto_mode_safeguards: SafeguardsMode::Off, safeguards_judge: SafeguardsJudge::Builtin, safeguards_judge_model_id: None, quota_float_enabled: false, quota_float_pos: None, quota_float_dock: None, plan_usage_display: PlanUsageDisplay::Used },
            ..AppConfig::default()
        };
        save(dir.path(), &cfg).unwrap();
        let back = load(dir.path()).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn load_missing_returns_default() {
        let dir = tempdir().unwrap();
        let back = load(dir.path()).unwrap();
        // 默认值里的 served 判定器被 load 归一成 builtin(模型判定暂时停用,spec §15),其余为默认。
        let mut expected = AppConfig::default();
        expected.settings.safeguards_judge = SafeguardsJudge::Builtin;
        assert_eq!(back, expected); // default port 6950
    }

    #[test]
    fn migrate_usage_sk_moves_plaintext_sk_to_keyring() {
        let dir = tempdir().unwrap();
        // Legacy config with a plaintext SK sitting in usage_creds.
        let json = r#"{
            "providers": [
                { "id": "volcengine-coding", "display_name": "火山", "usage_creds": { "access_key_id": "AK", "secret_access_key": "plaintext-sk" } },
                { "id": "zhipu", "display_name": "智谱" }
            ]
        }"#;
        std::fs::write(dir.path().join("app_config.json"), json).unwrap();

        let secrets = MemoryStore::default();
        migrate_usage_sk_to_keyring(dir.path(), &secrets).unwrap();

        // SK now lives in the (memory) keyring, keyed by provider id.
        assert_eq!(secrets.get_usage_sk("volcengine-coding").unwrap(), Some("plaintext-sk".into()));
        assert_eq!(secrets.get_usage_sk("zhipu").unwrap(), None);

        // The plaintext SK is purged from the config file; the AK (identifier) is preserved.
        let after = std::fs::read_to_string(dir.path().join("app_config.json")).unwrap();
        assert!(!after.contains("secret_access_key"), "plaintext SK should be purged: {after}");
        assert!(after.contains("AK"), "access_key_id should remain: {after}");

        // Idempotent: re-running does not duplicate or lose the SK.
        migrate_usage_sk_to_keyring(dir.path(), &secrets).unwrap();
        assert_eq!(secrets.get_usage_sk("volcengine-coding").unwrap(), Some("plaintext-sk".into()));
    }

    #[test]
    fn normalize_legacy_vendors_fills_empty_from_id_and_is_idempotent() {
        let mut cfg = AppConfig::default();
        cfg.providers.push(Provider {
            id: "zhipu".into(), vendor: String::new(), display_name: "智谱".into(),
            openai_base_url: None, anthropic_base_url: None, usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        cfg.providers.push(Provider {
            id: "volcengine-coding".into(), vendor: "volcengine-coding".into(),
            display_name: "火山".into(), openai_base_url: None, anthropic_base_url: None, usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        // First pass: fills the empty one -> changed.
        assert!(normalize_legacy_vendors(&mut cfg));
        assert_eq!(cfg.providers[0].vendor, "zhipu");
        assert_eq!(cfg.providers[1].vendor, "volcengine-coding"); // already set, untouched
        // Second pass: nothing empty -> unchanged.
        assert!(!normalize_legacy_vendors(&mut cfg));
    }

    #[test]
    fn normalize_legacy_vendors_remaps_bailian_token_slug() {
        let mut cfg = AppConfig::default();
        cfg.providers.push(Provider {
            id: "p1".into(), vendor: "bailian-token".into(), display_name: "千问".into(),
            openai_base_url: None, anthropic_base_url: None, usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        cfg.providers.push(Provider {
            id: "p2".into(), vendor: "qianwen-token".into(), display_name: "千问 2".into(),
            openai_base_url: None, anthropic_base_url: None, usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        assert!(normalize_legacy_vendors(&mut cfg));
        assert_eq!(cfg.providers[0].vendor, "qianwen-token"); // legacy slug remapped
        assert_eq!(cfg.providers[1].vendor, "qianwen-token"); // already new slug, untouched
        assert!(!normalize_legacy_vendors(&mut cfg)); // idempotent
    }

    #[test]
    fn load_folds_disabled_model_judges_into_builtin() {
        // 模型判定暂时停用(spec §15):存量配置里的 served / specified 读入即按内置规则处理,
        // 其余设置不动;无配置文件时的默认值(served)同样归一。
        let dir = tempdir().unwrap();
        for stored in [SafeguardsJudge::Served, SafeguardsJudge::Specified] {
            let mut cfg = AppConfig::default();
            cfg.settings.auto_mode_safeguards = SafeguardsMode::On;
            cfg.settings.safeguards_judge = stored;
            cfg.settings.safeguards_judge_model_id = Some("m_judge".into());
            save(dir.path(), &cfg).unwrap();
            let loaded = load(dir.path()).unwrap();
            assert_eq!(loaded.settings.safeguards_judge, SafeguardsJudge::Builtin, "stored {stored:?}");
            assert_eq!(loaded.settings.auto_mode_safeguards, SafeguardsMode::On);
            assert_eq!(loaded.settings.safeguards_judge_model_id.as_deref(), Some("m_judge"));
        }
        let empty = tempdir().unwrap();
        assert_eq!(load(empty.path()).unwrap().settings.safeguards_judge, SafeguardsJudge::Builtin);
    }

    #[test]
    fn judge_normalization_follows_the_switch() {
        // 开关打开:原样保留(重新启用后存量与新写入的 served / specified 不受影响);关闭:归一,且幂等。
        let mut cfg = AppConfig::default();
        cfg.settings.safeguards_judge = SafeguardsJudge::Specified;
        assert!(!normalize_disabled_safeguards_judge(&mut cfg, true));
        assert_eq!(cfg.settings.safeguards_judge, SafeguardsJudge::Specified);
        assert!(normalize_disabled_safeguards_judge(&mut cfg, false));
        assert_eq!(cfg.settings.safeguards_judge, SafeguardsJudge::Builtin);
        assert!(!normalize_disabled_safeguards_judge(&mut cfg, false));
    }
}
