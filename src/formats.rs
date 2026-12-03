//! Readers for real-world inputs: `docker inspect` JSON, Compose files, Kubernetes manifests, and env files.
//!
//! Each reader turns its input into the same [`Container`] list the JSON reader produces, so the scan rules are
//! shared. Readers never contact Docker or a cluster; they only read text.

use crate::{Container, Port};
use serde_json::Value as Json;
use serde_yaml::Value as Yaml;
use std::collections::BTreeMap;

/// Input formats the CLI accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The tool's own JSON container list.
    Json,
    /// The JSON array printed by `docker inspect <container>...`.
    DockerInspect,
    /// A Compose file (`compose.yaml`, `docker-compose.yml`).
    Compose,
    /// One or more Kubernetes manifests (multi-document YAML).
    Kubernetes,
}

impl Format {
    pub fn from_name(name: &str) -> Option<Format> {
        match name {
            "json" => Some(Format::Json),
            "docker" | "docker-inspect" => Some(Format::DockerInspect),
            "compose" => Some(Format::Compose),
            "kubernetes" | "k8s" => Some(Format::Kubernetes),
            _ => None,
        }
    }
}

/// Guess the format from the text. JSON arrays whose first element has `NetworkSettings` or `HostConfig` are
/// `docker inspect` output; other JSON is the tool's own format. YAML with a top-level `services` map is Compose;
/// YAML with `apiVersion` and `kind` is Kubernetes.
pub fn detect(text: &str) -> Result<Format, String> {
    let trimmed = text.trim_start();
    let mut json_error = None;
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        match serde_json::from_str::<Json>(text) {
            Ok(Json::Array(items)) => {
                if let Some(first) = items.first() {
                    if first.get("NetworkSettings").is_some() || first.get("HostConfig").is_some() {
                        return Ok(Format::DockerInspect);
                    }
                }
                return Ok(Format::Json);
            }
            Ok(_) => {}
            Err(e) => json_error = Some(e),
        }
    }
    let docs = match yaml_documents(text) {
        Ok(docs) => docs,
        Err(_) if json_error.is_some() => Vec::new(),
        Err(e) => return Err(e),
    };
    for doc in &docs {
        if doc.get("services").map(Yaml::is_mapping).unwrap_or(false) {
            return Ok(Format::Compose);
        }
        if doc.get("apiVersion").is_some() && doc.get("kind").is_some() {
            return Ok(Format::Kubernetes);
        }
    }
    // Text that starts like JSON but is not valid JSON: name the JSON error rather than "cannot tell the format".
    if let Some(e) = json_error {
        return Err(format!("not valid JSON: {e}"));
    }
    Err("cannot tell the input format; pass --format json|docker|compose|kubernetes".to_string())
}

fn yaml_documents(text: &str) -> Result<Vec<Yaml>, String> {
    use serde::Deserialize;
    let mut docs = Vec::new();
    for de in serde_yaml::Deserializer::from_str(text) {
        let mut doc = Yaml::deserialize(de).map_err(|e| format!("not valid YAML: {e}"))?;
        // Compose files often share settings through `<<: *anchor` merge keys; apply them so merged `ports`
        // are seen instead of silently skipped.
        doc.apply_merge()
            .map_err(|e| format!("not valid YAML: merge key: {e}"))?;
        if !doc.is_null() {
            docs.push(doc);
        }
    }
    Ok(docs)
}

fn port_number(raw: &str, what: &str, owner: &str) -> Result<u16, String> {
    match raw.trim().parse::<u32>() {
        Ok(n) if (1..=65535).contains(&n) => Ok(n as u16),
        _ => Err(format!(
            "{owner}: {what} {raw:?} must be a number from 1 to 65535"
        )),
    }
}

fn protocol_name(raw: &str, owner: &str) -> Result<String, String> {
    let p = raw.trim().to_ascii_lowercase();
    match p.as_str() {
        "tcp" | "udp" | "sctp" => Ok(p),
        _ => Err(format!(
            "{owner}: protocol {raw:?} must be tcp, udp, or sctp"
        )),
    }
}

