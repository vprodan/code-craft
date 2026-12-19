// Owns how git is invoked: the environment (optional locks off, no prompts, no
// inherited repository overrides), configuration overrides passed through
// GIT_CONFIG_COUNT/KEY/VALUE (never `-c`, whose `name=value` form a driver
// name with `=` can escape), which object database a command sees, the
// per-command time limit, and C-style quoting of path lines.
//
// Every command goes through `output_cfg`, which adds, besides the fixed
// hardening settings, an empty clean, smudge and process command for every
// filter driver configured for that directory, so no git command the program
// runs can start a filter (git-lfs and others), whatever the attributes say
// at that moment. A driver added to the configuration while a hook runs is
// not covered.
//
// Object databases. Commands that write objects see only one store of ours
// (`Odb::Write`): git "freshens" an object that already exists by touching the
// file that holds it, so a write that could see the repository's objects would
// change mtimes inside `.git`. Commands that only read see that store with
// other object directories as alternates (`Odb::Read`).
use crate::error::{Error, Res};
use crate::proc;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

pub const GIT_TIMEOUT: Duration = Duration::from_secs(8);

/// Settings every command runs with.
const BASE_CONFIG: &[(&str, &str)] = &[
    ("core.quotePath", "false"),
    ("core.fsmonitor", "false"),
    ("core.safecrlf", "false"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("log.showSignature", "false"),
    ("submodule.recurse", "false"),
];

/// Variables that would point git at another repository, index, object store
/// or configuration.
const INHERITED_OVERRIDES: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

#[derive(Clone, Copy)]
pub enum Odb<'a> {
    /// The repository's own objects (reads only).
    Repo,
    /// Only this store; for commands that write objects.
    Write(&'a Path),
    /// This store plus these object directories as alternates; for reads.
    Read(&'a Path, &'a [PathBuf]),
}

/// GIT_ALTERNATE_OBJECT_DIRECTORIES: entries joined with `:`, an entry in
/// git's double-quoted form when it holds `:`, `"` or `\`.
pub fn alternates_value(dirs: &[PathBuf]) -> OsString {
    let mut out = Vec::new();
    for (i, d) in dirs.iter().enumerate() {
        if i > 0 {
            out.push(b':');
        }
        let b = d.as_os_str().as_bytes();
        if b.iter().any(|&c| c == b':' || c == b'"' || c == b'\\') {
            out.push(b'"');
            for &c in b {
                match c {
                    b'"' => out.extend_from_slice(b"\\\""),
                    b'\\' => out.extend_from_slice(b"\\\\"),
                    b'\n' => out.extend_from_slice(b"\\n"),
                    _ => out.push(c),
                }
            }
            out.push(b'"');
        } else {
            out.extend_from_slice(b);
        }
    }
    OsString::from_vec(out)
}

fn command<I, S>(dir: &Path, odb: Odb, config: &[(String, String)], args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    cmd.args(args);
    for name in INHERITED_OVERRIDES {
        cmd.env_remove(name);
    }
    let pairs: Vec<(&str, &str)> = BASE_CONFIG
        .iter()
        .copied()
        .chain(config.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .collect();
    cmd.env("GIT_CONFIG_COUNT", pairs.len().to_string());
    for (i, (k, v)) in pairs.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{i}"), k)
            .env(format!("GIT_CONFIG_VALUE_{i}"), v);
    }
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_LITERAL_PATHSPECS", "1");
    match odb {
        Odb::Repo => {}
        Odb::Write(store) => {
            cmd.env("GIT_OBJECT_DIRECTORY", store);
        }
        Odb::Read(store, alternates) => {
            cmd.env("GIT_OBJECT_DIRECTORY", store);
            cmd.env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                alternates_value(alternates),
            );
        }
    }
    cmd
}

fn subcommand<S: AsRef<OsStr>>(args: &[S]) -> String {
    let name = args
        .first()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .unwrap_or_default();
    // Our own words only: subcommand names are letters and dashes.
    if name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') {
        name
    } else {
        "?".into()
    }
}

/// Filter drivers configured for a directory, read once per directory.
static FILTERS: Mutex<Option<HashMap<PathBuf, Vec<(String, String)>>>> = Mutex::new(None);

