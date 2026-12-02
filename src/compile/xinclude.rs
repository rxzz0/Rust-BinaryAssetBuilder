use super::{
    Compiler, SAGE_NS, WINDOWS_1252_EXTENDED, XML_NS, escape_xml, invalid, opening_tag_end,
    read_with_context, required, write_namespace_attributes,
};
use roxmltree::{Document, Node};
use std::borrow::Cow;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const XI_NS: &str = "http://www.w3.org/2001/XInclude";
// Carry inclusion provenance through reparsing without changing the asset hash.
const INCLUDED_SCRIPT: &str = "bab-included-script";

#[derive(Clone, Copy)]
enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Utf32Le,
    Utf32Be,
    Ascii,
    Latin1,
    Windows1252,
}

impl TextEncoding {
    fn parse(label: &str) -> Option<Self> {
        match label.to_ascii_lowercase().as_str() {
            "utf-8" => Some(Self::Utf8),
            "utf-16" | "utf-16le" | "unicode" => Some(Self::Utf16Le),
            "utf-16be" | "unicodefffe" => Some(Self::Utf16Be),
            "utf-32" | "utf-32le" => Some(Self::Utf32Le),
            "utf-32be" => Some(Self::Utf32Be),
            "us-ascii" | "ascii" => Some(Self::Ascii),
            "iso-8859-1" | "latin1" => Some(Self::Latin1),
            "windows-1252" => Some(Self::Windows1252),
            _ => None,
        }
    }

    fn decode(self, bytes: &[u8]) -> String {
        const BOM: &[(TextEncoding, &[u8])] = &[
            (TextEncoding::Utf32Le, b"\xff\xfe\0\0"),
            (TextEncoding::Utf32Be, b"\0\0\xfe\xff"),
            (TextEncoding::Utf8, b"\xef\xbb\xbf"),
            (TextEncoding::Utf16Le, b"\xff\xfe"),
            (TextEncoding::Utf16Be, b"\xfe\xff"),
        ];
        let (encoding, bytes) = BOM
            .iter()
            .find_map(|&(encoding, bom)| bytes.strip_prefix(bom).map(|rest| (encoding, rest)))
            .unwrap_or((self, bytes));
        match encoding {
            Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Self::Utf16Le | Self::Utf16Be => {
                let (units, remainder) = bytes.as_chunks::<2>();
                let convert = match encoding {
                    Self::Utf16Le => u16::from_le_bytes,
                    _ => u16::from_be_bytes,
                };
                char::decode_utf16(units.iter().copied().map(convert))
                    .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .chain(replacement_for_remainder(remainder))
                    .collect()
            }
            Self::Utf32Le | Self::Utf32Be => {
                let (units, remainder) = bytes.as_chunks::<4>();
                let convert = match encoding {
                    Self::Utf32Le => u32::from_le_bytes,
                    _ => u32::from_be_bytes,
                };
                units
                    .iter()
                    .map(|&unit| {
                        char::from_u32(convert(unit)).unwrap_or(char::REPLACEMENT_CHARACTER)
                    })
                    .chain(replacement_for_remainder(remainder))
                    .collect()
            }
            Self::Ascii => bytes
                .iter()
                .map(|&byte| char::from(if byte.is_ascii() { byte } else { b'?' }))
                .collect(),
            Self::Latin1 => bytes.iter().copied().map(char::from).collect(),
            Self::Windows1252 => {
                let extended: Vec<_> = WINDOWS_1252_EXTENDED.chars().collect();
                bytes
                    .iter()
                    .map(|&byte| match byte {
                        0x80..=0x9f => extended[usize::from(byte - 0x80)],
                        _ => char::from(byte),
                    })
                    .collect()
            }
        }
    }
}

fn replacement_for_remainder(remainder: &[u8]) -> Option<char> {
    (!remainder.is_empty()).then_some(char::REPLACEMENT_CHARACTER)
}

