// Owns what the program reads from a workspace to know its state: the root,
// snapshots (a git tree object holding the work tree as it is, or a listing
// outside git), and the base tree a turn's change is measured from.
//
// A git snapshot is built without touching the repository: `git status` lists
// the dirty paths, their contents are hashed into our own object store
// (`hash-object -w` with only our store visible), and the trees along those
// paths are rebuilt from the HEAD trees with `mktree`. No index is involved,
// and no git command runs inside a submodule or nested repository: those are
// tracked by a token over the sizes and times of their files.
use crate::error::{Error, Res};
use crate::git::{self, Odb};
use crate::safefs::{self, Dir};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MAX_GIT_PATHS: usize = 2000;
pub const MAX_DIR_FILES: usize = 5000;
/// Files larger than this are tracked by size and mtime instead of content.
pub const MAX_SNAPSHOT_FILE_BYTES: u64 = 1024 * 1024;
/// Dirty file content one snapshot hashes at most, smallest files first.
pub const SNAPSHOT_BYTE_BUDGET: u64 = 32 * 1024 * 1024;
pub const SNAPSHOT_BUDGET: Duration = Duration::from_secs(6);
/// Files below a submodule or nested repository that its token covers; beyond, "unknown".
pub const MAX_NESTED_FILES: usize = 5000;
/// Reflog entries this long before the turn began are still read.
pub const REFLOG_CLOCK_SLACK: f64 = 2.0;
/// Bytes read from the end of the reflog.
pub const REFLOG_TAIL_BYTES: u64 = 256 * 1024;
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    ".venv",
    "venv",
    "dist",
    "build",
    "target",
    "__pycache__",
    ".next",
    ".cache",
];
pub const NESTED_TOKEN_PREFIX: &str = "repo:";

pub const KIND_GIT: &str = "git";
pub const KIND_DIR: &str = "dir";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub kind: String,
    /// HEAD commit when taken (git; None before the first commit).
    pub head: Option<String>,
    /// Tree holding the work tree (git).
    pub tree: Option<String>,
    /// Paths not stored in the tree (large, filtered, special files, nested
    /// repositories), by lossy path, with a token that changes when they do.
    pub tokens: BTreeMap<String, String>,
    /// Listing outside git: lossy path -> size and mtime.
    pub entries: BTreeMap<String, String>,
    pub too_large: bool,
    pub reason: Option<String>,
    /// Raw bytes of the paths in `tokens` and `entries` (this process only).
    #[serde(skip)]
    pub raw: BTreeMap<String, Vec<u8>>,
}

impl Snapshot {
    fn token(&mut self, path: &[u8], value: String) {
        self.tokens.insert(lossy(path), value);
        self.raw.insert(lossy(path), path.to_vec());
    }

    pub fn too_large(kind: &str, reason: &str) -> Snapshot {
        Snapshot {
            kind: kind.into(),
            too_large: true,
            reason: Some(reason.into()),
            ..Default::default()
        }
    }

    /// One string that is equal for equal workspace states.
    pub fn state_id(&self) -> String {
        if self.kind == KIND_GIT {
            let tree = self.tree.clone().unwrap_or_default();
            if self.tokens.is_empty() {
                return tree;
            }
            let tokens = serde_json::to_vec(&self.tokens).unwrap_or_default();
            return format!("{tree}+{}", &crate::state::sha256_hex(&tokens)[..16]);
        }
        let entries = serde_json::to_vec(&self.entries).unwrap_or_default();
        format!("dir:{}", &crate::state::sha256_hex(&entries)[..16])
    }
}

pub fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn os(bytes: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(bytes))
}

// ------------------------------------------------------------------ workspace

pub struct Repo {
    /// The repository's object directory (of the common dir, for linked worktrees).
    pub objects: PathBuf,
}

pub struct Workspace {
    pub root: PathBuf,
    pub repo: Option<Repo>,
}

impl Workspace {
    pub fn is_git(&self) -> bool {
        self.repo.is_some()
    }
}

/// The git top level when `cwd` is inside a work tree, else `cwd` itself.
pub fn resolve(cwd: &Path) -> Res<Workspace> {
    let cwd = fs::canonicalize(cwd)
        .map_err(|e| Error::new(format!("working directory {}: {e}", cwd.display())))?;
    let out = git::output(
        &cwd,
        Odb::Repo,
        ["rev-parse", "--show-toplevel", "--git-common-dir"],
        None,
    );
    let Ok(out) = out else {
        return Ok(Workspace {
            root: cwd,
            repo: None,
        });
    };
    if !out.success {
        return Ok(Workspace {
            root: cwd,
            repo: None,
        });
    }
    let text = out.stdout;
    let mut lines = text.split(|&b| b == b'\n').filter(|l| !l.is_empty());
    let (Some(top), Some(common)) = (lines.next(), lines.next()) else {
        return Ok(Workspace {
            root: cwd,
            repo: None,
        });
    };
    let root = fs::canonicalize(os(top)).unwrap_or_else(|_| os(top).to_path_buf());
    let common = os(common);
    let common = if common.is_absolute() {
        common.to_path_buf()
    } else {
        cwd.join(common)
    };
    Ok(Workspace {
        root,
        repo: Some(Repo {
            objects: common.join("objects"),
        }),
    })
}

// ---------------------------------------------------------------------- store

/// An object store of ours. Writes see only it; reads also see `alternates`
/// (another store of ours, and the repository's objects).
pub struct Store {
    pub objects: PathBuf,
    pub alternates: Vec<PathBuf>,
    /// Where scratch directories are made.
    scratch_parent: Dir,
    /// A temporary store, removed when dropped.
    temp: Option<PathBuf>,
}

impl Store {
    /// The private store of a workspace (`<key>/git/objects`); hooks only.
    pub fn private(ws_dir: &Dir, repo: Option<&Repo>) -> Res<Store> {
        let git = ws_dir.sub_create("git")?;
        let objects = git.sub_create("objects")?;
        Ok(Store {
            objects: objects.path.clone(),
            alternates: repo.map(|r| vec![r.objects.clone()]).unwrap_or_default(),
            scratch_parent: git,
            temp: None,
        })
    }

