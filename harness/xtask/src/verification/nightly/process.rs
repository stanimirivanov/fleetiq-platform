//! Bound both the process group and the lifetime of inherited output pipes.
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    io::{self, Read},
    os::unix::process::CommandExt,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(super) fn capture(command: Command, deadline: Instant) -> io::Result<(i32, String)> {
    bounded(command, deadline, Duration::from_secs(10))
}

fn bounded(mut command: Command, deadline: Instant, grace: Duration) -> io::Result<(i32, String)> {
    let (reader, writer) = io::pipe()?;
    let mut child = command
        .process_group(0)
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()?;
    drop(command);
    let group = Pid::from_child(&child);
    let (send, recv) = mpsc::channel();
    thread::spawn(move || {
        const LIMIT: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        let result = reader
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .and_then(|size| {
                if size as u64 > LIMIT {
                    return Err(io::Error::other("nightly output limit exceeded"));
                }

                // Leave the leader unreaped until after signalling, preventing PID reuse.
                waitid(
                    WaitId::Pid(group),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
                )?;
                Ok(bytes)
            });
        drop(send.send(result));
    });
    let outcome = recv.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    if let Ok(Ok(bytes)) = outcome {
        let code = child.wait()?.code().unwrap_or(-1);
        return Ok((code, String::from_utf8_lossy(&bytes).into_owned()));
    }
    // A descendant can ignore TERM and keep stdout open after Cargo exits.
    signal_group(group, Signal::TERM);
    let held = matches!(
        recv.recv_timeout(grace),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    signal_group(group, Signal::KILL);
    let drained = if held {
        // Require EOF even when the group leader exited during the grace period.
        recv.recv_timeout(Duration::from_secs(1))
            .is_ok_and(|result| result.is_ok())
    } else {
        true
    };
    child.wait()?;
    if !drained {
        return Err(io::Error::other("nightly pipes still open"));
    }
    match outcome {
        Err(mpsc::RecvTimeoutError::Timeout) => Ok((124, String::new())),
        Ok(Err(error)) => Err(error),
        _ => Err(io::Error::other("nightly capture failed")),
    }
}

fn signal_group(group: Pid, signal: Signal) {
    if let Err(error) = kill_process_group(group, signal)
        && error != rustix::io::Errno::SRCH
    {
        eprintln!("Nightly process group signal failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excessive_output_fails_without_exposing_a_partial_record() {
        let mut command = Command::new("head");
        command.args(["-c", "8388609", "/dev/zero"]);
        let error = capture(command, Instant::now() + Duration::from_secs(10)).unwrap_err();
        assert_eq!(error.to_string(), "nightly output limit exceeded");
    }

    #[test]
    fn timeout_kills_descendant_holding_pipe_after_leader_exits() {
        let mut command = Command::new("sh");
        command.args(["-c", "(trap '' TERM; exec sleep 30) & wait"]);
        let start = Instant::now();
        let (exit, _) = bounded(
            command,
            start + Duration::from_millis(250),
            Duration::from_millis(100),
        )
        .unwrap();
        assert_eq!(exit, 124);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
