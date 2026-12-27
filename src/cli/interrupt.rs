//! Process-wide interrupt flag for CLI batch conversion.
//! License: GPL-3.0-or-later

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

pub static REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
pub fn install() -> io::Result<()> {
    extern "C" fn on_interrupt(_: libc::c_int) {
        REQUESTED.store(true, Ordering::Relaxed);
    }

    // SAFETY: Initialize a sigaction with a valid mask and a C callback with static lifetime.
    // The callback only writes to a lock-free atomic, and SA_RESTART keeps active I/O working.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_interrupt as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        if libc::sigemptyset(&mut action.sa_mask) != 0
            || libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn install() -> io::Result<()> {
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;
    extern "system" fn on_interrupt(event: u32) -> i32 {
        if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            REQUESTED.store(true, Ordering::Relaxed);
            1
        } else {
            0
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }

    // SAFETY: The callback matches HandlerRoutine and remains valid until process exit.
    // Explicitly enable CTRL+C in case the launching process ignored it.
    if unsafe { SetConsoleCtrlHandler(Some(on_interrupt), 1) } == 0
        || unsafe { SetConsoleCtrlHandler(None, 0) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