/// Overrides that turn every configured filter driver into a no-op: empty
/// clean, smudge and process commands, not required.
pub fn filter_overrides(dir: &Path) -> Res<Vec<(String, String)>> {
    if let Some(cached) = FILTERS
        .lock()
        .ok()
        .and_then(|m| m.as_ref().and_then(|m| m.get(dir).cloned()))
    {
        return Ok(cached);
    }
    // `git config` reads configuration only; it starts no filter.
    let args = ["config", "-z", "--name-only", "--get-regexp", "^filter\\."];
    let out = proc::run(command(dir, Odb::Repo, &[], args), None, GIT_TIMEOUT)
        .map_err(|e| Error::with_kind(format!("git config {}", e.kind), e.msg))?;
    let mut drivers: Vec<String> = Vec::new();
    for name in split_z(&out.stdout) {
        let name = std::str::from_utf8(name).map_err(|_| {
            Error::with_kind("filter name not UTF-8", "a filter driver name is not UTF-8")
        })?;
        let name = name.trim_end_matches('\n');
        let Some(rest) = name.strip_prefix("filter.") else {
            continue;
        };
        let Some(dot) = rest.rfind('.') else { continue };
        drivers.push(rest[..dot].to_string());
    }
    drivers.sort();
    drivers.dedup();
    let mut cfg = Vec::new();
    for d in drivers {
        for (key, value) in [
            ("clean", ""),
            ("smudge", ""),
            ("process", ""),
            ("required", "false"),
        ] {
            cfg.push((format!("filter.{d}.{key}"), value.to_string()));
        }
    }
    if let Ok(mut m) = FILTERS.lock() {
        m.get_or_insert_with(HashMap::new)
            .insert(dir.to_path_buf(), cfg.clone());
    }
    Ok(cfg)
}

/// Run git with extra configuration; any exit status is returned to the caller.
/// Every git command of the program comes through here.
pub fn output_cfg<I, S>(
    dir: &Path,
    odb: Odb,
    config: &[(String, String)],
    args: I,
    input: Option<Vec<u8>>,
) -> Res<proc::Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let name = subcommand(&args);
    let mut all = filter_overrides(dir)?;
    all.extend_from_slice(config);
    proc::run(command(dir, odb, &all, &args), input, GIT_TIMEOUT)
        .map_err(|e| Error::with_kind(format!("git {name} {}", e.kind), e.msg))
}

pub fn output<I, S>(dir: &Path, odb: Odb, args: I, input: Option<Vec<u8>>) -> Res<proc::Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    output_cfg(dir, odb, &[], args, input)
}

/// Run git and return stdout; a non-zero exit is an error carrying git's message.
pub fn run_cfg<I, S>(
    dir: &Path,
    odb: Odb,
    config: &[(String, String)],
    args: I,
    input: Option<Vec<u8>>,
) -> Res<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let name = subcommand(&args);
    let out = output_cfg(dir, odb, config, &args, input)?;
    if !out.success {
        let msg = String::from_utf8_lossy(&out.stderr);
        let code = out.code.map_or("signal".to_string(), |c| c.to_string());
        return Err(Error::with_kind(
            format!("git {name} exit {code}"),
            format!(
                "git {name} failed: {}",
                msg.split_whitespace().collect::<Vec<_>>().join(" ")
            ),
        ));
    }
    Ok(out.stdout)
}

pub fn run<I, S>(dir: &Path, odb: Odb, args: I, input: Option<Vec<u8>>) -> Res<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_cfg(dir, odb, &[], args, input)
}

/// One line of output as text, trimmed.
pub fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// Quote a path for git commands that read one path per line (`--stdin-paths`):
/// paths with a newline, a backslash or a leading quote are written C-style.
pub fn quote_line(path: &[u8]) -> Vec<u8> {
    let needs =
        path.first() == Some(&b'"') || path.iter().any(|&b| b == b'\n' || b == b'\\' || b == b'\r');
    if !needs {
        return path.to_vec();
    }
    let mut out = vec![b'"'];
    for &b in path {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            _ => out.push(b),
        }
    }
    out.push(b'"');
    out
}

/// Split NUL-terminated output into fields, dropping the empty tail.
pub fn split_z(raw: &[u8]) -> Vec<&[u8]> {
    let mut parts: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
    if parts.last().map_or(false, |p| p.is_empty()) {
        parts.pop();
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_only_when_needed() {
        assert_eq!(quote_line(b"a b/-c.py"), b"a b/-c.py".to_vec());
        assert_eq!(quote_line(b"x\ny"), b"\"x\\ny\"".to_vec());
        assert_eq!(quote_line(b"\"q"), b"\"\\\"q\"".to_vec());
    }

    #[test]
    fn split_z_drops_tail() {
        assert_eq!(split_z(b"a\0b\0"), vec![&b"a"[..], &b"b"[..]]);
        assert!(split_z(b"").is_empty());
    }

    #[test]
    fn alternates_are_quoted_when_needed() {
        let v = alternates_value(&[PathBuf::from("/a/b"), PathBuf::from("/x:y/\"q\"\\z")]);
        assert_eq!(v, OsString::from("/a/b:\"/x:y/\\\"q\\\"\\\\z\""));
    }

    #[test]
    fn error_kind_names_the_subcommand_and_exit_status() {
        let e = run(
            Path::new("/"),
            Odb::Repo,
            ["rev-parse", "--definitely-not-an-option-xyz"],
            None,
        )
        .err()
        .unwrap();
        assert!(e.kind.starts_with("git rev-parse exit "), "{}", e.kind);
        assert!(!e.msg.starts_with("git -c"), "{}", e.msg);
    }
}
