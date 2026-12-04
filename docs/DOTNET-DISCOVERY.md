# C# and .NET discovery evaluation

This work covers [temporary project registrations](https://github.com/tokensave-dev/tokensave-cli/issues/1119), [structural search](https://github.com/tokensave-dev/tokensave-cli/issues/1140), and [.NET resources and configuration](https://github.com/tokensave-dev/tokensave-cli/issues/1145).

- The ephemeral-project setting applies at the common registry writer, including CLI init, auto-init and the MCP server. Existing stale registrations remain eligible for interactive doctor cleanup. The check distinguishes absent paths from filesystem errors and rechecks candidates after confirmation.
- C# discovery uses predefined, typed predicates on the bundled Tree-sitter grammar. A raw Tree-sitter query interface could express additional patterns, but would also expose a grammar-specific DSL and require limits on query compilation and match expansion. The typed modes give both transports identical cost controls and leave language-specific syntax handling in the implementation. Literal extraction discussed in #1136 can use the same parser without changing what the structural modes return.
- .NET discovery selects paths within the existing index and parses XML and C# on demand. The file index records the presence of artifacts. Key definitions and reference candidates are derived from current source and require no new key store or migration. Source scope affects missing-translation and unused results, and generated classes are inferred from RESX stems.

The SQL query returns at most 257 paths. Scanning processes one source file at a time, with per-file and aggregate byte limits and a C# parse deadline. XML has a node limit, prohibits DTDs, and emits key names and locations only. The resource accumulator and each output page also have fixed limits. The structural search fixture measures the accuracy, runtime and returned context bytes of a same-line regex against a syntax-based assignment query.

## Fixture results

A Windows debug run of 100 passes took 2.62 ms for the precompiled
same-line regex and 157.50 ms for the C# parser and structured location
construction. The regex found one real assignment and one commented example.
It missed a multiline literal assignment. The AST found both real
assignments and skipped the comment. The two matched regex lines took
56 bytes as a compact JSON array, and the two AST records took 241 bytes as
a compact JSON array with file, ranges, kind, target, and enclosing symbol.
This is one fixture in memory, without CLI startup, index I/O, or MCP
transport. It does not establish latency or memory use on large projects.

## String and XAML follow-ups

- [#1136](https://github.com/tokensave-dev/tokensave-cli/issues/1136) initially
  added C# string discovery through the existing .NET CLI and MCP interfaces
  in [PR #1201](https://github.com/tokensave-dev/tokensave-cli/pull/1201), merged
  into `master`. This follow-up adds explicit language and category filters,
  parent syntax context, URL classification, and agent guidance. Extraction
  runs on demand against indexed paths. Results retain C# source spelling.
- [#1147](https://github.com/tokensave-dev/tokensave-cli/issues/1147) initially
  added explicit binding and code-behind references in
  [PR #1202](https://github.com/tokensave-dev/tokensave-cli/pull/1202), merged
  into `master`. This follow-up matches C# qualified names as stored in the
  index and extends resolution to scoped contexts and dotted paths. It uses the
  existing graph resolver. MSBuild evaluation remains tracked in #1148.

Binding extraction retains tag ancestry and context identifiers for one
source file. Descendants share the context identifier, and each declared
type name is stored once per declaration. That temporary data is released
at the end of extraction. Both changes reuse the existing file and scan
limits. They add no database queries, background work or native calls.

On Windows, 100 passes of the string inventory fixture took 56.92 ms for
the AST and 4.12 ms for a precompiled assignment regex. The AST found
both literals. The regex included a commented example and missed the
multiline assignment. Compact JSON used 271 bytes for the AST records
and 56 bytes for the matching regex lines, about 68 and 14 tokens using
TokenSave's four-characters-per-token estimate.

The XAML fixture repeated a dotted binding 128 times. Over 100 extraction
passes, typed markup took 86.98 ms and equivalent untyped markup took
62.68 ms. The integration test also verified impact from a C# property
to its WPF view, invalidation after changing an intermediate C# type, and
resolution after editing the binding. All 8 focused .NET tests and all
11 XAML tests passed. These timings cover in-memory fixtures and exclude
transport, index I/O, and long-running memory measurements.

See the [indexing guide](guide/INDEXING.md) for the supported query forms,
coverage limits, and unsupported markup constructs.

## Framework resolution dispatch

The XAML resolver handles tagged framework references before generic name
matching. Its dispatch result distinguishes evidence belonging to another
adapter from evidence that was recognized but cannot name a unique target.
Unresolved XAML evidence therefore stays unresolved. XAML continues to use
indexed declarations, qualified-match provenance, and the existing incremental
invalidation rules. The WPF fixtures exercise cross-file impact and updates
without loading an application.

The resolver registers adapters as a pair of functions. The claim function
recognizes an adapter's tagged evidence. The resolve function uses the indexed
declarations to select a unique target. Once claimed, the evidence skips
generic matching even when no target resolves.

WinForms Designer bindings use the existing `uses` relationship with
`winforms-event` provenance. Extraction looks for a control explicitly
constructed from `System.Windows.Forms` and a later subscription in
`InitializeComponent`. The resolver matches the handler in the same
qualified partial type and companion files. Overloads remain unresolved.
Ordinary sync replaces evidence after a source edit.
