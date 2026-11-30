//! Static evidence from conventional Windows Forms designer initialization.
use std::collections::HashSet;

use tree_sitter::Node;

use super::ts_state::ExtractionState;
use crate::types::EdgeKind;
use crate::types::UnresolvedRef;

const DESIGNER_SUFFIX: &str = ".Designer.cs";
const INITIALIZER: &str = "InitializeComponent";
const CONTROLS_NAMESPACE: &str = "System.Windows.Forms.";
const EVIDENCE_PREFIX: &str = "winforms::";
const EVENT_HANDLER: &str = "System.EventHandler";

pub(crate) fn handler_name(reference: &str) -> Option<&str> {
    reference.strip_prefix(EVIDENCE_PREFIX)
}

pub(crate) fn companion(path: &str) -> Option<String> {
    path.strip_suffix(DESIGNER_SUFFIX)
        .map(|base| format!("{base}.cs"))
}

pub(super) fn extract(state: &mut ExtractionState, body: Node<'_>, method: &str, id: &str) {
    if method != INITIALIZER || !state.file_path.ends_with(DESIGNER_SUFFIX) || body.has_error() {
        return;
    }
    let mut controls = HashSet::new();
    let mut cursor = body.walk();
    for statement in body.named_children(&mut cursor) {
        let Some(assignment) = statement.named_child(0).filter(|node| {
            statement.kind() == "expression_statement" && node.kind() == "assignment_expression"
        }) else {
            continue;
        };
        let (Some(left), Some(right), Some(operator)) = (
            assignment.child_by_field_name("left"),
            assignment.child_by_field_name("right"),
            assignment.child_by_field_name("operator"),
        ) else {
            continue;
        };
        let left_text = state.node_text(left);
        match state.node_text(operator).as_str() {
            "=" if left_text.starts_with("this.") => {
                controls.remove(&left_text);
                if construction_type(state, right).is_some_and(|name| {
                    name.strip_prefix("global::")
                        .unwrap_or(&name)
                        .starts_with(CONTROLS_NAMESPACE)
                }) {
                    controls.insert(left_text);
                }
            }
            "+=" if left.kind() == "member_access_expression" => {
                let Some(receiver) = left.child_by_field_name("expression") else {
                    continue;
                };
                if !controls.contains(&state.node_text(receiver)) {
                    continue;
                }
                let Some(handler) = handler(state, right) else {
                    continue;
                };
                let position = assignment.start_position();
                state.unresolved_refs.push(UnresolvedRef {
                    from_node_id: id.to_owned(),
                    reference_name: format!("{EVIDENCE_PREFIX}{handler}"),
                    reference_kind: EdgeKind::Uses,
                    line: position.row as u32,
                    column: position.column as u32,
                    file_path: state.file_path.clone(),
                });
            }
            _ => {}
        }
    }
}

fn construction_type(state: &ExtractionState, node: Node<'_>) -> Option<String> {
    if node.kind() != "object_creation_expression" {
        return None;
    }
    node.child_by_field_name("type")
        .map(|kind| state.node_text(kind))
}

fn handler(state: &ExtractionState, mut node: Node<'_>) -> Option<String> {
    if let Some(kind) = construction_type(state, node) {
        let kind = kind.strip_prefix("global::").unwrap_or(&kind);
        if kind != EVENT_HANDLER
            && !(kind.starts_with(CONTROLS_NAMESPACE) && kind.ends_with("EventHandler"))
        {
            return None;
        }
        let arguments = node.child_by_field_name("arguments")?;
        if arguments.named_child_count() != 1 {
            return None;
        }
        node = arguments.named_child(0)?.named_child(0)?;
    }
    match node.kind() {
        "identifier" => Some(state.node_text(node)),
        "member_access_expression"
            if node
                .child_by_field_name("expression")
                .is_some_and(|receiver| state.node_text(receiver) == "this") =>
        {
            node.child_by_field_name("name")
                .filter(|name| name.kind() == "identifier")
                .map(|name| state.node_text(name))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::errors::Result;
    use crate::tokensave::TokenSave;
    use crate::types::{EdgeKind, ResolvedBy};

    #[tokio::test]
    async fn designer_binding_is_navigable_and_removed_on_sync() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let designer = root.join("MainForm.Designer.cs");
        let fixture = include_str!("../../tests/fixtures/dotnet/MainForm.Designer.cs");
        std::fs::write(&designer, fixture)?;
        std::fs::write(
            root.join("MainForm.cs"),
            "partial class MainForm {
                void Save(object sender, System.EventArgs args) {}
                void Ambiguous(object sender, System.EventArgs args) {}
                void Ambiguous(object sender, System.Windows.Forms.MouseEventArgs args) {}
                void Decoy(object sender, System.EventArgs args) {}
            }",
        )?;
        std::fs::write(
            root.join("Other.cs"),
            "class Other { void Save(object sender, System.EventArgs args) {} }",
        )?;
        let project = TokenSave::init(root).await?;
        project.index_all().await?;
        let edges = project.db().get_edges_by_kind(EdgeKind::Uses).await?;
        let bindings: Vec<_> = edges
            .iter()
            .filter(|edge| edge.resolved_by == Some(ResolvedBy::WinFormsEvent))
            .collect();
        assert_eq!(bindings.len(), 1);
        let target = project.db().get_node_by_id(&bindings[0].target).await?;
        assert_eq!(target.as_ref().map(|node| node.name.as_str()), Some("Save"));
        assert_eq!(
            target.as_ref().map(|node| node.file_path.as_str()),
            Some("MainForm.cs")
        );
        let impact = project.get_impact_radius(&bindings[0].target, 1).await?;
        assert!(impact
            .nodes
            .iter()
            .any(|node| node.file_path == "MainForm.Designer.cs"));

        std::fs::write(
            &designer,
            fixture.replace("System.Windows.Forms.Button", "Custom.Button"),
        )?;
        project.sync().await?;
        let edges = project.db().get_edges_by_kind(EdgeKind::Uses).await?;
        assert!(edges
            .iter()
            .all(|edge| edge.resolved_by != Some(ResolvedBy::WinFormsEvent)));
        Ok(())
    }
}
