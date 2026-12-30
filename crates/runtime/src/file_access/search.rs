use super::*;
use serde_json::{json, Value};
use tokio::sync::watch;

struct Search<'a> {
    root: &'a Root,
    base: &'a Path,
    cwd: &'a Path,
    glob: globset::GlobMatcher,
    regex: Option<regex::Regex>,
    offset: u64,
    limit: usize,
    matches: Vec<Value>,
    bytes: usize,
    skipped: usize,
    cancel: &'a watch::Receiver<bool>,
    deadline: std::time::Instant,
}

impl FileAccess {
    pub(crate) fn search(
        &self,
        cwd: &Path,
        grep: bool,
        args: &Value,
        cancel: &watch::Receiver<bool>,
    ) -> Result<String> {
        let path = args
            .get("path")
            .map_or(Ok("."), |p| p.as_str().context("expected path"))?;
        let absolute = Self::absolute(cwd, path)?;
        let root = self.context_root(&absolute)?;
        let base = absolute.strip_prefix(&root.path)?;
        let rules = Rules::check(root, base, true)?;
        let pattern = args["pattern"]
            .as_str()
            .filter(|p| !p.is_empty() && p.len() <= 4096)
            .context("expected pattern of 1..4096 bytes")?;
        let glob = if grep {
            args.get("glob")
                .map_or(Ok("**"), |g| g.as_str().context("expected glob"))?
        } else {
            pattern
        };
        if glob.len() > 4096 {
            bail!("glob too long")
        }
        let number = |key: &str, default: u64| {
            args.get(key).map_or(Ok(default), |v| {
                v.as_u64().with_context(|| format!("invalid {key}"))
            })
        };
        let offset = number("offset", 0)?;
        let limit = number("limit", 50)?.clamp(1, 200) as usize;
        let cwd = dunce::canonicalize(cwd)?;
        let mut search = Search {
            root,
            base,
            cwd: &cwd,
            offset,
            limit,
            cancel,
            glob: globset::GlobBuilder::new(glob)
                .literal_separator(true)
                .build()?
                .compile_matcher(),
            regex: if grep {
                Some(
                    regex::RegexBuilder::new(pattern)
                        .size_limit(2_000_000)
                        .build()?,
                )
            } else {
                None
            },
            matches: Vec::new(),
            bytes: 0,
            skipped: 0,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(120),
        };
        let more = search.walk(base, &rules, 0)?;
        let next = more.then(|| offset.saturating_add(search.matches.len() as u64));
        Ok(
            json!({"matches":search.matches,"next_offset":next,"skipped":search.skipped})
                .to_string(),
        )
    }
}

