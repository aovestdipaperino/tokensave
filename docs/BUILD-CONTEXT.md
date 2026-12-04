# Build context adapters

The MSBuild and compilation-database readers share the indexed project root
and read current local metadata on demand. Each query selects one
configuration. MSBuild returns declaration provenance and active, inactive,
or unknown applicability. A compilation database supplies explicit
translation-unit membership for the selected build. Ordinary indexing stays
available independently of these queries.

| Issue | Implementation merged into `master` | Remaining work |
| --- | --- | --- |
| [#1148](https://github.com/tokensave-dev/tokensave-cli/issues/1148) | Static MSBuild declarations, local imports, explicit compile membership, scoped C# strings, and direct dependent intersection ([PR #1209](https://github.com/tokensave-dev/tokensave-cli/pull/1209)) | SDK and legacy default evaluation, compiler-symbol filtering, and graph-wide configuration-scoped impact |
| [#1103](https://github.com/tokensave-dev/tokensave-cli/issues/1103) | Read-only CMake compilation-database adapter and explicit-member intersection with direct indexed dependents ([PR #1209](https://github.com/tokensave-dev/tokensave-cli/pull/1209)) | Build target and package relationships, generated-source provenance, and representative overhead measurements |
| [#1102](https://github.com/tokensave-dev/tokensave-cli/issues/1102) | Framework-specific dispatch for XAML and the existing Rails guard ([PR #1208](https://github.com/tokensave-dev/tokensave-cli/pull/1208)) | A second end-to-end adapter and a representative project evaluation |

The MSBuild reader bounds import depth, file count, bytes, XML nodes, and
output pages. Imports are restricted to the local checkout. The compilation
database reader bounds bytes and entries and returns project-local paths.
Both release metadata at the end of a query and read the current files on the next request. Build commands remain under the caller's control. See the [indexing guide](guide/INDEXING.md#build-configurations)
for the command line and coverage.

## SDK membership follow-up

[PR #1212](https://github.com/tokensave-dev/tokensave-cli/pull/1212) merged
bounded standard SDK source discovery into `master`. It seeds the compile
set before applying scoped literal items. [PR #1211](https://github.com/tokensave-dev/tokensave-cli/pull/1211)
documented the CLI and MCP scope forms.

## Compiler symbols

Scoped C# string discovery evaluates conditional syntax using the ordered
`DefineConstants` declarations selected by the project, local imports and
scope. Branches that depend on unavailable symbols are omitted and counted
in the response. The symbols and project metadata are read per request.
This operation uses indexed source paths and requires no schema migration
or compiler invocation.

## Adapter snapshots and graph traversal

The build-context adapters produce a request-local snapshot of the selected
configuration's source files and metadata coverage. CMake reads explicit
translation units. MSBuild resolves statically supported compile membership.
A scoped walk applies membership before following each graph hop, so an
out-of-scope file cannot bridge two in-scope files. Both adapters reread
metadata for each request. An explicit walk reports `traversal_truncated`
when it stops at the per-request graph node budget. Ordinary indexing and
its graph traversal keep their existing defaults.

## Local verification

All 11 focused .NET tests passed on Windows. The fixtures cover SDK-style
configuration isolation, legacy local imports, linked sources, malformed
metadata and rereading edited files. A run of 100 legacy fixture lookups
took 244 ms, including local reads. This measures a small on-demand query
workload. Indexing overhead and memory behavior on representative projects
still need measurement.
