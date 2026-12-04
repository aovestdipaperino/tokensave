//! Regression tests for C# / .NET 8–11 indexing, complexity, resolution, and
//! analysis tool fixes.

use serde_json::{json, Value};
use std::fs;
use tempfile::TempDir;
use tokensave::extraction::{CSharpExtractor, LanguageExtractor};
use tokensave::mcp::handle_tool_call;
use tokensave::tokensave::TokenSave;
use tokensave::types::NodeKind;

const METRICS_SRC: &str = r#"
using System;
using System.Collections.Generic;

namespace Repro.Metrics;

public sealed class MetricsRepro
{
    public int CountItems(IReadOnlyList<string> items, IReadOnlyList<int> weights)
    {
        var total = 0;
        foreach (var item in items)
        {
            if (item.Length > 0)
            {
                total++;
            }
        }
        foreach (var w in weights)
        {
            total += w;
        }
        for (var i = 0; i < 2; i++)
        {
            total += i;
        }
        return total;
    }

    public string Classify(int code) => code switch
    {
        0 => "none",
        1 => "low",
        _ => "high",
    };

    public uint ComputeChecksum(ReadOnlySpan<byte> data)
    {
        Span<uint> state = stackalloc uint[2];
        fixed (byte* ptr = data)
        {
            unsafe
            {
                for (var i = 0; i < data.Length; i++)
                {
                    state[0] += ptr[i];
                }
            }
        }
        return state[0];
    }
}
"#;

const RECORD_AND_NEW_SRC: &str = r#"
namespace Repro.Domain;

public interface IDomainEvent
{
    string AggregateId { get; }
}

public sealed record OrderPlaced(string AggregateId, decimal Amount) : IDomainEvent;

public sealed class OrderFactory
{
    public OrderPlaced Create(string id, decimal amount)
    {
        return new OrderPlaced(id, amount);
    }
}
"#;

const USING_AND_BCL_SRC: &str = r#"
using System;
using System.Collections.Generic;
using System.Threading.Tasks;
using Repro.Pipeline;

namespace Repro.App;

public sealed class AppService
{
    public async Task<string> RunAsync(List<string> items)
    {
        items.Add("ok");
        await Task.Yield();
        return items.Count.ToString();
    }
}

public sealed class WebEndpoints
{
    public string Pipeline() => "endpoint";
}

public sealed class CustomStore
{
    public void Add(string item) { }
    public override string ToString() => "store";
}

public sealed class FakeHarness
{
    public List<string> Tasks = new();
}
"#;

const XUNIT_AND_TODO_SRC: &str = r#"
using Xunit;

namespace Repro.Tests;

public sealed class SampleTests
{
    // TODO: keep real uppercase comment marker
    [Fact]
    public void NoteVariableIsNotATodoMarker()
    {
        var note = "non e un marker";
        Assert.NotNull(note);
    }

    [Theory]
    [InlineData(1)]
    [InlineData(2)]
    public void SecondTest(int x)
    {
        Assert.True(x > 0);
    }
}
"#;

async fn init_temp_repo(files: &[(&str, &str)]) -> (TempDir, TokenSave) {
    let dir = TempDir::new().expect("create temp dir");
    for (name, content) in files {
        let full = dir.path().join(name);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&full, content).expect("write fixture file");
    }
    let ts = TokenSave::init(dir.path()).await.expect("init tokensave");
    ts.sync().await.expect("sync tokensave");
    (dir, ts)
}

fn parse_tool_json(result: Value) -> Value {
    let text = result["content"][0]["text"]
        .as_str()
        .expect("tool text content");
    serde_json::from_str(text).expect("parse tool json")
}

#[test]
fn csharp_foreach_switch_expression_and_fixed_are_counted() {
    let extractor = CSharpExtractor;
    let res = extractor.extract("MetricsRepro.cs", METRICS_SRC);

    let count_items = res
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Method && n.name == "CountItems")
        .expect("CountItems node");
    assert_eq!(count_items.loops, 3, "2 foreach + 1 for must yield 3 loops");
    assert!(count_items.cognitive_complexity >= 4);

    let classify = res
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Method && n.name == "Classify")
        .expect("Classify node");
    assert!(
        classify.branches >= 3,
        "3 switch_expression_arm nodes must be counted as branches, got {}",
        classify.branches
    );

    let checksum = res
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Method && n.name == "ComputeChecksum")
        .expect("ComputeChecksum node");
    assert!(
        checksum.unsafe_blocks >= 2,
        "both fixed_statement and unsafe_statement must be counted, got {}",
        checksum.unsafe_blocks
    );
}

