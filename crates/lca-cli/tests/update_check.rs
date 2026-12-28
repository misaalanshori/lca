//! The daily background update check's decisions (FR-CFG-6): once a
//! day at most, a newer release recognized from whatever tag shape the
//! repo uses, and a stamp file that survives a process boundary.

use lca_cli::update;
use std::time::{Duration, SystemTime};

// Verifies: FR-CFG-6 (at most once per day: a first run with no stamp
// is due, a stamp inside the day is not, a day-old stamp is again, and
// a future-dated stamp never grants a second check - the requirement
// says "at most", so the gate fails closed).
#[test]
fn the_check_is_due_at_most_once_a_day() {
    let now = SystemTime::now();
    assert!(update::due(None, now), "no stamp: due");

    let twenty_three_hours = now - Duration::from_secs(23 * 60 * 60);
    assert!(
        !update::due(Some(twenty_three_hours), now),
        "inside the day: not due"
    );

    let a_day_ago = now - Duration::from_secs(24 * 60 * 60);
    assert!(update::due(Some(a_day_ago), now), "a day old: due again");

    let future = now + Duration::from_secs(60);
    assert!(
        !update::due(Some(future), now),
        "future stamp: not due (clock skew must not buy a second check)"
    );
}

// Verifies: FR-CFG-6 (a strictly newer release is recognized: the
// repo's decorated tags, a v-prefix, and plain semver all parse; an
// equal or older tag does not count; anything unparseable answers no,
// because a check that cannot compare must not nag).
#[test]
fn newer_release_detection() {
    assert!(update::is_newer("phase6-0.2.0", "0.1.0"), "decorated newer");
    assert!(update::is_newer("v0.1.1", "0.1.0"), "v-prefixed newer");
    assert!(update::is_newer("1.0.0", "0.1.0"), "plain newer");
    assert!(!update::is_newer("phase5-0.1.0", "0.1.0"), "same semver");
    assert!(!update::is_newer("0.0.9", "0.1.0"), "older never nags");
    assert!(!update::is_newer("garbage", "0.1.0"), "unparseable: no");
    assert!(
        !update::is_newer("0.2.0", "not-a-version"),
        "either side: no"
    );
    assert!(
        update::is_newer("0.8.0", "0.8.0-rc.1"),
        "a pre-release is older than its release"
    );
    assert!(
        !update::is_newer("0.7.0", "0.8.0-rc.1"),
        "an older release does not replace a newer pre-release"
    );
    assert!(
        !update::is_newer("0.8.0-rc.1", "0.8.0-rc.1"),
        "the release feed never names a pre-release"
    );
}

#[test]
fn the_stamp_survives_a_round_trip() {
    let dir = lca_testkit::scratch_path("lca-update-stamp");
    std::fs::create_dir_all(&dir).expect("temp dir");

    assert!(update::read_last(&dir).is_none(), "no stamp yet");
    update::write_last(&dir).expect("stamp written");
    let first = update::read_last(&dir).expect("stamp readable");
    assert!(
        !update::due(Some(first), SystemTime::now()),
        "just stamped: not due"
    );

    std::fs::remove_dir_all(&dir).ok();
}

// Verifies: gh #761 - the staged installer lives in a fresh owner-only folder
// with a random name, the script file is owner-only from creation, and the
// folder is removed after running.
#[cfg(unix)]
#[test]
fn the_staged_installer_is_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = lca_testkit::scratch_path("lca-update-staged");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let receipt = root.join("receipt");
    let script = format!(
        "#!/bin/sh\n\
         mode() {{ stat -c %a \"$1\" 2>/dev/null || stat -f %Lp \"$1\"; }}\n\
         mode \"$0\" > '{receipt}'\n\
         mode \"$(dirname \"$0\")\" >> '{receipt}'\n\
         dirname \"$0\" >> '{receipt}'\n",
        receipt = receipt.display()
    );
    let target = update::InstallTarget {
        folder: root.join("bin"),
        unstable: false,
    };
    update::run_installer(script.as_bytes(), &target).expect("run installer");
    let text = std::fs::read_to_string(&receipt).expect("receipt");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "three receipt lines: {text:?}");
    assert_eq!(lines[0], "600", "the script is owner-only");
    assert_eq!(lines[1], "700", "the staging folder is owner-only");
    let staged = std::path::PathBuf::from(lines[2]);
    assert!(
        !staged.exists(),
        "the staging folder is removed: {staged:?}"
    );
    let mode = std::fs::metadata(&root).unwrap().permissions().mode();
    let _ = mode;
}
