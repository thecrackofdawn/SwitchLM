use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::store::StoreError;

/// Bundled default provider/model description catalog (compiled into the binary). Organized by
/// provider so future provider-level attributes (e.g. per-plan concurrency caps) can be added
/// without reshaping the leaf model entries.
pub const EMBEDDED_CATALOG: &str = include_str!("../../assets/provider_desc.json");

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProviderCatalog {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub providers: Vec<ProviderDesc>,
}

/// One provider's catalog group. `provider_id` is the vendor slug (it matches `Provider.vendor`,
/// NOT the opaque account `id`). No `deny_unknown_fields`: unknown keys (future provider-level
/// attrs) are ignored gracefully by older builds and can be added without a schema break.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProviderDesc {
    pub provider_id: String,
    #[serde(default)]
    pub models: Vec<ModelDesc>,
    /// 个人套餐用量页面链接（用于套餐用量界面跳转）
    #[serde(default)]
    pub individual_usage_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelDesc {
    pub upstream_model_id: String,
    pub context_size: u32,
    /// 模型输出上限（如 OpenCode limit.output）。bundled catalog 全量携带；用户自定义条目
    /// 可缺省（None = 未自定义，overlay 时不覆盖 baseline 值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_size: Option<u32>,
}

impl ProviderCatalog {
    fn find_model(&self, vendor: &str, upstream_model_id: &str) -> Option<&ModelDesc> {
        self.providers
            .iter()
            .find(|p| p.provider_id == vendor)
            .and_then(|p| p.models.iter().find(|m| m.upstream_model_id == upstream_model_id))
    }

    /// Catalog-only lookup (ignores any per-Model manual override). None if not bundled.
    /// A `context_size == 0` entry counts as unknown: 0 is the sparse-file sentinel for
    /// "this entry doesn't override the baseline context" (spec §3), so it must never leak
    /// as a real size (classify_fallback / OpenCode limit.context would treat 0 as truth).
    /// `vendor` is the provider's vendor slug (the catalog keys groups by `provider_id == vendor`).
    pub fn context_size(&self, vendor: &str, upstream_model_id: &str) -> Option<u32> {
        self.find_model(vendor, upstream_model_id)
            .map(|m| m.context_size)
            .filter(|&n| n > 0)
    }

    /// Output-size lookup (same keying as `context_size`). None when unknown/not bundled.
    pub fn output_size(&self, vendor: &str, upstream_model_id: &str) -> Option<u32> {
        self.find_model(vendor, upstream_model_id).and_then(|m| m.output_size)
    }

    /// Overlay user customizations onto the embedded baseline. For each (provider, model) in
    /// `custom`: override the context_size if the entry already exists in the baseline, otherwise
    /// add it. `output_size` is only overridden when the custom entry carries one (a sparse
    /// custom entry without it keeps the baseline value). A provider present only in `custom`
    /// (a user-supplemented vendor) is added wholesale. Baseline entries not mentioned in
    /// `custom` are left untouched. `version` is passthrough.
    pub fn overlay_custom(&mut self, custom: &ProviderCatalog) {
        for cp in &custom.providers {
            match self.providers.iter().position(|p| p.provider_id == cp.provider_id) {
                Some(i) => {
                    let group = &mut self.providers[i];
                    for cm in &cp.models {
                        if let Some(existing) = group
                            .models
                            .iter_mut()
                            .find(|m| m.upstream_model_id == cm.upstream_model_id)
                        {
                            // 哨兵 0 = 该条目不覆盖 baseline 的 context（仅带 output 覆盖）
                            if cm.context_size > 0 {
                                existing.context_size = cm.context_size;
                            }
                            if cm.output_size.is_some() {
                                existing.output_size = cm.output_size;
                            }
                        } else {
                            group.models.push(cm.clone());
                        }
                    }
                }
                None => self.providers.push(cp.clone()),
            }
        }
    }

