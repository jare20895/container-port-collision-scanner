use container_port_collision_scanner::formats::{
    detect, parse_compose, parse_compose_short_port, parse_docker_inspect, parse_env_file,
    parse_kubernetes, substitute, Format,
};
use container_port_collision_scanner::{is_wildcard, scan, Container, Finding, Port};
use std::collections::BTreeMap;
use std::process::Command;

fn example(name: &str) -> String {
    std::fs::read_to_string(format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn port(ip: &str, host: u16, container: u16, proto: &str) -> Port {
    Port {
        host_ip: ip.into(),
        host_port: host,
        container_port: container,
        protocol: proto.into(),
    }
}

// ----- detection ---------------------------------------------------------------------------

#[test]
fn formats_are_detected_from_the_text() {
    assert_eq!(detect(&example("containers.json")).unwrap(), Format::Json);
    assert_eq!(
        detect(&example("docker-inspect.json")).unwrap(),
        Format::DockerInspect
    );
    assert_eq!(detect(&example("compose.yaml")).unwrap(), Format::Compose);
    assert_eq!(
        detect(&example("kubernetes.yaml")).unwrap(),
        Format::Kubernetes
    );
    assert!(detect("just: a map\n").unwrap_err().contains("--format"));
}

// ----- docker inspect ----------------------------------------------------------------------

#[test]
fn docker_inspect_reads_live_bindings_then_requested_bindings() {
    let cs = parse_docker_inspect(&example("docker-inspect.json")).unwrap();
    assert_eq!(cs.len(), 3);
    assert_eq!(cs[0].name, "cache");
    assert_eq!(
        cs[0].ports,
        vec![
            port("0.0.0.0", 6379, 6379, "tcp"),
            port("::", 6379, 6379, "tcp")
        ]
    );
    // Stopped container: NetworkSettings.Ports is empty, so HostConfig.PortBindings is used.
    assert_eq!(cs[1].ports, vec![port("127.0.0.1", 6379, 6379, "tcp")]);
    // Random host ports and unpublished ports are skipped.
    assert!(cs[2].ports.is_empty());
}

#[test]
fn docker_inspect_rejects_bad_ports() {
    let bad = r#"[{"Name":"/x","NetworkSettings":{"Ports":{"80/tcp":[{"HostIp":"","HostPort":"99999"}]}}}]"#;
    assert!(parse_docker_inspect(bad)
        .unwrap_err()
        .contains("1 to 65535"));
    assert!(parse_docker_inspect("{}")
        .unwrap_err()
        .contains("not docker inspect output"));
}

// ----- env files and substitution ------------------------------------------------------------

#[test]
fn env_file_parsing() {
    let v =
        parse_env_file("# c\nA=1\nexport B=\"two words\"\nC='x'\nD=4 # trailing\n\nE=\n").unwrap();
    assert_eq!(v["A"], "1");
    assert_eq!(v["B"], "two words");
    assert_eq!(v["C"], "x");
    assert_eq!(v["D"], "4");
    assert_eq!(v["E"], "");
    assert!(parse_env_file("NOEQUALS\n").unwrap_err().contains("line 1"));
    assert!(parse_env_file("BAD-NAME=1\n")
        .unwrap_err()
        .contains("invalid variable name"));
}

#[test]
fn variable_substitution_rules() {
    let v = vars(&[("P", "8080"), ("EMPTY", "")]);
    assert_eq!(substitute("${P}:80", &v).unwrap(), "8080:80");
    assert_eq!(substitute("$P:80", &v).unwrap(), "8080:80");
    assert_eq!(substitute("${MISSING:-81}:80", &v).unwrap(), "81:80");
    assert_eq!(substitute("${EMPTY:-82}", &v).unwrap(), "82");
    assert_eq!(substitute("${EMPTY-83}", &v).unwrap(), "");
    assert_eq!(substitute("$$P", &v).unwrap(), "$P");
    assert!(substitute("${MISSING}", &v)
        .unwrap_err()
        .contains("MISSING is not set"));
    assert!(substitute("${P", &v).unwrap_err().contains("unclosed"));
}

// ----- Compose -----------------------------------------------------------------------------

#[test]
fn compose_short_syntax_variants() {
    let p = |s: &str| parse_compose_short_port(s, "svc").unwrap();
    assert_eq!(p("8080:80"), vec![port("0.0.0.0", 8080, 80, "tcp")]);
    assert_eq!(
        p("127.0.0.1:8080:80/udp"),
        vec![port("127.0.0.1", 8080, 80, "udp")]
    );
    assert_eq!(p("[::1]:8080:80"), vec![port("::1", 8080, 80, "tcp")]);
    assert_eq!(
        p("9000-9001:9000-9001"),
        vec![
            port("0.0.0.0", 9000, 9000, "tcp"),
            port("0.0.0.0", 9001, 9001, "tcp")
        ]
    );
    // A host range for one container port: Docker picks one free port from the range, so nothing is fixed.
    assert!(p("9000-9001:80").is_empty());
    assert!(p("127.0.0.1:5000-5010:5000").is_empty());
    assert_eq!(p("9000-9000:80"), vec![port("0.0.0.0", 9000, 80, "tcp")]);
    assert!(p("80").is_empty());
    assert!(p("127.0.0.1::80").is_empty());
    let err = |s: &str| parse_compose_short_port(s, "svc").unwrap_err();
    assert!(err("9000-9002:80-81").contains("different lengths"));
    assert!(err("9001-9000:80").contains("reversed"));
    assert!(err("70000:80").contains("1 to 65535"));
    assert!(err("80:80/icmp").contains("must be tcp, udp, or sctp"));
}

#[test]
fn compose_file_with_env_file() {
    let v = parse_env_file(&example("compose.env")).unwrap();
    let cs = parse_compose(&example("compose.yaml"), &v).unwrap();
    let names: Vec<&str> = cs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["web", "api", "admin-ui", "worker"]);
    assert_eq!(
        cs[0].ports,
        vec![
            port("0.0.0.0", 8080, 80, "tcp"),
            port("0.0.0.0", 8443, 443, "tcp")
        ]
    );
    assert_eq!(cs[1].ports[0], port("127.0.0.1", 8080, 8000, "tcp"));
    assert_eq!(cs[1].ports.len(), 3);
    assert_eq!(cs[2].ports, vec![port("::", 8080, 3000, "tcp")]);
    assert!(cs[3].ports.is_empty());
}

#[test]
fn compose_default_applies_without_env_and_missing_variable_is_an_error() {
    let text = "services:\n  a:\n    ports: [\"${HTTPS_PORT:-443}:443\"]\n";
    let cs = parse_compose(text, &vars(&[])).unwrap();
    assert_eq!(cs[0].ports, vec![port("0.0.0.0", 443, 443, "tcp")]);
    let err = parse_compose(&example("compose.yaml"), &vars(&[])).unwrap_err();
    assert!(err.contains("API_PORT is not set"), "{err}");
}

#[test]
fn compose_without_services_is_an_error() {
    assert!(parse_compose("version: '3'\n", &vars(&[]))
        .unwrap_err()
        .contains("no services"));
    assert!(parse_compose("services: [\n", &vars(&[]))
        .unwrap_err()
        .contains("not valid YAML"));
}

// ----- Kubernetes --------------------------------------------------------------------------

#[test]
fn kubernetes_reads_host_ports_and_host_network() {
    let cs = parse_kubernetes(&example("kubernetes.yaml")).unwrap();
    let names: Vec<&str> = cs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "DaemonSet/node-exporter/exporter",
            "Pod/debug/metrics",
            "Pod/dns/coredns"
        ]
    );
    assert_eq!(cs[0].ports, vec![port("0.0.0.0", 9100, 9100, "tcp")]);
    assert_eq!(cs[1].ports, vec![port("10.0.0.7", 9100, 8000, "tcp")]);
    assert_eq!(cs[2].ports, vec![port("0.0.0.0", 53, 53, "udp")]);
}