/// An empty host address means every address.
fn host_ip_or_wildcard(raw: &str) -> String {
    let ip = raw.trim();
    if ip.is_empty() {
        "0.0.0.0".to_string()
    } else {
        ip.to_string()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// docker inspect

/// Read `docker inspect` output. Uses `NetworkSettings.Ports` (live bindings) and falls back to
/// `HostConfig.PortBindings` (requested bindings) for stopped containers. Unpublished ports, and requested
/// host port ranges (Docker picks one free port from the range when the container starts), are skipped.
pub fn parse_docker_inspect(text: &str) -> Result<Vec<Container>, String> {
    let items: Vec<Json> =
        serde_json::from_str(text).map_err(|e| format!("not docker inspect output: {e}"))?;
    let mut containers = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let name = item
            .get("Name")
            .and_then(Json::as_str)
            .map(|n| n.trim_start_matches('/').to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("container {index}"));
        let live = item
            .pointer("/NetworkSettings/Ports")
            .filter(|v| has_bindings(v));
        let bindings = live.or_else(|| item.pointer("/HostConfig/PortBindings"));
        let mut ports = Vec::new();
        if let Some(Json::Object(map)) = bindings {
            for (key, list) in map {
                let (cport, proto) = key.split_once('/').unwrap_or((key.as_str(), "tcp"));
                let container_port = port_number(cport, "container port", &name)?;
                let protocol = protocol_name(proto, &name)?;
                let Some(list) = list.as_array() else {
                    continue;
                };
                for binding in list {
                    let host_port = binding.get("HostPort").and_then(Json::as_str).unwrap_or("");
                    if host_port.is_empty() {
                        continue; // Docker picks a random port; nothing fixed to collide on.
                    }
                    let host_ports = port_range(host_port, "host port", &name)?;
                    let [host_port] = host_ports[..] else {
                        // A requested range (`-p 8000-8010:80`): Docker picks one free port from it.
                        continue;
                    };
                    let host_ip = binding.get("HostIp").and_then(Json::as_str).unwrap_or("");
                    let port = Port {
                        host_ip: host_ip_or_wildcard(host_ip),
                        host_port,
                        container_port,
                        protocol: protocol.clone(),
                    };
                    if !ports.contains(&port) {
                        ports.push(port);
                    }
                }
            }
        }
        containers.push(Container { name, ports });
    }
    Ok(containers)
}

fn has_bindings(v: &Json) -> bool {
    v.as_object()
        .map(|m| {
            m.values()
                .any(|b| b.as_array().map(|a| !a.is_empty()).unwrap_or(false))
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------------------------
// env files and variable substitution

/// Read a Compose-style `.env` file: `KEY=VALUE` lines, `#` comments, optional `export `, optional quotes.
pub fn parse_env_file(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut vars = BTreeMap::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("env file line {}: expected KEY=VALUE", lineno + 1));
        };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!(
                "env file line {}: invalid variable name {key:?}",
                lineno + 1
            ));
        }
        let mut value = value.trim().to_string();
        let quoted = value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')));
        if quoted {
            value = value[1..value.len() - 1].to_string();
        } else if let Some(pos) = value.find(" #") {
            value.truncate(pos);
            value = value.trim_end().to_string();
        }
        vars.insert(key.to_string(), value);
    }
    Ok(vars)
}

