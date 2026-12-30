//! Directory-scoped access for the built-in file tools. Shell commands are separate.
mod instructions;
pub(crate) use instructions::Instruction;
mod patch;
mod rules;
mod search;
use anyhow::{bail, Context, Result};
use cap_std::fs::{Dir, OpenOptions};
use rules::Rules;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
struct Root {
    path: PathBuf,
    dir: Arc<Dir>,
}

fn check_file(file: &cap_std::fs::File) -> Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        bail!("only regular files are supported");
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.nlink() != 1 {
            bail!("files with multiple hard links are not supported");
        }
    }
    Ok(())
}

/// Directory handles are opened once so replacing a configured path cannot redirect access.
#[derive(Clone)]
pub struct FileAccess {
    read: Vec<Root>,
    write: Vec<Root>,
}

impl FileAccess {
    /// Empty lists default to the workspace; explicit roots replace that default.
    pub fn new(workspace: &Path, read_dirs: &[PathBuf], write_dirs: &[PathBuf]) -> Result<Self> {
        let workspace =
            dunce::canonicalize(workspace).context("cannot resolve working directory")?;
        let make_roots = |extra: &[PathBuf]| -> Result<Vec<Root>> {
            let mut roots: Vec<Root> = Vec::new();
            let paths: Vec<&Path> = if extra.is_empty() {
                vec![workspace.as_path()]
            } else {
                extra.iter().map(PathBuf::as_path).collect()
            };
            for path in paths {
                let path = if path.is_absolute() {
                    path.to_owned()
                } else {
                    workspace.join(path)
                };
                let path = dunce::canonicalize(&path).with_context(|| {
                    format!("cannot resolve allowed directory {}", path.display())
                })?;
                if roots.iter().any(|root| root.path == path) {
                    continue;
                }
                let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority())
                    .with_context(|| format!("cannot open allowed directory {}", path.display()))?;
                roots.push(Root {
                    path,
                    dir: Arc::new(dir),
                });
            }
            Ok(roots)
        };
        Ok(Self {
            read: make_roots(read_dirs)?,
            write: make_roots(write_dirs)?,
        })
    }

    fn absolute(cwd: &Path, path: &str) -> Result<PathBuf> {
        let input = Path::new(path);
        if input.as_os_str().is_empty()
            || input
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            bail!("file path must not be empty or contain '..'");
        }
        // Reject drive-relative paths on Windows, which do not have an unambiguous base.
        if !input.is_absolute()
            && input
                .components()
                .any(|c| matches!(c, Component::Prefix(_)))
        {
            bail!("drive-relative file paths are not supported");
        }
        let absolute = if input.is_absolute() {
            dunce::simplified(input).to_owned()
        } else {
            dunce::canonicalize(cwd)
                .context("cannot resolve session working directory")?
                .join(input)
        };
        Ok(absolute.components().collect())
    }

    fn context_root(&self, absolute: &Path) -> Result<&Root> {
        self.read
            .iter()
            .filter(|r| absolute.starts_with(&r.path))
            .min_by_key(|r| r.path.components().count())
            .context("outside allowed read directories (configure --read-dir)")
    }

    fn target(&self, cwd: &Path, path: &str, read: bool, write: bool) -> Result<(Root, PathBuf)> {
        let absolute = Self::absolute(cwd, path)?;
        let select = |roots: &[Root]| {
            roots
                .iter()
                .filter(|root| absolute.starts_with(&root.path))
                .max_by_key(|root| root.path.components().count())
                .cloned()
        };
        let read_root = if read {
            Some(
                select(&self.read)
                    .context("file is outside allowed read directories (configure --read-dir)")?,
            )
        } else {
            None
        };
        let write_root = if write {
            Some(
                select(&self.write)
                    .context("file is outside allowed write directories (configure --write-dir)")?,
            )
        } else {
            None
        };
        if read {
            let r = self.context_root(&absolute)?;
            Rules::check(r, absolute.strip_prefix(&r.path)?, false)?;
        }
        // For edit, anchor both reading and writing to the narrower of the two grants.
        let root = match (read_root, write_root) {
            (Some(r), Some(w)) => {
                if r.path.components().count() >= w.path.components().count() {
                    r
                } else {
                    w
                }
            }
            (Some(r), None) => r,
            (None, Some(w)) => w,
            _ => unreachable!(),
        };
        let relative = absolute.strip_prefix(&root.path)?.to_owned();
        if relative.as_os_str().is_empty() {
            bail!("file path refers to an allowed directory, not a file");
        }
        Ok((root, relative))
    }

    pub(crate) fn check(&self, cwd: &Path, path: &str, read: bool, write: bool) -> Result<()> {
        self.target(cwd, path, read, write).map(|_| ())
    }

    pub fn read(&self, cwd: &Path, path: &str) -> Result<String> {
        let (root, relative) = self.target(cwd, path, true, false)?;
        let file = root
            .dir
            .open(&relative)
            .context("cannot open file within allowed read directory")?;
        check_file(&file)?;
        let mut data = Vec::new();
        file.take(100_001).read_to_end(&mut data)?;
        if data.len() > 100_000 {
            bail!("file exceeds 100 KB");
        }
        String::from_utf8(data).context("file is not UTF-8")
    }

    pub(crate) fn write(&self, cwd: &Path, path: &str, content: &str) -> Result<()> {
        let (root, relative) = self.target(cwd, path, false, true)?;
        if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
            root.dir
                .create_dir_all(parent)
                .context("cannot create directory within allowed write directory")?;
        }
        let mut file = root
            .dir
            .open_with(
                &relative,
                OpenOptions::new().write(true).create(true).truncate(false),
            )
            .context("cannot open file within allowed write directory")?;
        check_file(&file)?;
        file.write_all(content.as_bytes())?;
        file.set_len(content.len() as u64)?;
        Ok(())
    }

    pub(crate) fn edit(&self, cwd: &Path, path: &str, old: &str, new: &str) -> Result<()> {
        let (root, relative) = self.target(cwd, path, true, true)?;
        let mut file = root
            .dir
            .open_with(&relative, OpenOptions::new().read(true).write(true))
            .context("cannot open file within allowed read and write directories")?;
        check_file(&file)?;
        let mut before = String::new();
        file.read_to_string(&mut before)?;
        if old.is_empty() || before.matches(old).count() != 1 {
            bail!("old_text must be nonempty and match exactly once");
        }
        let after = before.replacen(old, new, 1);
        file.seek(SeekFrom::Start(0))?;
        file.write_all(after.as_bytes())?;
        file.set_len(after.len() as u64)?;
        Ok(())
    }
}

