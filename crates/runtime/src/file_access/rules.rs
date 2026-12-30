//! Evaluate rules relative to the granted directory, without reopening ambient paths.
use super::*;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

#[derive(Clone)]
pub(super) struct Rules(Vec<Arc<Gitignore>>);

impl Rules {
    pub(super) fn new() -> Result<Self> {
        let mut b = GitignoreBuilder::new("");
        b.case_insensitive(cfg!(windows))?;
        for pattern in [
            ".git/",
            ".env",
            ".env.*",
            "node_modules/",
            "target/",
            "dist/",
            "build/",
            ".venv/",
            "__pycache__/",
            ".aster/",
        ] {
            b.add_line(Some("<defaults>".into()), pattern)?;
        }
        Ok(Self(vec![Arc::new(b.build()?)]))
    }

    pub(super) fn enter(&self, root: &Root, dir: &Path) -> Result<Self> {
        let mut rules = self.clone();
        let mut b = GitignoreBuilder::new(dir);
        b.case_insensitive(cfg!(windows))?;
        for name in [".gitignore", ".asterignore"] {
            let path = dir.join(name);
            match root.dir.symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(m) if !m.is_file() => bail!("invalid ignore file {}", path.display()),
                _ => {}
            }
            let file = root.dir.open(&path)?;
            check_file(&file)?;
            let mut text = String::new();
            file.take(262145).read_to_string(&mut text)?;
            if text.len() > 262144 {
                bail!("ignore file too large: {}", path.display())
            }
            for (index, line) in text.lines().enumerate() {
                b.add_line(Some(path.clone()), line)
                    .with_context(|| format!("{}:{}", path.display(), index + 1))?;
            }
        }
        let layer = b.build()?;
        if !layer.is_empty() {
            rules.0.push(Arc::new(layer));
        }
        Ok(rules)
    }

    pub(super) fn ignored(&self, path: &Path, is_dir: bool) -> Option<String> {
        for layer in self.0.iter().rev() {
            match layer.matched(path, is_dir) {
                ignore::Match::Ignore(g) => {
                    return Some(format!("{}: {}", g.from()?.display(), g.original()))
                }
                ignore::Match::Whitelist(_) => break,
                _ => {}
            }
        }
        None
    }

    pub(super) fn check(root: &Root, path: &Path, is_dir: bool) -> Result<Self> {
        let mut rules = Self::new()?;
        let mut prefix = PathBuf::new();
        for part in path.components() {
            if part == Component::CurDir {
                continue;
            }
            rules = rules.enter(root, &prefix)?;
            prefix.push(part);
            if let Some(reason) = rules.ignored(&prefix, is_dir || prefix != path) {
                bail!("{} 已忽略 (ignored by {reason})", prefix.display());
            }
            match root.dir.symlink_metadata(&prefix) {
                Ok(m) if m.is_symlink() => bail!("symbolic link not allowed: {}", prefix.display()),
                Ok(m) if prefix == path && !is_dir && !m.is_file() => {
                    bail!("expected a regular file")
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(rules)
    }
}
