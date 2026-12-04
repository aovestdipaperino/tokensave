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
