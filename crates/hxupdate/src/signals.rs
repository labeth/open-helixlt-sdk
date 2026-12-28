// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Ctrl-C and its relatives during a device write. The default action would end the program in
//! the middle of a record and leave that partition without its header. Instead the first signal
//! only sets a flag, which [`crate::client::update_prepared`] reads between records: the record
//! in progress is finished and verified by the unit (cmd 9), then the client stops (PROTOCOL.md
//! §1). The handler keeps to what POSIX allows in one (IEEE Std 1003.1, System Interfaces §2.4.3).

use std::sync::atomic::AtomicBool;

/// Set by [`install`]'s handler (`client::Session::stop`).
pub static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
mod imp {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// Stop signals received so far.
    static SEEN: AtomicUsize = AtomicUsize::new(0);

    // TRLC-LINKS: REQ-SDK-055, REQ-SDK-511
    extern "C" fn on_stop(_: libc::c_int) {
        // only atomic stores: async-signal-safe
        super::STOP.store(true, Ordering::SeqCst);
        SEEN.fetch_add(1, Ordering::SeqCst);
    }

    // TRLC-LINKS: REQ-SDK-508
    fn set(sig: libc::c_int, handler: libc::sighandler_t) -> Result<(), String> {
        // SAFETY: `sigaction` is a plain C struct (integers and a signal set) for which all
        // zeroes is a valid value.
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: a null `act` only reads the current action into `old`, a valid out pointer.
        let r = unsafe { libc::sigaction(sig, std::ptr::null(), &raw mut old) };
        if r != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // ignored by the parent (nohup): stays ignored
        if old.sa_sigaction == libc::SIG_IGN {
            return Ok(());
        }
        let mut new = old;
        new.sa_sigaction = handler;
        // no system call of the USB path fails with EINTR
        new.sa_flags = libc::SA_RESTART;
        // SAFETY: `new` is initialised, its handler is SIG_IGN or `on_stop`, which has the C
        // signature of a handler and does only atomic operations; a null `oldact` is allowed.
        let r = unsafe { libc::sigaction(sig, &raw const new, std::ptr::null_mut()) };
        if r != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-508
    pub fn install(notice: &'static str) -> Result<(), String> {
        let stop = on_stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            set(sig, stop)?;
        }
        // Ctrl-Z would freeze the client with the stream open and the unit would drop it; output
        // from the background must not stop it either
        for sig in [libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU] {
            set(sig, libc::SIG_IGN)?;
        }
        std::thread::Builder::new()
            .name("signal-notice".into())
            .spawn(move || {
                let mut told = 0;
                loop {
                    let n = SEEN.load(Ordering::SeqCst);
                    if n != told {
                        told = n;
                        // the terminal may be gone (SIGHUP)
                        let _ = writeln!(std::io::stderr(), "{notice}");
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            })
            .map(drop)
            .map_err(|e| e.to_string())
    }
}

/// From now on SIGINT, SIGTERM, SIGHUP and SIGQUIT only set [`STOP`] and print `notice` (each
/// time), and the job-control stops (Ctrl-Z) are ignored. A signal the parent already ignored
/// (`nohup`) stays ignored. Stays so until the program ends; a client that has to be ended at
/// once still ends with SIGKILL.
// TRLC-LINKS: REQ-SDK-508
#[cfg(unix)]
pub fn install(notice: &'static str) -> Result<(), String> {
    imp::install(notice)
}

/// Refused: there is no handler for this system, and an unprotected write is not offered.
// TRLC-LINKS: REQ-SDK-508
#[cfg(not(unix))]
pub fn install(_: &'static str) -> Result<(), String> {
    Err("device writes need signal handling, which exists only for Unix systems".into())
}
