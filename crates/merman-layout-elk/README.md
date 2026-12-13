# merman-layout-elk

[![Crates.io](https://img.shields.io/crates/v/merman-layout-elk.svg)](https://crates.io/crates/merman-layout-elk) [![Documentation](https://docs.rs/merman-layout-elk/badge.svg)](https://docs.rs/merman-layout-elk) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-59636e.svg)](https://github.com/Latias94/merman/blob/main/LICENSE-MIT)

`merman-layout-elk` adapts Merman graph models to the source-backed ELK providers.

> **Implementation dependency:** applications should enable `layout-elk` on the [`merman`](https://crates.io/crates/merman) facade. This crate is the internal adapter and does not promise the complete Eclipse ELK API.

> **Distribution boundary:** this adapter depends on `merman-elk-layered`, which contains
> translated Eclipse ELK source under EPL-2.0. Any binary or bundled artifact that links this
> adapter must ship the EPL license text, attribution/provenance, and the applicable source-
> availability information. The adapter's own Cargo `MIT OR Apache-2.0` declaration does not
> describe that dependency closure.

Keeping this boundary separate lets `merman` feature-gate ELK-specific code and the EPL-2.0 source port outside the base SVG renderer. This crate ships the sole source-backed layered adapter used by Flowchart ELK, Class, and ER rendering; it is an integration point for Mermaid's adapter surface, not a general-purpose Eclipse ELK distribution.

Source-backed Eclipse ELK layered work lives in `merman-elk-layered`, an EPL-2.0 crate that keeps translated algorithm code behind an explicit license boundary. Phase implementations are not re-exported: diagnostics use `SourcePhaseDiagnostics`, preserving the same guarded execution boundary as production layout. There is no compatibility fallback under the same API.

## Alternate JSON engine (`elk-json`)

The optional `elk-json` feature adds a second engine over [`elk-layout`](https://crates.io/crates/elk-layout), a
pure-Rust port of Eclipse ELK whose crates declare `EPL-2.0 OR GPL-3.0-or-later`. A GPL-3.0 or
AGPL-3.0 consumer that cannot take the EPL arm can select the GPL arm there (GPL-3.0 section 13)
and call `layout_json`, `layout_json_with_work_control`,
`layout_json_with_operation_seed`, or `layout_json_with_operation_seed_and_work_control`.
`graph_to_json` and `json_to_layout_result` expose the ELK JSON document that `elkjs` reads.

The feature is off by default. The source-backed engine remains the one that renderers link, and
it keeps its per-phase work charging, phase diagnostics, and iterative hierarchy handling. The
JSON engine validates the graph first (finite non-negative sizes, unique ids, present parents, no
parent cycles), charges `8 x (nodes + edges)` once before a single `elk_layout` call, and rejects
container nesting deeper than `MAX_HIERARCHY_DEPTH` (64), because the port walks a hierarchy
recursively. That call has no interruption hook, so a `max_layout_work_units` ceiling calibrated
on the default engine does not bound this engine's real cost.

Known divergences: the four Mermaid terminal labels collapse onto ELK's `TAIL` and `HEAD`
placements, so a left/right pair stacks vertically; a container that selects a provider other
than Layered returns `Error::JsonUnsupported`; and a measured container title reaches ELK as a
plain node label without `nodeSize` constraints, so titled containers size differently from the
default engine. The Mermaid spacing option set (`spacing.baseValue`, `spacing.portsSurrounding`,
`spacing.edgeNode`, `spacing.edgeLabel`, `spacing.labelNode`, `spacing.portPort`) is not forwarded.

## Random seed authority

ELK treats `randomSeed = 0` as an unseeded request. A headless layout must not turn that into ambient process randomness. `layout(&Graph)` rejects that sentinel when executing a provider that uses it, including Layered, Force and Stress. Deterministic packing providers do not require random authority for an unused option. Normal Mermaid graphs use the upstream nonzero default and continue to use `layout` directly.

An operation owner that intentionally accepts the sentinel must call `layout_with_operation_seed` with an `ElkOperationSeed` created from the immutable, nonzero seed captured for that operation. This keeps replayed layouts byte-stable while preserving the configured `randomSeed` in the source model.

The workspace license is MIT OR Apache-2.0; the translated ELK implementation remains EPL-2.0 in its own crate.

The [Mermaid 12.3 engine handoff](https://github.com/Latias94/merman/blob/main/crates/merman-elk-layered/MERMAID_12_3_DELTA.md) records the
elkjs 0.12.1 source delta, provider/phase observations and their verification boundaries.
It preserves the historical 0.9.3 derivation and measurement identities. Mr. Tree
now normalizes against graph-level padding after recomputing merged component bounds; the
adapter no longer supplies a first-child padding workaround.

## Additional provider integration

`LayoutOptions::algorithm` selects Box, Rectpacking, Force, Stress, Mr. Tree, Radial, or SPOrE
for measured graphs. Ordinary child containers resolve to Layered; a container direction selects
the diagram's provider. Scopes execute in postorder, retaining provider extents and packing
content shifts. The adapter preserves provider errors and caller work interruption;
it does not substitute Layered when a selected provider fails. Radial's availability in this
internal API does not imply a Mermaid root loader named `elk.radial`.

The renderer exposes Mermaid's registered root loaders and explicit container metadata algorithms.
Cross-boundary metadata downgrades follow Mermaid's adapter. Supported packing, Force, Mr. Tree
and SPOrE routes preserve their source handling; remaining unsupported boundary combinations return
`UnsupportedCrossProviderEdge`. Packing results retain empty edge routes so the renderer can
distinguish absent sections from routed two-point sections.

Center and terminal edge labels must have finite, non-negative width and height. The adapter
validates them before provider selection and returns `Error::InvalidEdgeLabelSize` with the edge
ID and any terminal key.

SPOrE's source uses ambient `Math.random` only to separate coincident centers. The adapter uses
a separate operation-owned deterministic stream when an operation seed is supplied, or the
configured nonzero seed for raw calls. This preserves replayability, not the browser's random
sample sequence.
