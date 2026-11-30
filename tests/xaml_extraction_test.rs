// XAML / AXAML extraction (#167): Avalonia and WPF views must be indexed.
#![cfg(feature = "lang-xaml")]

use tokensave::extraction::LanguageExtractor;
use tokensave::extraction::XamlExtractor;
use tokensave::types::{EdgeKind, ExtractionResult, NodeKind, ResolvedBy};

const AVALONIA_VIEW: &str = r#"<UserControl xmlns="https://github.com/avaloniaui"
             xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
             xmlns:d="http://schemas.microsoft.com/expression/blend/2008"
             xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
             xmlns:controls="using:MyApp.Controls"
             mc:Ignorable="d"
             x:Class="MyApp.Views.MainView">
  <!-- a comment with <Button Click="NotReal"/> inside -->
  <StackPanel>
    <Menu x:Name="MainMenu">
      <MenuItem Header="File" Click="OnFileClicked" />
    </Menu>
    <controls:TitleBar />
    <Button x:Name="SaveButton" Content="Save" Click="OnSaveClicked" />
    <TextBox Name="SearchBox" TextChanged="OnSearchChanged" Text="{Binding Query}" />
    <Grid Grid.Row="1" />
  </StackPanel>
</UserControl>
"#;

fn extract(source: &str) -> ExtractionResult {
    XamlExtractor.extract("Views/MainView.axaml", source)
}

#[test]
fn test_xaml_extensions_registered() {
    let registry = tokensave::extraction::LanguageRegistry::new();
    let exts = registry.supported_extensions();
    assert!(exts.contains(&"xaml"), "xaml not registered: {exts:?}");
    assert!(exts.contains(&"axaml"), "axaml not registered: {exts:?}");
}

#[test]
fn test_xaml_class_node_from_x_class() {
    let result = extract(AVALONIA_VIEW);
    assert!(result.errors.is_empty(), "errors: {:?}", result.errors);
    let class = result
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Class)
        .expect("expected a Class node from x:Class");
    assert_eq!(class.name, "MainView");
    assert_eq!(class.qualified_name, "MyApp.Views.MainView");
}

#[test]
fn test_xaml_named_elements_become_fields() {
    let result = extract(AVALONIA_VIEW);
    let fields: Vec<_> = result
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Field)
        .map(|n| n.name.as_str())
        .collect();
    assert!(fields.contains(&"MainMenu"), "fields: {fields:?}");
    assert!(fields.contains(&"SaveButton"), "fields: {fields:?}");
    assert!(fields.contains(&"SearchBox"), "fields: {fields:?}");
}

#[test]
fn test_xaml_event_handlers_emit_calls_refs() {
    let result = extract(AVALONIA_VIEW);
    let calls: Vec<_> = result
        .unresolved_refs
        .iter()
        .filter(|r| r.reference_kind == EdgeKind::Calls)
        .map(|r| r.reference_name.as_str())
        .collect();
    assert!(
        calls.contains(&"xaml::MyApp.Views.MainView::OnFileClicked"),
        "calls: {calls:?}"
    );
    assert!(
        calls.contains(&"xaml::MyApp.Views.MainView::OnSaveClicked"),
        "calls: {calls:?}"
    );
    assert!(
        calls.contains(&"xaml::MyApp.Views.MainView::OnSearchChanged"),
        "calls: {calls:?}"
    );
    // Bindings and commented-out handlers must not leak.
    assert!(!calls.contains(&"NotReal"), "calls: {calls:?}");
}

#[test]
fn test_xaml_custom_controls_emit_uses_refs() {
    let result = extract(AVALONIA_VIEW);
    let uses: Vec<_> = result
        .unresolved_refs
        .iter()
        .filter(|r| r.reference_kind == EdgeKind::Uses)
        .map(|r| r.reference_name.as_str())
        .collect();
    assert!(uses.contains(&"TitleBar"), "uses: {uses:?}");
    // Unprefixed framework controls must not flood the graph.
    assert!(!uses.contains(&"Button"), "uses: {uses:?}");
    assert!(!uses.contains(&"StackPanel"), "uses: {uses:?}");
}

#[test]
fn test_xaml_without_x_class_still_indexes() {
    // Resource dictionaries have no x:Class; named elements parent to the file.
    let result = extract(
        "<ResourceDictionary xmlns=\"https://github.com/avaloniaui\">\n  \
         <SolidColorBrush x:Name=\"AccentBrush\" Color=\"Red\" />\n</ResourceDictionary>",
    );
    assert!(result.errors.is_empty());
    assert!(result.nodes.iter().any(|n| n.kind == NodeKind::File));
    assert!(!result.nodes.iter().any(|n| n.kind == NodeKind::Class));
    assert!(result
        .nodes
        .iter()
        .any(|n| n.kind == NodeKind::Field && n.name == "AccentBrush"));
}

