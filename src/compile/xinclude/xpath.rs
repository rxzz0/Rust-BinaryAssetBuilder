use crate::compile::XML_NS;
use roxmltree::{Attribute, Node, NodeType};
use std::cell::Cell;
use std::cmp::Ordering;
use std::iter;
use xpath_eval::{EvaluationContext, ExpandedName, Node as XPathNode, NodeKind, Value};

pub(super) fn evaluate<'a, 'input>(
    expression: &str,
    document: Node<'a, 'input>,
    bindings: &[(String, String)],
) -> Vec<Selection<'a, 'input>> {
    let Ok(expression) = xpath_eval::parse(expression) else {
        return Vec::new();
    };
    let unresolved_prefix = Cell::new(false);
    let namespaces = |prefix: &str| {
        if prefix == "xml" {
            return Some(XML_NS.to_owned());
        }
        let binding = bindings.iter().rev().find(|(name, _)| name == prefix);
        unresolved_prefix.set(unresolved_prefix.get() || binding.is_none());
        binding.map(|(_, uri)| uri.clone())
    };
    let mut context = EvaluationContext::new(Selection::Xml(document));
    context.namespaces = Some(&namespaces);
    match xpath_eval::evaluate(&expression, &context) {
        Ok(Value::NodeSet(mut nodes)) if !unresolved_prefix.get() => {
            nodes.sort_unstable_by(|a, b| a.document_order(*b));
            nodes
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Selection<'a, 'input: 'a> {
    Xml(Node<'a, 'input>),
    Attribute(Node<'a, 'input>, Attribute<'a, 'input>),
    Namespace(Node<'a, 'input>, &'a str, &'a str),
}

impl<'a, 'input> Selection<'a, 'input> {
    fn order_key(self) -> (u32, u8, usize, &'a str) {
        match self {
            Self::Xml(node) => (node.id().get(), 0, 0, ""),
            Self::Namespace(node, prefix, _) => (node.id().get(), 1, 0, prefix),
            Self::Attribute(node, attribute) => (node.id().get(), 2, attribute.range().start, ""),
        }
    }
}

impl PartialEq for Selection<'_, '_> {
    fn eq(&self, other: &Self) -> bool {
        self.order_key() == other.order_key()
    }
}

impl Eq for Selection<'_, '_> {}

impl<'a, 'input> XPathNode<'a> for Selection<'a, 'input> {
    fn kind(self) -> NodeKind {
        match self {
            Self::Xml(node) => match node.node_type() {
                NodeType::Root => NodeKind::Root,
                NodeType::Element => NodeKind::Element,
                NodeType::PI => NodeKind::ProcessingInstruction,
                NodeType::Comment => NodeKind::Comment,
                NodeType::Text => NodeKind::Text,
            },
            Self::Attribute(..) => NodeKind::Attribute,
            Self::Namespace(..) => NodeKind::Namespace,
        }
    }

    fn parent(self) -> Option<Self> {
        match self {
            Self::Xml(node) => node.parent().map(Self::Xml),
            Self::Attribute(owner, _) | Self::Namespace(owner, _, _) => Some(Self::Xml(owner)),
        }
    }

    fn children(self) -> impl Iterator<Item = Self> + 'a {
        let node = match self {
            Self::Xml(node) => Some(node),
            _ => None,
        };
        node.into_iter()
            .flat_map(|node| node.children().map(Self::Xml))
    }

    fn attributes(self) -> impl Iterator<Item = Self> + 'a {
        let node = match self {
            Self::Xml(node) if node.is_element() => Some(node),
            _ => None,
        };
        node.into_iter().flat_map(|node| {
            node.attributes()
                .map(move |attr| Self::Attribute(node, attr))
        })
    }

    fn namespaces(self) -> impl Iterator<Item = Self> + 'a {
        let node = match self {
            Self::Xml(node) if node.is_element() => Some(node),
            _ => None,
        };
        node.into_iter().flat_map(|node| {
            node.namespaces()
                .filter(|namespace| !namespace.uri().is_empty() && namespace.name() != Some("xml"))
                .map(move |ns| Self::Namespace(node, ns.name().unwrap_or(""), ns.uri()))
                .chain(iter::once(Self::Namespace(node, "xml", XML_NS)))
        })
    }

    fn expanded_name(self) -> Option<ExpandedName> {
        let (namespace, local) = match self {
            Self::Xml(node) if node.is_element() => {
                let tag = node.tag_name();
                (tag.namespace(), tag.name())
            }
            Self::Xml(node) => (None, node.pi()?.target),
            Self::Attribute(_, attribute) => (attribute.namespace(), attribute.name()),
            Self::Namespace(_, prefix, _) => (None, prefix),
        };
        Some(ExpandedName {
            namespace_uri: namespace.map(str::to_owned),
            local_name: local.to_owned(),
        })
    }

    fn string_value(self) -> String {
        match self {
            Self::Xml(node) if node.is_root() || node.is_element() => node
                .descendants()
                .filter(Node::is_text)
                .filter_map(|child| child.text())
                .collect(),
            Self::Xml(node) if node.is_pi() => {
                node.pi().and_then(|pi| pi.value).unwrap_or("").into()
            }
            Self::Xml(node) => node.text().unwrap_or("").into(),
            Self::Attribute(_, attribute) => attribute.value().into(),
            Self::Namespace(_, _, uri) => uri.into(),
        }
    }

    fn document_order(self, other: Self) -> Ordering {
        self.order_key().cmp(&other.order_key())
    }
}