pub(crate) struct Change {
    root: Root,
    relative: PathBuf,
    path: String,
    permissions: Option<cap_std::fs::Permissions>,
    before: Option<String>,
    after: Option<String>,
}

impl Change {
    pub fn preview(&self) -> String {
        let old = self.before.as_deref().unwrap_or_default();
        let new = self.after.as_deref().unwrap_or_default();
        let kind = match (&self.before, &self.after) {
            (None, _) => "新增",
            (_, None) => "删除",
            _ if old == new => "无变化",
            _ => "修改",
        };
        let patch = similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .context_radius(3)
            .to_string();
        let mut out = String::new();
        for ch in format!("{kind} {:?}\n{patch}", self.path).chars() {
            if ch.is_control() && ch != '\n' {
                out.extend(ch.escape_default())
            } else {
                out.push(ch)
            }
        }
        out
    }

    pub fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        if self.before.is_none() {
            return "absent".into();
        }
        format!(
            "{:x}",
            Sha256::digest(self.before.as_deref().unwrap_or_default().as_bytes())
        )
    }

    pub fn apply(&self) -> Result<String> {
        let dir = &self.root.dir;
        let path = &self.relative;
        let conflict = format!("文件冲突：{} 在预览后发生变化，请重新检查", self.path);
        if self.before.is_none() {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                dir.create_dir_all(parent)?;
            }
            let mut file = dir
                .open_with(path, OpenOptions::new().write(true).create_new(true))
                .context(conflict)?;
            if let Some(perms) = &self.permissions {
                file.set_permissions(perms.clone())?;
            }
            file.write_all(self.after.as_ref().unwrap().as_bytes())?;
        } else {
            let mut file = dir
                .open_with(path, OpenOptions::new().read(true).write(true))
                .context(conflict.clone())?;
            check_file(&file)?;
            let mut current = String::new();
            file.read_to_string(&mut current)
                .context(conflict.clone())?;
            if Some(&current) != self.before.as_ref() {
                bail!("{conflict}")
            }
            if let Some(after) = &self.after {
                file.seek(SeekFrom::Start(0))?;
                file.write_all(after.as_bytes())?;
                file.set_len(after.len() as u64)?;
            } else {
                drop(file);
                dir.remove_file(path)?;
            }
        }
        Ok(format!(
            "{} {}",
            if self.after.is_none() {
                "Deleted"
            } else {
                "Wrote"
            },
            self.path
        ))
    }
}