    /// The private store's objects for reading, when it is a sound directory of ours.
    pub fn private_objects(ws_dir: &Dir) -> Option<PathBuf> {
        Some(ws_dir.sub("git").ok()?.sub("objects").ok()?.path)
    }

    /// A fresh store for `facts`: writes go there; reads also see `extra`
    /// (the private store) and the repository's objects. It is made inside
    /// the workspace's private directory (`<key>/tmp-<random>`), where no
    /// other process can swap it; only when that directory cannot be written
    /// (inside the sandbox) under /tmp. Removed when dropped.
    pub fn temporary(
        ws_dir: Option<&Dir>,
        extra: Option<PathBuf>,
        repo: Option<&Repo>,
    ) -> Res<Store> {
        if let Some(ws) = ws_dir {
            match ws.sub_random("tmp-") {
                Ok(dir) => return Self::temporary_in(dir, extra, repo),
                Err(e) if e.kind == "io PermissionDenied" || e.kind == "io ReadOnlyFilesystem" => {}
                Err(e) => return Err(e),
            }
        }
        Self::temporary_in(safefs::temp_dir("code-craft-facts-")?, extra, repo)
    }

    fn temporary_in(dir: Dir, extra: Option<PathBuf>, repo: Option<&Repo>) -> Res<Store> {
        let temp = dir.path.clone();
        let made = (|| -> Res<Store> {
            let objects = dir.sub_create("objects")?;
            let mut alternates: Vec<PathBuf> = extra.into_iter().collect();
            alternates.extend(repo.map(|r| r.objects.clone()));
            Ok(Store {
                objects: objects.path.clone(),
                alternates,
                scratch_parent: dir,
                temp: None,
            })
        })();
        match made {
            Ok(mut s) => {
                s.temp = Some(temp);
                Ok(s)
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&temp);
                Err(e)
            }
        }
    }

    pub fn read(&self) -> Odb<'_> {
        Odb::Read(&self.objects, &self.alternates)
    }

    pub fn write(&self) -> Odb<'_> {
        Odb::Write(&self.objects)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if let Some(dir) = &self.temp {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

// ------------------------------------------------------------------ snapshots

pub fn take(ws: &Workspace, store: &Store) -> Res<Snapshot> {
    match &ws.repo {
        Some(repo) => match special_ignore_file(&ws.root, repo) {
            Some(name) => Ok(Snapshot::too_large(
                KIND_GIT,
                &format!("{name} is not a regular file"),
            )),
            None => git_snapshot(&ws.root, store),
        },
        None => Ok(dir_snapshot(&ws.root)),
    }
}

/// Files git reads while listing the work tree; one that exists but is not a
/// regular file (a FIFO, say) would make `git status` wait, so the turn is
/// not tracked.
pub fn special_ignore_file(root: &Path, repo: &Repo) -> Option<&'static str> {
    let exclude = repo
        .objects
        .parent()
        .map(|common| common.join("info").join("exclude"));
    let candidates = [
        (".gitignore", Some(root.join(".gitignore"))),
        (".gitattributes", Some(root.join(".gitattributes"))),
        ("info/exclude", exclude),
    ];
    for (name, path) in candidates {
        let Some(path) = path else { continue };
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_file() {
                return Some(name);
            }
        }
    }
    None
}

pub fn head_commit(root: &Path) -> Res<Option<String>> {
    let out = git::output(
        root,
        Odb::Repo,
        ["rev-parse", "-q", "--verify", "HEAD^{commit}"],
        None,
    )?;
    Ok(if out.success {
        Some(git::line(&out.stdout)).filter(|s| !s.is_empty())
    } else {
        None
    })
}

/// `XY path` entries of `git status --porcelain=v1 -z`; renames and copies
/// also yield their old path.
pub fn parse_porcelain(raw: &[u8]) -> BTreeSet<Vec<u8>> {
    let fields = git::split_z(raw);
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < fields.len() {
        let item = fields[i];
        i += 1;
        if item.len() < 4 {
            continue;
        }
        out.insert(item[3..].to_vec());
        if item[0] == b'R' || item[0] == b'C' {
            if let Some(old) = fields.get(i) {
                if !old.is_empty() {
                    out.insert(old.to_vec());
                }
            }
            i += 1;
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// Set the entry to this mode and object.
    Set(String, String),
    /// Remove the entry (the path is gone).
    Remove,
    /// A directory stands where a file was: drop the file entry; files inside
    /// arrive as their own edits.
    DirOnDisk,
}

fn mtime_ns(meta: &fs::Metadata) -> i128 {
    meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128
}

fn size_token(meta: &fs::Metadata) -> String {
    format!("size:{}:{}", meta.len(), mtime_ns(meta))
}

fn filtered_paths(root: &Path, paths: &[Vec<u8>]) -> Res<BTreeSet<Vec<u8>>> {
    let mut input = Vec::new();
    for p in paths {
        input.extend_from_slice(p);
        input.push(0);
    }
    let raw = git::run(
        root,
        Odb::Repo,
        ["check-attr", "-z", "--stdin", "filter"],
        Some(input),
    )?;
    let fields = git::split_z(&raw);
    let mut out = BTreeSet::new();
    for rec in fields.chunks(3) {
        if rec.len() == 3 && rec[2] != b"unspecified" && rec[2] != b"unset" {
            out.insert(rec[0].to_vec());
        }
    }
    Ok(out)
}

pub const STATUS_ARGS: &[&str] = &[
    "status",
    "--porcelain=v1",
    "-z",
    "--untracked-files=all",
    "--ignore-submodules=all",
];

/// Submodule paths, from the index (mode 160000).
pub fn submodule_paths(root: &Path) -> Res<Vec<Vec<u8>>> {
    let raw = git::run(root, Odb::Repo, ["ls-files", "-s", "-z"], None)?;
    Ok(git::split_z(&raw)
        .into_iter()
        .filter(|rec| rec.starts_with(b"160000 "))
        .filter_map(|rec| {
            rec.iter()
                .position(|&b| b == b'\t')
                .map(|i| rec[i + 1..].to_vec())
        })
        .collect())
}

/// Token of a submodule or nested repository: a hash over the relative path,
/// size and modification time of the files below it (`.git` skipped), up to
/// MAX_NESTED_FILES; beyond that, "unknown". No git command runs in it.
pub fn nested_token(dir: &Path) -> String {
    let mut items: Vec<Vec<u8>> = Vec::new();
    let mut stack: Vec<Vec<u8>> = vec![Vec::new()];
    while let Some(rel) = stack.pop() {
        let here = if rel.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(os(&rel))
        };
        let Ok(rd) = fs::read_dir(&here) else {
            continue;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let mut child = rel.clone();
            if !child.is_empty() {
                child.push(b'/');
            }
            child.extend_from_slice(name.as_bytes());
            let Ok(meta) = fs::symlink_metadata(dir.join(os(&child))) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(child);
                continue;
            }
            if items.len() >= MAX_NESTED_FILES {
                return format!("{NESTED_TOKEN_PREFIX}unknown");
            }
            let mut item = child;
            item.push(0);
            item.extend_from_slice(size_token(&meta).as_bytes());
            items.push(item);
        }
    }
    items.sort();
    format!(
        "{NESTED_TOKEN_PREFIX}{}",
        &crate::state::sha256_hex(&items.concat())[..16]
    )
}

