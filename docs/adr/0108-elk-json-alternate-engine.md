# ADR 0108: Alternate ELK JSON Engine Behind a Non-Default Feature

- Status: accepted for the main development line on 2026-11-13
- Relates to: [ADR 0089](0089-mermaid-12-default-elk-products.md), [ADR 0085](0085-explicit-elk-feature-closure.md), [ADR 0107](0107-mermaid-13-alignment-and-shoal-default.md)
- Does not change: the default ELK engine, artifact profiles, renderer wiring, or the per-phase `WorkControl` contract of the source port

## Context

`merman-layout-elk` drives `merman-elk-layered`, a Rust translation of Eclipse ELK source that the
crate declares as `EPL-2.0`. A GPL-3.0 or AGPL-3.0 application cannot distribute a binary that
links an EPL-2.0-only work, so the fork needed an EPL-free way to reach ELK layout.

`elk-layout` is a pure-Rust port of Eclipse ELK. Its crates declare
`EPL-2.0 OR GPL-3.0-or-later`, so a GPL-family consumer can take the GPL arm of that port and
combine the result under GPL-3.0 section 13. It exposes the ELK JSON layout API that `elkjs`
reads, on the Java ELK 0.12.0 line that the Mermaid 12.4.1 baseline compares through the
elkjs 0.12.1 oracle.

Enabling the feature also brings the port's transitive closure: `org-eclipse-elk-graph-json`
reaches `json5` 0.4 with its `pest` parser, `stacker`/`psm` build edges, and `object` 0.39.

Replacing the source port outright would discard behavior that upstream added since `0.10.0`:
per-phase work charging and phase diagnostics, iterative hierarchy handling without a depth cap,
self-loop and compound port handling, provider presets, Mermaid 12.4 arrowhead spreading, and the
stack-safety and quadratic-trap hardening. It would also change the documented
`max_layout_work_units` contract, because a single `elk_layout` call cannot be interrupted from
inside.

## Decision

Add the JSON port as an alternate engine behind the non-default `elk-json` feature of
`merman-layout-elk`.

- `layout_json`, `layout_json_with_work_control`,
  `layout_json_with_operation_seed`, and
  `layout_json_with_operation_seed_and_work_control` mirror the default entry points. The
  operation-seed variants take the operation's `NonZeroU64` seed directly, so `ElkOperationSeed`
  and its source-port token keep their existing shape. `graph_to_json` and
  `json_to_layout_result` expose the ELK JSON document for diagnostics.
- The crate's default ELK engine stays `merman-elk-layered`, and no diagram renderer links
  the alternate engine. Artifact profiles continue to select only `layout-elk`, so no
  published artifact gains the new dependency closure by default.
- The workspace keeps its EPL-2.0 selection for the source port and admits the new registry
  crates through `deny.toml` exceptions. The dual license is recorded per crate; the GPL arm is
  a downstream distribution choice, not a workspace selection.
- The JSON engine validates the graph before serialising it: sizes and labels must be finite and
  non-negative, ids unique, every parent present, and no parent cycle may exist. It then charges
  `8 x (nodes + edges)` once before its single `elk_layout` call, because the port offers no
  interruption hook; a ceiling calibrated on the default engine therefore does not bound this
  engine's real cost. It rejects container nesting deeper than `MAX_HIERARCHY_DEPTH` (64),
  because the port walks a hierarchy recursively. Request building and answer reading walk
  iteratively.
- The document root gets a synthetic id that is extended until it names no node, so a diagram
  node called `root` does not collide with it.
- Adapter behavior that belongs to the JSON transport is pinned by tests: a measured group
  title without text keeps a placeholder, a separately scheduled layered scope keeps Layered's
  own `RIGHT` default while an included hierarchy keeps the outermost direction, and every
  emitted ELK option id resolves exactly once in the port.
- Known divergences are documented instead of hidden: the four Mermaid terminal labels collapse
  onto ELK's `TAIL` and `HEAD` placements, a container that selects a provider other than
  Layered returns `Error::JsonUnsupported`, and a measured container title reaches ELK without
  `nodeSize` constraints, so titled containers size differently from the default engine. The
  Mermaid spacing option set is not forwarded.

## Alternatives considered

- Replace the source port with `elk-layout`: removes the EPL-2.0 closure for every consumer, but
  discards the upstream parity and hardening work listed above and breaks the documented
  mid-layout work ceiling. Rejected.
- Add `EPL-2.0` to the global license allow list: fewer `deny.toml` entries, but silently admits
  any future EPL-2.0 dependency. Rejected in favor of named exceptions.
- Keep the fork's earlier proposal to take the GPL arm of `elk-layout` for the default engine:
  changes the distribution story of every artifact and requires re-baselining the ELK parity
  matrix. Rejected.

## Verification boundary

`cargo deny check licenses` must see the alternate engine's graph, so `deny.toml` enables
`merman-layout-elk/elk-json` for the dependency graph and names each admitted crate.
`cargo check -p merman-layout-elk --features elk-json` and its test suite cover the alternate
engine, including graph validation, the synthetic document root, budget admission, and ELK
option-id resolution; the default test suite, `xtask verify-architecture`, and the ELK parity
fixtures keep covering the source port. The generated third-party license report includes the
alternate engine because the workspace lock resolves it.
