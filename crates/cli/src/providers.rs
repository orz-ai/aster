use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub models: Vec<String>,
    #[serde(default)]
    pub model_labels: std::collections::HashMap<String, String>,
    pub has_key: bool,
    #[serde(default)]
    pub kind: ProviderKind,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    Custom,
    Chatgpt,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Selection {
    pub provider_id: String,
    pub model: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub default: Option<Selection>,
}

impl Config {
    pub fn path() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("ASTER_HOME") {
            return Ok(PathBuf::from(path).join("providers.json"));
        }
        Ok(dirs::home_dir()
            .context("无法找到用户目录")?
            .join(".aster")
            .join("providers.json"))
    }
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }
    pub(crate) fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path()?)
    }
    pub(crate) fn save_to(&self, path: &Path) -> Result<()> {
        let parent = path.parent().context("无效的配置路径")?;
        std::fs::create_dir_all(parent)?;
        let temp = parent.join(format!("providers-{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        // Windows does not replace an existing destination with rename.
        let backup = parent.join(format!("providers-{}.bak", uuid::Uuid::new_v4()));
        let existed = path.exists();
        if existed {
            std::fs::rename(path, &backup)?;
        }
        if let Err(error) = std::fs::rename(&temp, path) {
            if existed {
                let _ = std::fs::rename(&backup, path);
            }
            let _ = std::fs::remove_file(temp);
            return Err(error.into());
        }
        if existed {
            let _ = std::fs::remove_file(backup);
        }
        Ok(())
    }
    pub fn resolve(&self, selection: &Selection) -> Result<&Provider> {
        let provider = self
            .providers
            .iter()
            .find(|p| p.id == selection.provider_id)
            .context("该会话使用的服务商不存在，请通过 /models 重新选择")?;
        if selection.model.trim().is_empty() {
            bail!("模型名称不能为空");
        }
        Ok(provider)
    }
}

pub fn validate(provider: &Provider) -> Result<()> {
    if provider.name.trim().is_empty() {
        bail!("服务商名称不能为空");
    }
    let url = url::Url::parse(&provider.base_url).context("Base URL 无效")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("Base URL 必须是 HTTP(S) 地址，且不能包含账号、密码、查询参数或片段");
    }
    if provider.models.is_empty() || provider.models.iter().any(|m| m.trim().is_empty()) {
        bail!("至少需要一个模型 ID");
    }
    Ok(())
}

#[cfg(windows)]
pub fn set_key(id: &str, key: &str) -> Result<()> {
    keyring::Entry::new("aster", id)?.set_password(key)?;
    Ok(())
}
#[cfg(windows)]
pub fn get_key(id: &str) -> Result<String> {
    keyring::Entry::new("aster", id)?
        .get_password()
        .context("无法读取服务商凭证，请重新配置")
}
#[cfg(windows)]
pub fn delete_key(id: &str) -> Result<()> {
    match keyring::Entry::new("aster", id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
#[cfg(not(windows))]
pub fn set_key(_: &str, _: &str) -> Result<()> {
    bail!("此平台暂不支持持久化 API Key，请使用环境变量")
}
#[cfg(not(windows))]
pub fn get_key(_: &str) -> Result<String> {
    bail!("此平台暂不支持凭证管理器，请使用环境变量")
}
#[cfg(not(windows))]
pub fn delete_key(_: &str) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_round_trip_contains_no_credentials() {
        let dir = std::env::temp_dir().join(format!("aster-config-{}", uuid::Uuid::new_v4()));
        let path = dir.join("providers.json");
        let config = Config {
            providers: vec![Provider {
                id: "test".into(),
                name: "测试".into(),
                base_url: "https://example.com/v1".into(),
                models: vec!["m".into()],
                model_labels: Default::default(),
                has_key: true,
                kind: ProviderKind::Custom,
            }],
            default: Some(Selection {
                provider_id: "test".into(),
                model: "m".into(),
            }),
        };
        config.save_to(&path).unwrap();
        assert_eq!(Config::load_from(&path).unwrap().default, config.default);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("api_key"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_round_trip() {
        let id = format!("aster-test-{}", uuid::Uuid::new_v4());
        set_key(&id, "test-credential").unwrap();
        let loaded = get_key(&id);
        let removed = delete_key(&id);
        assert_eq!(loaded.unwrap(), "test-credential");
        removed.unwrap();
        assert!(get_key(&id).is_err());
    }
}