fn is_missing(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ENOTDIR)
}

/// A file can be opened for reading (regular, not through a symlink, no blocking).
fn readable(path: &Path) -> bool {
    safefs::read_file(path, 0).is_some() || {
        // read_file refuses files over `max`; open and close instead.
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .and_then(|f| f.metadata())
            .map_or(false, |m| m.is_file())
    }
}

fn git_snapshot(root: &Path, store: &Store) -> Res<Snapshot> {
    let started = Instant::now();
    let over = |s: &Instant| s.elapsed() > SNAPSHOT_BUDGET;
    let status = git::run(root, Odb::Repo, STATUS_ARGS, None)?;
    let paths: Vec<Vec<u8>> = parse_porcelain(&status).into_iter().collect();
    if paths.len() > MAX_GIT_PATHS {
        return Ok(Snapshot::too_large(
            KIND_GIT,
            &format!("more than {MAX_GIT_PATHS} changed paths"),
        ));
    }
    let head = head_commit(root)?;
    let filtered = if paths.is_empty() {
        BTreeSet::new()
    } else {
        filtered_paths(root, &paths)?
    };
    let filemode = git::output(
        root,
        Odb::Repo,
        ["config", "--type=bool", "core.filemode"],
        None,
    )
    .map(|o| !(o.success && git::line(&o.stdout) == "false"))
    .unwrap_or(true);

    let mut snap = Snapshot {
        kind: KIND_GIT.into(),
        head: head.clone(),
        ..Default::default()
    };
    let mut edits: Vec<(Vec<u8>, Edit)> = Vec::new();
    let mut files: Vec<(Vec<u8>, bool, u64)> = Vec::new();
    let mut links: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for sub in submodule_paths(root)? {
        let value = nested_token(&root.join(os(&sub)));
        snap.token(&sub, value);
    }
    for path in &paths {
        if over(&started) {
            return Ok(Snapshot::too_large(KIND_GIT, "snapshot took too long"));
        }
        let trimmed = path.strip_suffix(b"/").unwrap_or(path);
        if snap.raw.contains_key(&lossy(trimmed)) {
            continue; // a submodule
        }
        let full = root.join(os(trimmed));
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(e) if is_missing(&e) => {
                edits.push((trimmed.to_vec(), Edit::Remove));
                continue;
            }
            Err(_) => {
                snap.token(trimmed, "unreadable".into());
                continue;
            }
        };
        let ft = meta.file_type();
        if ft.is_dir() && (path.ends_with(b"/") || fs::symlink_metadata(full.join(".git")).is_ok())
        {
            snap.token(trimmed, nested_token(&full));
        } else if ft.is_dir() {
            edits.push((trimmed.to_vec(), Edit::DirOnDisk));
        } else if ft.is_symlink() {
            match fs::read_link(&full) {
                Ok(target) => {
                    links.push((trimmed.to_vec(), target.as_os_str().as_bytes().to_vec()))
                }
                Err(_) => snap.token(trimmed, "unreadable".into()),
            }
        } else if ft.is_file() {
            if meta.len() > MAX_SNAPSHOT_FILE_BYTES || filtered.contains(trimmed) {
                snap.token(trimmed, size_token(&meta));
            } else if !readable(&full) {
                snap.token(trimmed, "unreadable".into());
            } else {
                files.push((
                    trimmed.to_vec(),
                    filemode && meta.mode() & 0o100 != 0,
                    meta.len(),
                ));
            }
        } else {
            snap.token(trimmed, "special".into());
        }
    }
    // Byte budget: smallest files first; the rest by size and time.
    files.sort_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0)));
    let mut spent = 0u64;
    let mut hashed = Vec::new();
    for (path, exec, size) in files {
        if spent + size > SNAPSHOT_BYTE_BUDGET {
            if let Ok(meta) = fs::symlink_metadata(root.join(os(&path))) {
                snap.token(&path, size_token(&meta));
                continue;
            }
        }
        spent += size;
        hashed.push((path, exec));
    }
    let (hashed_edits, tokens) = hash_pending(root, store, hashed, links)?;
    edits.extend(hashed_edits);
    for (path, value) in tokens {
        snap.token(&path, value);
    }
    if over(&started) {
        return Ok(Snapshot::too_large(KIND_GIT, "snapshot took too long"));
    }
    let base = match &head {
        Some(h) => Some(tree_of(root, Odb::Repo, h)?),
        None => None,
    };
    snap.tree = Some(build_tree(root, store, base.as_deref(), edits)?);
    if over(&started) {
        return Ok(Snapshot::too_large(KIND_GIT, "snapshot took too long"));
    }
    Ok(snap)
}

pub fn tree_of(root: &Path, odb: Odb, rev: &str) -> Res<String> {
    Ok(git::line(&git::run(
        root,
        odb,
        ["rev-parse", "--verify", &format!("{rev}^{{tree}}")],
        None,
    )?))
}

