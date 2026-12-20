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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Setup,
    Launch,
    Signal,
    Capture,
    OutputLimit,
    Timeout,
}

impl Failure {
    pub(super) fn report(&self) -> (&'static str, &'static str) {
        match self {
            Self::Setup => ("not-run", "capture_setup_failed"),
            Self::Launch => ("not-run", "launch_failed"),
            Self::Signal => ("failed", "signal"),
            Self::Capture => ("failed", "capture_failed"),
            Self::OutputLimit => ("failed", "output_limit"),
            Self::Timeout => ("failed", "timeout"),
        }
    }
}

pub(super) fn capture(command: Command, deadline: Instant) -> Result<(i32, String), Failure> {
    bounded(command, deadline, Duration::from_secs(10))
}

fn bounded(
    mut command: Command,
    deadline: Instant,
    grace: Duration,
) -> Result<(i32, String), Failure> {
    let (reader, writer) = io::pipe().map_err(|_| Failure::Setup)?;
    let mut child = command
        .process_group(0)
        .stdout(writer.try_clone().map_err(|_| Failure::Setup)?)
        .stderr(writer)
        .spawn()
        .map_err(|_| Failure::Launch)?;
    drop(command);
    let group = Pid::from_child(&child);
    let (send, recv) = mpsc::channel();
    thread::spawn(move || {
        const LIMIT: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        let result = reader
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::Capture)
            .and_then(|size| {
                if size as u64 > LIMIT {
                    return Err(Failure::OutputLimit);
                }

                // Leave the leader unreaped until after signalling, preventing PID reuse.
                waitid(
                    WaitId::Pid(group),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
                )
                .map_err(|_| Failure::Capture)?;
                Ok(bytes)
            });
        drop(send.send(result));
    });
    let outcome = recv.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    if let Ok(Ok(bytes)) = outcome {
        let code = child
            .wait()
            .map_err(|_| Failure::Capture)?
            .code()
            .ok_or(Failure::Signal)?;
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
    child.wait().map_err(|_| Failure::Capture)?;
    if !drained {
        return Err(Failure::Capture);
    }
    match outcome {
        Err(mpsc::RecvTimeoutError::Timeout) => Err(Failure::Timeout),
        Ok(Err(error)) => Err(error),
        _ => Err(Failure::Capture),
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
        assert_eq!(error, Failure::OutputLimit);
    }

    #[test]
    fn timeout_kills_descendant_holding_pipe_after_leader_exits() {
        let mut command = Command::new("sh");
        command.args(["-c", "(trap '' TERM; exec sleep 30) & wait"]);
        let start = Instant::now();
        let failure = bounded(
            command,
            start + Duration::from_millis(250),
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert_eq!(failure, Failure::Timeout);
        assert_eq!(failure.report(), ("failed", "timeout"));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