#[test]
fn test_xaml_binding_values_are_not_handlers() {
    let result = extract(
        "<UserControl x:Class=\"App.V\" xmlns:x=\"x\">\n  \
         <Button Click=\"{Binding SaveCommand}\" />\n</UserControl>",
    );
    assert!(
        !result
            .unresolved_refs
            .iter()
            .any(|r| r.reference_kind == EdgeKind::Calls),
        "binding expressions must not emit Calls refs: {:?}",
        result.unresolved_refs
    );
}

#[test]
fn test_xaml_binding_extracts_simple_and_nested_paths() {
    let result = extract(
        r#"<TextBlock xmlns:vm="using:App.ViewModels" x:DataType="vm:Main"
             Text="{Binding Message}" Tag="{Binding Owner.Name}" />"#,
    );
    let bindings: Vec<_> = result
        .unresolved_refs
        .iter()
        .filter(|reference| reference.reference_name.starts_with("xaml::"))
        .map(|reference| (reference.reference_name.as_str(), &reference.reference_kind))
        .collect();
    assert_eq!(
        bindings,
        [
            ("xaml::App.ViewModels.Main::Message", &EdgeKind::Uses),
            ("xaml::App.ViewModels.Main::Owner.Name", &EdgeKind::Uses),
        ]
    );
}

#[test]
fn test_xaml_binding_inherits_type_and_scopes_namespace_and_context() {
    let result = extract(
        r#"<Window xmlns:vm="clr-namespace:App.Models" x:DataType="vm:Main">
          <TextBlock Text="{Binding Message}" />
          <StackPanel xmlns:vm="clr-namespace:Other.Models" x:DataType="vm:Details">
            <Button Command="{Binding Save}" />
          </StackPanel>
          <StackPanel DataContext="{Binding Selected}">
            <TextBlock Text="{Binding Dynamic}" />
          </StackPanel>
          <StackPanel>
            <TextBlock Text="{Binding AlsoDynamic}" />
            <StackPanel.DataContext><vm:Other x:FactoryMethod="Make" /></StackPanel.DataContext>
          </StackPanel>
          <TextBlock Text="{Binding Path=Title, Mode=OneWay}" />
          <TextBlock Text="{Binding WrongSource, ElementName=Other}" />
        </Window>"#,
    );
    let bindings: Vec<_> = result
        .unresolved_refs
        .iter()
        .filter(|reference| reference.reference_name.starts_with("xaml::"))
        .map(|reference| reference.reference_name.as_str())
        .collect();
    assert_eq!(
        bindings,
        [
            "xaml::App.Models.Main::Message",
            "xaml::Other.Models.Details::Save",
            "xaml::App.Models.Main::Title",
        ]
    );
}

#[tokio::test]
async fn xaml_nested_binding_tracks_markup_and_csharp_edits() -> tokensave::errors::Result<()> {
    let root = tempfile::tempdir()?;
    let markup = root.path().join("View.xaml");
    let code = root.path().join("Models.cs");
    let details = root.path().join("Details.cs");
    let view = r#"<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        xmlns:vm="clr-namespace:App.Models" x:Class="App.Views.MainView">
        <Window.DataContext><vm:Main /></Window.DataContext>
        <TextBlock Text="{Binding Message}" />
        <TextBlock Text="{Binding Owner.Name}" />
        <Button x:Name="SaveButton" Command="{Binding SaveCommand}" Click="OnSave" />
    </Window>"#;
    let models = "namespace App.Models {
        public class Main {
            public Owner Owner { get; set; }
            public string Message { get; set; }
            public object SaveCommand { get; set; }
        }
    }
    namespace App.Views { public partial class MainView {
        private void OnSave(object sender, System.EventArgs args) {}
    } }";
    std::fs::write(&markup, view)?;
    std::fs::write(&code, models)?;
    std::fs::write(
        &details,
        "namespace App.Models {
        public class Owner { public string Name { get; set; } }
        public class Replacement { public string Title { get; set; } }
    }",
    )?;
    let project = tokensave::tokensave::TokenSave::init(root.path()).await?;
    project.index_all().await?;
    let edges = project.db().get_edges_by_kind(EdgeKind::Uses).await?;
    let mut targets = std::collections::HashSet::new();
    let mut binding = None;
    for edge in edges {
        if let Some(node) = project.db().get_node_by_id(&edge.target).await? {
            if node.name == "Name" {
                binding = Some(edge);
            }
            targets.insert(node.name);
        }
    }
    assert!(targets.contains("Message"));
    assert!(targets.contains("SaveCommand"));
    assert!(targets.contains("MainView"));
    let binding = binding.expect("typed XAML path resolves to the C# property");
    assert!(binding.resolved_by.is_some());
    let impact = tokensave::mcp::handle_tool_call(
        &project,
        "tokensave_impact",
        serde_json::json!({"node_id": binding.target}),
        None,
        None,
    )
    .await?;
    assert!(impact.value.to_string().contains("View.xaml"));
    let source = project.db().get_node_by_id(&binding.source).await?;
    assert_eq!(
        source.map(|node| node.file_path).as_deref(),
        Some("View.xaml")
    );
    let calls = project
        .db()
        .get_outgoing_edges(&binding.source, &[EdgeKind::Calls])
        .await?;
    assert_eq!(calls.len(), 1);
    let handler = project.db().get_node_by_id(&calls[0].target).await?;
    assert_eq!(handler.map(|node| node.name).as_deref(), Some("OnSave"));

    std::fs::write(&code, models.replace("Owner Owner", "Replacement Owner"))?;
    project.sync().await?;
    assert!(project
        .db()
        .get_outgoing_edges(&binding.source, &[EdgeKind::Uses])
        .await?
        .iter()
        .all(|edge| edge.target != binding.target));

    std::fs::write(&markup, view.replace("Owner.Name", "Owner.Title"))?;
    project.sync().await?;
    let edges = project
        .db()
        .get_outgoing_edges(&binding.source, &[EdgeKind::Uses])
        .await?;
    let mut found_title = false;
    for edge in edges {
        let target = project.db().get_node_by_id(&edge.target).await?;
        found_title |= target.is_some_and(|node| node.name == "Title");
    }
    assert!(
        found_title,
        "edited XAML should link to the property on the replacement type"
    );
    Ok(())
}