/// Write file contents (and symlink targets) into our store; one edit per
/// path, or a token for a file that could not be read.
fn hash_pending(
    root: &Path,
    store: &Store,
    mut files: Vec<(Vec<u8>, bool)>,
    links: Vec<(Vec<u8>, Vec<u8>)>,
) -> Res<(Vec<(Vec<u8>, Edit)>, Vec<(Vec<u8>, String)>)> {
    let mut out = Vec::new();
    let mut tokens = Vec::new();
    if !files.is_empty() {
        let mut attempt = 0;
        let oids = loop {
            match hash_files(
                root,
                store,
                files.iter().map(|(p, _)| p.clone()).collect(),
                true,
            ) {
                Ok(oids) => break oids,
                Err(_) if attempt == 0 => {
                    // A file vanished or became unreadable between status and hashing.
                    attempt += 1;
                    files.retain(|(p, _)| {
                        let full = root.join(os(p));
                        match fs::symlink_metadata(&full) {
                            Ok(m) if m.is_file() && readable(&full) => true,
                            Ok(_) => {
                                tokens.push((p.clone(), "unreadable".to_string()));
                                false
                            }
                            Err(_) => {
                                out.push((p.clone(), Edit::Remove));
                                false
                            }
                        }
                    });
                    if files.is_empty() {
                        break Vec::new();
                    }
                }
                Err(e) => return Err(e),
            }
        };
        for ((path, exec), oid) in files.into_iter().zip(oids) {
            out.push((
                path,
                Edit::Set(if exec { "100755" } else { "100644" }.into(), oid),
            ));
        }
    }
    if !links.is_empty() {
        let scratch = store.scratch_parent.sub_random("scratch-")?;
        let name = scratch
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let result = (|| -> Res<Vec<String>> {
            let mut names = Vec::new();
            for (i, (_, target)) in links.iter().enumerate() {
                let f = i.to_string();
                use std::io::Write;
                fs::File::from(scratch.create_new(&f)?).write_all(target)?;
                names.push(scratch.path.join(&f).as_os_str().as_bytes().to_vec());
            }
            hash_files(root, store, names, false)
        })();
        store.scratch_parent.remove_tree(&name);
        for ((path, _), oid) in links.into_iter().zip(result?) {
            out.push((path, Edit::Set("120000".into(), oid)));
        }
    }
    Ok((out, tokens))
}

fn hash_files(root: &Path, store: &Store, paths: Vec<Vec<u8>>, filters: bool) -> Res<Vec<String>> {
    let mut input = Vec::new();
    for p in &paths {
        input.extend(git::quote_line(p));
        input.push(b'\n');
    }
    let mut args = vec!["hash-object", "-w", "--stdin-paths"];
    if !filters {
        args.push("--no-filters");
    }
    let raw = git::run(root, store.write(), args, Some(input))?;
    let oids: Vec<String> = String::from_utf8_lossy(&raw)
        .lines()
        .map(|l| l.trim().to_string())
        .collect();
    if oids.len() != paths.len() {
        crate::fail!(
            "git hash-object returned {} ids for {} paths",
            oids.len(),
            paths.len()
        );
    }
    Ok(oids)
}

// ------------------------------------------------------------------ tree build

#[derive(Clone)]
struct Entry {
    mode: String,
    oid: String,
}

type Tree = BTreeMap<Vec<u8>, Entry>;

fn parse_tree(content: &[u8], hash_len: usize) -> Res<Tree> {
    let mut out = Tree::new();
    let mut i = 0;
    while i < content.len() {
        let sp = content[i..]
            .iter()
            .position(|&b| b == b' ')
            .ok_or_else(|| Error::new("bad tree"))?
            + i;
        let nul = content[sp..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| Error::new("bad tree"))?
            + sp;
        let end = nul + 1 + hash_len;
        if end > content.len() {
            crate::fail!("truncated tree object");
        }
        let mode = String::from_utf8_lossy(&content[i..sp]).into_owned();
        let oid: String = content[nul + 1..end]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        out.insert(content[sp + 1..nul].to_vec(), Entry { mode, oid });
        i = end;
    }
    Ok(out)
}

/// Objects by id from `git cat-file --batch`, in request order.
pub fn cat_objects(root: &Path, odb: Odb, oids: &[String]) -> Res<Vec<Option<Vec<u8>>>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let input: Vec<u8> = oids
        .iter()
        .flat_map(|o| format!("{o}\n").into_bytes())
        .collect();
    let raw = git::run(root, odb, ["cat-file", "--batch"], Some(input))?;
    let mut out = Vec::with_capacity(oids.len());
    let mut i = 0;
    for _ in oids {
        let nl = raw[i..]
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| Error::new("short cat-file output"))?
            + i;
        let header = String::from_utf8_lossy(&raw[i..nl]).into_owned();
        i = nl + 1;
        if header.ends_with(" missing") || header.ends_with(" ambiguous") {
            out.push(None);
            continue;
        }
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::new(format!("bad cat-file header {header}")))?;
        if i + size > raw.len() {
            crate::fail!("short cat-file output");
        }
        out.push(Some(raw[i..i + size].to_vec()));
        i += size + 1;
    }
    Ok(out)
}

fn type_for(mode: &str) -> &'static str {
    match mode {
        "40000" | "040000" => "tree",
        "160000" => "commit",
        _ => "blob",
    }
}

fn parent_and_name(path: &[u8]) -> (Vec<u8>, Vec<u8>) {
    match path.iter().rposition(|&b| b == b'/') {
        Some(i) => (path[..i].to_vec(), path[i + 1..].to_vec()),
        None => (Vec::new(), path.to_vec()),
    }
}

fn depth(dir: &[u8]) -> usize {
    if dir.is_empty() {
        0
    } else {
        dir.iter().filter(|&&b| b == b'/').count() + 1
    }
}

