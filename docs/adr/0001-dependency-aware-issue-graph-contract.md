# Dependency-Aware Issue Graph Contract

Dependency-aware scheduling uses the persisted GitHub issue body as the Phase 2e v1 source of truth: graph-producing issues declare upstream edges with a strict `## Blocked by` section, reverse `Unblocks` edges are derived by the resolver, and GitHub native issue-dependency metadata is not authoritative. The master reconciles `afk-slice`, `ready-for-agent`, `dependency-blocked`, and `dependency-attention` labels from the parsed body plus issue closure state, caching results only for audit and dispatch efficiency.

This keeps the visible coordination surface in GitHub issues while avoiding a second DAG executor and avoiding hidden dependency state in provider-specific metadata. The cost is that issue-body format is now a compatibility contract: malformed blocks, cycles, unreadable refs, ambiguous duplicates, and blockers closed as not planned must fail closed to operator attention.
