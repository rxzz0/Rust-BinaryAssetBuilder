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

#[cfg(windows)]
mod code_page;
mod xpath;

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
    #[cfg(windows)]
    CodePage(u32),
}

impl TextEncoding {
    fn parse(label: &str) -> Option<Self> {
        let label = label.to_ascii_lowercase();
        match label.as_str() {
            "utf-8" => Some(Self::Utf8),
            "utf-16" | "utf-16le" | "unicode" => Some(Self::Utf16Le),
            "utf-16be" | "unicodefffe" => Some(Self::Utf16Be),
            "utf-32" | "utf-32le" => Some(Self::Utf32Le),
            "utf-32be" => Some(Self::Utf32Be),
            "us-ascii" | "ascii" => Some(Self::Ascii),
            "iso-8859-1" | "latin1" => Some(Self::Latin1),
            "windows-1252" => Some(Self::Windows1252),
            #[cfg(windows)]
            _ => code_page::number(&label).map(Self::CodePage),
            #[cfg(not(windows))]
            _ => None,
        }
    }

    fn decode(self, bytes: &[u8]) -> Option<String> {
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
        Some(match encoding {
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
            #[cfg(windows)]
            Self::CodePage(number) => return code_page::decode(number, bytes),
        })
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
                    let unavailable = || {
                        io::Error::new(
                            io::ErrorKind::NotFound,
                            format!(
                                "{} (unsupported XInclude encoding {label:?})",
                                target.display()
                            ),
                        )
                    };
                    let encoding = TextEncoding::parse(label).ok_or_else(unavailable)?;
                    let text = encoding
                        .decode(&read_with_context(&target, fs::read)?)
                        .ok_or_else(unavailable)?;
                    let mut fragment = String::new();
                    write_included_text(&text, &mut fragment);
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
            let document_dir = including.parent().expect("canonical document has a parent");
            relative_xml_path(document_dir, path)
        };
        let mut expanded = String::new();
        if let Some(pointer) = include.attribute("xpointer") {
            let selected = select_nodes(pointer, document.root()).unwrap_or_default();
            if selected.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "{} (XPointer {pointer:?} selected no nodes in {})",
                        including.display(),
                        path.display()
                    ),
                ));
            }
            for selection in selected {
                let xpath::Selection::Xml(node) = selection else {
                    return Err(invalid(
                        including,
                        "XPointer selected an attribute or namespace",
                    ));
                };
                match node.node_type() {
                    roxmltree::NodeType::Root => {
                        for child in node.children() {
                            expanded.push_str(&xml[child.range()]);
                        }
                    }
                    roxmltree::NodeType::Element => {
                        write_fragment(node, include, Some(&base), &mut expanded);
                    }
                    roxmltree::NodeType::Text => {
                        write_included_text(&included_text(node), &mut expanded);
                    }
                    roxmltree::NodeType::PI | roxmltree::NodeType::Comment => {
                        expanded.push_str(&xml[node.range()]);
                    }
                }
            }
        } else {
            write_fragment(root, include, Some(&base), &mut expanded);
        }
        Ok(expanded)
    }
}

enum PointerPart<'a> {
    Namespace(String, String),
    Element(Vec<usize>),
    XPath(Cow<'a, str>),
}

fn select_nodes<'a, 'input>(
    pointer: &str,
    document: Node<'a, 'input>,
) -> Option<Vec<xpath::Selection<'a, 'input>>> {
    let parts = parse_pointer(pointer)?;
    let mut bindings = Vec::new();
    for part in parts {
        let selected = match part {
            PointerPart::Namespace(prefix, uri) => {
                bindings.push((prefix, uri));
                continue;
            }
            PointerPart::Element(indices) => indices
                .into_iter()
                .try_fold(document, |parent, index| {
                    parent.children().filter(Node::is_element).nth(index)
                })
                .map(xpath::Selection::Xml)
                .into_iter()
                .collect(),
            PointerPart::XPath(expression) => xpath::evaluate(&expression, document, &bindings),
        };
        if !selected.is_empty() {
            return Some(selected);
        }
    }
    Some(Vec::new())
}