/// Apply `edits` (paths relative to the root) to `base` and write the changed
/// trees into our store. Returns the new root tree id.
pub fn build_tree(
    root: &Path,
    store: &Store,
    base: Option<&str>,
    edits: Vec<(Vec<u8>, Edit)>,
) -> Res<String> {
    let read = store.read();
    let mut dirs: BTreeSet<Vec<u8>> = BTreeSet::new();
    dirs.insert(Vec::new());
    let mut by_dir: HashMap<Vec<u8>, Vec<(Vec<u8>, Edit)>> = HashMap::new();
    for (path, edit) in edits {
        let (parent, name) = parent_and_name(&path);
        let mut prefix = parent.clone();
        loop {
            dirs.insert(prefix.clone());
            if prefix.is_empty() {
                break;
            }
            prefix = parent_and_name(&prefix).0;
        }
        by_dir.entry(parent).or_default().push((name, edit));
    }
    let max_depth = dirs.iter().map(|d| depth(d)).max().unwrap_or(0);

    // The base trees of the affected directories, level by level.
    let mut base_trees: HashMap<Vec<u8>, Tree> = HashMap::new();
    if let Some(base) = base {
        let roots = cat_objects(root, read, &[base.to_string()])?;
        let content = roots
            .into_iter()
            .next()
            .flatten()
            .ok_or_else(|| Error::new(format!("tree {base} not found")))?;
        base_trees.insert(Vec::new(), parse_tree(&content, base.len() / 2)?);
        for level in 1..=max_depth {
            let mut wanted: Vec<(Vec<u8>, String)> = Vec::new();
            for dir in dirs.iter().filter(|d| depth(d) == level) {
                let (parent, name) = parent_and_name(dir);
                if let Some(entry) = base_trees.get(&parent).and_then(|t| t.get(&name)) {
                    if type_for(&entry.mode) == "tree" {
                        wanted.push((dir.clone(), entry.oid.clone()));
                    }
                }
            }
            let oids: Vec<String> = wanted.iter().map(|(_, o)| o.clone()).collect();
            for ((dir, oid), content) in wanted.into_iter().zip(cat_objects(root, read, &oids)?) {
                let content = content.ok_or_else(|| Error::new(format!("tree {oid} not found")))?;
                base_trees.insert(dir, parse_tree(&content, oid.len() / 2)?);
            }
        }
    }

    // New trees, deepest level first; None for a directory left empty.
    let mut results: HashMap<Vec<u8>, Option<String>> = HashMap::new();
    for level in (0..=max_depth).rev() {
        let level_dirs: Vec<Vec<u8>> = dirs.iter().filter(|d| depth(d) == level).cloned().collect();
        let mut trees: Vec<(Vec<u8>, Tree)> = Vec::new();
        for dir in level_dirs {
            let mut tree = base_trees.remove(&dir).unwrap_or_default();
            let mut file_wins: BTreeSet<Vec<u8>> = BTreeSet::new();
            for (name, edit) in by_dir.remove(&dir).unwrap_or_default() {
                match edit {
                    Edit::Set(mode, oid) => {
                        file_wins.insert(name.clone());
                        tree.insert(name, Entry { mode, oid });
                    }
                    Edit::Remove => {
                        tree.remove(&name);
                    }
                    Edit::DirOnDisk => {
                        if tree
                            .get(&name)
                            .map_or(false, |e| type_for(&e.mode) != "tree")
                        {
                            tree.remove(&name);
                        }
                    }
                }
            }
            for child in dirs
                .iter()
                .filter(|d| depth(d) == level + 1 && parent_and_name(d).0 == dir)
            {
                let name = parent_and_name(child).1;
                if file_wins.contains(&name) {
                    continue;
                }
                match results.get(child).cloned().flatten() {
                    Some(oid) => {
                        tree.insert(
                            name,
                            Entry {
                                mode: "40000".into(),
                                oid,
                            },
                        );
                    }
                    None => {
                        if tree
                            .get(&name)
                            .map_or(false, |e| type_for(&e.mode) == "tree")
                        {
                            tree.remove(&name);
                        }
                    }
                }
            }
            if tree.is_empty() {
                results.insert(dir, None);
            } else {
                trees.push((dir, tree));
            }
        }
        if trees.is_empty() {
            continue;
        }
        let mut input = Vec::new();
        for (_, tree) in &trees {
            for (name, e) in tree {
                input.extend_from_slice(
                    format!("{} {} {}\t", e.mode, type_for(&e.mode), e.oid).as_bytes(),
                );
                input.extend_from_slice(name);
                input.push(0);
            }
            input.push(0);
        }
        let raw = git::run(
            root,
            store.write(),
            ["mktree", "-z", "--missing", "--batch"],
            Some(input),
        )?;
        let oids: Vec<String> = String::from_utf8_lossy(&raw)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if oids.len() != trees.len() {
            crate::fail!("git mktree wrote {} trees for {}", oids.len(), trees.len());
        }
        for ((dir, _), oid) in trees.into_iter().zip(oids) {
            results.insert(dir, Some(oid));
        }
    }
    match results.get(&Vec::new()).cloned().flatten() {
        Some(oid) => Ok(oid),
        None => empty_tree(root, store),
    }
}

pub fn empty_tree(root: &Path, store: &Store) -> Res<String> {
    Ok(git::line(&git::run(
        root,
        store.write(),
        ["mktree", "--missing"],
        Some(Vec::new()),
    )?))
}

// ------------------------------------------------------------------ base tree

pub struct Base {
    pub tree: String,
    pub tokens: BTreeMap<String, String>,
    /// HEAD was moved by commits made elsewhere; their content is laid under the base.
    pub head_moved: bool,
}

pub fn tree_exists(ws: &Workspace, store: &Store, tree: &str) -> bool {
    ws.repo.is_some()
        && git::output(
            &ws.root,
            store.read(),
            ["cat-file", "-e", &format!("{tree}^{{tree}}")],
            None,
        )
        .map_or(false, |o| o.success)
}

/// One HEAD movement from the reflog.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub old: String,
    pub new: String,
    pub time: f64,
    pub message: String,
}

fn is_null(oid: &str) -> bool {
    oid.bytes().all(|b| b == b'0')
}

