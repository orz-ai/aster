use anyhow::{bail, Context, Result};
use runtime::FileAccess;
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

pub fn search(access: &FileAccess, cwd: &Path, query: &str) -> Result<Vec<(String, bool)>> {
    if query.len() > 100 || query.chars().any(char::is_control) {
        bail!("搜索内容过长或包含控制字符")
    }
    let query = globset::escape(query);
    let patterns = if query.is_empty() {
        vec!["**".to_owned()]
    } else {
        vec![format!("**/*{query}*"), format!("**/*{query}*/**")]
    };
    let (_, rx) = tokio::sync::watch::channel(false);
    let mut items = BTreeSet::new();
    for pattern in patterns {
        let result: Value = serde_json::from_str(&access.search(
            cwd,
            false,
            &json!({"pattern":pattern,"limit":200}),
            &rx,
        )?)?;
        for row in result["matches"]
            .as_array()
            .context("invalid search response")?
        {
            let Some(file) = row["path"].as_str() else {
                continue;
            };
            if file.chars().any(char::is_control) {
                continue;
            }
            items.insert((file.to_owned(), false));
            let mut parent = Path::new(file).parent();
            while let Some(p) = parent.filter(|p| !p.as_os_str().is_empty()) {
                items.insert((p.to_string_lossy().into_owned(), true));
                parent = p.parent();
            }
        }
    }
    Ok(items.into_iter().take(200).collect())
}

pub fn expand(
    access: &FileAccess,
    cwd: &Path,
    path: &str,
    directory: bool,
) -> Result<Vec<(String, String)>> {
    let paths = if directory {
        let (_, rx) = tokio::sync::watch::channel(false);
        let result: Value = serde_json::from_str(&access.search(
            cwd,
            false,
            &json!({"path":path,"pattern":"**","limit":21}),
            &rx,
        )?)?;
        let rows = result["matches"]
            .as_array()
            .context("invalid search response")?;
        if rows.len() > 20 || !result["next_offset"].is_null() {
            bail!("目录文件超过 20 个，请选择更小的目录或单个文件")
        }
        rows.iter()
            .filter_map(|r| r["path"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    } else {
        vec![path.to_owned()]
    };
    if paths.is_empty() {
        bail!("目录中没有可读取的文件")
    }
    let mut result = Vec::new();
    let mut total = 0;
    for path in paths {
        if path.chars().any(char::is_control) {
            bail!("路径包含控制字符")
        }
        let text = access
            .read(cwd, &path)
            .with_context(|| format!("读取 {path}"))?;
        total += text.len();
        if total > 200_000 {
            bail!("内容超过 200 KB，请缩小选择范围")
        };
        result.push((path, text));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_and_references_respect_limits_and_rules() -> Result<()> {
        let cwd = std::env::temp_dir().join(format!("aster-context-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(cwd.join("src"))?;
        std::fs::write(cwd.join("src/你好.rs"), "中文\\nfn main() {}")?;
        std::fs::write(cwd.join("src/.env"), "secret")?;
        std::fs::write(cwd.join("src/binary"), [0xff])?;
        std::fs::write(cwd.join("src/large"), vec![b'x'; 100_001])?;
        let access = FileAccess::new(&cwd, &[], &[])?;
        let found = search(&access, &cwd, "你好")?;
        assert!(found.contains(&("src/你好.rs".into(), false)));
        assert!(search(&access, &cwd, "src")?.contains(&("src".into(), true)));
        assert!(!search(&access, &cwd, "")?
            .iter()
            .any(|(p, _)| p.ends_with(".env")));
        assert_eq!(
            expand(&access, &cwd, "src/你好.rs", false)?[0].1,
            "中文\\nfn main() {}"
        );
        for path in [
            "src/.env",
            "src/binary",
            "src/large",
            "../outside",
            "missing",
        ] {
            assert!(expand(&access, &cwd, path, false).is_err(), "{path}");
        }
        assert!(expand(&access, &cwd, "src", true).is_err());
        std::fs::remove_file(cwd.join("src/binary"))?;
        std::fs::remove_file(cwd.join("src/large"))?;
        assert_eq!(expand(&access, &cwd, "src", true)?.len(), 1);
        for i in 0..3 {
            std::fs::write(cwd.join(format!("src/{i}")), vec![b'x'; 70_000])?;
        }
        assert!(expand(&access, &cwd, "src", true)
            .unwrap_err()
            .to_string()
            .contains("200 KB"));
        for i in 3..22 {
            std::fs::write(cwd.join(format!("src/{i}")), "a")?;
        }
        assert!(expand(&access, &cwd, "src", true)
            .unwrap_err()
            .to_string()
            .contains("20"));
        std::fs::remove_dir_all(cwd)?;
        Ok(())
    }
}
