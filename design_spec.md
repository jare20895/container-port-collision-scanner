# Design Spec: container-port-collision-scanner

## Goal
Build a Rust or Python CLI that scans Docker, Compose, Kubernetes, and env files for likely local port conflicts.

## V1 Scope
- Parse declared ports
- Detect duplicate bindings
- Output readable conflict report

## Non-Goals
- No runtime orchestration
- No cluster inventory