    /// Set, override, or remove a single (vendor, upstream_model_id) entry's context override
    /// in this catalog. Used to mutate the **sparse** custom file: `Some(n)` sets/overrides the
    /// entry (creating the provider group if absent), `None` removes the context override.
    /// Clearing keeps the entry (with `context_size = 0` sentinel) when it still carries an
    /// output override, so the two overrides on one entry are independently removable; the
    /// entry (and its provider group) is deleted only when neither override remains.
    /// Removing a non-existent entry is a no-op.
    pub fn set_context_size(&mut self, vendor: &str, upstream_model_id: &str, size: Option<u32>) {
        let group = self.providers.iter_mut().find(|p| p.provider_id == vendor);
        match size {
            Some(n) => match group {
                Some(g) => {
                    if let Some(existing) = g
                        .models
                        .iter_mut()
                        .find(|m| m.upstream_model_id == upstream_model_id)
                    {
                        existing.context_size = n;
                    } else {
                        g.models.push(ModelDesc {
                            upstream_model_id: upstream_model_id.into(),
                            context_size: n,
                            output_size: None,
                        });
                    }
                }
                None => self.providers.push(ProviderDesc {
                    provider_id: vendor.into(),
                    individual_usage_url: None,
                    models: vec![ModelDesc {
                        upstream_model_id: upstream_model_id.into(),
                        context_size: n,
                        output_size: None,
                    }],
                }),
            },
            None => {
                if let Some(g) = group {
                    if let Some(existing) = g
                        .models
                        .iter_mut()
                        .find(|m| m.upstream_model_id == upstream_model_id)
                    {
                        if existing.output_size.is_some() {
                            // output 覆盖还在：置哨兵保留条目，不删
                            existing.context_size = 0;
                            return;
                        }
                    }
                    g.models.retain(|m| m.upstream_model_id != upstream_model_id);
                    if g.models.is_empty() {
                        self.providers.retain(|p| p.provider_id != vendor);
                    }
                }
            }
        }
    }

    /// Set, override, or remove the output-size override for a (vendor, upstream_model_id)
    /// entry - the output-side twin of `set_context_size`. `Some(n)` sets/overrides (creating
    /// the entry with `context_size = 0` sentinel + the provider group if absent, so a fresh
    /// output-only override never touches the baseline context). `None` removes the override
    /// (serde `skip_serializing_if` drops the key from disk); the entry is deleted entirely
    /// only when its context is also the 0 sentinel (neither override remains). No-op on a
    /// missing entry.
    pub fn set_output_size(&mut self, vendor: &str, upstream_model_id: &str, size: Option<u32>) {
        let group = self.providers.iter_mut().find(|p| p.provider_id == vendor);
        match size {
            Some(n) => match group {
                Some(g) => {
                    if let Some(existing) = g
                        .models
                        .iter_mut()
                        .find(|m| m.upstream_model_id == upstream_model_id)
                    {
                        existing.output_size = Some(n);
                    } else {
                        g.models.push(ModelDesc {
                            upstream_model_id: upstream_model_id.into(),
                            context_size: 0,
                            output_size: Some(n),
                        });
                    }
                }
                None => self.providers.push(ProviderDesc {
                    provider_id: vendor.into(),
                    individual_usage_url: None,
                    models: vec![ModelDesc {
                        upstream_model_id: upstream_model_id.into(),
                        context_size: 0,
                        output_size: Some(n),
                    }],
                }),
            },
            None => {
                if let Some(g) = group {
                    let only_output = g
                        .models
                        .iter()
                        .find(|m| m.upstream_model_id == upstream_model_id)
                        .map(|m| m.context_size == 0)
                        .unwrap_or(false);
                    if only_output {
                        g.models.retain(|m| m.upstream_model_id != upstream_model_id);
                        if g.models.is_empty() {
                            self.providers.retain(|p| p.provider_id != vendor);
                        }
                    } else if let Some(existing) = g
                        .models
                        .iter_mut()
                        .find(|m| m.upstream_model_id == upstream_model_id)
                    {
                        existing.output_size = None;
                    }
                }
            }
        }
    }
}

/// Path of the user-editable custom catalog in the AppData dir. This is the ONLY persisted
/// catalog file; the embedded baseline is never written to disk.
pub fn custom_catalog_path(dir: &Path) -> PathBuf {
    dir.join("custom_provider_desc.json")
}

/// Parse the embedded baseline catalog. Besides the startup path, `model_catalog_sizes`
/// uses this to read bundled defaults while bypassing custom overrides.
pub(crate) fn parse_embedded() -> ProviderCatalog {
    serde_json::from_str(EMBEDDED_CATALOG).unwrap_or_else(|e| {
        tracing::error!("内嵌 catalog 解析失败，降级为空：{e}");
        ProviderCatalog::default()
    })
}