fn parse_pointer(mut pointer: &str) -> Option<Vec<PointerPart<'_>>> {
    let mut parts = Vec::new();
    while !pointer.is_empty() {
        let (scheme, tail) = pointer.split_once('(')?;
        if !scheme.split(':').all(is_pointer_name) || scheme.matches(':').count() > 1 {
            return None;
        }
        let (data, rest) = pointer_scheme_data(tail)?;
        match scheme {
            "xmlns" => {
                if let Some((prefix, uri)) = data.split_once('=') {
                    let prefix = prefix.trim_end_matches(is_pointer_space);
                    let uri = uri.trim_start_matches(is_pointer_space);
                    if !is_pointer_name(prefix)
                        || prefix == "xmlns"
                        || (prefix == "xml" && uri != XML_NS)
                    {
                        return None;
                    }
                    parts.push(PointerPart::Namespace(prefix.to_owned(), uri.to_owned()));
                }
            }
            "element" if !data.is_empty() => {
                let (identifier, indices) = data.split_once('/').unwrap_or((&data, ""));
                if !identifier.is_empty() && !is_pointer_name(identifier) {
                    return None;
                }
                let indices = if data.contains('/') {
                    indices
                        .split('/')
                        .map(|index| {
                            if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit())
                            {
                                return None;
                            }
                            usize::try_from(index.parse::<i32>().ok()?.checked_sub(1)?).ok()
                        })
                        .collect::<Option<Vec<_>>>()?
                } else {
                    Vec::new()
                };
                // EA's document reader does not treat ordinary id or xml:id attributes as XML IDs.
                if identifier.is_empty() {
                    parts.push(PointerPart::Element(indices));
                }
            }
            "xpointer" | "xpath1" => parts.push(PointerPart::XPath(data)),
            _ => {}
        }
        pointer = rest.trim_start_matches(is_pointer_space);
    }
    Some(parts)
}

fn is_pointer_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first == '_' || first.is_alphabetic())
        && characters.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn is_pointer_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n')
}

fn pointer_scheme_data(tail: &str) -> Option<(Cow<'_, str>, &str)> {
    let mut depth = 1;
    let mut escapes = tail.char_indices();
    let mut copied = 0;
    let mut data = String::new();
    while let Some((index, character)) = escapes.next() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let value = if copied == 0 {
                        Cow::Borrowed(&tail[..index])
                    } else {
                        data.push_str(&tail[copied..index]);
                        Cow::Owned(data)
                    };
                    return Some((value, &tail[index + 1..]));
                }
            }
            '^' => {
                let (next, character) = escapes.next()?;
                if !matches!(character, '(' | ')' | '^') {
                    return None;
                }
                data.push_str(&tail[copied..index]);
                data.push(character);
                copied = next + 1;
            }
            _ => {}
        }
    }
    None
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
    let existing_base = node.attribute_node((XML_NS, "base"));
    if let (Some(base), Some(attribute)) = (base, existing_base) {
        let value = attribute.range_value();
        expanded.push_str(&input[range.start..value.start - 1]);
        expanded.push('"');
        escape_xml(&rebase_xml_path(base, attribute.value()), true, expanded);
        expanded.push('"');
        expanded.push_str(&input[value.end + 1..range.start + insert]);
    } else {
        expanded.push_str(&fragment[..insert]);
    }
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
                let prefix = namespace.name();
                include
                    .parent_element()
                    .and_then(|parent| parent.lookup_namespace_uri(prefix))
                    != Some(namespace.uri())
                    && (base.is_none()
                        || prefix.is_none_or(|prefix| uses_prefix(node, prefix, namespace.uri())))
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
        && existing_base.is_none()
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

