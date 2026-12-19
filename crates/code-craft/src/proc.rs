// Owns running child processes with a time limit. Output is read on helper
// threads so a full pipe never blocks the child; on timeout the child is killed
// and we do not wait for pipes that a grandchild may still hold open. Every
// child starts in its own process group, and a timeout kills the whole group,
// so a filter or helper that git started cannot outlive the hook. The group of
// the running child is published so the hook watchdog can kill it on its way out.
use crate::error::{Error, Res};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Pid (and process group) of the child currently being waited for, or 0.
pub static CURRENT_CHILD: AtomicI32 = AtomicI32::new(0);

/// Longest wait for a pipe to close after the child exited.
const PIPE_GRACE: Duration = Duration::from_millis(500);

pub struct Output {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn drain<R: Read + Send + 'static>(mut source: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = source.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn kill_group(pid: i32) {
    if pid > 0 {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
            libc::kill(pid, libc::SIGKILL);
        }
    }
}

pub fn run(mut cmd: Command, input: Option<Vec<u8>>, timeout: Duration) -> Res<Output> {
    use std::os::unix::process::CommandExt;
    let program = format!("{:?}", cmd.get_program());
    cmd.process_group(0);
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::with_kind("spawn failed", format!("cannot run {program}: {e}")))?;
    CURRENT_CHILD.store(child.id() as i32, Ordering::SeqCst);
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let out = drain(child.stdout.take().expect("piped stdout"));
    let err = drain(child.stderr.take().expect("piped stderr"));
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_micros(100);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                CURRENT_CHILD.store(0, Ordering::SeqCst);
                return Err(e.into());
            }
        }
        if Instant::now() >= deadline {
            kill_group(child.id() as i32);
            let _ = child.wait();
            CURRENT_CHILD.store(0, Ordering::SeqCst);
            return Err(Error::with_kind(
                "timeout",
                format!("{program} timed out after {}s", timeout.as_secs()),
            ));
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(4));
    };
    CURRENT_CHILD.store(0, Ordering::SeqCst);
    let stdout = out.recv_timeout(PIPE_GRACE).map_err(|_| {
        Error::with_kind(
            "output left open",
            format!("{program}: output still open after exit"),
        )
    })?;
    let stderr = err.recv_timeout(PIPE_GRACE).unwrap_or_default();
    Ok(Output {
        success: status.success(),
        code: status.code(),
        stdout,
        stderr,
    })
}

/// Kill the process group of the child we are waiting for, if any. Used by
/// the watchdog; never waits.
pub fn kill_current_child() {
    kill_group(CURRENT_CHILD.load(Ordering::SeqCst));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_kills_the_whole_group() {
        let marker = std::env::temp_dir().join(format!("code-craft-proc-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let mut cmd = Command::new("/bin/sh");
        // The grandchild would write the marker after 2 seconds.
        cmd.arg("-c").arg(format!(
            "(sleep 2; touch '{}') & sleep 30",
            marker.display()
        ));
        let started = Instant::now();
        let err = run(cmd, None, Duration::from_millis(300)).err().unwrap();
        assert_eq!(err.kind, "timeout");
        assert!(started.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(2500));
        assert!(!marker.exists(), "a grandchild outlived the timeout");
    }
}
