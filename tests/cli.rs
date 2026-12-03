use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_port-collisions")
}

#[test]
fn the_report_matches_the_committed_output_and_exits_one() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let out = Command::new(bin())
        .arg(format!("{dir}/examples/containers.json"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let golden = std::fs::read_to_string(format!("{dir}/examples/expected-report.txt")).unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), golden);
}

#[test]
fn a_missing_file_exits_two_with_a_message() {
    let out = Command::new(bin())
        .arg("/nonexistent/containers.json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("cannot read"));
}

#[test]
fn no_collisions_exits_zero() {
    let path = std::env::temp_dir().join("port-collisions-clean-test.json");
    std::fs::write(
        &path,
        r#"[{"name":"a","ports":[{"host_port":8080,"container_port":80}]}]"#,
    )
    .unwrap();
    let out = Command::new(bin()).arg(&path).output().unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .starts_with("0 collisions, 0 warnings"));
}