/// Substitute variables the way Compose does: `$VAR`, `${VAR}`, `${VAR:-default}`, `${VAR-default}`,
/// `${VAR:?message}`, `${VAR?message}`, `${VAR:+replacement}`, and `${VAR+replacement}`; `$$` is a literal `$`.
/// Defaults and replacements may themselves contain variables (`${A:-${B}}`). An unset variable without a
/// default is an error, so a port never silently becomes empty.
pub fn substitute(text: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '$' {
            out.push('$');
            i += 2;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '{' {
            // Find the matching `}`, allowing nested `${...}` inside a default.
            let mut depth = 0;
            let mut end = None;
            for (j, &c) in chars.iter().enumerate().skip(i + 2) {
                match c {
                    '{' => depth += 1,
                    '}' if depth == 0 => {
                        end = Some(j);
                        break;
                    }
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            let Some(end) = end else {
                return Err(format!("unclosed ${{ in {text:?}"));
            };
            let inner: String = chars[i + 2..end].iter().collect();
            out.push_str(&expand_braced(&inner, vars)?);
            i = end + 1;
            continue;
        }
        let name: String = chars[i + 1..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
            .collect();
        if name.is_empty() {
            out.push('$');
            i += 1;
            continue;
        }
        match vars.get(&name) {
            Some(v) => out.push_str(v),
            None => return Err(format!("variable {name} is not set")),
        }
        i += 1 + name.chars().count();
    }
    Ok(out)
}

/// Expand the inside of one `${...}`.
fn expand_braced(inner: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    let name_len = inner
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(inner.len());
    let (name, rest) = inner.split_at(name_len);
    if name.is_empty() {
        return Err(format!("unsupported substitution ${{{inner}}}"));
    }
    let value = vars.get(name);
    let set_and_non_empty = value.map(|v| !v.is_empty()).unwrap_or(false);
    let required = |message: &str, empty: bool| {
        let state = if empty { "empty" } else { "not set" };
        if message.is_empty() {
            Err(format!("variable {name} is {state}"))
        } else {
            Err(format!("variable {name} is {state}: {message}"))
        }
    };
    if rest.is_empty() {
        return value
            .cloned()
            .ok_or_else(|| format!("variable {name} is not set"));
    }
    let Some((op, word)) = [":-", ":?", ":+", "-", "?", "+"]
        .iter()
        .find_map(|op| rest.strip_prefix(op).map(|word| (*op, word)))
    else {
        return Err(format!("unsupported substitution ${{{inner}}}"));
    };
    match op {
        ":-" if set_and_non_empty => Ok(value.unwrap().clone()),
        ":-" => substitute(word, vars),
        "-" => match value {
            Some(v) => Ok(v.clone()),
            None => substitute(word, vars),
        },
        ":?" if set_and_non_empty => Ok(value.unwrap().clone()),
        ":?" => required(word, value.is_some()),
        "?" => match value {
            Some(v) => Ok(v.clone()),
            None => required(word, false),
        },
        ":+" if set_and_non_empty => substitute(word, vars),
        "+" if value.is_some() => substitute(word, vars),
        ":+" | "+" => Ok(String::new()),
        _ => Err(format!("unsupported substitution ${{{inner}}}")),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Compose

fn yaml_scalar(v: &Yaml) -> Option<String> {
    match v {
        Yaml::String(s) => Some(s.clone()),
        Yaml::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn port_range(raw: &str, what: &str, owner: &str) -> Result<Vec<u16>, String> {
    match raw.split_once('-') {
        Some((a, b)) => {
            let (a, b) = (port_number(a, what, owner)?, port_number(b, what, owner)?);
            if a > b {
                return Err(format!("{owner}: {what} range {raw:?} is reversed"));
            }
            Ok((a..=b).collect())
        }
        None => Ok(vec![port_number(raw, what, owner)?]),
    }
}

/// Parse one Compose short-syntax port: `[HOST_IP:][HOST_PORT:]CONTAINER_PORT[/PROTO]`, with ranges and
/// bracketed IPv6 host addresses. Returns no ports when nothing is published on a fixed host port: a container
/// port alone, an empty host port, or a host port range mapped to one container port (Docker picks one free
/// port from the range).
pub fn parse_compose_short_port(spec: &str, owner: &str) -> Result<Vec<Port>, String> {
    let (body, proto) = match spec.rsplit_once('/') {
        Some((b, p)) => (b, protocol_name(p, owner)?),
        None => (spec, "tcp".to_string()),
    };
    let (host_ip, rest) = if let Some(stripped) = body.strip_prefix('[') {
        let Some((ip, rest)) = stripped.split_once("]:") else {
            return Err(format!("{owner}: cannot read port {spec:?}"));
        };
        (ip.to_string(), rest.to_string())
    } else {
        let parts: Vec<&str> = body.split(':').collect();
        match parts.len() {
            1 | 2 => (String::new(), body.to_string()),
            3 => (parts[0].to_string(), format!("{}:{}", parts[1], parts[2])),
            _ => return Err(format!("{owner}: cannot read port {spec:?}")),
        }
    };
    let Some((host, container)) = rest.split_once(':') else {
        return Ok(Vec::new()); // container port only: Docker picks a random host port.
    };
    if host.is_empty() {
        return Ok(Vec::new());
    }
    let hosts = port_range(host, "host port", owner)?;
    let containers = port_range(container, "container port", owner)?;
    if containers.len() != 1 && containers.len() != hosts.len() {
        return Err(format!(
            "{owner}: port {spec:?} maps ranges of different lengths"
        ));
    }
    if containers.len() == 1 && hosts.len() > 1 {
        return Ok(Vec::new()); // `8000-8010:80`: Docker picks one free host port from the range.
    }
    Ok(hosts
        .iter()
        .enumerate()
        .map(|(i, &host_port)| Port {
            host_ip: host_ip_or_wildcard(&host_ip),
            host_port,
            container_port: if containers.len() == 1 {
                containers[0]
            } else {
                containers[i]
            },
            protocol: proto.clone(),
        })
        .collect())
}

/// Read a Compose file. `vars` supplies `${VAR}` values (from an env file and/or the environment).
/// Each service becomes one container named after the service (or its `container_name`).
pub fn parse_compose(
    text: &str,
    vars: &BTreeMap<String, String>,
) -> Result<Vec<Container>, String> {
    let docs = yaml_documents(text)?;
    let doc = docs.first().ok_or("the Compose file is empty")?;
    let services = doc
        .get("services")
        .and_then(Yaml::as_mapping)
        .ok_or("the Compose file has no services map")?;
    let mut containers = Vec::new();
    for (key, service) in services {
        let service_name = yaml_scalar(key).ok_or("a service name is not text")?;
        let name = service
            .get("container_name")
            .and_then(yaml_scalar)
            .map(|n| substitute(&n, vars))
            .transpose()?
            .unwrap_or(service_name);
        let mut ports = Vec::new();
        if let Some(list) = service.get("ports") {
            let list = list
                .as_sequence()
                .ok_or_else(|| format!("{name}: ports must be a list"))?;
            for entry in list {
                let found = if let Some(spec) = yaml_scalar(entry) {
                    parse_compose_short_port(&substitute(&spec, vars)?, &name)?
                } else if entry.is_mapping() {
                    compose_long_port(entry, vars, &name)?
                } else {
                    return Err(format!("{name}: cannot read a ports entry"));
                };
                for p in found {
                    if !ports.contains(&p) {
                        ports.push(p);
                    }
                }
            }
        }
        containers.push(Container { name, ports });
    }
    Ok(containers)
}

fn compose_long_port(
    entry: &Yaml,
    vars: &BTreeMap<String, String>,
    owner: &str,
) -> Result<Vec<Port>, String> {
    let field = |k: &str| -> Result<Option<String>, String> {
        entry
            .get(k)
            .and_then(yaml_scalar)
            .map(|v| substitute(&v, vars))
            .transpose()
    };
    let target =
        field("target")?.ok_or_else(|| format!("{owner}: a long-syntax port has no target"))?;
    let container_port = port_number(&target, "container port", owner)?;
    let Some(published) = field("published")? else {
        return Ok(Vec::new());
    };
    let protocol = protocol_name(&field("protocol")?.unwrap_or_else(|| "tcp".into()), owner)?;
    let host_ip = host_ip_or_wildcard(&field("host_ip")?.unwrap_or_default());
    let hosts = port_range(&published, "host port", owner)?;
    if hosts.len() > 1 {
        return Ok(Vec::new()); // a range for one target: Docker picks one free host port from it.
    }
    Ok(hosts
        .into_iter()
        .map(|host_port| Port {
            host_ip: host_ip.clone(),
            host_port,
            container_port,
            protocol: protocol.clone(),
        })
        .collect())
}

// ---------------------------------------------------------------------------------------------------------------
// Kubernetes

/// Read Kubernetes manifests (one or many YAML documents, or a `List`). Only `hostPort` bindings, and container
/// ports on pods with `hostNetwork: true`, occupy node ports, so only those are reported. Containers are named
/// `Kind/name/container`. Two workloads only really collide if they land on the same node; this reader assumes
/// they can.
pub fn parse_kubernetes(text: &str) -> Result<Vec<Container>, String> {
    let mut containers = Vec::new();
    for doc in yaml_documents(text)? {
        collect_k8s(&doc, &mut containers)?;
    }
    Ok(containers)
}

fn collect_k8s(doc: &Yaml, out: &mut Vec<Container>) -> Result<(), String> {
    let kind = doc.get("kind").and_then(Yaml::as_str).unwrap_or("");
    if kind == "List" {
        if let Some(items) = doc.get("items").and_then(Yaml::as_sequence) {
            for item in items {
                collect_k8s(item, out)?;
            }
        }
        return Ok(());
    }
    let pod_spec = match kind {
        "Pod" => doc.get("spec"),
        "CronJob" => doc
            .get("spec")
            .and_then(|s| s.get("jobTemplate"))
            .and_then(|j| j.get("spec"))
            .and_then(|s| s.get("template"))
            .and_then(|t| t.get("spec")),
        "Deployment"
        | "DaemonSet"
        | "StatefulSet"
        | "ReplicaSet"
        | "Job"
        | "ReplicationController" => doc
            .get("spec")
            .and_then(|s| s.get("template"))
            .and_then(|t| t.get("spec")),
        _ => None,
    };
    let Some(pod_spec) = pod_spec else {
        return Ok(());
    };
    let workload = doc
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Yaml::as_str)
        .unwrap_or("unnamed");
    let host_network = pod_spec
        .get("hostNetwork")
        .and_then(Yaml::as_bool)
        .unwrap_or(false);
    for list_name in ["initContainers", "containers"] {
        let Some(list) = pod_spec.get(list_name).and_then(Yaml::as_sequence) else {
            continue;
        };
        for c in list {
            let cname = c.get("name").and_then(Yaml::as_str).unwrap_or("container");
            let name = format!("{kind}/{workload}/{cname}");
            let mut ports = Vec::new();
            for p in c
                .get("ports")
                .and_then(Yaml::as_sequence)
                .into_iter()
                .flatten()
            {
                let container_port = p
                    .get("containerPort")
                    .and_then(yaml_scalar)
                    .ok_or_else(|| format!("{name}: a port has no containerPort"))?;
                let container_port = port_number(&container_port, "containerPort", &name)?;
                let host_port = match p.get("hostPort").and_then(yaml_scalar) {
                    Some(h) => port_number(&h, "hostPort", &name)?,
                    None if host_network => container_port,
                    None => continue,
                };
                let protocol = protocol_name(
                    p.get("protocol").and_then(Yaml::as_str).unwrap_or("TCP"),
                    &name,
                )?;
                let host_ip =
                    host_ip_or_wildcard(p.get("hostIP").and_then(Yaml::as_str).unwrap_or(""));
                ports.push(Port {
                    host_ip,
                    host_port,
                    container_port,
                    protocol,
                });
            }
            out.push(Container { name, ports });
        }
    }
    Ok(())
}
