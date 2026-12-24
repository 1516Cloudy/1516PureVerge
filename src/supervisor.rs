//! The UI owns a pipe to this small helper. Closing the pipe (including when the
//! UI crashes) stops only the Mihomo child we spawned and drops its session files.
use std::{
    env,
    io::{self, BufRead, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

pub const FLAG: &str = "--supervise-mihomo";
const READY: u8 = 1;

fn background(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.stderr(Stdio::null())
}

pub fn launch(dir: &Path, core: &Path, config: &serde_json::Value, tun: bool) -> io::Result<Child> {
    let mut cmd = Command::new(env::current_exe()?);
    #[cfg(not(test))]
    cmd.arg(FLAG);
    // A unit-test binary has a generated main, so select the helper explicitly.
    #[cfg(test)]
    cmd.args(["--exact", "supervisor::closed_pipe", "--nocapture"])
        .env("PUREVERGE_TEST_HELPER", "1");
    let mut child = background(&mut cmd)
        .env("PUREVERGE_CORE", core)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(if tun { Stdio::piped() } else { Stdio::null() })
        .spawn()?;
    // Configuration and credentials never appear in process arguments.
    let input = child.stdin.as_mut().unwrap();
    if let Err(e) = writeln!(input, "{config}") {
        let _ = child.wait();
        return Err(e);
    }
    Ok(child)
}

pub fn ready(child: &mut Child) -> io::Result<()> {
    child.stdin.as_mut().unwrap().write_all(&[READY])
}

fn read_config(input: impl BufRead) -> io::Result<Vec<u8>> {
    let mut config = Vec::new();
    input
        .take(16 * 1024 * 1024)
        .read_until(b'\n', &mut config)?;
    if config.last() != Some(&b'\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(config)
}

pub fn run() -> io::Result<()> {
    let input = io::stdin();
    let config = read_config(input.lock())?;
    let core = crate::engine::find_core().ok_or(io::ErrorKind::NotFound)?;
    let workdir = tempfile::Builder::new()
        .prefix("session-")
        .tempdir_in(env::current_dir()?)?;
    let mut file = tempfile::Builder::new()
        .suffix(".yaml")
        .tempfile_in(workdir.path())?;
    file.write_all(&config)?;
    file.flush()?;
    drop(config);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut byte = [0];
        let mut pipe = input.lock();
        if pipe.read_exact(&mut byte).is_ok() && byte[0] == READY {
            let _ = tx.send(());
            let _ = pipe.read_exact(&mut byte);
        }
        // Dropping tx signals EOF or a broken control pipe.
    });
    let mut child = background(&mut Command::new(core))
        .arg("-d")
        .arg(workdir.path())
        .arg("-f")
        .arg(file.path())
        .current_dir(workdir.path())
        .stdin(Stdio::null())
        .spawn()?;
    let mut file = Some(file);
    loop {
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(()) => {
                file.take();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if child.try_wait()?.is_some() {
            return Ok(());
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: this is our own unreaped child. Allow graceful route teardown.
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
        }
        for _ in 0..40 {
            if child.try_wait()?.is_some() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(40));
        }
    }
    let _ = child.kill();
    child.wait()?;
    Ok(())
}

#[cfg(test)]
#[test]
fn closed_pipe() {
    if env::var_os("PUREVERGE_TEST_HELPER").is_some() {
        run().unwrap();
    } else {
        for missing in [b"".as_slice(), b"{\"mixed-port\":1234}"] {
            assert_eq!(
                read_config(missing).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
    }
}