#[tokio::test]
async fn csharp_record_implements_and_new_expression_resolve() {
    let (_dir, ts) = init_temp_repo(&[("Domain.cs", RECORD_AND_NEW_SRC)]).await;

    let impl_res = handle_tool_call(
        &ts,
        "tokensave_implementations",
        json!({ "trait": "IDomainEvent" }),
        None,
        None,
    )
    .await
    .expect("tokensave_implementations");
    let impl_json = parse_tool_json(impl_res.value);
    assert_eq!(
        impl_json["match_count"].as_u64(),
        Some(1),
        "OrderPlaced record must implement IDomainEvent: {impl_json}"
    );

    let callers_res = handle_tool_call(
        &ts,
        "tokensave_callers",
        json!({ "symbol": "OrderPlaced" }),
        None,
        None,
    )
    .await
    .expect("tokensave_callers");
    let callers_text = callers_res.value["content"][0]["text"]
        .as_str()
        .expect("callers text");
    assert!(
        callers_text.contains("Create"),
        "new OrderPlaced(...) must resolve from OrderFactory.Create: {callers_text}"
    );
}

#[tokio::test]
async fn csharp_using_directives_and_bcl_calls_do_not_create_phantom_edges() {
    let (_dir, ts) = init_temp_repo(&[
        ("App.cs", USING_AND_BCL_SRC),
        ("docs.md", "# Docs\n\n## Pipeline\n\n| Col | Note |\n"),
    ])
    .await;

    let callees_res = handle_tool_call(
        &ts,
        "tokensave_callees",
        json!({ "symbol": "RunAsync" }),
        None,
        None,
    )
    .await
    .expect("tokensave_callees");
    let callees_text = callees_res.value["content"][0]["text"]
        .as_str()
        .expect("callees text");
    assert!(
        !callees_text.contains("CustomStore"),
        "BCL items.Add / ToString must not bind to CustomStore: {callees_text}"
    );

    let circular_res = handle_tool_call(&ts, "tokensave_circular", json!({}), None, None)
        .await
        .expect("tokensave_circular");
    let circular_json = parse_tool_json(circular_res.value);
    assert_eq!(
        circular_json["cycle_count"].as_u64(),
        Some(0),
        "no phantom cycles allowed: {circular_json}"
    );
}

#[tokio::test]
async fn god_class_excludes_annotations_and_todos_ignores_code_and_markdown() {
    let (_dir, ts) = init_temp_repo(&[
        ("SampleTests.cs", XUNIT_AND_TODO_SRC),
        (
            "notes.md",
            "# Notes\n\n| Col | Note |\n|---|---|\n| a | note |\n",
        ),
    ])
    .await;

    let god_res = handle_tool_call(&ts, "tokensave_god_class", json!({}), None, None)
        .await
        .expect("tokensave_god_class");
    let god_json = parse_tool_json(god_res.value);
    let sample = god_json["ranking"]
        .as_array()
        .expect("ranking array")
        .iter()
        .find(|item| item["name"] == "SampleTests")
        .expect("SampleTests in ranking");
    assert_eq!(
        sample["total_members"].as_u64(),
        Some(2),
        "annotations [Fact]/[Theory]/[InlineData] must not inflate total_members: {sample}"
    );

    let todos_res = handle_tool_call(&ts, "tokensave_todos", json!({}), None, None)
        .await
        .expect("tokensave_todos");
    let todos_json = parse_tool_json(todos_res.value);
    assert_eq!(
        todos_json["match_count"].as_u64(),
        Some(1),
        "only the uppercase // TODO comment should match, not `var note` or Markdown `Note`: {todos_json}"
    );
}