impl Search<'_> {
    fn check(&self) -> Result<()> {
        if *self.cancel.borrow() {
            bail!("search cancelled")
        }
        if std::time::Instant::now() > self.deadline {
            bail!("search timeout; narrow path or glob")
        }
        Ok(())
    }

    // Stop only after observing another match, so an exact page has no false continuation.
    fn push(&mut self, row: Value) -> bool {
        if self.offset > 0 {
            self.offset -= 1;
            return false;
        }
        let size = row.to_string().len() + 1;
        if self.matches.len() == self.limit
            || (!self.matches.is_empty() && self.bytes + size > 32000)
        {
            return true;
        }
        self.matches.push(row);
        self.bytes += size;
        false
    }

    fn walk(&mut self, dir: &Path, parent: &Rules, depth: usize) -> Result<bool> {
        self.check()?;
        if depth > 128 {
            self.skipped += 1;
            return Ok(false);
        }
        let rules = parent.enter(self.root, dir)?;
        let entries = if dir.as_os_str().is_empty() {
            self.root.dir.entries()
        } else {
            self.root.dir.read_dir(dir)
        }?;
        let mut names = Vec::new();
        for entry in entries {
            self.check()?;
            match entry {
                Ok(e) => names.push(e.file_name()),
                Err(_) => self.skipped += 1,
            }
        }
        names.sort_unstable();
        for name in names {
            self.check()?;
            let path = dir.join(name);
            let Ok(meta) = self.root.dir.symlink_metadata(&path) else {
                self.skipped += 1;
                continue;
            };
            if meta.is_symlink() || rules.ignored(&path, meta.is_dir()).is_some() {
                continue;
            }
            if meta.is_dir() {
                if self.walk(&path, &rules, depth + 1)? {
                    return Ok(true);
                }
                continue;
            }
            if !meta.is_file() || !self.glob.is_match(path.strip_prefix(self.base)?) {
                continue;
            }
            let full = self.root.path.join(&path);
            let Some(label) = full.strip_prefix(self.cwd).unwrap_or(&full).to_str() else {
                self.skipped += 1;
                continue;
            };
            #[cfg(unix)]
            {
                use cap_std::fs::MetadataExt;
                if meta.nlink() != 1 {
                    self.skipped += 1;
                    continue;
                }
            }
            if self.regex.is_none() {
                if self.push(json!({"path":label})) {
                    return Ok(true);
                }
                continue;
            }
            let Ok(text) = self.contents(&path) else {
                self.skipped += 1;
                continue;
            };
            for (i, line) in text.lines().enumerate() {
                if i % 256 == 0 {
                    self.check()?
                }
                let Some(hit) = self.regex.as_ref().unwrap().find(line) else {
                    continue;
                };
                let start = line[..hit.start()]
                    .char_indices()
                    .rev()
                    .nth(79)
                    .map_or(0, |(n, _)| n);
                let excerpt: String = line[start..].chars().take(400).collect();
                if self.push(json!({"path":label,"line":i+1,"text":excerpt,"truncated":start>0 || excerpt.len()<line.len()})){return Ok(true)}
            }
        }
        Ok(false)
    }

    fn contents(&self, path: &Path) -> Result<String> {
        let file = self.root.dir.open(path)?;
        check_file(&file)?;
        let mut text = String::new();
        file.take(2_097_153).read_to_string(&mut text)?;
        if text.len() > 2_097_152 || text.contains('\0') {
            bail!("binary or oversized file")
        }
        Ok(text)
    }
}

#[test]
fn scoped_search_pages_and_ignores() -> Result<()> {
    let cwd = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(cwd.join("src"))?;
    let a = FileAccess::new(&cwd, &[], &[])?;
    let (tx, rx) = watch::channel(false);
    for i in 0..250 {
        std::fs::write(cwd.join(format!("src/{i:03}.rs")), "a\nneedle\n")?;
    }
    for (path, data) in [
        (".env", "needle"),
        ("src/.asterignore", "private.rs"),
        ("src/private.rs", "needle"),
        ("bin", "needle\0"),
    ] {
        std::fs::write(cwd.join(path), data)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(cwd.parent().unwrap(), cwd.join("escape"))?;
    let page = |grep, args| -> Result<Value> {
        Ok(serde_json::from_str(&a.search(&cwd, grep, &args, &rx)?)?)
    };
    let files = page(false, json!({"pattern":"**/*.rs","limit":999}))?;
    assert_eq!(files["next_offset"], 200);
    let tail = page(false, json!({"pattern":"**/*.rs","offset":200}))?;
    assert_eq!(tail["matches"].as_array().unwrap().len(), 50);
    assert!(tail["next_offset"].is_null());
    let hits = page(true, json!({"pattern":"^nee.le","offset":249}))?;
    assert_eq!(hits["matches"][0]["line"], 2);
    assert!(hits["matches"][0]["path"]
        .as_str()
        .unwrap()
        .ends_with("249.rs"));
    assert!(hits["next_offset"].is_null());
    assert!(a.read(&cwd, "src/private.rs").is_err());
    assert!(page(false, json!({"path":cwd.parent(),"pattern":"**"})).is_err());
    assert!(page(true, json!({"path":"../","pattern":"needle"})).is_err());
    std::fs::write(cwd.join("long"), "中文needle".repeat(2000))?;
    let long = page(true, json!({"pattern":"needle","glob":"long"}))?;
    assert_eq!(long["matches"][0]["truncated"], true);
    assert!(long.to_string().len() < 2000);
    tx.send(true)?;
    assert!(page(false, json!({"pattern":"**"})).is_err());
    std::fs::remove_dir_all(cwd)?;
    Ok(())
}
