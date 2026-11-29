//! Dispatches explicitly tagged framework evidence before generic name matching.
use super::{
    csharp_declared_type, csharp_type_name, is_csharp, is_csharp_callable, is_csharp_data_member,
    preceding_type_token, qualified_name_without_file_prefix, xaml_reference_name,
    ReferenceResolver,
};
use crate::types::{EdgeKind, Node, NodeKind, ResolvedBy, ResolvedRef, UnresolvedRef};

pub(super) enum Dispatch {
    Unclaimed,
    Handled(Option<ResolvedRef>),
}

/// An adapter claims its own evidence even when it cannot resolve a unique target.
pub(super) fn resolve(resolver: &ReferenceResolver<'_>, reference: &UnresolvedRef) -> Dispatch {
    if reference.reference_kind == EdgeKind::Uses
        && crate::extraction::rails_support::is_rails_evidence(&reference.reference_name)
    {
        return Dispatch::Handled(None);
    }
    if let Some(name) = xaml_reference_name(&reference.file_path, &reference.reference_name) {
        return Dispatch::Handled(resolver.resolve_xaml_reference(reference, name));
    }
    // Rails route relationships are resolved by the exact-owner rebuild pass.
    if resolver
        .node_id_cache
        .get(reference.from_node_id.as_str())
        .is_some_and(|node| node.kind == NodeKind::Route)
    {
        return Dispatch::Handled(None);
    }
    Dispatch::Unclaimed
}

impl<'a> ReferenceResolver<'a> {
    fn resolve_xaml_reference(&self, uref: &UnresolvedRef, name: &str) -> Option<ResolvedRef> {
        let (owner, member) = name
            .split_once("::")
            .map_or((name, None), |(owner, member)| (owner, Some(member)));
        if let Some(path) =
            member.filter(|path| uref.reference_kind == EdgeKind::Uses && path.contains('.'))
        {
            return self.resolve_xaml_binding_path(uref, owner, path);
        }
        let short_name = member.unwrap_or_else(|| owner.rsplit('.').next().unwrap_or(owner));
        let candidates = self.name_cache.get(short_name)?;
        let owner = owner.replace('.', "::");
        let qualified = member.map_or_else(|| owner.clone(), |member| format!("{owner}::{member}"));
        let mut matching = candidates.iter().copied().filter(|node| {
            is_csharp(&node.file_path)
                && qualified_name_without_file_prefix(node).replace('.', "::") == qualified
                && match member {
                    None => node.kind == NodeKind::Class,
                    Some(_) if uref.reference_kind == EdgeKind::Calls => {
                        is_csharp_callable(&node.kind)
                    }
                    Some(_) => is_csharp_data_member(&node.kind),
                }
        });
        let target = matching.next()?;
        return matching.next().is_none().then(|| ResolvedRef {
            original: uref.clone(),
            target_node_id: target.id.clone(),
            confidence: 0.95,
            resolved_by: ResolvedBy::QualifiedMatch.as_str().to_string(),
        });
    }

    fn resolve_xaml_binding_path(
        &self,
        reference: &UnresolvedRef,
        owner: &str,
        path: &str,
    ) -> Option<ResolvedRef> {
        let mut types = self.xaml_csharp_types(owner);
        let mut steps = path.split('.').peekable();
        while let Some(step) = steps.next() {
            let members = self.csharp_members(&types, step, is_csharp_data_member);
            let [member] = members.as_slice() else {
                return None;
            };
            if steps.peek().is_none() {
                return Some(ResolvedRef {
                    original: reference.clone(),
                    target_node_id: member.id.clone(),
                    confidence: 0.95,
                    resolved_by: ResolvedBy::QualifiedMatch.as_str().to_owned(),
                });
            }
            let signature = member.signature.as_deref()?;
            let declared = signature
                .strip_suffix(member.name.as_str())
                .filter(|prefix| prefix.ends_with(char::is_whitespace))
                .and_then(preceding_type_token)
                .or_else(|| csharp_declared_type(signature, &member.name))?;
            let declared = declared.trim_end_matches('?');
            let name = declared.strip_prefix("global::").unwrap_or(declared);
            // Reject aliases, generic containers and arrays. Their element
            // types do not identify the members exposed by the binding.
            if !name
                .split('.')
                .all(|part| csharp_type_name(part) == Some(part))
            {
                return None;
            }
            let qualified = if name.contains('.') || name != declared {
                name.to_owned()
            } else if let Some(namespace) = qualified_name_without_file_prefix(member)
                .rsplitn(3, "::")
                .nth(2)
            {
                format!("{namespace}.{name}")
            } else {
                name.to_owned()
            };
            types = self.xaml_csharp_types(&qualified);
        }
        None
    }

    fn xaml_csharp_types(&self, qualified: &str) -> Vec<&'a Node> {
        let name = qualified.rsplit(['.', ':']).next().unwrap_or(qualified);
        let normalized = qualified.replace("::", ".");
        self.csharp_types(name)
            .into_iter()
            .filter(|node| {
                qualified_name_without_file_prefix(node).replace("::", ".") == normalized
            })
            .collect()
    }
}