impl FileAccess {
    fn single(&self, cwd: &Path, name: &str, args: &serde_json::Value) -> Result<Option<Change>> {
        if !matches!(name, "write" | "edit" | "delete" | "apply_patch") {
            return Ok(None);
        }
        let field = |key: &str| {
            args[key]
                .as_str()
                .with_context(|| format!("missing string argument: {key}"))
        };
        let path = field("path")?;
        let (mut root, mut relative) = self.target(cwd, path, false, true)?;
        let mut permissions = None;
        let before = match root.dir.symlink_metadata(&relative) {
            Ok(meta) => {
                if !meta.is_file() {
                    bail!("expected a regular file")
                }
                (root, relative) = self.target(cwd, path, true, true)?;
                let mut file = root.dir.open(&relative)?;
                permissions = Some(file.metadata()?.permissions());
                check_file(&file)?;
                let mut text = String::new();
                file.read_to_string(&mut text)?;
                Some(text)
            }
            Err(e) if name == "write" && e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let after = match name {
            "apply_patch" => Some(patch::patched(
                before.as_deref().unwrap(),
                path,
                field("patch")?,
            )?),
            "delete" => None,
            "write" => Some(field("content")?.to_owned()),
            _ => {
                let old = field("old_text")?;
                let text = before.as_ref().unwrap();
                if old.is_empty() || text.matches(old).count() != 1 {
                    bail!("old_text must be nonempty and match exactly once")
                }
                Some(text.replacen(old, field("new_text")?, 1))
            }
        };
        Ok(Some(Change {
            permissions,
            root,
            relative,
            path: path.into(),
            before,
            after,
        }))
    }
}

#[derive(Default)]
pub(crate) struct History {
    turns: Vec<(usize, Vec<Change>)>,
    start: usize,
    new_turn: bool,
}

impl History {
    pub fn begin(&mut self, start: usize) {
        self.start = start;
        self.new_turn = true;
    }

    fn record_one(&mut self, mut change: Change) {
        if change.before == change.after {
            return;
        }
        if self.new_turn || self.turns.is_empty() {
            self.turns.push((self.start, Vec::new()));
            self.new_turn = false;
        }
        // Keep the inverse, in execution order. This also handles multiple
        // edits to one file and turns interrupted midway through execution.
        std::mem::swap(&mut change.before, &mut change.after);
        self.turns.last_mut().unwrap().1.push(change);
    }