#[test]
fn kubernetes_list_cronjob_and_errors() {
    let text = r#"
apiVersion: v1
kind: List
items:
  - apiVersion: batch/v1
    kind: CronJob
    metadata: {name: nightly}
    spec:
      jobTemplate:
        spec:
          template:
            spec:
              containers:
                - name: job
                  ports: [{containerPort: 80, hostPort: 8081, protocol: SCTP}]
"#;
    let cs = parse_kubernetes(text).unwrap();
    assert_eq!(cs[0].name, "CronJob/nightly/job");
    assert_eq!(cs[0].ports, vec![port("0.0.0.0", 8081, 80, "sctp")]);
    let bad = "apiVersion: v1\nkind: Pod\nmetadata: {name: p}\nspec:\n  containers:\n    - name: c\n      ports: [{hostPort: 80}]\n";
    assert!(parse_kubernetes(bad)
        .unwrap_err()
        .contains("no containerPort"));
}

// ----- IPv6 wildcard and scan rules ----------------------------------------------------------

#[test]
fn ipv6_any_is_a_wildcard() {
    assert!(is_wildcard("::"));
    assert!(is_wildcard("[::]"));
    assert!(is_wildcard("0.0.0.0"));
    assert!(!is_wildcard("::1"));
    let c = |name: &str, ip: &str| Container {
        name: name.into(),
        ports: vec![port(ip, 8080, 80, "tcp")],
    };
    assert_eq!(scan(&[c("a", "::"), c("b", "127.0.0.1")]).len(), 1);
    assert_eq!(scan(&[c("a", "::"), c("b", "0.0.0.0")]).len(), 1);
    assert_eq!(scan(&[c("a", "[::1]"), c("b", "::1")]).len(), 1);
    assert!(scan(&[c("a", "::1"), c("b", "127.0.0.1")]).is_empty());
}

