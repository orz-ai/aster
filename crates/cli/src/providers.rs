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
    #[serde(default)]
    pub model_context_windows: std::collections::HashMap<String, usize>,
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
    pub fn catalog_provider_id(
        &self,
        active: Option<&Selection>,
        requested: Option<&str>,
    ) -> Result<String> {
        if let Some(name) = requested {
            let mut found = self
                .providers
                .iter()
                .filter(|p| p.id == name || p.name == name);
            let provider = found
                .next()
                .ok_or_else(|| anyhow::anyhow!("找不到服务商: {name}"))?;
            if found.next().is_some() {
                bail!("服务商名称不唯一，请使用服务商 ID");
            }
            return Ok(provider.id.clone());
        }
        if let Some(selection) = active.or(self.default.as_ref()) {
            return Ok(selection.provider_id.clone());
        }
        if self.providers.len() == 1 {
            return Ok(self.providers[0].id.clone());
        }
        bail!("请在 /providers 中选择服务商并按 Ctrl+R 刷新模型")
    }
    pub fn context_window(&self, selection: &Selection) -> Option<usize> {
        self.resolve(selection)
            .ok()?
            .model_context_windows
            .get(&selection.model)
            .copied()
            .filter(|n| *n >= 1024)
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
    if provider.models.iter().any(|m| m.trim().is_empty()) {
        bail!("模型 ID 不能为空");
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
// A file per credential avoids overwriting unrelated providers and permits atomic updates.
#[cfg(unix)]
mod credential_files {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

    fn directory() -> Result<PathBuf> {
        Ok(Config::path()?
            .parent()
            .context("无效的配置路径")?
            .join("credentials"))
    }

    fn path(dir: &Path, id: &str) -> PathBuf {
        let hash = ring::digest::digest(&ring::digest::SHA256, id.as_bytes());
        let name: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        dir.join(name)
    }

    fn check_dir(dir: &Path) -> Result<()> {
        let meta = std::fs::symlink_metadata(dir)?;
        if !meta.file_type().is_dir() || meta.permissions().mode() & 0o077 != 0 {
            bail!("凭证目录必须是仅当前用户可访问的目录: {}", dir.display());
        }
        Ok(())
    }

    pub(super) fn read(dir: &Path, id: &str) -> Result<Option<String>> {
        if !dir.exists() {
            return Ok(None);
        }
        check_dir(dir)?;
        let path = path(dir, id);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !meta.file_type().is_file() || meta.permissions().mode() & 0o077 != 0 {
            bail!("凭证文件权限不安全: {}", path.display());
        }
        Ok(Some(std::fs::read_to_string(path)?))
    }

    pub(super) fn write(dir: &Path, id: &str, key: &str) -> Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        check_dir(dir)?;
        let temp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?;
            file.write_all(key.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&temp, path(dir, id))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    }

    pub(super) fn remove(dir: &Path, id: &str) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        check_dir(dir)?;
        match std::fs::remove_file(path(dir, id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn default_dir() -> Result<PathBuf> {
        directory()
    }
}

#[cfg(unix)]
pub fn set_key(id: &str, key: &str) -> Result<()> {
    let dir = credential_files::default_dir()?;
    // Existing file-backed credentials remain file-backed to avoid stale copies.
    if credential_files::read(&dir, id)?.is_none() {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Ok(entry) = keyring::Entry::new("aster", id) {
            if entry.set_password(key).is_ok() {
                return Ok(());
            }
        }
    }
    credential_files::write(&dir, id, key)
}
#[cfg(unix)]
pub fn get_key(id: &str) -> Result<String> {
    if let Some(key) = credential_files::read(&credential_files::default_dir()?, id)? {
        if key.is_empty() {
            bail!("服务商凭证已删除，请重新配置");
        }
        return Ok(key);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return keyring::Entry::new("aster", id)?
        .get_password()
        .context("无法读取服务商凭证，请重新配置");
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    bail!("无法读取服务商凭证，请重新配置")
}
#[cfg(unix)]
pub fn delete_key(id: &str) -> Result<()> {
    let dir = credential_files::default_dir()?;
    let file_exists = credential_files::read(&dir, id)?.is_some();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    match keyring::Entry::new("aster", id).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => credential_files::remove(&dir, id),
        // A tombstone prevents an older keyring entry from reappearing later.
        Err(_) if file_exists => credential_files::write(&dir, id, ""),
        Err(error) => Err(error.into()),
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = file_exists;
        credential_files::remove(&dir, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn headless_credentials_survive_restart_and_delete() {
        const CHILD: &str = "ASTER_CREDENTIAL_TEST_CHILD";
        if let Ok(stage) = std::env::var(CHILD) {
            match stage.as_str() {
                "save" => set_key("example", "example-secret").unwrap(),
                "read" => assert_eq!(get_key("example").unwrap(), "example-secret"),
                "delete" => delete_key("example").unwrap(),
                "deleted" => assert!(get_key("example").is_err()),
                _ => unreachable!(),
            }
            return;
        }
        let dir = std::env::temp_dir().join(format!("aster-headless-{}", uuid::Uuid::new_v4()));
        for stage in ["save", "read", "delete", "deleted"] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "providers::tests::headless_credentials_survive_restart_and_delete",
                ])
                .env(CHILD, stage)
                .env("ASTER_HOME", &dir)
                .env(
                    "DBUS_SESSION_BUS_ADDRESS",
                    "unix:path=/nonexistent/aster-test-bus",
                )
                .status()
                .unwrap();
            assert!(status.success(), "credential stage {stage} failed");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn private_credentials_round_trip_and_isolation() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("aster-credentials-{}", uuid::Uuid::new_v4()));
        credential_files::write(&dir, "first", "secret-one").unwrap();
        credential_files::write(&dir, "second", "secret-two").unwrap();
        assert_eq!(
            credential_files::read(&dir, "first").unwrap().as_deref(),
            Some("secret-one")
        );
        credential_files::write(&dir, "first", "updated").unwrap();
        assert_eq!(
            credential_files::read(&dir, "first").unwrap().as_deref(),
            Some("updated")
        );
        credential_files::remove(&dir, "first").unwrap();
        assert_eq!(credential_files::read(&dir, "first").unwrap(), None);
        assert_eq!(
            credential_files::read(&dir, "second").unwrap().as_deref(),
            Some("secret-two")
        );
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for entry in std::fs::read_dir(&dir).unwrap() {
            assert_eq!(
                entry.unwrap().metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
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
                model_context_windows: [("m".to_owned(), 128_000)].into_iter().collect(),
                has_key: true,
                kind: ProviderKind::Custom,
            }],
            default: Some(Selection {
                provider_id: "test".into(),
                model: "m".into(),
            }),
        };
        config.save_to(&path).unwrap();
        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.default, config.default);
        assert_eq!(
            loaded.context_window(loaded.default.as_ref().unwrap()),
            Some(128_000)
        );
        assert_eq!(
            loaded.context_window(&Selection {
                provider_id: "test".into(),
                model: "unknown".into()
            }),
            None
        );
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
