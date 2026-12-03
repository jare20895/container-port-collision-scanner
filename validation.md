# Validation

Run from the project folder on Linux with cargo 1.95.0. The installed `port-collisions` binary was built with `cargo install --path . --root <scratch>`.

## Commands Run

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo run --quiet -- examples/containers.json     # saved to examples/expected-report.txt; exit 1
cargo install --path . --root <scratch>; <scratch>/bin/port-collisions examples/containers.json
```

## Output Produced

- `cargo test`: 8 tests in `tests/scan.rs` and 3 in `tests/cli.rs` pass. The scan tests cover wildcard collisions, distinct specific addresses not colliding, a wildcard colliding with a specific address, TCP and UDP on the same port not colliding, privileged-port reporting, parser refusal of port 0 and an unknown protocol, parser defaults, and the example's counts. The CLI tests cover the committed report and its exit code, a missing file exiting 2, and a clean file exiting 0.
- `cargo clippy --all-targets -- -D warnings`: clean.
- `cargo fmt --check`: clean after one `cargo fmt` pass, which only changed layout.
- The example report: three collisions on host port 8080 (`web`/`api`, `web`/`metrics`, `api`/`metrics`) and two privileged-port warnings (`web` 443, `dns` 53). Exit 1.
- The installed binary's output matched the golden report byte for byte.

## Why the output is correct

- `api` binds `127.0.0.1:8080` and `metrics` binds `0.0.0.0:8080`, so they overlap. `web` binds all addresses, so it overlaps both. All three pairs are reported.
- `api` publishes UDP 9000 and `metrics` publishes TCP 9000 with a different address, so no collision is reported for port 9000. The `metrics` binding on `10.0.0.5` also does not overlap any other TCP 9000 binding.
- `web` 443 and `dns` 53 are below 1024 and are warnings. `dns` 53 is UDP, and warnings do not depend on the protocol.

## Bugs found during validation

No defects were found in the scanner's behaviour. The summary count was first written as total findings minus collisions; it was changed to count warnings in their own variable for readability. The output did not change, and the golden report and tests confirm it.

## Update 2026-11-24: Docker, Compose, Kubernetes, and env-file readers; IPv6 wildcard

cargo 1.97.0. New module `src/formats.rs` (adds the `serde_yaml` dependency), new CLI options `--format` and `--env-file`, several input files per run, and `tests/formats.rs` (16 tests).

```
$ cargo test
tests/cli.rs 3 passed; tests/formats.rs 16 passed; tests/scan.rs 8 passed   (27 total, 0 failed)
$ cargo clippy --all-targets -- -D warnings
    Finished `dev` profile ... (no warnings)