impl Compiler<'_> {
    pub(super) fn read_static_xml(&mut self, path: &Path) -> io::Result<Rc<str>> {
        let xml = read_with_context(path, fs::read_to_string)?.into();
        self.expand_xml_includes(path, xml, &mut vec![path.to_path_buf()])
    }

    fn expand_xml_includes(
        &mut self,
        path: &Path,
        xml: Rc<str>,
        chain: &mut Vec<PathBuf>,
    ) -> io::Result<Rc<str>> {
        if !xml.contains(XI_NS) {
            return Ok(xml);
        }
        let document = Document::parse(&xml).map_err(|error| invalid(path, error))?;
        let mut includes = document
            .descendants()
            .filter(|node| {
                node.tag_name().namespace() == Some(XI_NS)
                    && !node
                        .ancestors()
                        .skip(1)
                        .any(|ancestor| ancestor.tag_name().namespace() == Some(XI_NS))
            })
            .peekable();
        if includes.peek().is_none() {
            return Ok(xml);
        }
        let mut expanded = String::with_capacity(xml.len());
        let mut copied = 0;
        let mut used_fallback = false;
        for include in includes {
            let parse = include.attribute("parse").unwrap_or("xml");
            let mut children = include.children().filter(Node::is_element);
            let fallback = children.next();
            if !include.has_tag_name((XI_NS, "include"))
                || include.attributes().any(|attr| {
                    attr.namespace().is_some()
                        || !matches!(attr.name(), "href" | "parse" | "xpointer" | "encoding")
                })
                || !matches!(parse, "xml" | "text")
                || (parse == "text" && include.attribute("xpointer").is_some())
                || fallback.is_some_and(|node| !node.has_tag_name((XI_NS, "fallback")))
                || children.next().is_some()
                || include.children().any(|child| {
                    child.is_text() && child.text().is_some_and(|text| !text.trim().is_empty())
                })
            {
                return Err(invalid(path, "expected an XML xi:include"));
            }
            let href = required(include, "href", path)?;
            if href.contains('#') {
                return Err(invalid(path, "XInclude fragment selectors are unsupported"));
            }
            let range = include.range();
            expanded.push_str(&xml[copied..range.start]);
            let fragment = self.resolve(path, href).and_then(|target| {
                if parse == "text" {
                    let label = include.attribute("encoding").unwrap_or("utf-8");
                    let encoding = TextEncoding::parse(label).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::NotFound,
                            format!(
                                "{} (unsupported XInclude encoding {label:?})",
                                target.display()
                            ),
                        )
                    })?;
                    let text = encoding.decode(&read_with_context(&target, fs::read)?);
                    let mut fragment = String::new();
                    // Parsed text retains literal carriage returns from the included resource.
                    for (index, line) in text.split('\r').enumerate() {
                        if index != 0 {
                            fragment.push_str("&#xD;");
                        }
                        escape_xml(line, false, &mut fragment);
                    }
                    Ok(fragment)
                } else {
                    self.xml_fragment(path, &target, href, include, chain)
                }
            });
            match (fragment, fallback) {
                (Ok(fragment), _) => expanded.push_str(&fragment),
                (Err(error), Some(fallback)) if error.kind() == io::ErrorKind::NotFound => {
                    used_fallback = true;
                    for child in fallback.children() {
                        if child.is_element() {
                            write_fragment(child, include, None, &mut expanded);
                        } else {
                            expanded.push_str(&xml[child.range()]);
                        }
                    }
                }
                (Err(error), _) => return Err(error),
            }
            copied = range.end;
        }
        expanded.push_str(&xml[copied..]);
        if used_fallback {
            self.expand_xml_includes(path, expanded.into(), chain)
        } else {
            Ok(expanded.into())
        }
    }

    fn xml_fragment(
        &mut self,
        including: &Path,
        path: &Path,
        href: &str,
        include: Node<'_, '_>,
        chain: &mut Vec<PathBuf>,
    ) -> io::Result<String> {
        if chain.iter().any(|ancestor| ancestor == path) {
            return Err(invalid(
                including,
                format!("XInclude cycle through {}", path.display()),
            ));
        }
        if chain.len() >= 128 {
            return Err(invalid(
                including,
                "XIncludes are nested more than 128 levels",
            ));
        }
        let xml = if let Some(xml) = self.xml_fragments.get(path) {
            xml.clone()
        } else {
            let xml: Rc<str> = read_with_context(path, fs::read_to_string)?.into();
            self.xml_fragments.insert(path.to_path_buf(), xml.clone());
            xml
        };
        chain.push(path.to_path_buf());
        let xml = self.expand_xml_includes(path, xml, chain);
        chain.pop();
        let xml = xml?;
        let document = Document::parse(&xml).map_err(|error| invalid(path, error))?;
        let root = document.root_element();
        let base = if let Some((alias, relative)) = href.split_once(':') {
            format!(
                "{}:{}",
                alias.to_ascii_lowercase(),
                relative.replace('\\', "/")
            )
        } else {
            let document_dir = chain[0].parent().expect("canonical document has a parent");
            relative_xml_path(document_dir, path)
        };
        let mut expanded = String::new();
        if let Some(pointer) = include.attribute("xpointer") {
            let selected = select_elements(pointer, root)
                .ok_or_else(|| invalid(including, format!("unsupported XPointer {pointer:?}")))?;
            if selected.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "{} (XPointer {pointer:?} selected no elements in {})",
                        including.display(),
                        path.display()
                    ),
                ));
            }
            for child in selected {
                write_fragment(child, include, Some(&base), &mut expanded);
            }
        } else {
            write_fragment(root, include, Some(&base), &mut expanded);
        }
        Ok(expanded)
    }
}

