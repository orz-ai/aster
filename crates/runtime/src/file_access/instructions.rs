use super::*;
use std::collections::BTreeSet;

pub(crate) struct Instruction {
    pub path: PathBuf,
    pub text: String,
    pub global: bool,
}

impl FileAccess {
    pub(crate) fn instructions(&self, cwd: &Path, targets: &[(String, bool)]) -> Vec<Instruction> {
        let home = std::env::var_os("ASTER_HOME")
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|home| home.join(".aster")));
        self.layers(cwd, targets, home.as_deref())
    }

    // Stop at the closest repository boundary, or the outermost readable ancestor.
    fn project_root(&self, cwd: &Path) -> PathBuf {
        let Ok(root) = self.context_root(cwd) else {
            return cwd.to_owned();
        };
        for dir in cwd.ancestors().take_while(|d| d.starts_with(&root.path)) {
            let rel = dir.strip_prefix(&root.path).unwrap();
            if root.dir.symlink_metadata(rel.join(".git")).is_ok() {
                return dir.to_owned();
            }
        }
        root.path.clone()
    }

    fn layers(
        &self,
        cwd: &Path,
        targets: &[(String, bool)],
        home: Option<&Path>,
    ) -> Vec<Instruction> {
        let Ok(cwd) = dunce::canonicalize(cwd) else {
            return Vec::new();
        };
        let project = self.project_root(&cwd);
        let mut dirs = BTreeSet::new();
        let mut add = |dir: &Path| {
            for ancestor in dir.ancestors().take_while(|p| p.starts_with(&project)) {
                if !dirs.insert(ancestor.to_owned()) {
                    break;
                }
            }
        };
        add(&cwd);
        for (path, is_dir) in targets {
            let Ok(abs) = Self::absolute(&cwd, path) else {
                continue;
            };
            if !abs.starts_with(&project) {
                continue;
            }
            let Ok(root) = self.context_root(&abs) else {
                continue;
            };
            if Rules::check(root, abs.strip_prefix(&root.path).unwrap(), *is_dir).is_err() {
                continue;
            }
            if *is_dir {
                add(&abs)
            } else if let Some(parent) = abs.parent() {
                add(parent)
            }
        }
        let mut result = Vec::new();
        let home = home.and_then(|p| Self::absolute(&cwd, p.to_str()?).ok());
        if let Some(dir) = &home {
            dirs.remove(dir);
        }
        for dir in home.iter().cloned().chain(dirs) {
            let path = dir.join("AGENTS.md");
            let Some(name) = path.to_str() else { continue };
            if let Ok(text) = self.read(&cwd, name) {
                if !text.trim().is_empty() {
                    result.push(Instruction {
                        path,
                        text,
                        global: home.as_ref() == Some(&dir),
                    });
                }
            }
        }
        result
    }
}

#[test]
fn hierarchy_is_scoped_and_cannot_extend_read_access() -> Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let project = dir.join("repo");
    let cwd = project.join("src");
    let user = dir.join("user");
    for path in [
        &user,
        &project,
        &cwd,
        &cwd.join("nested"),
        &cwd.join("sibling"),
        &dir,
    ] {
        std::fs::create_dir_all(path)?;
        std::fs::write(
            path.join("AGENTS.md"),
            format!("style={}", path.file_name().unwrap().to_string_lossy()),
        )?;
    }
    std::fs::create_dir(project.join(".git"))?;
    let a = FileAccess::new(&cwd, &[dir.clone()], &[])?;
    let layers = |a: &FileAccess| {
        a.layers(
            &cwd,
            &[
                ("nested/new.rs".into(), false),
                ("../outside".into(), false),
            ],
            Some(&user),
        )
        .into_iter()
        .map(|layer| layer.text)
        .collect::<Vec<_>>()
    };
    assert_eq!(
        layers(&a),
        ["style=user", "style=repo", "style=src", "style=nested"]
    );
    let limited = FileAccess::new(&cwd, &[], &[])?;
    assert_eq!(layers(&limited), ["style=src", "style=nested"]);
    std::fs::write(cwd.join(".asterignore"), "nested/")?;
    assert_eq!(layers(&limited), ["style=src"]);
    std::fs::remove_file(cwd.join("AGENTS.md"))?;
    assert!(layers(&limited).is_empty());
    assert!(limited
        .read(&cwd, user.join("AGENTS.md").to_str().unwrap())
        .is_err());
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
