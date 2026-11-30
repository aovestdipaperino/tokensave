//! Dispatches explicitly tagged framework evidence before generic name matching.
mod constants;

use super::{
    csharp_declared_type, csharp_type_name, is_csharp, is_csharp_callable, is_csharp_data_member,
    preceding_type_token, qualified_name_without_file_prefix, xaml_reference_name,
    ReferenceResolver,
};
use crate::extraction::winforms;
use crate::types::{EdgeKind, Node, NodeKind, ResolvedBy, ResolvedRef, UnresolvedRef};

use constants::WINFORMS_CONFIDENCE;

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
    for adapter in ADAPTERS {
        if let Some(name) = (adapter.claim)(reference) {
            return Dispatch::Handled((adapter.resolve)(resolver, reference, name));
        }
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

struct Adapter {
    claim: for<'a> fn(&'a UnresolvedRef) -> Option<&'a str>,
    resolve: fn(&ReferenceResolver<'_>, &UnresolvedRef, &str) -> Option<ResolvedRef>,
}

const ADAPTERS: [Adapter; 2] = [
    Adapter {
        claim: |reference| xaml_reference_name(&reference.file_path, &reference.reference_name),
        resolve: |resolver, reference, name| resolver.resolve_xaml_reference(reference, name),
    },
    Adapter {
        claim: |reference| winforms::handler_name(&reference.reference_name),
        resolve: resolve_winforms,
    },
];

fn resolve_winforms(
    resolver: &ReferenceResolver<'_>,
    reference: &UnresolvedRef,
    name: &str,
) -> Option<ResolvedRef> {
    let companion = winforms::companion(&reference.file_path)?;
    let source = resolver
        .node_id_cache
        .get(reference.from_node_id.as_str())?;
    let (owner, _) = qualified_name_without_file_prefix(source).rsplit_once("::")?;
    let mut owned = resolver
        .name_cache
        .get(name)?
        .iter()
        .copied()
        .filter(|candidate| {
            candidate.kind == NodeKind::Method
                && (candidate.file_path == companion || candidate.file_path == reference.file_path)
                && qualified_name_without_file_prefix(candidate)
                    .rsplit_once("::")
                    .is_some_and(|(candidate_owner, _)| candidate_owner == owner)
        });
    let target = owned.next()?;
    owned.next().is_none().then(|| ResolvedRef {
        original: reference.clone(),
        target_node_id: target.id.clone(),
        confidence: WINFORMS_CONFIDENCE,
        resolved_by: ResolvedBy::WinFormsEvent.as_str().to_owned(),
    })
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
        matching.next().is_none().then(|| ResolvedRef {
            original: uref.clone(),
            target_node_id: target.id.clone(),
            confidence: 0.95,
            resolved_by: ResolvedBy::QualifiedMatch.as_str().to_string(),
        })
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