fn select_elements<'a, 'input>(
    mut pointer: &str,
    root: Node<'a, 'input>,
) -> Option<Vec<Node<'a, 'input>>> {
    pointer = pointer.trim();
    let mut bindings = Vec::new();
    while let Some(declaration) = pointer.strip_prefix("xmlns(") {
        let (declaration, rest) = declaration.split_once(')')?;
        let (prefix, uri) = declaration.split_once('=')?;
        bindings.push((prefix.trim(), uri.trim()));
        pointer = rest.trim_start();
    }
    let mut parts = pointer
        .strip_prefix("xpointer(/")?
        .strip_suffix(')')?
        .split('/');
    let first = PointerStep::parse(parts.next()?, &bindings)?;
    let mut selected = Vec::new();
    if first.matches(root) && matches!(first.index, None | Some(1)) {
        selected.push(root);
    }
    for part in parts {
        let step = PointerStep::parse(part, &bindings)?;
        let mut next = Vec::new();
        for parent in selected {
            let mut children = parent.children().filter(|child| step.matches(*child));
            if let Some(index) = step.index {
                next.extend(index.checked_sub(1).and_then(|i| children.nth(i)));
            } else {
                next.extend(children);
            }
        }
        selected = next;
    }
    Some(selected)
}

struct PointerStep<'a> {
    name: &'a str,
    namespace: Option<&'a str>,
    index: Option<usize>,
}

impl<'a> PointerStep<'a> {
    fn parse(step: &'a str, bindings: &[(&str, &'a str)]) -> Option<Self> {
        let step = step.trim();
        let step = step.strip_prefix("child::").unwrap_or(step);
        let (name, index) = match step.split_once('[') {
            Some((name, index)) => (
                name.trim_end(),
                Some(index.strip_suffix(']')?.trim().parse().ok()?),
            ),
            None => (step, None),
        };
        let (name, namespace) = if let Some((prefix, name)) = name.split_once(':') {
            let (_, uri) = bindings.iter().rev().find(|(bound, _)| *bound == prefix)?;
            (name, Some(*uri))
        } else {
            (name, None)
        };
        if name != "*" {
            let mut characters = name.chars();
            let first = characters.next()?;
            if (first != '_' && !first.is_alphabetic())
                || characters.any(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'))
            {
                return None;
            }
        }
        Some(Self {
            name,
            namespace,
            index,
        })
    }

    fn matches(&self, node: Node<'_, '_>) -> bool {
        node.is_element()
            && if self.name == "*" {
                self.namespace.is_none() || node.tag_name().namespace() == self.namespace
            } else {
                node.tag_name().name() == self.name && node.tag_name().namespace() == self.namespace
            }
    }
}

