// Owns file operations in directories the program does not fully trust: the
// private state directory (defence in depth), the shared drop under /tmp, and
// files of the workspace that a hook reads. Nothing here follows a symlink at
// the last step or blocks on a FIFO; a file is read only when it is a regular
// file (and, in our own directories, owned by this user and small); files are
// written as a new temporary file renamed into place, never truncated in place.
use crate::error::{Error, Res};
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}

fn cstr(bytes: &[u8]) -> Res<CString> {
    CString::new(bytes).map_err(|_| Error::with_kind("path with NUL", "path with a NUL byte"))
}

fn last_error() -> Error {
    std::io::Error::last_os_error().into()
}

fn fstat(fd: RawFd) -> Res<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(last_error());
    }
    Ok(st)
}

fn file_type(st: &libc::stat) -> libc::mode_t {
    st.st_mode & libc::S_IFMT
}

fn unsafe_file(what: &str) -> Error {
    Error::with_kind("unsafe file", what.to_string())
}

/// Random lowercase hex, for temporary names.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let ok = File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut buf))
        .is_ok();
    if !ok {
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = t ^ ((std::process::id() as u128) << 64);
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (seed >> ((i % 16) * 8)) as u8;
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn open_flags_read() -> libc::c_int {
    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC
}

/// Read a regular file without following a symlink at the last step and
/// without blocking on a FIFO; at most `max` bytes, else None.
pub fn read_file(path: &Path, max: u64) -> Option<Vec<u8>> {
    let c = cstr(path.as_os_str().as_bytes()).ok()?;
    let fd = unsafe { libc::open(c.as_ptr(), open_flags_read()) };
    read_fd(fd, max, false)
}

/// Open a regular file for streaming without following a symlink at the last
/// step and without blocking on a FIFO; None for anything else.
pub fn open_regular(path: &Path) -> Option<File> {
    let c = cstr(path.as_os_str().as_bytes()).ok()?;
    let fd = unsafe { libc::open(c.as_ptr(), open_flags_read()) };
    if fd < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let st = fstat(fd.as_raw_fd()).ok()?;
    (file_type(&st) == libc::S_IFREG).then(|| File::from(fd))
}

fn read_fd(fd: RawFd, max: u64, own: bool) -> Option<Vec<u8>> {
    if fd < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let st = fstat(fd.as_raw_fd()).ok()?;
    if file_type(&st) != libc::S_IFREG || (own && st.st_uid != uid()) || st.st_size as u64 > max {
        return None;
    }
    let mut data = Vec::new();
    File::from(fd).take(max + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= max).then_some(data)
}

/// The last `tail` bytes of a regular file (whole lines only when cut).
pub fn read_tail(path: &Path, tail: u64) -> Option<Vec<u8>> {
    let c = cstr(path.as_os_str().as_bytes()).ok()?;
    let fd = unsafe { libc::open(c.as_ptr(), open_flags_read()) };
    if fd < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let st = fstat(fd.as_raw_fd()).ok()?;
    if file_type(&st) != libc::S_IFREG {
        return None;
    }
    let size = st.st_size as u64;
    let start = size.saturating_sub(tail);
    let mut file = File::from(fd);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.take(tail).read_to_end(&mut data).ok()?;
    if start > 0 {
        let cut = data
            .iter()
            .position(|&b| b == b'\n')
            .map_or(data.len(), |i| i + 1);
        data.drain(..cut);
    }
    Some(data)
}

/// A directory opened without following a symlink and owned by this user.
/// Every operation on its entries goes through the descriptor.
pub struct Dir {
    fd: OwnedFd,
    pub path: PathBuf,
}

impl Dir {
    fn open_at(dirfd: RawFd, name: &[u8], path: PathBuf) -> Res<Dir> {
        let c = cstr(name)?;
        let flags = libc::O_RDONLY
            | libc::O_DIRECTORY
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(dirfd, c.as_ptr(), flags) };
        if fd < 0 {
            return Err(last_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let st = fstat(fd.as_raw_fd())?;
        if file_type(&st) != libc::S_IFDIR || st.st_uid != uid() {
            return Err(unsafe_file("not a directory owned by this user"));
        }
        Ok(Dir { fd, path })
    }

    /// Open an existing directory; its last component must not be a symlink.
    pub fn open(path: &Path) -> Res<Dir> {
        Self::open_at(
            libc::AT_FDCWD,
            path.as_os_str().as_bytes(),
            path.to_path_buf(),
        )
    }

    /// Create the directory with mode 0700 when missing, then open it. An
    /// existing directory keeps its mode.
    pub fn create(path: &Path) -> Res<Dir> {
        mkdir_at(libc::AT_FDCWD, path.as_os_str().as_bytes(), true)?;
        Self::open(path)
    }

    pub fn sub(&self, name: &str) -> Res<Dir> {
        Self::open_at(self.fd.as_raw_fd(), name.as_bytes(), self.path.join(name))
    }

    pub fn sub_create(&self, name: &str) -> Res<Dir> {
        mkdir_at(self.fd.as_raw_fd(), name.as_bytes(), true)?;
        self.sub(name)
    }

    /// Make a new directory with a random name (fails if it exists).
    pub fn sub_random(&self, prefix: &str) -> Res<Dir> {
        let name = format!("{prefix}{}", random_hex(8));
        mkdir_at(self.fd.as_raw_fd(), name.as_bytes(), false)?;
        self.sub(&name)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.lstat(name).is_some()
    }

    fn lstat(&self, name: &str) -> Option<libc::stat> {
        let c = cstr(name.as_bytes()).ok()?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::fstatat(
                self.fd.as_raw_fd(),
                c.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        (r == 0).then_some(st)
    }

    /// A regular file of ours, at most `max` bytes.
    pub fn read(&self, name: &str, max: u64) -> Option<Vec<u8>> {
        let c = cstr(name.as_bytes()).ok()?;
        let fd = unsafe { libc::openat(self.fd.as_raw_fd(), c.as_ptr(), open_flags_read()) };
        read_fd(fd, max, true)
    }

    /// Write `data` as a new file renamed over `name`.
    pub fn write(&self, name: &str, data: &[u8]) -> Res<()> {
        let tmp = format!(".{name}.{}.tmp", random_hex(8));
        let fd = self.create_new(&tmp)?;
        let result = (|| -> Res<()> {
            let mut file = File::from(fd);
            file.write_all(data)?;
            drop(file);
            let (a, b) = (cstr(tmp.as_bytes())?, cstr(name.as_bytes())?);
            let dfd = self.fd.as_raw_fd();
            if unsafe { libc::renameat(dfd, a.as_ptr(), dfd, b.as_ptr()) } != 0 {
                return Err(last_error());
            }
            Ok(())
        })();
        if result.is_err() {
            self.remove(&tmp);
        }
        result
    }

    /// A new file, mode 0600; fails if the name exists (also as a symlink).
    pub fn create_new(&self, name: &str) -> Res<OwnedFd> {
        let c = cstr(name.as_bytes())?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe {
            libc::openat(
                self.fd.as_raw_fd(),
                c.as_ptr(),
                flags,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(last_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// Remove a file entry (a symlink itself, never its target).
    pub fn remove(&self, name: &str) {
        if let Ok(c) = cstr(name.as_bytes()) {
            unsafe { libc::unlinkat(self.fd.as_raw_fd(), c.as_ptr(), 0) };
        }
    }

    /// Remove a subdirectory and everything in it, when it is a real directory of ours.
    pub fn remove_tree(&self, name: &str) {
        if self.lstat(name).map_or(false, |st| {
            file_type(&st) == libc::S_IFDIR && st.st_uid == uid()
        }) {
            // std's remove_dir_all does not follow symlinks inside the tree.
            let _ = std::fs::remove_dir_all(self.path.join(name));
        }
    }

    /// Age of an entry's modification time, without following a symlink.
    pub fn age(&self, name: &str) -> Option<Duration> {
        let st = self.lstat(name)?;
        let mtime = UNIX_EPOCH
            + Duration::new(
                st.st_mtime.max(0) as u64,
                st.st_mtime_nsec.clamp(0, 999_999_999) as u32,
            );
        Some(SystemTime::now().duration_since(mtime).unwrap_or_default())
    }

    /// Set a time marker to now: through an open descriptor when the file
    /// exists (regular and ours), else by creating it.
    pub fn touch(&self, name: &str) -> Res<()> {
        let c = cstr(name.as_bytes())?;
        let flags = libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(self.fd.as_raw_fd(), c.as_ptr(), flags) };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::NotFound {
                return self.write(name, b"");
            }
            return Err(err.into());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let st = fstat(fd.as_raw_fd())?;
        if file_type(&st) != libc::S_IFREG || st.st_uid != uid() {
            return Err(unsafe_file("marker is not a regular file of ours"));
        }
        if unsafe { libc::futimens(fd.as_raw_fd(), std::ptr::null()) } != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    /// Append a line to a log file: regular and ours, rotated past `max` bytes.
    pub fn append(&self, name: &str, line: &[u8], max: u64) -> Res<()> {
        let open = || -> Res<OwnedFd> {
            let c = cstr(name.as_bytes())?;
            let flags = libc::O_WRONLY
                | libc::O_APPEND
                | libc::O_CREAT
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC;
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    c.as_ptr(),
                    flags,
                    0o600 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(last_error());
            }
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let st = fstat(fd.as_raw_fd())?;
            if file_type(&st) != libc::S_IFREG || st.st_uid != uid() {
                return Err(unsafe_file("log is not a regular file of ours"));
            }
            Ok(fd)
        };
        let mut fd = open()?;
        if fstat(fd.as_raw_fd())?.st_size as u64 > max {
            drop(fd);
            let (a, b) = (
                cstr(name.as_bytes())?,
                cstr(format!("{name}.1").as_bytes())?,
            );
            let dfd = self.fd.as_raw_fd();
            unsafe { libc::renameat(dfd, a.as_ptr(), dfd, b.as_ptr()) };
            fd = open()?;
        }
        File::from(fd).write_all(line)?;
        Ok(())
    }

    /// Entry names (without "." and "..").
    pub fn names(&self) -> Vec<String> {
        let mut out = Vec::new();
        let dup = unsafe { libc::dup(self.fd.as_raw_fd()) };
        if dup < 0 {
            return out;
        }
        let dirp = unsafe { libc::fdopendir(dup) };
        if dirp.is_null() {
            unsafe { libc::close(dup) };
            return out;
        }
        unsafe { libc::rewinddir(dirp) };
        loop {
            let ent = unsafe { libc::readdir(dirp) };
            if ent.is_null() {
                break;
            }
            let name = unsafe { std::ffi::CStr::from_ptr((*ent).d_name.as_ptr()) };
            let name = name.to_string_lossy().into_owned();
            if name != "." && name != ".." {
                out.push(name);
            }
        }
        unsafe { libc::closedir(dirp) };
        out
    }

    /// Whether a subdirectory entry is a real directory of ours (lstat).
    pub fn is_own_dir(&self, name: &str) -> bool {
        self.lstat(name).map_or(false, |st| {
            file_type(&st) == libc::S_IFDIR && st.st_uid == uid()
        })
    }
}

fn mkdir_at(dirfd: RawFd, name: &[u8], exist_ok: bool) -> Res<()> {
    let c = cstr(name)?;
    if unsafe { libc::mkdirat(dirfd, c.as_ptr(), 0o700) } != 0 {
        let err = std::io::Error::last_os_error();
        if !(exist_ok && err.kind() == std::io::ErrorKind::AlreadyExists) {
            return Err(err.into());
        }
    }
    Ok(())
}

/// A fresh private directory under /tmp (mkdtemp, mode 0700).
pub fn temp_dir(prefix: &str) -> Res<Dir> {
    let mut last = None;
    for base in [PathBuf::from("/tmp"), std::env::temp_dir()] {
        let template = base.join(format!("{prefix}XXXXXX"));
        let Ok(c) = cstr(template.as_os_str().as_bytes()) else {
            continue;
        };
        let raw = c.into_raw();
        let made = unsafe { libc::mkdtemp(raw) };
        let c = unsafe { CString::from_raw(raw) };
        if made.is_null() {
            last = Some(last_error());
            continue;
        }
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(c.as_bytes()));
        return Dir::open(&path);
    }
    Err(last.unwrap_or_else(|| Error::new("no temporary directory")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn base(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("code-craft-safefs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn mkfifo(path: &Path) {
        let c = CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }

    #[test]
    fn symlinks_are_never_followed() {
        let b = base("links");
        let outside = b.join("outside");
        std::fs::write(&outside, "keep").unwrap();
        let d = Dir::create(&b.join("d")).unwrap();
        for name in ["rec.json", "mark", "errors.log"] {
            symlink(&outside, d.path.join(name)).unwrap();
        }
        assert!(d.read("rec.json", 100).is_none());
        d.write("rec.json", b"new").unwrap(); // replaces the link, not the target
        assert!(d.touch("mark").is_err());
        assert!(d.append("errors.log", b"line\n", 1000).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert_eq!(
            std::fs::read_to_string(d.path.join("rec.json")).unwrap(),
            "new"
        );
        // A directory given as a symlink is refused.
        symlink(b.join("d"), b.join("dlink")).unwrap();
        assert!(Dir::open(&b.join("dlink")).is_err());
        assert!(d.sub_create("x").is_ok());
        symlink(&b, d.path.join("y")).unwrap();
        assert!(d.sub("y").is_err());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn fifos_never_block() {
        let b = base("fifo");
        let d = Dir::create(&b.join("d")).unwrap();
        for name in ["review.json", "errors.log", "mark"] {
            mkfifo(&d.path.join(name));
        }
        let t = std::time::Instant::now();
        assert!(d.read("review.json", 100).is_none());
        assert!(d.append("errors.log", b"x\n", 1000).is_err());
        assert!(d.touch("mark").is_err());
        assert!(read_file(&d.path.join("review.json"), 100).is_none());
        assert!(t.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn existing_directory_keeps_its_mode_and_size_limit_holds() {
        let b = base("mode");
        let p = b.join("open");
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let d = Dir::create(&p).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o755
        );
        d.write("big", &[b'x'; 50]).unwrap();
        assert!(d.read("big", 10).is_none());
        assert_eq!(d.read("big", 50).unwrap().len(), 50);
        assert_eq!(
            std::fs::metadata(p.join("big"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let r = d.sub_random("scratch-").unwrap();
        assert!(r.path.starts_with(&p));
        let t = temp_dir("code-craft-test-").unwrap();
        assert_eq!(
            std::fs::metadata(&t.path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = std::fs::remove_dir_all(&t.path);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn log_rotates() {
        let b = base("rotate");
        let d = Dir::create(&b.join("d")).unwrap();
        d.append("l", &[b'a'; 20], 10).unwrap();
        d.append("l", b"b\n", 10).unwrap();
        assert_eq!(std::fs::read(d.path.join("l")).unwrap(), b"b\n");
        assert_eq!(std::fs::read(d.path.join("l.1")).unwrap().len(), 20);
        let _ = std::fs::remove_dir_all(&b);
    }
}