fn uses_prefix(node: Node<'_, '_>, prefix: &str, uri: &str) -> bool {
    // EA's XPointer reader retains explicit declarations on the selected node,
    // but does not copy unused declarations from ancestors of that node.
    let input = node.document().input_text();
    let has_prefix = |name: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|tail| tail.starts_with(':'))
    };
    node.descendants()
        .filter(|child| child.is_element() && child.lookup_namespace_uri(Some(prefix)) == Some(uri))
        .any(|child| {
            has_prefix(&input[child.range().start + 1..])
                || child
                    .attributes()
                    .any(|attribute| has_prefix(&input[attribute.range_qname()]))
        })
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
        if included {
            included_text(child)
        } else {
            Cow::Borrowed(child.text().expect("XML text node"))
        }
    })
}

fn write_included_text(text: &str, output: &mut String) {
    // Keep literal carriage returns when the expanded XML is parsed again.
    for (index, line) in text.split('\r').enumerate() {
        if index != 0 {
            output.push_str("&#xD;");
        }
        escape_xml(line, false, output);
    }
}

fn included_text<'a>(node: Node<'a, '_>) -> Cow<'a, str> {
    let input = node.document().input_text();
    let parent = node
        .parent_element()
        .expect("XML text has an element parent");
    let end = node.next_sibling().map_or_else(
        || parent.range().start + input[parent.range()].rfind("</").unwrap(),
        |next| next.range().start,
    );
    let source = &input[node.range().start..end];
    if !source.contains('\r') {
        return Cow::Borrowed(node.text().expect("XML text node"));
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
    let document = Document::parse(&escaped).expect("text from parsed XML");
    Cow::Owned(
        document
            .root_element()
            .text()
            .unwrap_or_default()
            .to_owned(),
    )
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

fn rebase_xml_path<'a>(base: &'a str, value: &'a str) -> Cow<'a, str> {
    if value.contains(':') || value.starts_with('/') {
        return Cow::Borrowed(value);
    }
    if value.is_empty() {
        return Cow::Borrowed(base);
    }
    let (scheme, path) = base
        .find(':')
        .map_or(("", base), |end| base.split_at(end + 1));
    let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
    let mut parts = Vec::new();
    for part in directory.split('/').chain(value.split('/')) {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|&last| last != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    Cow::Owned(format!("{scheme}{}", parts.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xpointer_tries_valid_parts_in_order() {
        let document = Document::parse(
            r#"<Fragment xmlns="uri:ea.com:eala:asset">
                <!-- element child indices skip this comment -->
                <Video id="first"/>
                <Group><Video id="nested" xml:id="explicit"/></Group>
                <Video id="last"/>
            </Fragment>"#,
        )
        .unwrap();
        let cases: &[(&str, &[&str])] = &[
            ("element(/01/02/1)", &["nested"]),
            ("element(/1/0) element(/1/1)", &[]),
            ("element(/1/1) bad(", &[]),
            ("other(a^(b^)) element(/1/4) element(/1/1)", &["first"]),
            ("other(a^+b) element(/1/1)", &[]),
            ("xpointer(id('explicit')) element(/1/1)", &["first"]),
            ("xpointer(//*[@id='first'] | //missing:Video)", &[]),
            (
                "xpath1(//*[@id='last'] | //*[@id='first'])",
                &["first", "last"],
            ),
            (
                "xmlns(n=uri:ea.com:eala:asset) xpointer((//n:Video)[last()])",
                &["last"],
            ),
        ];
        for &(pointer, expected) in cases {
            let selected: Vec<_> = select_nodes(pointer, document.root())
                .unwrap_or_default()
                .into_iter()
                .map(|node| match node {
                    xpath::Selection::Xml(node) => node.attribute("id").unwrap(),
                    _ => panic!("expected an element"),
                })
                .collect();
            assert_eq!(selected, expected, "{pointer}");
        }
    }
}
