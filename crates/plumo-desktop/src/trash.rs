//! Moves notes or folders to the OS recycle bin / trash safely.

use std::{io, path::Path, process::Command};

/// Moves `path` (file or directory) to the system recycle bin / trash.
pub(crate) fn move_to_trash(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let script = if path.is_dir() {
            "Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteDirectory($env:PLUMO_TRASH_PATH, 'OnlyErrorDialogs', 'SendToRecycleBin')"
        } else {
            "Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($env:PLUMO_TRASH_PATH, 'OnlyErrorDialogs', 'SendToRecycleBin')"
        };
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("PLUMO_TRASH_PATH", path)
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("移入回收站失败"))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let status = Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "tell application \"Finder\" to delete POSIX file (item 1 of argv)",
                "-e",
                "end run",
            ])
            .arg(path)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("移入废纸篓失败"))
        }
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let status = Command::new("gio")
            .arg("trash")
            .arg(path)
            .status()
            .or_else(|_| Command::new("trash-put").arg(path).status())?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("移入回收站失败"))
        }
    }
}