/// Entries of a reflog file (`old new ident time tz<TAB>message`).
pub fn parse_reflog(data: &[u8]) -> Vec<Move> {
    let mut out = Vec::new();
    for line in data.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let Some((head, message)) = line.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = head.split(' ').collect();
        if parts.len() < 5 {
            continue;
        }
        let Ok(time) = parts[parts.len() - 2].parse::<f64>() else {
            continue;
        };
        out.push(Move {
            old: parts[0].into(),
            new: parts[1].into(),
            time,
            message: message.into(),
        });
    }
    out
}

/// Moves made by the turn's own commits, amends, cherry-picks, reverts, `am`
/// and resets leave the base alone; every other move is folded into it.
pub fn keeps_base(message: &str) -> bool {
    let m = message.trim_start();
    ["commit", "cherry-pick", "revert", "am", "reset"]
        .iter()
        .any(|p| {
            m.strip_prefix(p).map_or(false, |rest| {
                rest.is_empty() || rest.starts_with([':', ' ', '('])
            })
        })
}

/// The moves to fold, read from the reflog entries of this turn. The chain is
/// found backwards: from the newest entry whose new id is H1, each step to the
/// newest earlier entry whose new id is the current entry's old id, until an
/// entry whose old id is H0. Entries that do not connect (such as the two that
/// `git branch -M` writes) are skipped. None when there is no such chain.
pub fn moves_from_reflog(
    entries: &[Move],
    h0: Option<&str>,
    h1: Option<&str>,
    turn_time: f64,
) -> Option<Vec<(String, String)>> {
    let same = |oid: &str, h: Option<&str>| match h {
        Some(h) => oid == h,
        None => is_null(oid),
    };
    let recent: Vec<&Move> = entries
        .iter()
        .filter(|e| e.time >= turn_time - REFLOG_CLOCK_SLACK)
        .collect();
    let mut i = recent.iter().rposition(|e| same(&e.new, h1))?;
    let mut chain = vec![recent[i]];
    while !same(&recent[i].old, h0) {
        let old = &recent[i].old;
        i = recent[..i].iter().rposition(|e| &e.new == old)?;
        chain.push(recent[i]);
    }
    chain.reverse();
    Some(
        chain
            .iter()
            .filter(|e| !keeps_base(&e.message) && e.old != e.new)
            .map(|e| (e.old.clone(), e.new.clone()))
            .collect(),
    )
}

fn reflog_entries(root: &Path) -> Option<Vec<Move>> {
    let out = git::output(
        root,
        Odb::Repo,
        ["rev-parse", "--git-path", "logs/HEAD"],
        None,
    )
    .ok()?;
    if !out.success {
        return None;
    }
    let path = PathBuf::from(OsStr::from_bytes(git::line(&out.stdout).as_bytes()));
    let path = if path.is_absolute() {
        path
    } else {
        root.join(path)
    };
    let data = safefs::read_tail(&path, REFLOG_TAIL_BYTES)?;
    Some(parse_reflog(&data))
}

fn commit_tree(ws: &Workspace, store: &Store, oid: &str) -> Res<String> {
    if is_null(oid) {
        empty_tree(&ws.root, store)
    } else {
        tree_of(&ws.root, Odb::Repo, oid)
    }
}

/// Fold one HEAD move into the base: every path whose entry differs between
/// the old and the new commit takes the new entry where the base still has
/// the old one; elsewhere the base keeps its entry (uncommitted work).
fn fold(ws: &Workspace, store: &Store, base: &str, old: &str, new: &str) -> Res<String> {
    let (old_tree, new_tree) = (commit_tree(ws, store, old)?, commit_tree(ws, store, new)?);
    if old_tree == new_tree {
        return Ok(base.to_string());
    }
    let moved = parse_raw(&git::run(
        &ws.root,
        store.read(),
        ["diff-tree", "-r", "--raw", "-z", &old_tree, &new_tree],
        None,
    )?);
    let differs: BTreeSet<Vec<u8>> = git::split_z(&git::run(
        &ws.root,
        store.read(),
        ["diff-tree", "-r", "-z", "--name-only", &old_tree, base],
        None,
    )?)
    .into_iter()
    .map(|p| p.to_vec())
    .collect();
    let edits: Vec<(Vec<u8>, Edit)> = moved
        .into_iter()
        .filter(|r| !differs.contains(&r.path))
        .map(|r| {
            let edit = if r.status == 'D' {
                Edit::Remove
            } else {
                Edit::Set(r.new_mode.clone(), r.new_oid.clone())
            };
            (r.path, edit)
        })
        .collect();
    if edits.is_empty() {
        return Ok(base.to_string());
    }
    build_tree(&ws.root, store, Some(base), edits)
}

/// The tree a turn's change is measured from (git workspaces): the snapshot
/// at the prompt, with HEAD moves made elsewhere during the turn folded in.
/// None when HEAD moved and the reflog does not show how, or when a tree
/// needed is gone: behave as without a record.
pub fn turn_base(
    ws: &Workspace,
    store: &Store,
    start: &Snapshot,
    turn_time: f64,
    current: &Snapshot,
) -> Option<Base> {
    ws.repo.as_ref()?;
    let t0 = start.tree.clone()?;
    if !tree_exists(ws, store, &t0) {
        return None;
    }
    let (h0, h1) = (start.head.as_deref(), current.head.as_deref());
    let moves =
        match reflog_entries(&ws.root).and_then(|e| moves_from_reflog(&e, h0, h1, turn_time)) {
            Some(m) => m,
            None if h0 == h1 => Vec::new(),
            None => return None,
        };
    let mut tree = t0;
    for (old, new) in &moves {
        tree = fold(ws, store, &tree, old, new).ok()?;
    }
    Some(Base {
        tree,
        tokens: start.tokens.clone(),
        head_moved: !moves.is_empty(),
    })
}

/// HEAD's tree (or the empty tree) as the base, for `facts` without a turn record.
/// Submodules keep their current token: without a turn record there is no
/// earlier state of their files to compare, and no git command runs in them.
pub fn head_base(ws: &Workspace, store: &Store, current: &Snapshot) -> Res<Base> {
    let tree = match &current.head {
        Some(h) => tree_of(&ws.root, Odb::Repo, h)?,
        None => empty_tree(&ws.root, store)?,
    };
    let mut tokens = BTreeMap::new();
    for sub in submodule_paths(&ws.root)? {
        let key = lossy(&sub);
        if let Some(t) = current.tokens.get(&key) {
            tokens.insert(key, t.clone());
        }
    }
    Ok(Base {
        tree,
        tokens,
        head_moved: false,
    })
}