/// Write the custom catalog file (used by tests; a future write command would call this too).
pub fn save_custom_catalog(dir: &Path, cat: &ProviderCatalog) -> Result<(), StoreError> {
    if !dir.exists() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(cat)?;
    std::fs::write(custom_catalog_path(dir), text)?;
    Ok(())
}

/// Read the user's custom catalog from disk. Returns an empty catalog if the file is missing or
/// malformed (malformed -> warning; file left untouched for manual repair).
pub fn load_custom(dir: &Path) -> ProviderCatalog {
    let path = custom_catalog_path(dir);
    if !path.exists() {
        return ProviderCatalog::default();
    }
    match std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<ProviderCatalog>(&t).ok())
    {
        Some(custom) => custom,
        None => {
            tracing::warn!(
                "custom_provider_desc.json 解析失败，已忽略用户自定义（文件未改动）：{}",
                path.display()
            );
            ProviderCatalog::default()
        }
    }
}

/// Rebuild the effective in-memory catalog: embedded baseline overlaid with `custom`. Used at
/// startup (`ensure_catalog`) and after a write (`set_custom_context_size`) so memory matches
/// disk + embedded exactly.
pub fn effective_catalog(custom: &ProviderCatalog) -> ProviderCatalog {
    let mut cat = parse_embedded();
    cat.overlay_custom(custom);
    cat
}