fn write_fragment(
    node: Node<'_, '_>,
    include: Node<'_, '_>,
    base: Option<&str>,
    expanded: &mut String,
) {
    let input = node.document().input_text();
    let range = node.range();
    let fragment = &input[range.clone()];
    let end = opening_tag_end(fragment);
    let insert = end - usize::from(fragment.as_bytes()[end - 1] == b'/');
    expanded.push_str(&fragment[..insert]);
    if !node
        .namespaces()
        .any(|namespace| namespace.name().is_none())
        && (node.parent_element().is_none()
            || include
                .parent_element()
                .is_some_and(|parent| parent.lookup_namespace_uri(None).is_some()))
    {
        expanded.push_str(" xmlns=\"\"");
    }
    if node.parent_element().is_some() {
        let mut missing_namespaces = node
            .namespaces()
            .filter(|namespace| {
                include
                    .parent_element()
                    .and_then(|parent| parent.lookup_namespace_uri(namespace.name()))
                    != Some(namespace.uri())
            })
            .peekable();
        if missing_namespaces.peek().is_some() {
            let name_end = fragment
                .find(|character: char| character.is_whitespace() || matches!(character, '/' | '>'))
                .expect("parsed XML element name");
            let mut local = String::new();
            let mut cursor = range.start + name_end;
            for attribute in node.attributes() {
                write_namespace_attributes(
                    node,
                    None,
                    &input[cursor..attribute.range().start],
                    &mut local,
                );
                cursor = attribute.range().end;
            }
            write_namespace_attributes(
                node,
                None,
                &input[cursor..range.start + insert],
                &mut local,
            );
            for namespace in missing_namespaces {
                let name = namespace.name().map_or_else(
                    || " xmlns=\"".to_owned(),
                    |prefix| format!(" xmlns:{prefix}=\""),
                );
                if !local.contains(&name) {
                    expanded.push_str(&name);
                    escape_xml(namespace.uri(), true, expanded);
                    expanded.push('"');
                }
            }
        }
    }
    if let Some(base) = base
        && node.attribute((XML_NS, "base")).is_none()
    {
        expanded.push_str(" xml:base=\"");
        escape_xml(base, true, expanded);
        expanded.push('"');
    }
    let mut copied = range.start + insert;
    for script in node.descendants().filter(|child| {
        base.is_some()
            && child.has_tag_name((SAGE_NS, "Script"))
            && (child
                .parent_element()
                .is_some_and(|parent| parent.has_tag_name((SAGE_NS, "AnimationState")))
                || (*child == node
                    && include
                        .parent_element()
                        .is_some_and(|parent| parent.has_tag_name((SAGE_NS, "AnimationState")))))
    }) {
        let source = &input[script.range()];
        let tag_end = opening_tag_end(source) + 1;
        let contents = &source[tag_end..];
        if (contents.contains('\r') || contents.contains("<![CDATA["))
            && !has_included_script_marker(script)
        {
            let end = script.range().start + tag_end;
            expanded.push_str(&input[copied..end]);
            expanded.push_str("<?");
            expanded.push_str(INCLUDED_SCRIPT);
            expanded.push_str("?>");
            copied = end;
        }
    }
    expanded.push_str(&input[copied..range.end]);
}

pub(super) fn has_included_script_marker(script: Node<'_, '_>) -> bool {
    script.has_tag_name((SAGE_NS, "Script"))
        && script
            .first_child()
            .and_then(|child| child.pi())
            .is_some_and(|pi| pi.target == INCLUDED_SCRIPT && pi.value.is_none())
}

pub(super) fn script_text<'a>(node: Node<'a, '_>) -> impl Iterator<Item = Cow<'a, str>> {
    let included = has_included_script_marker(node);
    node.children().filter(Node::is_text).map(move |child| {
        if !included {
            return Cow::Borrowed(child.text().expect("XML text node"));
        }
        // EA's XInclude reader keeps physical CRs in the script value.
        // Preserve the original text and CDATA in the XML used for hashing.
        let input = node.document().input_text();
        let end = child.next_sibling().map_or_else(
            || node.range().start + input[node.range()].rfind("</").unwrap(),
            |next| next.range().start,
        );
        let source = &input[child.range().start..end];
        if !source.contains('\r') {
            return Cow::Borrowed(child.text().expect("XML text node"));
        }
        let mut escaped = String::from("<text>");
        let mut rest = source;
        while let Some((text, cdata)) = rest.split_once("<![CDATA[") {
            escaped.push_str(&text.replace('\r', "&#13;"));
            let (content, after) = cdata.split_once("]]>").expect("parsed XML CDATA");
            escaped.push_str("<![CDATA[");
            escaped.push_str(&content.replace('\r', "]]>&#13;<![CDATA["));
            escaped.push_str("]]>");
            rest = after;
        }
        escaped.push_str(&rest.replace('\r', "&#13;"));
        escaped.push_str("</text>");
        let document = Document::parse(&escaped).expect("script text from parsed XML");
        Cow::Owned(
            document
                .root_element()
                .text()
                .unwrap_or_default()
                .to_owned(),
        )
    })
}

fn relative_xml_path(directory: &Path, file: &Path) -> String {
    let mut directory = directory.components().peekable();
    let mut file = file.components().peekable();
    while directory.peek().is_some() && directory.peek() == file.peek() {
        directory.next();
        file.next();
    }
    let mut result = PathBuf::new();
    for _ in directory {
        result.push("..");
    }
    result.extend(file);
    result.to_string_lossy().replace('\\', "/")
}