#[test]
fn compare_typed_binding_extraction_with_untyped_markup() {
    let bindings = r#"<TextBlock Text="{Binding Owner.Name, Mode=OneWay}" />"#.repeat(128);
    let typed =
        format!(r#"<Window xmlns:vm="using:App.Models" x:DataType="vm:Main">{bindings}</Window>"#);
    let untyped = typed.replace("x:DataType", "d:DataType");
    let passes = 100;
    let mut baseline_time = std::time::Duration::ZERO;
    let mut typed_time = std::time::Duration::ZERO;
    for _ in 0..passes {
        let start = std::time::Instant::now();
        std::hint::black_box(extract(&untyped));
        baseline_time += start.elapsed();
        let start = std::time::Instant::now();
        std::hint::black_box(extract(&typed));
        typed_time += start.elapsed();
    }
    assert!(extract(&untyped).unresolved_refs.is_empty());
    assert!(!extract(&typed).unresolved_refs.is_empty());
    eprintln!("{passes} extraction passes, untyped {baseline_time:?}, typed {typed_time:?}");
}

#[tokio::test]
async fn avalonia_binding_rejects_ambiguous_targets_after_sync() -> tokensave::errors::Result<()> {
    let root = tempfile::tempdir()?;
    let view = "View.axaml";
    std::fs::write(
        root.path().join(view),
        r#"<UserControl xmlns="https://github.com/avaloniaui"
             xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
             xmlns:vm="using:App.Models" x:DataType="vm:Main" x:Class="App.Views.MainView">
             <TextBlock Text="{Binding Title}" />
             <TextBlock Text="{Binding Title, ElementName=OtherControl}" />
           </UserControl>"#,
    )?;
    let model = "namespace App.Models { public class Main { public string Title { get; set; } } }";
    std::fs::write(root.path().join("Model.cs"), model)?;
    let duplicate = root.path().join("Duplicate.cs");
    let project = tokensave::tokensave::TokenSave::init(root.path()).await?;
    project.index_all().await?;
    let views = project.db().get_nodes_by_name("MainView").await?;
    let view_node = views
        .iter()
        .find(|node| node.file_path == view)
        .expect("Avalonia view should be indexed");
    let edges = project
        .db()
        .get_outgoing_edges(&view_node.id, &[EdgeKind::Uses])
        .await?;
    let title = project.db().get_nodes_by_name("Title").await?;
    let title = title.first().expect("C# property should be indexed");
    let matching: Vec<_> = edges
        .iter()
        .filter(|edge| edge.target == title.id)
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].resolved_by, Some(ResolvedBy::QualifiedMatch));

    std::fs::write(&duplicate, model)?;
    project.sync().await?;
    let edges = project
        .db()
        .get_outgoing_edges(&view_node.id, &[EdgeKind::Uses])
        .await?;
    let titles = project.db().get_nodes_by_name("Title").await?;
    assert_eq!(titles.len(), 2);
    assert!(edges
        .iter()
        .all(|edge| titles.iter().all(|title| edge.target != title.id)));

    std::fs::remove_file(duplicate)?;
    project.sync().await?;
    let edges = project
        .db()
        .get_outgoing_edges(&view_node.id, &[EdgeKind::Uses])
        .await?;
    assert!(edges.iter().any(|edge| edge.target == title.id));
    Ok(())
}