#[test]
fn csharp_positional_records_attributes_interface_vis_halstead_and_xunit_asserts() {
    use tokensave::types::Visibility;

    let extractor = CSharpExtractor;

    // FIX-13: Halstead operators/operands populated for C#
    let metrics_res = extractor.extract("MetricsRepro.cs", METRICS_SRC);
    let count_items = metrics_res
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Method && n.name == "CountItems")
        .expect("CountItems");
    assert!(
        count_items.total_operators > 0 && count_items.total_operands > 0,
        "Halstead counts must be > 0 for C# methods"
    );

    // FIX-13: xUnit Assert.NotNull / Assert.True counted
    let test_res = extractor.extract("SampleTests.cs", XUNIT_AND_TODO_SRC);
    let t1 = test_res
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Method && n.name == "NoteVariableIsNotATodoMarker")
        .expect("NoteVariableIsNotATodoMarker");
    assert_eq!(t1.assertions, 1, "Assert.NotNull must be counted");

    // FIX-07, FIX-08, FIX-10: positional record properties, property/param/record attributes, interface public visibility
    let src = r#"
using System;
using System.ComponentModel.DataAnnotations;
using System.Runtime.CompilerServices;
using System.Threading;

namespace Repro.Domain;

public interface IDomainEvent
{
    string AggregateId { get; }
    bool IsValid();
}

[Serializable]
public sealed record OrderPlaced(string AggregateId, decimal Amount) : IDomainEvent
{
    public bool IsValid() => Amount > 0m;
}

public sealed class OrderDraft
{
    [Required]
    public string Code { get; set; } = string.Empty;

    [Range(1, 500)]
    public int Quantity { get; set; }

    public void Stream([EnumeratorCancellation] CancellationToken ct = default) { }
}
"#;
    let res = extractor.extract("Domain.cs", src);

    // FIX-10: Interface members are implicitly public
    let iface_prop = res
        .nodes
        .iter()
        .find(|n| {
            n.kind == NodeKind::CSharpProperty && n.name == "AggregateId" && n.start_line < 13
        })
        .expect("IDomainEvent.AggregateId");
    assert_eq!(iface_prop.visibility, Visibility::Pub);
    let iface_method = res
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Method && n.name == "IsValid" && n.start_line < 13)
        .expect("IDomainEvent.IsValid");
    assert_eq!(iface_method.visibility, Visibility::Pub);

    // FIX-07: Positional record parameters become public CSharpProperty nodes
    assert!(
        res.nodes
            .iter()
            .any(|n| n.kind == NodeKind::CSharpProperty && n.name == "Amount"),
        "positional record parameter Amount must be extracted as CSharpProperty"
    );

    // FIX-08: Record, property, and parameter attributes extracted
    let attr_names: Vec<&str> = res
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::AnnotationUsage)
        .map(|n| n.name.as_str())
        .collect();
    for expected in [
        "Serializable",
        "Required",
        "Range",
        "EnumeratorCancellation",
    ] {
        assert!(
            attr_names.contains(&expected),
            "missing expected attribute {expected} in {attr_names:?}"
        );
    }
}