    pub fn undo(&mut self) -> Result<(usize, String)> {
        let (start, turn) = self
            .turns
            .last_mut()
            .context("当前会话没有可撤销的文件修改")?;
        {
            let mut expected = std::collections::HashMap::new();
            for change in turn.iter().rev() {
                let path = change.root.path.join(&change.relative);
                let conflict = format!("撤销冲突：{} 已被其他操作修改，未执行撤销", change.path);
                if let Some(later) = expected.insert(path, &change.after) {
                    if later != &change.before {
                        bail!("{conflict}")
                    }
                } else {
                    let dir = &change.root.dir;
                    match dir.symlink_metadata(&change.relative) {
                        Ok(meta) if meta.is_file() && change.before.is_some() => {
                            let mut file = dir.open(&change.relative)?;
                            check_file(&file)?;
                            let mut text = String::new();
                            file.read_to_string(&mut text).context(conflict.clone())?;
                            if Some(&text) != change.before.as_ref() {
                                bail!("{conflict}")
                            }
                        }
                        Err(e)
                            if e.kind() == std::io::ErrorKind::NotFound
                                && change.before.is_none() => {}
                        _ => bail!("{conflict}"),
                    }
                }
            }
        }
        let mut done = Vec::new();
        while let Some(change) = turn.last() {
            change.apply().with_context(|| {
                format!("撤销停止，已回退 {} 项，剩余 {} 项", done.len(), turn.len())
            })?;
            done.push(format!("{:?}", change.path));
            turn.pop();
        }
        let start = *start;
        self.turns.pop();
        Ok((
            start,
            format!(
                "已撤销 {} 项文件修改：{}。不包含 Shell 命令的副作用。",
                done.len(),
                done.join("、")
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        base: PathBuf,
        work: PathBuf,
        outside: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let base =
                std::env::temp_dir().join(format!("aster-file-access-{}", uuid::Uuid::new_v4()));
            let work = base.join("project");
            let outside = base.join("outside");
            std::fs::create_dir_all(&work).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            Self {
                base,
                work,
                outside,
            }
        }
    }
    #[test]
    fn context_rules_respect_grants_and_nested_negation() {
        let f = Fixture::new();
        let a = FileAccess::new(&f.work, &[], &[]).unwrap();
        std::fs::create_dir(f.work.join("src")).unwrap();
        for (p, t) in [
            (".gitignore", "*.txt\n"),
            (".asterignore", "!keep.txt\nprivate/"),
            ("src/.asterignore", "!visible.txt\n/secret"),
            ("keep.txt", "ok"),
            ("src/visible.txt", "ok"),
            ("src/hidden.txt", "no"),
            ("src/secret", "no"),
            (".env", "no"),
        ] {
            std::fs::write(f.work.join(p), t).unwrap();
        }
        for path in ["keep.txt", "src/visible.txt"] {
            assert_eq!(a.read(&f.work, path).unwrap(), "ok");
        }
        for path in ["src/hidden.txt", "src/secret", ".env", "private/file"] {
            assert!(a
                .read(&f.work, path)
                .unwrap_err()
                .to_string()
                .contains("ignored"));
        }
        assert!(a
            .read(&f.work, f.outside.join("keep.txt").to_str().unwrap())
            .unwrap_err()
            .to_string()
            .contains("outside"));
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn undo_preflights_whole_turn_and_preserves_external_edits() {
        let f = Fixture::new();
        let access = FileAccess::new(&f.work, &[], &[]).unwrap();
        let a = f.work.join("a");
        let b = f.work.join("b");
        std::fs::write(&a, "original").unwrap();
        let mut history = History::default();
        let apply = |history: &mut History, name, path, text| {
            let change = access
                .plan(
                    &f.work,
                    name,
                    &serde_json::json!({"path":path,"content":text}),
                )
                .unwrap()
                .unwrap();
            change.apply().unwrap();
            history.record(change);
        };
        history.begin(0);
        apply(&mut history, "write", "a", "first");
        apply(&mut history, "write", "a", "second");
        apply(&mut history, "write", "b", "new");
        history.begin(0);
        apply(&mut history, "delete", "b", "");
        history.undo().unwrap();
        std::fs::write(&a, "mine").unwrap();
        assert!(history.undo().is_err());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "new");
        std::fs::write(&a, "second").unwrap();
        history.undo().unwrap();
        assert!(!b.exists());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "original");
        assert!(history.undo().is_err());
    }

    #[test]
    fn preview_checks_creation_edit_deletion_and_external_changes() {
        let f = Fixture::new();
        let access = FileAccess::new(&f.work, &[], &[]).unwrap();
        let file = f.work.join("a");
        let plan = |name, args| access.plan(&f.work, name, &args).unwrap().unwrap();
        let add = plan(
            "write",
            serde_json::json!({"path":"a","content":"one\ntwo\n"}),
        );
        assert!(add.preview().contains("+two"));
        assert!(!file.exists());
        add.apply().unwrap();
        assert!(add.apply().is_err());
        let edit = plan(
            "edit",
            serde_json::json!({"path":"a","old_text":"one","new_text":"three"}),
        );
        assert!(edit.preview().contains("-one\n+three"));
        std::fs::write(&file, "external").unwrap();
        assert!(edit.apply().is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "external");
        let del = plan("delete", serde_json::json!({"path":"a"}));
        assert!(del.preview().contains("-external"));
        del.apply().unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn default_scope_blocks_outside_and_parent_traversal() {
        let f = Fixture::new();
        let access = FileAccess::new(&f.work, &[], &[]).unwrap();
        access.write(&f.work, "nested/file", "hello").unwrap();
        assert_eq!(access.read(&f.work, "nested/file").unwrap(), "hello");
        let absolute = f.work.join("nested/file").to_string_lossy().into_owned();
        access.edit(&f.work, &absolute, "hello", "world").unwrap();
        assert_eq!(std::fs::read_to_string(&absolute).unwrap(), "world");
        let outside = f.outside.join("file").to_string_lossy().into_owned();
        std::fs::write(&outside, "original").unwrap();
        assert!(access.read(&f.work, &outside).is_err());
        assert!(access.write(&f.work, &outside, "changed").is_err());
        assert!(access
            .edit(&f.work, &outside, "original", "changed")
            .is_err());
        assert!(access.read(&f.work, "../outside/file").is_err());
        assert!(access.write(&f.work, "nested/../file", "bad").is_err());
        let similar = f.base.join("project-other");
        std::fs::create_dir_all(&similar).unwrap();
        assert!(access
            .write(&f.work, &similar.join("file").to_string_lossy(), "bad")
            .is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "original");
    }

    #[test]
    fn configured_read_and_write_roots_are_independent() {
        let f = Fixture::new();
        let read = f.outside.join("read");
        let write = f.outside.join("write");
        std::fs::create_dir_all(&read).unwrap();
        std::fs::create_dir_all(&write).unwrap();
        std::fs::write(read.join("file"), "read only").unwrap();
        let access = FileAccess::new(&f.work, &[read.clone()], &[write.clone()]).unwrap();
        let input = read.join("file").to_string_lossy().into_owned();
        let output = write.join("file").to_string_lossy().into_owned();
        assert_eq!(access.read(&f.work, &input).unwrap(), "read only");
        assert!(access.write(&f.work, &input, "no").is_err());
        access.write(&f.work, &output, "write only").unwrap();
        assert!(access.read(&f.work, &output).is_err());
        assert!(access.edit(&f.work, &output, "write", "no").is_err());
        assert!(access.write(&f.work, "project-file", "no").is_err());
        assert!(FileAccess::new(&f.work, &[f.outside.join("missing")], &[]).is_err());
        let access = FileAccess::new(&f.work, &[write.clone()], &[write]).unwrap();
        access.edit(&f.work, &output, "write", "edited").unwrap();
        assert_eq!(std::fs::read_to_string(output).unwrap(), "edited only");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_the_granted_directory() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        std::fs::write(f.outside.join("secret"), "private").unwrap();
        symlink(&f.outside, f.work.join("link")).unwrap();
        symlink(f.outside.join("secret"), f.work.join("file-link")).unwrap();
        let access = FileAccess::new(&f.work, &[], &[]).unwrap();
        assert!(access.read(&f.work, "link/secret").is_err());
        assert!(access.read(&f.work, "file-link").is_err());
        assert!(access.write(&f.work, "link/new", "bad").is_err());
        assert!(access
            .edit(&f.work, "link/secret", "private", "bad")
            .is_err());
        assert!(!f.outside.join("new").exists());
        assert_eq!(
            std::fs::read_to_string(f.outside.join("secret")).unwrap(),
            "private"
        );
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_files_cannot_read_or_modify_a_file_outside_scope() {
        let f = Fixture::new();
        std::fs::write(f.outside.join("secret"), "private").unwrap();
        std::fs::hard_link(f.outside.join("secret"), f.work.join("linked")).unwrap();
        let access = FileAccess::new(&f.work, &[], &[]).unwrap();
        assert!(access.read(&f.work, "linked").is_err());
        assert!(access.write(&f.work, "linked", "bad").is_err());
        assert!(access.edit(&f.work, "linked", "private", "bad").is_err());
        assert_eq!(
            std::fs::read_to_string(f.outside.join("secret")).unwrap(),
            "private"
        );
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_granted_root_with_a_symlink_does_not_redirect_access() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let access = FileAccess::new(&f.work, &[], &[]).unwrap();
        let moved = f.base.join("moved-project");
        std::fs::rename(&f.work, &moved).unwrap();
        symlink(&f.outside, &f.work).unwrap();
        let path = f.work.join("file").to_string_lossy().into_owned();
        access.write(&moved, &path, "safe").unwrap();
        assert!(!f.outside.join("file").exists());
        assert_eq!(std::fs::read_to_string(moved.join("file")).unwrap(), "safe");
    }

    #[cfg(unix)]
    #[test]
    fn edit_cannot_use_a_wider_write_grant_to_escape_a_narrow_read_grant() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let sub = f.work.join("readable");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(f.work.join("secret"), "original").unwrap();
        symlink("../secret", sub.join("link")).unwrap();
        let access = FileAccess::new(&f.work, &[sub.clone()], &[f.work.clone()]).unwrap();
        let link = sub.join("link").to_string_lossy().into_owned();
        assert!(access.edit(&f.work, &link, "original", "bad").is_err());
        assert_eq!(
            std::fs::read_to_string(f.work.join("secret")).unwrap(),
            "original"
        );
    }
}