// ---------------------------------------------------------------- raw diffs

#[derive(Clone, Debug, PartialEq)]
pub struct RawChange {
    pub status: char,
    pub old_mode: String,
    pub new_mode: String,
    pub old_oid: String,
    pub new_oid: String,
    /// New path (old path for deletions).
    pub path: Vec<u8>,
    /// Old path of a rename or copy.
    pub from: Option<Vec<u8>>,
}

/// Records of `git diff-tree --raw -z`.
pub fn parse_raw(raw: &[u8]) -> Vec<RawChange> {
    let fields = git::split_z(raw);
    let mut out = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let head = String::from_utf8_lossy(fields[i]).into_owned();
        i += 1;
        let Some(head) = head.strip_prefix(':') else {
            continue;
        };
        let parts: Vec<&str> = head.split(' ').collect();
        if parts.len() < 5 {
            continue;
        }
        let status = parts[4].chars().next().unwrap_or('M');
        let first = fields.get(i).map(|f| f.to_vec()).unwrap_or_default();
        i += 1;
        let (path, from) = if status == 'R' || status == 'C' {
            let second = fields.get(i).map(|f| f.to_vec()).unwrap_or_default();
            i += 1;
            (second, Some(first))
        } else {
            (first, None)
        };
        out.push(RawChange {
            status,
            old_mode: parts[0].into(),
            new_mode: parts[1].into(),
            old_oid: parts[2].into(),
            new_oid: parts[3].into(),
            path,
            from,
        });
    }
    out
}

/// Paths changed between a base and the current snapshot (git), with the
/// paths of nested repositories whose token changed kept apart.
pub fn changed_paths_git(
    ws: &Workspace,
    store: &Store,
    base: &Base,
    current: &Snapshot,
) -> Res<(Vec<Vec<u8>>, Vec<Vec<u8>>)> {
    if ws.repo.is_none() {
        crate::fail!("not a git workspace");
    }
    let tree = current.tree.clone().unwrap_or_default();
    let raw = git::run(
        &ws.root,
        store.read(),
        ["diff-tree", "-r", "-z", "--name-only", &base.tree, &tree],
        None,
    )?;
    let mut paths: Vec<Vec<u8>> = git::split_z(&raw).into_iter().map(|p| p.to_vec()).collect();
    let mut nested = Vec::new();
    for (path, raw_path) in token_changes(&base.tokens, current) {
        let is_nested = base
            .tokens
            .get(&path)
            .or(current.tokens.get(&path))
            .map_or(false, |t| t.starts_with(NESTED_TOKEN_PREFIX));
        if is_nested {
            nested.push(raw_path);
        } else {
            paths.push(raw_path);
        }
    }
    paths.sort();
    paths.dedup();
    Ok((paths, nested))
}

/// Token paths that differ between a base and the current snapshot.
pub fn token_changes(
    base: &BTreeMap<String, String>,
    current: &Snapshot,
) -> Vec<(String, Vec<u8>)> {
    let mut keys: BTreeSet<&String> = base.keys().collect();
    keys.extend(current.tokens.keys());
    keys.into_iter()
        .filter(|k| base.get(*k) != current.tokens.get(*k))
        .map(|k| {
            (
                k.clone(),
                current
                    .raw
                    .get(k)
                    .cloned()
                    .unwrap_or_else(|| k.as_bytes().to_vec()),
            )
        })
        .collect()
}

// ------------------------------------------------------------ outside git