#[tokio::test]
async fn csharp_unsafe_patterns_dead_code_override_and_base_recursion() {
    let base_and_dead_src = r#"
namespace Repro.Core;

public class BaseProcessor
{
    public virtual int Visit(int x) => x;
}

public sealed class DerivedProcessor : BaseProcessor
{
    public override int Visit(int x) => x > 0 ? base.Visit(x - 1) : 0;
    protected override void OnModelCreating() { }
    private void TrulyUnusedHelper() { }
}
"#;
    let (_dir, ts) = init_temp_repo(&[
        ("MetricsRepro.cs", METRICS_SRC),
        ("DerivedProcessor.cs", base_and_dead_src),
    ])
    .await;

    // FIX-14: C# Allman `unsafe\n{` and `fixed (byte* ...)` detected by unsafe_patterns
    let unsafe_res = handle_tool_call(&ts, "tokensave_unsafe_patterns", json!({}), None, None)
        .await
        .expect("tokensave_unsafe_patterns");
    let unsafe_json = parse_tool_json(unsafe_res.value);
    assert!(
        unsafe_json["match_count"].as_u64().unwrap_or(0) >= 2,
        "must detect both `fixed (` and Allman `unsafe` in C#: {unsafe_json}"
    );

    // FIX-16: C# `protected override` exempted from dead_code; genuine private dead method kept
    let dead_res = handle_tool_call(&ts, "tokensave_dead_code", json!({}), None, None)
        .await
        .expect("tokensave_dead_code");
    let dead_json = parse_tool_json(dead_res.value);
    let dead_names: Vec<&str> = dead_json["symbols"]
        .as_array()
        .expect("symbols array")
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(
        !dead_names.contains(&"OnModelCreating"),
        "C# protected override must not be flagged as dead code: {dead_names:?}"
    );
    assert!(
        dead_names.contains(&"TrulyUnusedHelper"),
        "genuine unused private method must still be flagged: {dead_names:?}"
    );

    // FIX-24: `base.Visit(x - 1)` must NOT be flagged as self-recursion
    let rec_res = handle_tool_call(&ts, "tokensave_recursion", json!({}), None, None)
        .await
        .expect("tokensave_recursion");
    let rec_json = parse_tool_json(rec_res.value);
    assert_eq!(
        rec_json["cycle_count"].as_u64(),
        Some(0),
        "base.Visit must resolve to BaseProcessor.Visit, not self-recursion: {rec_json}"
    );
}

#[tokio::test]
async fn csharp_file_based_apps_top_level_local_functions_and_dotnet_dependencies() {
    let script_src = r#"#!/usr/bin/env dotnet
#:property PublishAot=false
#:package NLog@6.2.2
#:project ../src/App/App.csproj
#:include shared/Helper.cs

using System.Buffers;
using System;

var seq = new ReadOnlySequence<byte>([1, 2, 3]);
Console.WriteLine(FormatLength(seq.Length));

static string FormatLength(long len)
{
    return $"len={len}";
}
"#;
    let csproj_src = r#"<Project Sdk="Microsoft.NET.Sdk">
  <ItemGroup>
    <PackageReference Include="Serilog" Version="4.0.0" />
  </ItemGroup>
</Project>
"#;
    let slnx_src = r#"<Solution><Project Path="src/App/App.csproj" /></Solution>"#;

    let extractor = CSharpExtractor;
    let res = extractor.extract("tools/runner.cs", script_src);

    // FIX-18: `using System.Buffers;` is NOT swallowed by `#:` directives
    assert!(
        res.nodes
            .iter()
            .any(|n| n.kind == NodeKind::Use && n.name == "System.Buffers"),
        "using System.Buffers must survive #: directives"
    );
    assert!(
        res.nodes
            .iter()
            .any(|n| n.kind == NodeKind::Use && n.name == "#:package NLog@6.2.2"),
        "#:package directive must be recorded as a Use node"
    );

    // FIX-19: `<Program>` top-level node & `FormatLength` local function are extracted
    assert!(
        res.nodes
            .iter()
            .any(|n| n.kind == NodeKind::Function && n.name == "<Program>"),
        "top-level <Program> function node must be synthesized"
    );
    assert!(
        res.nodes
            .iter()
            .any(|n| n.kind == NodeKind::Function && n.name == "FormatLength"),
        "top-level local function FormatLength must be extracted"
    );

    // FIX-21: tokensave_dependencies discovers nested *.csproj under .slnx and #:package directives
    let (_dir, ts) = init_temp_repo(&[
        ("app.slnx", slnx_src),
        ("src/App/App.csproj", csproj_src),
        ("tools/runner.cs", script_src),
    ])
    .await;

    let dep_res = handle_tool_call(&ts, "tokensave_dependencies", json!({}), None, None)
        .await
        .expect("tokensave_dependencies");
    let dep_text = dep_res.value["content"][0]["text"]
        .as_str()
        .expect("dependencies text");
    assert!(
        dep_text.contains("Serilog"),
        "nested src/App/App.csproj PackageReference Serilog must be discovered: {dep_text}"
    );
    assert!(
        dep_text.contains("NLog"),
        "file-based app #:package NLog@6.2.2 must be discovered: {dep_text}"
    );
}
