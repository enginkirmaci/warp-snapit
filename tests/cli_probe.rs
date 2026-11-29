//! `-V` answers with the same version line the About screen shows, so a support
//! report and the About card never disagree.
//!
//! The name is the product's, not the binary stem: the family's About list
//! parses this line and prints it back to the user as the support line, and
//! every other member answers with the name it is shown under (`Warp Station`,
//! not `warp-station`).

#[test]
fn the_version_line_carries_the_commit() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_warp-snapit"))
        .arg("--version")
        .output()
        .expect("run warp-snapit --version");
    assert!(output.status.success(), "exit: {:?}", output.status);

    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.trim();
    assert_eq!(
        line,
        format!(
            "SnapIt {} ({}) · {}",
            env!("CARGO_PKG_VERSION"),
            env!("WARP_SUITE_COMMIT"),
            env!("WARP_SUITE_CHANNEL")
        ),
        "the version line is the support line"
    );
    // A plain `cargo test` build has no release script behind it and says so.
    assert!(
        line.ends_with(") · dev"),
        "a test build reports dev: {line:?}"
    );
}
