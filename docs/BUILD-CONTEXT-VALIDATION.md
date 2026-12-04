# Build context and framework indexing

This record tracks [MSBuild indexing (#1148)](https://github.com/tokensave-dev/tokensave-cli/issues/1148),
[build-aware indexing (#1103)](https://github.com/tokensave-dev/tokensave-cli/issues/1103)
and [framework relationships (#1102)](https://github.com/tokensave-dev/tokensave-cli/issues/1102).
The [indexing guide](guide/INDEXING.md) describes the user-facing commands and coverage.

## Implementation status

| Scope | Status |
| --- | --- |
| Static MSBuild declarations and local imports, framework relationship dispatch, and initial MSBuild and CMake membership queries | Merged to `master` in [#1207](https://github.com/tokensave-dev/tokensave-cli/pull/1207), [#1208](https://github.com/tokensave-dev/tokensave-cli/pull/1208), and [#1209](https://github.com/tokensave-dev/tokensave-cli/pull/1209). |
| Standard .NET SDK compile membership and scoped literal removals | Merged to `master` in [#1212](https://github.com/tokensave-dev/tokensave-cli/pull/1212). |
| Declared C# compiler symbols in scoped string queries | Merged to `master` in [#1214](https://github.com/tokensave-dev/tokensave-cli/pull/1214). |
| Scoped transitive file impact and focused regression coverage | Implemented in this follow-up. The fixtures cover linked source membership, re-reading edited imports, rejecting missing or malformed metadata, and incremental Avalonia binding ambiguity. |

## Integration points

The build-context command reads one explicit configuration on each request.
An adapter supplies canonical project-relative source paths. MSBuild uses
the selected configuration and target framework. CMake uses the translation
units declared in the selected compilation database. The impact query uses
these paths to admit each hop through the existing graph. Build metadata
stays outside the graph schema. Source edits still use ordinary indexing.

The framework resolver dispatches explicitly tagged evidence before
generic symbol matching. An adapter claims evidence even when it cannot
find a unique target. XAML emits typed references with a source file and
line. The resolver records qualified-match provenance on resolved edges.
Typed bindings use `Uses` edges. Event handlers use `Calls` edges. The
incremental resolver rechecks references when their markup or affected
declarations change.

An incremental sync with only deleted files now runs reference resolution
when the deletion affects indexed names. It uses the same touched-name
filter as an edit, so references from unchanged files can resolve again
when a competing declaration disappears.

## Remaining coverage

- MSBuild reports project references as declarations. Traversing project
  references with independently selected configurations and target
  frameworks requires a model for inter-project configuration selection.
- Build-scoped impact filters source files. Per-edge conditional
  compilation, generated sources and build-system dependency edges
  require additional evidence.
- The WPF and Avalonia fixtures exercise XAML resolution. A WinForms adapter
  could recognize designer-generated `+=` subscriptions inside
  `InitializeComponent` and resolve a method group against uniquely matched
  declarations in the same partial class. The C# extractor already indexes
  event declarations. Framework detection, inherited controls, delegate
  conversions, and invalidation when designer files change still need
  fixture coverage before emitting relationships.
- The synthetic fixtures check correctness. Representative projects are
  needed to measure indexing and incremental-sync overhead.

## Local validation

On Windows with the `lite,lang-xaml` feature set, all 15 focused .NET unit
tests passed. The legacy MSBuild fixture measured 480 ms for 100 membership
queries, including local project and props reads. The measurement covers
on-demand metadata reads on a small fixture.

All four incremental-resolution tests and all 12 XAML integration tests
passed, including removing and restoring
the Avalonia binding as a duplicate declaration was added and then deleted.
One synthetic extraction run took 62 ms for 100 untyped passes and 76 ms
for 100 typed passes. These timings cover extraction only.

The CLI advertised the depth option and rejected a depth without a node ID
and a depth above 8. The wiki link check and 11 wiki tests passed.

Impact retains one frontier and a visited set per request. The depth and
expansion limits bound how many member nodes can drive further graph
queries. A layer's intermediate result still scales with the indexed
incoming edges for that layer. Deletion-only sync can load the existing
resolver cache, as it does for edits. These paths use existing database
calls and release temporary collections on success or error. High fan-out
and long-running memory use were not measured.
