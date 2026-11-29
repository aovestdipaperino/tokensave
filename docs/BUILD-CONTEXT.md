# Build context adapters

The MSBuild and compilation-database readers share the indexed project root
and read current local metadata on demand. Each query selects one
configuration. MSBuild returns declaration provenance and active, inactive,
or unknown applicability. A compilation database supplies explicit
translation-unit membership for the selected build. Ordinary indexing stays
available independently of these queries.

| Issue | Implementation merged into `master` | Remaining work |
| --- | --- | --- |
| [#1148](https://github.com/aovestdipaperino/tokensave/issues/1148) | Static MSBuild declarations, local imports, explicit compile membership, scoped C# strings, and direct dependent intersection ([PR #1209](https://github.com/aovestdipaperino/tokensave/pull/1209)) | SDK and legacy default evaluation, compiler-symbol filtering, and graph-wide configuration-scoped impact |
| [#1103](https://github.com/aovestdipaperino/tokensave/issues/1103) | Read-only CMake compilation-database adapter and explicit-member intersection with direct indexed dependents ([PR #1209](https://github.com/aovestdipaperino/tokensave/pull/1209)) | Build target and package relationships, generated-source provenance, and representative overhead measurements |
| [#1102](https://github.com/aovestdipaperino/tokensave/issues/1102) | Framework-specific dispatch for XAML and the existing Rails guard ([PR #1208](https://github.com/aovestdipaperino/tokensave/pull/1208)) | A second end-to-end adapter and a representative project evaluation |

The MSBuild reader bounds import depth, file count, bytes, XML nodes, and
output pages. Imports are restricted to the local checkout. The compilation
database reader bounds bytes and entries and returns project-local paths.
Both release metadata at the end of a query and read the current files on the next request. Build commands remain under the caller's control. See the [indexing guide](guide/INDEXING.md#build-configurations)
for the command line and coverage.

## SDK membership follow-up

The `feat/msbuild-context-completion` branch extends the MSBuild reader from
PR #1209. A bounded walk supplies the standard `Microsoft.NET.Sdk` C# sources
before the reader applies scoped literal compile items. The existing string
search and direct dependent filter use the resulting membership. Custom SDK
defaults, compiler-symbol filtering and graph-wide configuration-scoped
impact remain open. Package and target relationships, generated-source
provenance and representative overhead measurements remain open for #1103.
The framework dispatch in PR #1208 remains the basis for a second adapter
and representative evaluation under #1102.

## Local verification

All 11 focused .NET tests passed on Windows. The fixtures cover SDK-style
configuration isolation, legacy local imports, linked sources, malformed
metadata and rereading edited files. A run of 100 legacy fixture lookups
took 244 ms, including local reads. This measures a small on-demand query
workload. Indexing overhead and memory behavior on representative projects
still need measurement.
