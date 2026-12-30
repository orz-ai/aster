use super::*;
use diffy::{Line, Patch};
use serde_json::Value;

pub(crate) struct Plan(Vec<Change>);

impl FileAccess {
    pub(crate) fn plan(&self, cwd: &Path, name: &str, args: &Value) -> Result<Option<Plan>> {
        if name != "apply_patch" {
            return Ok(self.single(cwd, name, args)?.map(|c| Plan(vec![c])));
        }
        let files = args["files"]
            .as_array()
            .filter(|v| (1..=32).contains(&v.len()))
            .context("expected 1..32 files")?;
        let mut paths = std::collections::HashSet::new();
        let mut changes = Vec::new();
        for file in files {
            let path = file["path"].as_str().context("missing patch path")?;
            let absolute = Self::absolute(cwd, path)?;
            if !paths.insert(absolute) {
                bail!("duplicate patch target: {path}")
            }
            let change = self
                .single(cwd, name, file)
                .with_context(|| format!("patch conflict in {path}"))?
                .context("missing patch")?;
            changes.push(change);
        }
        Ok(Some(Plan(changes)))
    }
}

// Match at the declared line only. A fuzzy search could silently patch a different copy.
pub(super) fn patched(before: &str, path: &str, diff: &str) -> Result<String> {
    if diff.len() > 1_000_000 {
        bail!("patch too large")
    }
    for header in diff.lines().filter(|s| s.starts_with("@@ ")) {
        if header
            .split(" @@")
            .next()
            .unwrap()
            .split(|c: char| !c.is_ascii_digit())
            .any(|n| n.len() > 9)
        {
            bail!("invalid hunk range")
        }
    }
    // Preserve a uniform Windows line ending when the model sends an LF diff.
    if before.contains("\r\n") && !before.replace("\r\n", "").contains('\n') {
        let out = patched(
            &before.replace("\r\n", "\n"),
            path,
            &diff.replace("\r\n", "\n"),
        )?;
        return Ok(out.replace('\n', "\r\n"));
    }
    let patch = Patch::from_str(diff)?;
    for (name, prefix) in [(patch.original(), "a/"), (patch.modified(), "b/")] {
        if let Some(name) = name {
            if name != path && name.strip_prefix(prefix) != Some(path) {
                bail!("patch header does not match {path}")
            }
        }
    }
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let mut output = String::new();
    let (mut pos, mut written) = (0, 0);
    for (i, h) in patch.hunks().iter().enumerate() {
        let number = i + 1;
        let range = h.old_range();
        if range.is_empty() || range.start() == 0 {
            bail!("hunk {number}: include original context for insertions")
        }
        let start = range.start() - 1;
        if start < pos || start >= old.len() {
            bail!("hunk {number}: invalid original line {}", range.start())
        }
        for line in &old[pos..start] {
            output.push_str(line);
            written += 1;
        }
        pos = start;
        if h.new_range().start() != written + usize::from(!h.new_range().is_empty()) {
            bail!("hunk {number}: inconsistent output line")
        }
        for line in h.lines() {
            if let Line::Context(s) | Line::Delete(s) = line {
                if old.get(pos) != Some(s) {
                    bail!("hunk {number}: context mismatch at line {}", pos + 1)
                }
                pos += 1;
            }
            if let Line::Context(s) | Line::Insert(s) = line {
                output.push_str(s);
                written += 1;
            }
        }
    }
    for line in &old[pos..] {
        output.push_str(line)
    }
    if output == before {
        bail!("patch contains no changes")
    }
    Ok(output)
}

fn replace(file: &mut cap_std::fs::File, text: &str) -> Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(text.as_bytes())?;
    file.set_len(text.len() as u64)?;
    Ok(())
}

