//! Starts other programs, FFmpeg above all, so that they can be cancelled and leave nothing behind.
use anyhow::{anyhow, bail, Context, Result};
use std::{
    io::{BufReader, Read},
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

/// Comes with the packaged app and fetches Python, its packages and FFmpeg.
const INSTALLER: &str = "처음 한 번 설치.bat";
pub(crate) fn install_hint(program: &str, packaged: bool) -> String {
    let remedy = if packaged {
        format!("앱을 끄고 앱 폴더의 ‘{INSTALLER}’을 실행한 뒤 다시 여세요.")
    } else {
        "설치했는지, 설정의 실행 파일 경로가 맞는지 확인하세요.".into()
    };
    format!("{program} 실행 파일을 찾지 못했습니다. {remedy}")
}
pub(crate) fn packaged() -> bool {
    Path::new(INSTALLER).exists()
}
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
pub(crate) fn terminate_process(child: &mut Child) {
    // Windows venv python.exe may launch another interpreter. Kill the owned tree
    // so cancellation also releases the actual CUDA process, not only its launcher.
    if child.try_wait().ok().flatten().is_none() {
        #[cfg(windows)]
        {
            let _ = command("taskkill")
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = child.kill();
    }
    let _ = child.wait();
}
pub fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled")
    }
    Ok(())
}
pub fn capture(cmd: Command, cancel: &AtomicBool, timeout: Duration) -> Result<Vec<u8>> {
    Ok(capture_all(cmd, cancel, timeout)?.0)
}
/// Standard output and standard error of a finished tool.
pub(crate) fn capture_all(
    mut cmd: Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| install_hint("FFmpeg", packaged()))?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let a = thread::spawn(move || {
        let mut b = Vec::new();
        BufReader::new(out).read_to_end(&mut b).map(|_| b)
    });
    let b = thread::spawn(move || {
        let mut b = Vec::new();
        BufReader::new(err).read_to_end(&mut b).map(|_| b)
    });
    let start = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() > timeout {
            terminate_process(&mut child);
            let _ = a.join();
            let _ = b.join();
            bail!("Cancelled or external tool timeout");
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
        thread::sleep(Duration::from_millis(30));
    };
    let out = a.join().map_err(|_| anyhow!("stdout reader failed"))??;
    let err = b.join().map_err(|_| anyhow!("stderr reader failed"))??;
    if !status.success() {
        bail!("External tool failed: {}", String::from_utf8_lossy(&err));
    }
    Ok((out, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_missing_program_names_a_way_to_get_it() {
        let packaged = install_hint("FFmpeg", true);
        assert!(packaged.contains(INSTALLER));
        assert!(!install_hint("FFmpeg", false).contains(INSTALLER));
        // The app looks for the installer by this name, so the package must use it too.
        assert!(Path::new("packaging").join(INSTALLER).is_file());
        assert!(include_str!("../scripts/package.ps1").contains(INSTALLER));
        // This is the source folder, not a packaged app.
        assert!(!super::packaged());
    }
}
