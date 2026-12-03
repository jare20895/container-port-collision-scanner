# container-port-collision-scanner

`port-collisions` reads containers and their published host ports — from its own JSON format, `docker inspect` output, Compose files, or Kubernetes manifests — and reports where two containers would fight over the same host port: a collision, when both bind the same port and protocol on overlapping addresses, and a warning when a container publishes a privileged port below 1024.

## Safe Public Boundary

Reads local files and prints a report. It opens no sockets, starts no container, and contacts nothing. The input describes ports and container names; keep it free of anything you would not share.

## Install

```bash
cargo install --path .        # installs the port-collisions binary
```

Requires Rust 1.85 or later, the minimum of the locked clap 4.6 (tested with cargo 1.97.0). Dependencies: clap, serde, serde_json, serde_yaml.

## Input

A JSON array. Each container has a `name` and a `ports` list. A port has `host_port` and `container_port`, plus optional `host_ip` (default `0.0.0.0`) and `protocol` (`tcp` or `udp`, default `tcp`).

```json
[
  {"name": "web", "ports": [{"host_port": 8080, "container_port": 80}]},
  {"name": "api", "ports": [{"host_ip": "127.0.0.1", "host_port": 8080, "container_port": 8000}]}
]
```

### Other inputs

The format is detected from the content, or set with `--format json|docker|compose|kubernetes`. Several files can be passed; their containers are checked together as if they shared one host.

| Input | What is read |
| --- | --- |
| `docker inspect a b c > inspect.json` | `NetworkSettings.Ports` (live bindings), or `HostConfig.PortBindings` for stopped containers. Bindings without a fixed host port are skipped, including a requested host port range (`-p 8000-8010:80`), from which Docker picks one free port at start. Names lose their leading `/`. |
| Compose file | `services.*.ports`, short syntax (`[IP:]HOST:CONTAINER[/proto]`, ranges, `[::1]:…`) and long syntax (`target`, `published`, `host_ip`, `protocol`). YAML merge keys (`<<: *anchor`) are applied. A host port range mapped to one container port (`8000-8010:80`) is skipped, because Docker picks one free port from it. Named by `container_name` or the service name. `$VAR`, `${VAR}`, `${VAR:-default}`, `${VAR-default}`, `${VAR:?message}`, `${VAR?message}`, `${VAR:+value}`, and `${VAR+value}` are substituted, and a default may itself contain a variable. Values come from `--env-file` files (a later file wins) and the environment, which wins over the env files as in Compose. An unset variable without a default is an error. |
| Kubernetes YAML | Pods, Deployments, DaemonSets, StatefulSets, ReplicaSets, Jobs, CronJobs, and `List`s. Only `hostPort` (with `hostIP`) and container ports on `hostNetwork: true` pods take node ports. Named `Kind/name/container`. |
| env file | `KEY=VALUE` lines, `#` comments, optional `export` and quotes; used only for Compose substitution. A `.env` file is not read unless passed with `--env-file`. |

```bash
port-collisions examples/compose.yaml --env-file examples/compose.env   # examples/expected-compose-report.txt
port-collisions examples/docker-inspect.json                             # examples/expected-docker-report.txt
port-collisions examples/kubernetes.yaml                                 # examples/expected-kubernetes-report.txt
port-collisions inspect.json k8s/*.yaml                                  # several files together
```

## Usage

```bash
port-collisions FILE... [--format auto|json|docker|compose|kubernetes] [--env-file FILE]...
```

Demo, from the project folder:

```bash
cargo run --quiet -- examples/containers.json     # examples/expected-report.txt
```

The example has three collisions on host port 8080 (the `127.0.0.1` and `0.0.0.0` bindings overlap) and two privileged-port warnings.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | No collisions. Warnings may still be printed. |
| 1 | At least one collision. |
| 2 | A file cannot be read or parsed, its format cannot be detected, a Compose variable is unset, a port is out of range or has an unknown protocol, or the report cannot be written. |

A reader that closes the pipe early (`port-collisions … | head`) does not change the exit code.

## Rules

- Two ports collide when the host port and protocol match and the host addresses overlap, following Linux bind rules: `::` (or an empty address) overlaps every address, because a `::` socket is dual-stack by default; `0.0.0.0` overlaps every IPv4 address and `::`, but not a specific IPv6 address such as `::1`; two different specific addresses do not overlap.
- Addresses are compared by value, so `::1`, `[::1]`, and `0:0:0:0:0:0:0:1` are the same, and an IPv4-mapped address such as `::ffff:127.0.0.1` is the IPv4 address. Text that is not an IP address is compared as text.
- Bindings within one container never collide with each other, and each pair of containers is reported once per port and protocol.
- TCP and UDP on the same number do not collide.
- A host port below 1024 is reported as a warning, not an error.

## Limits

- The JSON format accepts `tcp` and `udp`; the Compose and Kubernetes readers also accept `sctp`.
- Kubernetes workloads are assumed to be able to land on the same node; scheduling rules are not considered.
- Compose `profiles`, `extends`, and multi-file merges are not applied.
- Ports in use on the host by something that is not a listed container are not seen.
- The report names containers, not the file each came from, so same-named containers from different files read `published by both web and web`.
- A host whose `net.ipv6.bindv6only` is set (so `::` takes only IPv6) is not modelled; `::` is treated as dual-stack.

## Non-goals

- Starting or inspecting containers.
- Fixing a collision.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

See [validation.md](validation.md) for the executed evidence, [issues.md](issues.md) for known defects, and [backlog.md](backlog.md) for planned work.
