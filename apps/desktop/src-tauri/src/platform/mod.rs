//! OS-specific behaviour behind one name per capability; callers never write `cfg(target_os)` themselves.

use std::path::Path;
use std::process::Command;

/// Whether the zero-copy Media Foundation H.264 writer can run here. Windows-only; `false` elsewhere.
pub fn native_encoder_available() -> bool {
    #[cfg(windows)]
    return crate::encoder::native::available();
    #[cfg(not(windows))]
    false
}

/// Whether a process with `pid` still exists, including one owned by another user.
pub fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 is a well-defined "send nothing, just check" probe.
        let res = unsafe { libc::kill(pid as i32, 0) };
        // EPERM means it exists but is not ours: still alive.
        res == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

        // SAFETY: the handle is checked and closed immediately; opening it at all proves the PID exists.
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(handle) if !handle.is_invalid() => {
                    let _ = CloseHandle(handle);
                    true
                }
                _ => false,
            }
        }
    }
    // No probe on this target: assume alive so a live writer's lock is never stolen.
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

/// Opens the OS file manager with `path` selected. Detached: nothing waits on the file manager.
pub fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg("/select,")
            .arg(path)
            .spawn()
            .map(drop)
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-R").arg(path).spawn().map(drop)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // No portable reveal: D-Bus FileManager1 via `gdbus`, else open the parent folder.
        let uri = format!("[\"file://{}\"]", path.display());
        let revealed = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.FileManager1",
                "--object-path",
                "/org/freedesktop/FileManager1",
                "--method",
                "org.freedesktop.FileManager1.ShowItems",
                &uri,
                "",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if revealed {
            return Ok(());
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open").arg(parent).spawn().map(drop)
    }
}
