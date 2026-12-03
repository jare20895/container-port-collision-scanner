use container_port_collision_scanner::{overlaps, parse, scan, Container, Finding, Port};

fn port(host_ip: &str, host_port: u16, protocol: &str) -> Port {
    Port {
        host_ip: host_ip.to_string(),
        host_port,
        container_port: 80,
        protocol: protocol.to_string(),
    }
}

fn container(name: &str, ports: Vec<Port>) -> Container {
    Container {
        name: name.to_string(),
        ports,
    }
}

#[test]
fn the_same_host_port_on_two_wildcards_collides() {
    let found = scan(&[
        container("a", vec![port("0.0.0.0", 8080, "tcp")]),
        container("b", vec![port("0.0.0.0", 8080, "tcp")]),
    ]);
    assert_eq!(
        found,
        vec![Finding::Collision {
            host_port: 8080,
            protocol: "tcp".into(),
            first: "a".into(),
            second: "b".into()
        }]
    );
}

#[test]
fn different_specific_addresses_do_not_collide() {
    let found = scan(&[
        container("a", vec![port("10.0.0.1", 8080, "tcp")]),
        container("b", vec![port("10.0.0.2", 8080, "tcp")]),
    ]);
    assert!(found.is_empty());
}

#[test]
fn a_wildcard_collides_with_a_specific_address() {
    let found = scan(&[
        container("a", vec![port("127.0.0.1", 8080, "tcp")]),
        container("b", vec![port("0.0.0.0", 8080, "tcp")]),
    ]);
    assert_eq!(found.len(), 1);
}

#[test]
fn tcp_and_udp_on_the_same_port_do_not_collide() {
    let found = scan(&[
        container("a", vec![port("0.0.0.0", 53, "udp")]),
        container("b", vec![port("0.0.0.0", 53, "tcp")]),
    ]);
    assert!(found
        .iter()
        .all(|f| matches!(f, Finding::Privileged { .. })));
    assert_eq!(found.len(), 2);
}

#[test]
fn ports_below_1024_are_reported_as_privileged() {
    let found = scan(&[container(
        "web",
        vec![port("0.0.0.0", 443, "tcp"), port("0.0.0.0", 8443, "tcp")],
    )]);
    assert_eq!(
        found,
        vec![Finding::Privileged {
            container: "web".into(),
            host_port: 443
        }]
    );
}

#[test]
fn the_parser_refuses_a_zero_port_and_an_unknown_protocol() {
    assert!(
        parse(r#"[{"name":"a","ports":[{"host_port":0,"container_port":80}]}]"#)
            .unwrap_err()
            .contains("1 to 65535")
    );
    assert!(parse(
        r#"[{"name":"a","ports":[{"host_port":80,"container_port":80,"protocol":"sctp"}]}]"#
    )
    .unwrap_err()
    .contains("must be tcp or udp"));
}

#[test]
fn the_parser_defaults_to_wildcard_and_tcp() {
    let containers =
        parse(r#"[{"name":"a","ports":[{"host_port":8080,"container_port":80}]}]"#).unwrap();
    assert_eq!(containers[0].ports[0].host_ip, "0.0.0.0");
    assert_eq!(containers[0].ports[0].protocol, "tcp");
}

#[test]
fn the_example_scan_matches_the_committed_findings() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/containers.json"
    ))
    .unwrap();
    let found = scan(&parse(&text).unwrap());
    assert_eq!(
        found
            .iter()
            .filter(|f| matches!(f, Finding::Collision { .. }))
            .count(),
        3
    );
    assert_eq!(
        found
            .iter()
            .filter(|f| matches!(f, Finding::Privileged { .. }))
            .count(),
        2
    );
}

#[test]
fn ipv4_any_does_not_take_a_specific_ipv6_address() {
    // Linux lets 0.0.0.0:8080 and [::1]:8080 be bound at the same time; only `::` takes both families.
    assert!(!overlaps("0.0.0.0", "::1"));
    assert!(!overlaps("0.0.0.0", "[fe80::1]"));
    assert!(overlaps("0.0.0.0", "::"));
    assert!(overlaps("::", "::1"));
    assert!(overlaps("::", "127.0.0.1"));
    assert!(!overlaps("127.0.0.1", "::1"));
    let found = scan(&[
        container("a", vec![port("0.0.0.0", 8080, "tcp")]),
        container("b", vec![port("::1", 8080, "tcp")]),
    ]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn ipv6_addresses_are_compared_by_value() {
    assert!(overlaps("::1", "0:0:0:0:0:0:0:1"));
    assert!(overlaps("[2001:DB8::1]", "2001:db8:0::1"));
    assert!(!overlaps("2001:db8::1", "2001:db8::2"));
    // `::0` is the IPv6 wildcard spelled differently.
    assert!(overlaps("::0", "10.0.0.1"));
    // An IPv4-mapped address is the IPv4 address.
    assert!(overlaps("::ffff:127.0.0.1", "127.0.0.1"));
    assert!(overlaps("::ffff:127.0.0.1", "0.0.0.0"));
    // Text that is not an address is compared as text.
    assert!(overlaps("localhost", "localhost"));
    assert!(!overlaps("localhost", "127.0.0.1"));
}
