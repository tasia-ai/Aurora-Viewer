#[test]
fn executable_refuses_to_start_a_service() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_aurora-browser-bridge"))
        .env("RUST_LOG", "trace")
        .env("SYNTHETIC_TEST_MARKER", "synthetic-output-marker-93821")
        .arg("synthetic-output-marker-93821")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(78));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "Browser bridge disabled: service authorization is not implemented"
    );
}
