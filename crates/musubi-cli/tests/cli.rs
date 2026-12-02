use std::process::Command;

#[test]
fn help_and_version_are_available_without_a_project() {
    let musubi = env!("CARGO_BIN_EXE_musubi");

    let help = Command::new(musubi)
        .arg("--help")
        .output()
        .expect("failed to run musubi --help");
    assert!(help.status.success(), "{help:?}");
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: musubi"));

    let version = Command::new(musubi)
        .arg("--version")
        .output()
        .expect("failed to run musubi --version");
    assert!(version.status.success(), "{version:?}");
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        concat!("musubi ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn rejects_unknown_options() {
    let output = Command::new(env!("CARGO_BIN_EXE_musubi"))
        .arg("--musubi-test-unknown-option")
        .output()
        .expect("failed to run musubi");
    assert!(!output.status.success(), "{output:?}");
}
