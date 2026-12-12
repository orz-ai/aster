//! Directory-scoped access for the built-in file tools. Shell commands are separate.
use anyhow::{bail, Context, Result};
use cap_std::fs::{Dir, OpenOptions};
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

    #[cfg(target_os = "linux")]
    pub(crate) fn sandbox_roots(&self) -> Result<Vec<(PathBuf, bool, std::fs::File)>> {
        let mut roots = Vec::new();
        for (root, write) in self
            .read
            .iter()
            .map(|root| (root, false))
            .chain(self.write.iter().map(|root| (root, true)))
        {
            roots.push((
                root.path.clone(),
                write,
                root.dir.try_clone()?.into_std_file(),
            ));
        }
        roots.sort_by_key(|(path, write, _)| (path.components().count(), *write));
        Ok(roots)
    }

    fn target(&self, cwd: &Path, path: &str, read: bool, write: bool) -> Result<(Root, PathBuf)> {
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

    pub(crate) fn read(&self, cwd: &Path, path: &str) -> Result<String> {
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
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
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