$ cargo fmt --check && echo FMT-OK
FMT-OK
$ cargo run -q -- examples/containers.json | diff - examples/expected-report.txt && echo GOLDEN
GOLDEN
$ cargo run -q -- examples/compose.yaml --env-file examples/compose.env      # exit 1
error: tcp host port 8080 is published by both web and api
error: tcp host port 8080 is published by both web and admin-ui
error: tcp host port 8080 is published by both api and admin-ui
3 collisions, 0 warnings
$ cargo run -q -- examples/docker-inspect.json                                # exit 1
error: tcp host port 6379 is published by both cache and cache-replica
1 collision, 0 warnings
$ cargo run -q -- examples/kubernetes.yaml                                    # exit 1
warning: Pod/dns/coredns publishes privileged host port 53
error: tcp host port 9100 is published by both DaemonSet/node-exporter/exporter and Pod/debug/metrics
1 collision, 1 warning
```

Why these are right:

- Compose: `API_PORT=8080` comes from `compose.env`, so `api` (`127.0.0.1:8080`) and `admin-ui` (long syntax, `host_ip: "::"`) both overlap `web`'s `0.0.0.0:8080`, and `::` overlaps `127.0.0.1`. `HTTPS_PORT` comes from the env file (`8443`), so there is no privileged warning. `worker` publishes only a container port and is skipped. The UDP range 9000-9001 collides with nothing.
- docker inspect: `cache` binds 6379 on `0.0.0.0` and `::` (Docker's dual-stack pair); these do not collide with each other. `cache-replica` is stopped (empty live ports), so its requested `127.0.0.1:6379` binding is used and overlaps. `random-port` has no fixed host port.
- Kubernetes: the DaemonSet's `hostPort: 9100` overlaps the debug pod's `10.0.0.7:9100`. The DNS pod uses `hostNetwork: true`, so its UDP containerPort 53 is a node port (privileged warning). The `Service` is ignored, and a container port without `hostPort` is skipped.

Bugs found and fixed while adding real inputs:

- Two bindings inside one container (Docker binds both `0.0.0.0` and `::`) were reported as a collision of the container with itself, and a pair of containers was reported once per overlapping binding. `scan` now skips bindings within the same container and reports each container pair once per port/protocol. Privileged-port warnings are also reported once per container and port. The original JSON golden report is unchanged.
- `::` was not treated as a wildcard (issues.md). It now overlaps every address, and `[::1]` equals `::1`.

## Update 2026-12-03: pre-release bug fixes

cargo 1.97.0, rustc 1.97.0, clippy 0.1.97, Docker Compose v5.7.1 (client only; no Docker daemon). Built and tested in a scratch copy of the project. Each bug below was reproduced with the 2026-11-24 build before it was fixed, and each has a regression test.

| Bug | Before | After | Test |
| --- | --- | --- | --- |
| `0.0.0.0` was treated as overlapping a specific IPv6 address. Linux lets `0.0.0.0:8080` and `[::1]:8080` be bound together; only `::` takes both families. | `0.0.0.0` vs `::1` on 8080: 1 collision, exit 1 | 0 collisions, exit 0 | `tests/scan.rs` `ipv4_any_does_not_take_a_specific_ipv6_address` |
| IPv6 addresses were compared as text, so `::1` and `0:0:0:0:0:0:0:1` differed and `::0` was not a wildcard. | `::1`, `0:0:0:0:0:0:0:1`, `::0` on 8080: 0 collisions | 3 collisions | `tests/scan.rs` `ipv6_addresses_are_compared_by_value` |
| YAML merge keys (`<<: *common`) were not applied, so ports shared through an anchor were silently skipped. | two services merging `ports: ["8080:80"]`: 0 collisions, exit 0 | 1 collision, exit 1 | `compose_merge_keys_are_applied` |
| Env files overrode the shell environment; Compose does the reverse (checked with `docker compose config`). | `P=9090` in the environment, `P=8080` in the env file: 0 collisions (8080 used) | 9090 used: 1 collision | `the_environment_overrides_the_env_file_as_in_compose` |
| `${VAR:?message}` was refused even when `VAR` was set; `${VAR:+x}`, `${VAR?x}`, `${VAR+x}` and nested defaults (`${A:-${B}}`, `${A:-$B}`) were also misread. All are valid Compose (checked with `docker compose config`). | `variable WEB_PORT:?set WEB_PORT is not set`, exit 2 | substituted; unset gives `variable WEB_PORT is not set: set WEB_PORT`, exit 2 | `substitution_supports_required_alternative_and_nested_forms` |
| A host port range mapped to one container port (`9000-9001:80`, or long syntax `published: "9000-9001"`) was treated as binding every port in the range. Docker binds one free port from the range. | 1 collision against a service on 9001 | skipped, 0 collisions | `compose_short_syntax_variants`, `compose_long_syntax_host_range_for_one_target_is_not_fixed` |
| A requested host port range in `docker inspect` (`"HostPort": "8000-8010"`, a stopped `-p 8000-8010:80` container) stopped the run. | `host port "8000-8010" must be a number from 1 to 65535`, exit 2 | skipped | `docker_inspect_requested_host_range_is_skipped_not_an_error` |
| Writing to a closed pipe (`port-collisions big.json \| head -1`) panicked. | `failed printing to stdout: Broken pipe`, exit 101 | no message, exit 1 (the collision result) | `a_closed_stdout_does_not_panic` |
| `scan` kept reported pairs in a list, so many containers on one port took quadratic time per lookup. | the 400-container pipe test: 15.8 s | 0.5 s | (covered by the pipe test's run time) |
| Malformed JSON gave `cannot tell the input format`. | `[{"name": "a",}]`: cannot tell the input format | `not valid JSON: trailing comma at line 1 column 15` | `broken_json_names_the_json_error` |
| README stated Rust 1.75; the locked clap 4.6.7 needs 1.85. | | README and `rust-version = "1.85"` in Cargo.toml | |

```
$ cargo test
tests/cli.rs 3 passed; tests/formats.rs 23 passed; tests/scan.rs 10 passed   (36 total, 0 failed)
$ cargo clippy --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) (no warnings)
$ cargo fmt --check && echo FMT-OK
FMT-OK
```

All four example reports (`expected-report.txt`, `expected-compose-report.txt`, `expected-docker-report.txt`, `expected-kubernetes-report.txt`) are unchanged and still match byte for byte; none of the fixed cases occurs in the examples.

The merged-file workaround for Compose features the tool does not apply was checked with real Compose output: `docker compose -f examples/compose.yaml --env-file examples/compose.env config > merged.yaml` (Compose v5.7.1), then `port-collisions merged.yaml` reports the same three collisions on 8080 (services come out sorted by name, so the pairs read `admin-ui and api`, `admin-ui and web`, `api and web`), exit 1.

## Not Verified

- Output captured from a live Docker daemon or a live cluster (the `docker inspect` and Kubernetes inputs are hand-written in the documented formats; Compose output was checked with `docker compose config` only).
- Compose features beyond ports, merge keys, and variable substitution (profiles, `extends`, multiple `-f` merge semantics), except through `docker compose config` output.
- Hosts with `net.ipv6.bindv6only=1`.
- Behaviour on Windows and macOS.