#[test]
fn bindings_in_one_container_do_not_collide_and_pairs_are_reported_once() {
    let a = Container {
        name: "a".into(),
        ports: vec![
            port("0.0.0.0", 8080, 80, "tcp"),
            port("::", 8080, 80, "tcp"),
        ],
    };
    let b = Container {
        name: "b".into(),
        ports: vec![port("127.0.0.1", 8080, 80, "tcp")],
    };
    assert!(scan(std::slice::from_ref(&a)).is_empty());
    assert_eq!(
        scan(&[a, b]),
        vec![Finding::Collision {
            host_port: 8080,
            protocol: "tcp".into(),
            first: "a".into(),
            second: "b".into(),
        }]
    );
}

// ----- CLI ---------------------------------------------------------------------------------

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_port-collisions"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env_remove("API_PORT")
        .env_remove("HTTPS_PORT")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn cli_reports_match_the_committed_outputs() {
    for (args, golden) in [
        (
            vec![
                "examples/compose.yaml",
                "--env-file",
                "examples/compose.env",
            ],
            "expected-compose-report.txt",
        ),
        (
            vec!["examples/docker-inspect.json"],
            "expected-docker-report.txt",
        ),
        (
            vec!["examples/kubernetes.yaml"],
            "expected-kubernetes-report.txt",
        ),
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            example(golden),
            "{args:?}"
        );
    }
}

#[test]
fn cli_checks_several_files_together() {
    let out = run(&[
        "examples/docker-inspect.json",
        "examples/kubernetes.yaml",
        "--format",
        "auto",
    ]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("cache and cache-replica"));
    assert!(stdout.contains("node-exporter/exporter and Pod/debug/metrics"));
    assert!(stdout.ends_with("2 collisions, 1 warning\n"), "{stdout}");
}

