//! What a shutdown signal to larch has to do to the vendor CLI it runs.

use std::{
    fs,
    path::Path,
    process::Child,
    thread::sleep,
    time::{Duration, Instant},
};

use larch_adapters::SystemProcessIdentityHost;
use larch_core::{
    ProcessIdentityValidationPolicy, read_stable_process_identity,
    terminate_validated_process_group_with_policy, validate_process_identity_with_policy,
};

/// Send TERM to `larch` once its vendor wrote its PID to `written`, and assert
/// that larch ended the vendor first and exits as terminated.
///
/// The vendor is known by the birth identity it had while it ran, since its
/// PID may name another process once larch has reaped it.
pub fn assert_term_ends_vendor(larch: &mut Child, written: &Path) {
    // The vendor's script may have become the program it runs.
    let policy = ProcessIdentityValidationPolicy::AllowCommandTransition;
    // Only ends a test that hangs.
    let deadline = Instant::now() + Duration::from_mins(10);
    while !written.is_file() && Instant::now() < deadline {
        sleep(Duration::from_millis(50));
    }
    let pid = fs::read_to_string(written).expect("the vendor's PID");
    let pid = pid.trim().parse().expect("a numeric PID");
    let host = SystemProcessIdentityHost::new();
    let vendor = read_stable_process_identity(&host, pid, "", true).expect("the vendor runs");
    let larch_pid = nix::unistd::Pid::from_raw(larch.id().try_into().expect("larch's PID"));
    nix::sys::signal::kill(larch_pid, nix::sys::signal::Signal::SIGTERM).expect("TERM to larch");
    let status = larch.wait().expect("larch's end");
    let left = validate_process_identity_with_policy(&host, &vendor, policy);
    if !left.proves_gone(&vendor) {
        let stopped = terminate_validated_process_group_with_policy(
            &host,
            &vendor,
            policy,
            Some(&written.with_extension("kill.log")),
            "vendor_end",
            "test-cleanup",
        );
        panic!("larch ended before its vendor: {status}, {left:?}, cleanup {stopped:?}");
    }
    assert_eq!(status.code(), Some(143));
}