impl Plan {
    pub fn preview(&self) -> String {
        self.0
            .iter()
            .map(Change::preview)
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn fingerprint(&self) -> String {
        self.0
            .iter()
            .map(Change::fingerprint)
            .collect::<Vec<_>>()
            .join(":")
    }
    pub fn apply(&self) -> Result<String> {
        if self.0.len() == 1 && (self.0[0].before.is_none() || self.0[0].after.is_none()) {
            return self.0[0].apply();
        }
        // Keep the actual checked handles through commit and any rollback.
        let mut files = Vec::new();
        for c in &self.0 {
            let mut f = c
                .root
                .dir
                .open_with(&c.relative, OpenOptions::new().read(true).write(true))
                .with_context(|| format!("cannot open {}", c.path))?;
            check_file(&f)?;
            verify(&mut f, c.before.as_deref().unwrap(), &c.path)?;
            files.push(f);
        }
        self.commit(&mut files, replace)
    }

    fn commit(
        &self,
        files: &mut [cap_std::fs::File],
        write: impl Fn(&mut cap_std::fs::File, &str) -> Result<()>,
    ) -> Result<String> {
        for (i, c) in self.0.iter().enumerate() {
            let mut started = false;
            let result =
                verify(&mut files[i], c.before.as_deref().unwrap(), &c.path).and_then(|_| {
                    started = true;
                    write(&mut files[i], c.after.as_deref().unwrap())
                });
            if let Err(e) = result {
                let mut failures = Vec::new();
                for j in (0..i + usize::from(started)).rev() {
                    let previous = &self.0[j];
                    let file = &mut files[j];
                    let checked = if j == i {
                        Ok(())
                    } else {
                        verify(file, previous.after.as_deref().unwrap(), &previous.path)
                    };
                    if let Err(error) =
                        checked.and_then(|_| replace(file, previous.before.as_deref().unwrap()))
                    {
                        failures.push(format!("{}: {error}", previous.path));
                    }
                }
                if !failures.is_empty() {
                    bail!(
                        "{}: {e}; rollback incomplete: {}",
                        c.path,
                        failures.join(", ")
                    )
                }
                bail!("{}: {e}; rolled back", c.path)
            }
        }
        Ok(self
            .0
            .iter()
            .map(|c| format!("Wrote {}", c.path))
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

fn verify(f: &mut cap_std::fs::File, expected: &str, path: &str) -> Result<()> {
    f.seek(SeekFrom::Start(0))?;
    let mut current = Vec::new();
    f.take(expected.len() as u64 + 1)
        .read_to_end(&mut current)?;
    if current != expected.as_bytes() {
        bail!("文件冲突：{path} 在预览后发生变化，请重新检查")
    }
    Ok(())
}

impl History {
    pub fn record(&mut self, plan: Plan) {
        for c in plan.0 {
            self.record_one(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn strict_positions_and_context() -> Result<()> {
        let patch =
            "--- a/x\n+++ b/x\n@@ -2,2 +2,2 @@\n anchor\n-same\n+new\n@@ -5 +5 @@\n-end\n+done\n";
        let src = "same\nanchor\nsame\ngap\nend\n";
        let dst = "same\nanchor\nnew\ngap\ndone\n";
        assert_eq!(patched(src, "x", patch)?, dst);
        assert_eq!(
            patched(&src.replace('\n', "\r\n"), "x", patch)?,
            dst.replace('\n', "\r\n")
        );
        assert!(patched(src, "wrong", patch).is_err());
        assert!(patched(src, "x", &patch.replace("anchor", "wrong")).is_err());
        assert!(patched(src, "x", &patch.replace("-end", "-missing")).is_err());
        Ok(())
    }

    #[test]
    fn preflight_rollback_and_undo() -> Result<()> {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir)?;
        let a = FileAccess::new(&dir, &[], &[])?;
        for path in ["a", "b"] {
            a.write(&dir, path, "old\n")?;
        }
        let entry = |path: &str| json!({"path":path,"patch":"@@ -1 +1 @@\n-old\n+new\n"});
        let plan = |second: &str| {
            a.plan(
                &dir,
                "apply_patch",
                &json!({"files":[entry("a"),entry(second)]}),
            )
        };
        assert!(plan("../outside").is_err());
        assert!(plan("./a").is_err());
        let changes = plan("b")?.unwrap();
        assert_eq!(changes.preview().matches("+new").count(), 2);
        a.write(&dir, "b", "concurrent")?;
        assert!(changes.apply().is_err());
        assert!(plan("b").is_err());
        assert_eq!(a.read(&dir, "a")?, "old\n");
        assert_eq!(a.read(&dir, "b")?, "concurrent");
        a.write(&dir, "b", "old\n")?;
        let mut files = changes
            .0
            .iter()
            .map(|c| {
                c.root
                    .dir
                    .open_with(&c.relative, OpenOptions::new().read(true).write(true))
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        let calls = std::cell::Cell::new(0);
        let result = changes.commit(&mut files, |f, text| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                replace(f, "partial")?;
                bail!("simulated failure")
            }
            replace(f, text)
        });
        assert!(result.unwrap_err().to_string().contains("rolled back"));
        for path in ["a", "b"] {
            assert_eq!(a.read(&dir, path)?, "old\n");
        }
        changes.apply()?;
        let mut history = History::default();
        history.record(changes);
        for path in ["a", "b"] {
            assert_eq!(a.read(&dir, path)?, "new\n");
        }
        history.undo()?;
        for path in ["a", "b"] {
            assert_eq!(a.read(&dir, path)?, "old\n");
        }
        drop(files);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
