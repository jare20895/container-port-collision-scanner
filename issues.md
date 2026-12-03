# Issues

Open limits and known defects. Fixed issues are recorded in [validation.md](validation.md).

- [ ] Host processes that are not containers are not checked.
- [ ] Kubernetes workloads are assumed to share a node; node selectors, affinity, and replica placement are not considered.
- [ ] Compose `profiles`, `extends`, and multi-file merges are not applied. Running the tool on the output of `docker compose config` is a workaround.
- [ ] A Compose project's `.env` file is not read automatically; pass it with `--env-file`, or results can differ from what `docker compose up` would use.
- [ ] The report names containers, not files, so containers with the same name in different files are ambiguous (`published by both web and web`), and passing the same file twice reports every container against its copy.
- [ ] The JSON format accepts only lowercase `tcp` and `udp`; the Compose and Kubernetes readers accept any case and also `sctp`.
- [ ] `net.ipv6.bindv6only=1` hosts are not modelled: `::` is always treated as dual-stack.
- [ ] The locked `serde_yaml` is `0.9.34+deprecated`, the final release; it works but will receive no fixes.