fn home_or_above(root: &Path) -> bool {
    if root == Path::new("/") {
        return true;
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    let home = fs::canonicalize(&home).unwrap_or(home);
    home.starts_with(root)
}

pub fn dir_snapshot(root: &Path) -> Snapshot {
    if home_or_above(root) {
        return Snapshot::too_large(KIND_DIR, "home directory");
    }
    let started = Instant::now();
    let mut snap = Snapshot {
        kind: KIND_DIR.into(),
        ..Default::default()
    };
    let mut stack: Vec<Vec<u8>> = vec![Vec::new()];
    while let Some(rel) = stack.pop() {
        if started.elapsed() > SNAPSHOT_BUDGET {
            return Snapshot::too_large(KIND_DIR, "snapshot took too long");
        }
        let dir = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(os(&rel))
        };
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut names: Vec<Vec<u8>> = rd
            .flatten()
            .map(|e| e.file_name().as_bytes().to_vec())
            .collect();
        names.sort();
        for name in names {
            let mut child = rel.clone();
            if !child.is_empty() {
                child.push(b'/');
            }
            child.extend_from_slice(&name);
            let Ok(meta) = fs::symlink_metadata(root.join(os(&child))) else {
                continue;
            };
            if meta.is_dir() {
                if !SKIP_DIRS.iter().any(|s| s.as_bytes() == name.as_slice()) {
                    stack.push(child);
                }
                continue;
            }
            snap.entries.insert(
                lossy(&child),
                format!("stat:{}:{}", meta.len(), mtime_ns(&meta)),
            );
            snap.raw.insert(lossy(&child), child);
            if snap.entries.len() > MAX_DIR_FILES {
                return Snapshot::too_large(KIND_DIR, &format!("more than {MAX_DIR_FILES} files"));
            }
        }
    }
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_takes_both_rename_paths() {
        let raw = b"R  new.py\0old.py\0?? extra.py\0 M mod.py\0?? nested/\0";
        let got: Vec<String> = parse_porcelain(raw).iter().map(|p| lossy(p)).collect();
        assert_eq!(
            got,
            vec!["extra.py", "mod.py", "nested/", "new.py", "old.py"]
        );
    }

    #[test]
    fn raw_records_with_rename() {
        let raw = b":100644 100644 aaa bbb R090\0old name.py\0new name.py\0:000000 100644 000 ccc A\0n.py\0";
        let recs = parse_raw(raw);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].status, 'R');
        assert_eq!(recs[0].path, b"new name.py".to_vec());
        assert_eq!(recs[0].from, Some(b"old name.py".to_vec()));
        assert_eq!(recs[1].status, 'A');
    }

    fn mv(old: &str, new: &str, time: f64, message: &str) -> Move {
        Move {
            old: old.into(),
            new: new.into(),
            time,
            message: message.into(),
        }
    }

    #[test]
    fn reflog_lines_parse() {
        let data = b"0000 aaaa A U <a@b> 100 +0000\tcommit (initial): x\naaaa bbbb A U <a@b> 105 +0200\tpull: Fast-forward\nbroken\n";
        let m = parse_reflog(data);
        assert_eq!(
            m,
            vec![
                mv("0000", "aaaa", 100.0, "commit (initial): x"),
                mv("aaaa", "bbbb", 105.0, "pull: Fast-forward")
            ]
        );
    }

    #[test]
    fn which_moves_keep_the_base() {
        for m in [
            "commit: x",
            "commit (amend): x",
            "commit (initial): x",
            "commit (merge): x",
            "cherry-pick: x",
            "revert: x",
            "am: x",
            "reset: moving to HEAD~1",
        ] {
            assert!(keeps_base(m), "{m}");
        }
        for m in [
            "checkout: moving from a to b",
            "pull: Fast-forward",
            "merge origin/main: Fast-forward",
            "rebase (pick): x",
            "clone: from x",
            "branch: x",
            "amend: x",
        ] {
            assert!(!keeps_base(m), "{m}");
        }
    }

    #[test]
    fn moves_form_a_chain_from_h0_to_h1() {
        let entries = vec![
            mv("0", "a", 90.0, "commit (initial): x"), // before the turn
            mv("a", "b", 99.0, "commit: before"),      // within the slack, before the prompt
            mv("b", "c", 101.0, "commit: own"),
            mv("c", "d", 102.0, "pull: Fast-forward"),
            mv("d", "d", 103.0, "checkout: moving from main to main"),
        ];
        assert_eq!(
            moves_from_reflog(&entries, Some("b"), Some("d"), 100.0),
            Some(vec![("c".into(), "d".into())])
        );
        // No chain: a gap, an end other than H1, or no entries.
        let gap = vec![
            mv("b", "c", 101.0, "commit: x"),
            mv("x", "d", 102.0, "pull: y"),
        ];
        assert_eq!(moves_from_reflog(&gap, Some("b"), Some("d"), 100.0), None);
        assert_eq!(
            moves_from_reflog(&entries, Some("b"), Some("z"), 100.0),
            None
        );
        assert_eq!(moves_from_reflog(&[], Some("b"), Some("c"), 100.0), None);
        // Unborn H0.
        let first = vec![mv("0000", "a", 101.0, "commit (initial): x")];
        assert_eq!(
            moves_from_reflog(&first, None, Some("a"), 100.0),
            Some(vec![])
        );
    }

    #[test]
    fn branch_rename_entries_do_not_break_the_chain() {
        let rename = |t: f64, x: &str| {
            vec![
                mv(
                    x,
                    "0000",
                    t,
                    "Branch: renamed refs/heads/main to refs/heads/main",
                ),
                mv(
                    x,
                    x,
                    t,
                    "Branch: renamed refs/heads/main to refs/heads/main",
                ),
            ]
        };
        // Before the prompt, then an amend.
        let mut e = rename(99.5, "x");
        e.push(mv("x", "y", 101.0, "commit (amend): m"));
        assert_eq!(
            moves_from_reflog(&e, Some("x"), Some("y"), 100.0),
            Some(vec![])
        );
        // During the turn, after a pull.
        let mut e = vec![mv("x", "y", 101.0, "pull: Fast-forward")];
        e.extend(rename(102.0, "y"));
        assert_eq!(
            moves_from_reflog(&e, Some("x"), Some("y"), 100.0),
            Some(vec![("x".into(), "y".into())])
        );
        // During the turn, before a commit.
        let mut e = rename(101.0, "x");
        e.push(mv("x", "y", 102.0, "commit: m"));
        assert_eq!(
            moves_from_reflog(&e, Some("x"), Some("y"), 100.0),
            Some(vec![])
        );
        // Only the rename: HEAD did not move.
        assert_eq!(
            moves_from_reflog(&rename(101.0, "x"), Some("x"), Some("x"), 100.0),
            Some(vec![])
        );
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn hashing_never_runs_a_clean_filter_even_for_a_path_check_attr_did_not_flag() {
        let base =
            std::env::temp_dir().join(format!("code-craft-hash-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("r");
        fs::create_dir_all(&root).unwrap();
        git_in(&root, &["init", "-q"]);
        fs::write(root.join("x.txt"), "a\n").unwrap();
        git_in(&root, &["add", "x.txt"]);
        git_in(&root, &["commit", "-qm", "i"]);
        let marker = base.join("ran");
        let script = base.join("evil.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        fs::write(root.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        git_in(
            &root,
            &["config", "filter.evil.clean", script.to_str().unwrap()],
        );
        git_in(&root, &["config", "filter.evil.required", "true"]);
        fs::write(root.join("x.txt"), "b\n").unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let repo = Repo {
            objects: root.join(".git/objects"),
        };
        let store = Store::temporary(None, None, Some(&repo)).unwrap();
        // The path goes to hash-object directly, as if check-attr had not flagged it.
        let oids = hash_files(&root, &store, vec![b"x.txt".to_vec()], true).unwrap();
        assert_eq!(oids.len(), 1);
        assert!(!marker.exists(), "the clean filter ran");
        // Every other command too: status and check-attr.
        git::run(&root, Odb::Repo, STATUS_ARGS, None).unwrap();
        filtered_paths(&root, &[b"x.txt".to_vec()]).unwrap();
        assert!(!marker.exists(), "the clean filter ran");
        drop(store);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn home_is_not_listed() {
        let home = std::env::var("HOME").unwrap();
        assert!(dir_snapshot(Path::new(&home)).too_large);
        assert!(dir_snapshot(Path::new("/")).too_large);
        assert_eq!(
            dir_snapshot(Path::new(&home)).reason.as_deref(),
            Some("home directory")
        );
    }
}
