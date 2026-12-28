// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The stop signals of a device write, in a process of their own (they change its signal
//! handling).
#![cfg(unix)]

use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use hxupdate::signals;

fn send(sig: &str) {
    let pid = std::process::id().to_string();
    let st = Command::new("kill").args([sig, &pid]).status().unwrap();
    assert!(st.success());
}

/// Whether this process was started with the signal of bit `mask` (signal N: bit N-1) ignored
/// (`nohup`, a shell's `&`); where the system does not say, no.
fn ignored(mask: u64) -> bool {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("SigIgn:"))
        .and_then(|m| u64::from_str_radix(m.trim(), 16).ok())
        .is_some_and(|m| m & mask != 0)
}

/// Each stop signal only sets the flag, also when repeated, unless it was ignored when the
/// program started; Ctrl-Z does nothing.
// TRLC-LINKS: REQ-SDK-508
#[test]
fn stop_signals_set_the_flag_and_do_not_end_the_program() {
    let sigs = [
        ("-INT", 0x2),
        ("-INT", 0x2),
        ("-TERM", 0x4000),
        ("-HUP", 0x1),
        ("-QUIT", 0x4),
    ];
    let sigs = sigs.map(|(sig, mask)| (sig, ignored(mask)));
    signals::install("notice").unwrap();
    send("-TSTP");
    std::thread::sleep(Duration::from_millis(50));
    assert!(!signals::STOP.load(Ordering::SeqCst));
    for (sig, ignored) in sigs {
        signals::STOP.store(false, Ordering::SeqCst);
        send(sig);
        if ignored {
            std::thread::sleep(Duration::from_millis(50));
            assert!(!signals::STOP.load(Ordering::SeqCst), "{sig}: was ignored");
            continue;
        }
        let t0 = Instant::now();
        while !signals::STOP.load(Ordering::SeqCst) {
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "{sig}: flag not set"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