/// Load the embedded provider catalog as the baseline, then overlay user customizations from
/// `custom_provider_desc.json` if it exists. The baseline is re-read from the binary on every
/// launch and never persisted, so a changed `context_size` in `provider_desc.json` takes effect
/// immediately without wiping any disk file. A malformed custom file is ignored with a warning
/// (the user's file is left untouched). Never fails: on any I/O error it logs and returns the in-memory baseline.
pub fn ensure_catalog(dir: &Path) -> ProviderCatalog {
    effective_catalog(&load_custom(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_custom(dir: &Path, body: &str) {
        std::fs::write(custom_catalog_path(dir), body).unwrap();
    }

    #[test]
    fn embedded_catalog_parses_and_has_sizes() {
        let cat: ProviderCatalog = serde_json::from_str(EMBEDDED_CATALOG).unwrap();
        assert!(cat.version >= 1);
        assert!(!cat.providers.is_empty());
        for p in &cat.providers {
            assert!(!p.models.is_empty(), "provider {} has no models", p.provider_id);
            for m in &p.models {
                assert!(m.context_size > 0, "{:?}/{:?} has zero size", p.provider_id, m.upstream_model_id);
                // 每个 bundled 模型都必须声明 output_size（OpenCode limit.output 依赖它）。
                assert!(m.output_size.unwrap_or(0) > 0, "{:?}/{:?} missing output_size", p.provider_id, m.upstream_model_id);
            }
        }
        // Verify that known providers have individual usage URLs
        let zhipu = cat.providers.iter().find(|p| p.provider_id == "zhipu").unwrap();
        assert_eq!(zhipu.individual_usage_url, Some("https://bigmodel.cn/coding-plan/personal/usage".to_string()));
        let deepseek = cat.providers.iter().find(|p| p.provider_id == "deepseek").unwrap();
        assert_eq!(deepseek.individual_usage_url, Some("https://platform.deepseek.com/usage".to_string()));
        let volcagent = cat.providers.iter().find(|p| p.provider_id == "volcengine-agent").unwrap();
        assert_eq!(volcagent.individual_usage_url, Some("https://console.volcengine.com/ark/region:cn-beijing/subscription/agent-plan".to_string()));
        let volccoding = cat.providers.iter().find(|p| p.provider_id == "volcengine-coding").unwrap();
        assert_eq!(volccoding.individual_usage_url, Some("https://console.volcengine.com/ark/region:cn-beijing/subscription/coding-plan".to_string()));
        let qianwen = cat.providers.iter().find(|p| p.provider_id == "qianwen-token").unwrap();
        assert_eq!(qianwen.individual_usage_url, Some("https://platform.qianwenai.com/home/billing/subscription/token-plan-individual".to_string()));
        let opencodego = cat.providers.iter().find(|p| p.provider_id == "opencodego").unwrap();
        assert_eq!(opencodego.individual_usage_url, Some("https://opencode.ai/console".to_string()));
    }

    #[test]
    fn lookup_finds_bundled_models() {
        let cat: ProviderCatalog = serde_json::from_str(EMBEDDED_CATALOG).unwrap();
        assert_eq!(cat.context_size("zhipu", "glm-4.6"), Some(200000));
        assert_eq!(cat.context_size("deepseek", "deepseek-v4-flash"), Some(1000000));
        assert_eq!(cat.context_size("deepseek", "deepseek-v4-pro"), Some(1000000));
        assert_eq!(cat.context_size("volcengine-agent", "doubao-seed-evolving"), Some(1000000));
        assert_eq!(cat.context_size("volcengine-coding", "glm-5.2"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "qwen3.8-max-preview"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "qwen3.7-max"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "qwen3.7-plus"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "qwen3.6-flash"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "deepseek-v4-pro"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "deepseek-v4-flash-0731"), Some(1000000));
        assert_eq!(cat.context_size("qianwen-token", "glm-5.2"), Some(1000000));
        // output_size lookup on a few bundled entries
        assert_eq!(cat.output_size("zhipu", "glm-4.6"), Some(128000));
        assert_eq!(cat.output_size("deepseek", "deepseek-chat"), Some(384000));
        assert_eq!(cat.output_size("qianwen-token", "glm-5"), Some(16384));
        // opencodego：混合进制照字面存（绝对 token 数）——1000 进制与 1024 进制并存。
        assert_eq!(cat.context_size("opencodego", "glm-5.3"), Some(1000000));
        assert_eq!(cat.context_size("opencodego", "kimi-k3"), Some(1048576));
        assert_eq!(cat.context_size("opencodego", "deepseek-v4.1-flash"), Some(1000000));
        assert_eq!(cat.context_size("opencodego", "subq-savant-1.4-free"), Some(4194304));
    }

    #[test]
    fn lookup_misses_unknown() {
        let cat: ProviderCatalog = serde_json::from_str(EMBEDDED_CATALOG).unwrap();
        assert_eq!(cat.context_size("zhipu", "nope"), None);
        assert_eq!(cat.context_size("unknown-vendor", "glm-4.6"), None);
        assert_eq!(cat.output_size("zhipu", "nope"), None);
        assert_eq!(cat.output_size("unknown-vendor", "glm-4.6"), None);
    }

    #[test]
    fn overlay_overrides_and_supplements() {
        let mut base = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![
                    ModelDesc { upstream_model_id: "glm-4.6".into(), context_size: 200000, output_size: Some(128000) },
                    ModelDesc { upstream_model_id: "glm-5.2".into(), context_size: 1000000, output_size: Some(131072) },
                ],
            }],
        };
        let custom = ProviderCatalog {
            version: 1,
            providers: vec![
                // override existing model + supplement a new model under an existing provider
                ProviderDesc {
                    provider_id: "zhipu".into(),
                    individual_usage_url: None,
                    models: vec![
                        // sparse entry: no output_size -> baseline output kept
                        ModelDesc { upstream_model_id: "glm-4.6".into(), context_size: 999, output_size: None },
                        ModelDesc { upstream_model_id: "custom-user".into(), context_size: 5000, output_size: Some(4096) },
                    ],
                },
                // supplement an entirely new provider
                ProviderDesc {
                    provider_id: "mycustom".into(),
                    individual_usage_url: None,
                    models: vec![ModelDesc { upstream_model_id: "weird".into(), context_size: 7000, output_size: None }],
                },
            ],
        };
        base.overlay_custom(&custom);
        assert_eq!(base.context_size("zhipu", "glm-4.6"), Some(999), "custom overrides baseline");
        assert_eq!(base.output_size("zhipu", "glm-4.6"), Some(128000), "sparse custom keeps baseline output_size");
        assert_eq!(base.context_size("zhipu", "glm-5.2"), Some(1000000), "untouched baseline kept");
        assert_eq!(base.context_size("zhipu", "custom-user"), Some(5000), "new model under existing provider");
        assert_eq!(base.output_size("zhipu", "custom-user"), Some(4096));
        assert_eq!(base.context_size("mycustom", "weird"), Some(7000), "new provider added wholesale");
        assert_eq!(base.output_size("mycustom", "weird"), None);
    }

    #[test]
    fn set_context_size_adds_updates_removes() {
        let mut c = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc { upstream_model_id: "glm-4.6".into(), context_size: 200000, output_size: None }],
            }],
        };
        // override existing
        c.set_context_size("zhipu", "glm-4.6", Some(999));
        assert_eq!(c.context_size("zhipu", "glm-4.6"), Some(999));
        // add new model under existing provider
        c.set_context_size("zhipu", "glm-new", Some(5000));
        assert_eq!(c.context_size("zhipu", "glm-new"), Some(5000));
        // add model under a brand-new provider
        c.set_context_size("mycustom", "weird", Some(7000));
        assert_eq!(c.context_size("mycustom", "weird"), Some(7000));
        // remove a model (provider group stays, has other models)
        c.set_context_size("zhipu", "glm-new", None);
        assert_eq!(c.context_size("zhipu", "glm-new"), None);
        assert_eq!(c.context_size("zhipu", "glm-4.6"), Some(999), "sibling entry kept");
        // remove the last model under a provider -> group dropped
        c.set_context_size("mycustom", "weird", None);
        assert!(c.providers.iter().all(|p| p.provider_id != "mycustom"), "empty group dropped");
        // remove a non-existent entry -> no-op
        c.set_context_size("zhipu", "never-existed", None);
        assert_eq!(c.context_size("zhipu", "glm-4.6"), Some(999));
    }

    #[test]
    fn ensure_returns_baseline_when_no_custom() {
        let dir = tempdir().unwrap();
        assert!(!custom_catalog_path(dir.path()).exists());
        let cat = ensure_catalog(dir.path());
        // baseline is in-memory only: no file is seeded to disk
        assert!(!custom_catalog_path(dir.path()).exists(), "no custom file created");
        assert_eq!(cat.context_size("zhipu", "glm-4.6"), Some(200000));
    }

    #[test]
    fn ensure_overlays_custom_when_present() {
        let dir = tempdir().unwrap();
        // custom: override glm-4.6 to 999 + add a user-only provider/model
        write_custom(
            dir.path(),
            r#"{"version":1,"providers":[
                {"provider_id":"zhipu","models":[{"upstream_model_id":"glm-4.6","context_size":999}]},
                {"provider_id":"mycustom","models":[{"upstream_model_id":"weird","context_size":7000}]}
            ]}"#,
        );
        let cat = ensure_catalog(dir.path());
        assert_eq!(cat.context_size("zhipu", "glm-4.6"), Some(999), "custom overrides baseline");
        assert_eq!(cat.context_size("zhipu", "glm-5.2"), Some(1000000), "baseline untouched entry kept");
        assert_eq!(cat.context_size("mycustom", "weird"), Some(7000), "user-supplemented provider added");
        // custom file left untouched on disk
        let on_disk = std::fs::read_to_string(custom_catalog_path(dir.path())).unwrap();
        assert!(on_disk.contains("glm-4.6"), "custom file not modified by ensure_catalog");
    }

    #[test]
    fn ensure_ignores_malformed_custom() {
        let dir = tempdir().unwrap();
        write_custom(dir.path(), "{ not valid json ");
        let cat = ensure_catalog(dir.path());
        // malformed custom ignored -> pure baseline
        assert_eq!(cat.context_size("zhipu", "glm-4.6"), Some(200000));
        // custom file NOT deleted (user's file preserved for manual repair)
        assert!(custom_catalog_path(dir.path()).exists());
    }

    #[test]
    fn save_custom_catalog_round_trips_through_ensure() {
        let dir = tempdir().unwrap();
        let custom = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-4.6".into(),
                    context_size: 333333,
                    output_size: None,
                }],
            }],
        };
        save_custom_catalog(dir.path(), &custom).unwrap();
        let cat = ensure_catalog(dir.path());
        assert_eq!(cat.context_size("zhipu", "glm-4.6"), Some(333333), "saved custom overlays baseline");
    }

    // ---- set_output_size + 哨兵规则（spec §3）----

    #[test]
    fn set_output_size_updates_existing_entry() {
        let mut c = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-4.6".into(),
                    context_size: 200000,
                    output_size: Some(128000),
                }],
            }],
        };
        c.set_output_size("zhipu", "glm-4.6", Some(96000));
        assert_eq!(c.output_size("zhipu", "glm-4.6"), Some(96000));
        assert_eq!(c.context_size("zhipu", "glm-4.6"), Some(200000), "context 不动");
    }

    #[test]
    fn set_output_size_creates_entry_with_sentinel_context() {
        let mut c = ProviderCatalog::default();
        // 不存在的条目：新建（context=0 哨兵 = 未覆盖）
        c.set_output_size("zhipu", "glm-custom", Some(4096));
        assert_eq!(c.output_size("zhipu", "glm-custom"), Some(4096));
        // custom 文件本体保留哨兵 0（struct 直读，不走 context_size() 的 0→None 映射）
        let m = c.find_model("zhipu", "glm-custom").unwrap();
        assert_eq!(m.context_size, 0);
        // 不存在的 provider 组：建组
        c.set_output_size("myvendor", "weird", Some(8192));
        assert_eq!(c.output_size("myvendor", "weird"), Some(8192));
    }

    #[test]
    fn set_output_size_none_removes_entry_when_context_is_sentinel() {
        let mut c = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-custom".into(),
                    context_size: 0,
                    output_size: Some(4096),
                }],
            }],
        };
        c.set_output_size("zhipu", "glm-custom", None);
        assert!(c.providers.iter().all(|p| p.provider_id != "zhipu"), "组空则删组");
    }

    #[test]
    fn set_output_size_none_keeps_entry_when_context_override_exists() {
        let mut c = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-4.6".into(),
                    context_size: 999,
                    output_size: Some(40000),
                }],
            }],
        };
        c.set_output_size("zhipu", "glm-4.6", None);
        assert_eq!(c.output_size("zhipu", "glm-4.6"), None, "output 覆盖已清");
        assert_eq!(c.context_size("zhipu", "glm-4.6"), Some(999), "context 覆盖保留");
    }

    #[test]
    fn set_output_size_none_on_missing_entry_is_noop() {
        let mut c = ProviderCatalog::default();
        c.set_output_size("zhipu", "nope", None);
        assert!(c.providers.is_empty());
    }

    #[test]
    fn set_context_size_none_keeps_entry_when_output_override_exists() {
        // 修正既有缺陷：清 context 覆盖不再连带丢掉同条目的 output 覆盖（spec §3 末段）
        let mut c = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-4.6".into(),
                    context_size: 999,
                    output_size: Some(40000),
                }],
            }],
        };
        c.set_context_size("zhipu", "glm-4.6", None);
        assert_eq!(c.context_size("zhipu", "glm-4.6"), None, "context 视为未覆盖");
        let m = c.find_model("zhipu", "glm-4.6").expect("条目保留（output 覆盖还在）");
        assert_eq!(m.context_size, 0, "哨兵写入");
        assert_eq!(m.output_size, Some(40000));
    }

    #[test]
    fn overlay_sentinel_context_keeps_baseline() {
        // custom 条目 context=0 → baseline context 保留；output 覆盖生效
        let mut base = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-4.6".into(),
                    context_size: 200000,
                    output_size: Some(128000),
                }],
            }],
        };
        let custom = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-4.6".into(),
                    context_size: 0,
                    output_size: Some(96000),
                }],
            }],
        };
        base.overlay_custom(&custom);
        assert_eq!(base.context_size("zhipu", "glm-4.6"), Some(200000), "哨兵不覆盖 baseline context");
        assert_eq!(base.output_size("zhipu", "glm-4.6"), Some(96000), "output 覆盖生效");
    }

    #[test]
    fn overlay_sentinel_context_without_baseline_merges_as_unknown() {
        // baseline 无该条目：按 0 合并，context_size() 把 0 视同未收录 → None
        let mut base = ProviderCatalog::default();
        let custom = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "glm-custom".into(),
                    context_size: 0,
                    output_size: Some(4096),
                }],
            }],
        };
        base.overlay_custom(&custom);
        assert_eq!(base.context_size("zhipu", "glm-custom"), None, "0 视同未收录");
        assert_eq!(base.output_size("zhipu", "glm-custom"), Some(4096));
    }

    #[test]
    fn context_size_zero_treated_as_unknown() {
        // context_size() 语义修正：0 → None（防 classify_fallback / resolve_limits 把 0 当真值）
        let c = ProviderCatalog {
            version: 1,
            providers: vec![ProviderDesc {
                provider_id: "zhipu".into(),
                individual_usage_url: None,
                models: vec![ModelDesc {
                    upstream_model_id: "weird".into(),
                    context_size: 0,
                    output_size: None,
                }],
            }],
        };
        assert_eq!(c.context_size("zhipu", "weird"), None);
    }
}