#[test]
fn cli_errors_exit_two() {
    let out = run(&["examples/compose.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("API_PORT is not set"));
    let out = run(&["examples/containers.json", "--format", "xml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("unknown --format"));
}

// ----- regressions -------------------------------------------------------------------------

#[test]
fn compose_long_syntax_host_range_for_one_target_is_not_fixed() {
    let text = "services:\n  a:\n    ports:\n      - {target: 80, published: \"9000-9001\"}\n  b:\n    ports: [\"9001:80\"]\n";
    let cs = parse_compose(text, &vars(&[])).unwrap();
    assert!(cs[0].ports.is_empty());
    assert!(scan(&cs).is_empty());
}

#[test]
fn docker_inspect_requested_host_range_is_skipped_not_an_error() {
    let text = r#"[{"Name":"/x","NetworkSettings":{"Ports":{}},"HostConfig":{"PortBindings":{"80/tcp":[{"HostIp":"","HostPort":"8000-8010"}],"81/tcp":[{"HostIp":"","HostPort":"8020-8020"}]}}}]"#;
    let cs = parse_docker_inspect(text).unwrap();
    assert_eq!(cs[0].ports, vec![port("0.0.0.0", 8020, 81, "tcp")]);
}

#[test]
fn compose_merge_keys_are_applied() {
    let text = "x-common: &common\n  image: nginx\n  ports: [\"8080:80\"]\nservices:\n  a:\n    <<: *common\n  b:\n    <<: *common\n    ports: [\"9090:80\"]\n  c:\n    <<: [*common]\n";
    let cs = parse_compose(text, &vars(&[])).unwrap();
    assert_eq!(cs[0].ports, vec![port("0.0.0.0", 8080, 80, "tcp")]);
    // A key set on the service wins over the merged one.
    assert_eq!(cs[1].ports, vec![port("0.0.0.0", 9090, 80, "tcp")]);
    assert_eq!(cs[2].ports, vec![port("0.0.0.0", 8080, 80, "tcp")]);
    assert_eq!(scan(&cs).len(), 1);
}

#[test]
fn substitution_supports_required_alternative_and_nested_forms() {
    let v = vars(&[("P", "8081"), ("EMPTY", ""), ("Q", "9000")]);
    assert_eq!(substitute("${P:?set P}:80", &v).unwrap(), "8081:80");
    assert_eq!(substitute("${P?set P}", &v).unwrap(), "8081");
    assert_eq!(substitute("${EMPTY?x}", &v).unwrap(), "");
    assert_eq!(
        substitute("${MISSING:?set MISSING}", &v).unwrap_err(),
        "variable MISSING is not set: set MISSING"
    );
    assert_eq!(
        substitute("${EMPTY:?}", &v).unwrap_err(),
        "variable EMPTY is empty"
    );
    assert_eq!(substitute("${P:+7000}", &v).unwrap(), "7000");
    assert_eq!(substitute("${EMPTY:+7000}", &v).unwrap(), "");
    assert_eq!(substitute("${EMPTY+7000}", &v).unwrap(), "7000");
    assert_eq!(substitute("${MISSING+7000}", &v).unwrap(), "");
    assert_eq!(substitute("${MISSING:-${Q}}", &v).unwrap(), "9000");
    assert_eq!(substitute("${MISSING:-$Q}:80", &v).unwrap(), "9000:80");
    assert_eq!(substitute("${MISSING:-${ALSO:-81}}", &v).unwrap(), "81");
    // A default is only expanded when it is used.
    assert_eq!(substitute("${P:-${MISSING}}", &v).unwrap(), "8081");
    assert_eq!(substitute("${MISSING-a-b}", &v).unwrap(), "a-b");
    assert!(substitute("${P:x}", &v)
        .unwrap_err()
        .contains("unsupported substitution"));
    assert!(substitute("${P:é}", &v)
        .unwrap_err()
        .contains("unsupported substitution"));
    assert!(substitute("${MISSING:-${Q}", &v)
        .unwrap_err()
        .contains("unclosed"));
}

#[test]
fn broken_json_names_the_json_error() {
    let err = detect("[{\"name\": \"a\",}]").unwrap_err();
    assert!(err.starts_with("not valid JSON"), "{err}");
}

#[test]
fn the_environment_overrides_the_env_file_as_in_compose() {
    let dir =
        std::env::temp_dir().join(format!("port-collisions-precedence-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let compose = dir.join("compose.yaml");
    let env = dir.join("a.env");
    let later = dir.join("b.env");
    std::fs::write(
        &compose,
        "services:\n  a:\n    ports: [\"${P}:80\"]\n  b:\n    ports: [\"9090:80\"]\n",
    )
    .unwrap();
    std::fs::write(&env, "P=8080\n").unwrap();
    std::fs::write(&later, "P=9090\n").unwrap();
    let run_with = |env_value: Option<&str>, files: &[&std::path::Path]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_port-collisions"));
        cmd.arg(&compose).env_remove("P");
        if let Some(v) = env_value {
            cmd.env("P", v);
        }
        for f in files {
            cmd.arg("--env-file").arg(f);
        }
        cmd.output().unwrap().status.code()
    };
    // The env file alone: 8080, no collision.
    assert_eq!(run_with(None, &[&env]), Some(0));
    // The shell environment wins over the env file: 9090 collides with b.
    assert_eq!(run_with(Some("9090"), &[&env]), Some(1));
    // A later env file wins over an earlier one.
    assert_eq!(run_with(None, &[&env, &later]), Some(1));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_closed_stdout_does_not_panic() {
    use std::process::Stdio;
    // Enough collisions that the report is larger than a pipe buffer, so writing must hit the closed pipe.
    let containers: Vec<String> = (0..400)
        .map(|i| format!(r#"{{"name":"c{i}","ports":[{{"host_port":8080,"container_port":80}}]}}"#))
        .collect();
    let path =
        std::env::temp_dir().join(format!("port-collisions-pipe-{}.json", std::process::id()));
    std::fs::write(&path, format!("[{}]", containers.join(","))).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_port-collisions"))
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    std::fs::remove_file(&path).ok();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(out.status.code(), Some(1));
}
