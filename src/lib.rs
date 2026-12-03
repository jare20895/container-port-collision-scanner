//! Find host port collisions between containers that publish ports on the same host.
//!
//! Input is a JSON array of containers, each with a name and a list of published ports. Two ports collide when they
//! use the same host port and protocol and their host addresses overlap: `::` overlaps every address, and
//! `0.0.0.0` overlaps every IPv4 address and `::`. [`formats`] reads `docker inspect`, Compose, Kubernetes, and
//! env files into the same shape.

pub mod formats;

use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const PRIVILEGED_BELOW: u16 = 1024;

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
pub struct Port {
    #[serde(default = "wildcard")]
    pub host_ip: String,
    pub host_port: u16,
    pub container_port: u16,
    #[serde(default = "tcp")]
    pub protocol: String,
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    #[serde(default)]
    pub ports: Vec<Port>,
}

fn wildcard() -> String {
    "0.0.0.0".to_string()
}

fn tcp() -> String {
    "tcp".to_string()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Finding {
    Collision {
        host_port: u16,
        protocol: String,
        first: String,
        second: String,
    },
    Privileged {
        container: String,
        host_port: u16,
    },
}

/// Parse the JSON document. Errors name the problem; ports must be 1 to 65535 and the protocol tcp or udp.
pub fn parse(json: &str) -> Result<Vec<Container>, String> {
    let containers: Vec<Container> =
        serde_json::from_str(json).map_err(|e| format!("not a container list: {e}"))?;
    for c in &containers {
        for p in &c.ports {
            if p.host_port == 0 || p.container_port == 0 {
                return Err(format!("{}: ports must be 1 to 65535", c.name));
            }
            if p.protocol != "tcp" && p.protocol != "udp" {
                return Err(format!(
                    "{}: protocol {:?} must be tcp or udp",
                    c.name, p.protocol
                ));
            }
        }
    }
    Ok(containers)
}

/// Strip IPv6 brackets so `[::1]` and `::1` compare equal.
fn normalize_ip(ip: &str) -> &str {
    let ip = ip.trim();
    ip.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(ip)
}

/// A host address, classified the way the Linux kernel decides whether two binds on one port conflict.
#[derive(Debug, PartialEq, Eq)]
enum HostAddr {
    /// `::` or an empty address: every IPv4 and IPv6 address (a `::` socket is dual-stack by default on Linux).
    Any,
    /// `0.0.0.0`: every IPv4 address, and nothing on IPv6 except `::`.
    AnyV4,
    V4(Ipv4Addr),
    V6(Ipv6Addr),
    /// Text that is not an IP address; compared as text.
    Other(String),
}

fn classify(ip: &str) -> HostAddr {
    let text = normalize_ip(ip);
    if text.is_empty() {
        return HostAddr::Any;
    }
    match text.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) if a.is_unspecified() => HostAddr::AnyV4,
        Ok(IpAddr::V4(a)) => HostAddr::V4(a),
        Ok(IpAddr::V6(a)) if a.is_unspecified() => HostAddr::Any,
        // An IPv4-mapped address such as `::ffff:127.0.0.1` is the IPv4 address on a dual-stack socket.
        Ok(IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) if v4.is_unspecified() => HostAddr::AnyV4,
            Some(v4) => HostAddr::V4(v4),
            None => HostAddr::V6(a),
        },
        Err(_) => HostAddr::Other(text.to_string()),
    }
}

/// `0.0.0.0` binds every IPv4 address and `::` binds every address. On Linux a `::` socket is dual-stack by
/// default, so it also takes the IPv4 port; `0.0.0.0` does not take a specific IPv6 address such as `::1`.
pub fn is_wildcard(ip: &str) -> bool {
    matches!(classify(ip), HostAddr::Any | HostAddr::AnyV4)
}

/// Whether two binds of the same port and protocol would conflict. IP addresses are compared by value, so
/// `::1` and `0:0:0:0:0:0:0:1` are the same address.
pub fn overlaps(a: &str, b: &str) -> bool {
    use HostAddr::*;
    match (classify(a), classify(b)) {
        (Any, _) | (_, Any) => true,
        (AnyV4, AnyV4 | V4(_) | Other(_)) | (V4(_) | Other(_), AnyV4) => true,
        (V4(x), V4(y)) => x == y,
        (V6(x), V6(y)) => x == y,
        (Other(x), Other(y)) => x == y,
        _ => false,
    }
}

/// All collisions and privileged host ports, in a stable order.
///
/// Bindings inside one container never collide with each other (Docker binds `0.0.0.0` and `::` for the same
/// port on dual-stack hosts), and each pair of containers is reported at most once per port and protocol.
pub fn scan(containers: &[Container]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut by_port: BTreeMap<(u16, String), Vec<(usize, String)>> = BTreeMap::new();
    for (index, c) in containers.iter().enumerate() {
        let mut privileged_seen = Vec::new();
        for p in &c.ports {
            if p.host_port < PRIVILEGED_BELOW && !privileged_seen.contains(&p.host_port) {
                privileged_seen.push(p.host_port);
                findings.push(Finding::Privileged {
                    container: c.name.clone(),
                    host_port: p.host_port,
                });
            }
            by_port
                .entry((p.host_port, p.protocol.clone()))
                .or_default()
                .push((index, p.host_ip.clone()));
        }
    }
    for ((host_port, protocol), users) in &by_port {
        let mut reported: HashSet<(usize, usize)> = HashSet::new();
        for i in 0..users.len() {
            for j in (i + 1)..users.len() {
                let (a, ip_a) = &users[i];
                let (b, ip_b) = &users[j];
                if a == b || reported.contains(&(*a, *b)) || !overlaps(ip_a, ip_b) {
                    continue;
                }
                reported.insert((*a, *b));
                findings.push(Finding::Collision {
                    host_port: *host_port,
                    protocol: protocol.clone(),
                    first: containers[*a].name.clone(),
                    second: containers[*b].name.clone(),
                });
            }
        }
    }
    findings
}
