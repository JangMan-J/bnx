use crate::{cache, error::Result, resolve::Match};
use std::{ffi::OsString, path::Path, process::Command};

pub fn run(dir: &Path, m: &Match, args: Vec<OsString>) -> Result<()> {
    std::fs::File::create(dir.join("used-at"))?.set_modified(std::time::SystemTime::now())?;
    let mut cmd = Command::new(cache::executable(dir, &m.exe));
    cmd.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.arg0(&m.exe).exec().into())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
        };
        // A handler, unlike the ignore-Ctrl-C flag, isn't inherited by the child.
        unsafe extern "system" fn ignore(ctrl: u32) -> i32 {
            i32::from(matches!(ctrl, CTRL_C_EVENT | CTRL_BREAK_EVENT))
        }
        // SAFETY: this function has static lifetime and the console handler ABI.
        if unsafe { SetConsoleCtrlHandler(Some(ignore), 1) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        std::process::exit(cmd.status()?.code().unwrap_or(1));
    }
}
