//! Reading XML with quick-xml, in one pass (feature `xml`): a walk over the
//! elements that hands each element's start, text and end to a closure, with
//! the names of the open elements. Names are local names (prefixes dropped);
//! text is unescaped and trimmed. Nothing of the document is kept beyond the
//! closure's own state.
//!
//! Limits: elements nest at most [`MAX_DEPTH`] deep; the caller bounds the
//! document's size. quick-xml expands no entities a document declares.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

pub const MAX_DEPTH: usize = 32;

/// What the walk sees.
pub enum Item<'e> {
    /// An element starts; its attributes through [`attr`].
    Open(&'e BytesStart<'e>),
    /// The text of the innermost open element (not empty).
    Text(&'e str),
    /// The innermost open element ends.
    Close,
}

/// Walks `doc`. `f` gets the names of the open elements (the innermost
/// last) and the item, and returns `false` to stop early.
pub fn walk(doc: &str, mut f: impl FnMut(&[String], Item<'_>) -> bool) -> Result<(), String> {
    let mut r = Reader::from_str(doc);
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        let ev = r.read_event().map_err(|e| format!("not well-formed XML: {e}"))?;
        match ev {
            Event::Start(e) => {
                text.clear();
                if path.len() >= MAX_DEPTH {
                    return Err(format!("elements nest deeper than {MAX_DEPTH}"));
                }
                path.push(e.local_name().as_ref().to_owned());
                if !f(&path, Item::Open(&e)) {
                    return Ok(());
                }
            }
            Event::Empty(e) => {
                text.clear();
                if path.len() >= MAX_DEPTH {
                    return Err(format!("elements nest deeper than {MAX_DEPTH}"));
                }
                path.push(e.local_name().as_ref().to_owned());
                if !f(&path, Item::Open(&e)) || !f(&path, Item::Close) {
                    return Ok(());
                }
                path.pop();
            }
            Event::End(_) => {
                let t = text.trim();
                if !t.is_empty() && !f(&path, Item::Text(t)) {
                    return Ok(());
                }
                text.clear();
                if !f(&path, Item::Close) {
                    return Ok(());
                }
                path.pop();
            }
            Event::Text(t) => text.push_str(&t.xml10_content()),
            Event::CData(c) => text.push_str(&c.xml10_content()),
            Event::GeneralRef(g) => {
                if let Ok(Some(c)) = g.resolve_char_ref() {
                    text.push(c);
                } else {
                    let name = g.xml10_content();
                    match quick_xml::escape::resolve_predefined_entity(&name) {
                        Some(s) => text.push_str(s),
                        None => {
                            text.push('&');
                            text.push_str(&name);
                            text.push(';');
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !path.is_empty() {
        return Err("the document ends inside an element".into());
    }
    Ok(())
}

/// The value of attribute `key` (by local name), unescaped.
pub fn attr(e: &BytesStart<'_>, key: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == key)
        .and_then(|a| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned())
        })
}

/// Text escaped for XML content or an attribute.
pub fn escape(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

/// Keeps at most `max` characters of `s`.
pub fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_owned(),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(doc: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        walk(doc, |path, item| {
            out.push(match item {
                Item::Open(e) => format!(
                    "<{}{}",
                    path.join("/"),
                    attr(e, "val").map(|v| format!(" val={v}")).unwrap_or_default()
                ),
                Item::Text(t) => format!("{}={t}", path.last().map(String::as_str).unwrap_or("")),
                Item::Close => format!(">{}", path.last().map(String::as_str).unwrap_or("")),
            });
            true
        })?;
        Ok(out)
    }

    #[test]
    fn elements_text_and_attributes() {
        let doc = r#"<?xml version="1.0"?><s:Envelope xmlns:s="x"><s:Body><a>Tom &amp; Jerry &#x263A;</a>
            <b val="&lt;x&gt;"/><c><![CDATA[<raw>]]></c></s:Body></s:Envelope>"#;
        assert_eq!(
            items(doc).unwrap(),
            [
                "<Envelope",
                "<Envelope/Body",
                "<Envelope/Body/a",
                "a=Tom & Jerry \u{263A}",
                ">a",
                "<Envelope/Body/b val=<x>",
                ">b",
                "<Envelope/Body/c",
                "c=<raw>",
                ">c",
                ">Body",
                ">Envelope"
            ]
        );
    }

    #[test]
    fn bad_documents_are_refused() {
        assert!(items("<a><b></a>").is_err());
        assert!(items("<a>").is_err());
        let deep = "<a>".repeat(MAX_DEPTH + 1) + &"</a>".repeat(MAX_DEPTH + 1);
        assert!(items(&deep).is_err());
        // A declared entity is not expanded.
        let bomb = r#"<!DOCTYPE x [<!ENTITY a "aaaaaaaa">]><x>&a;&a;</x>"#;
        assert_eq!(items(bomb).unwrap(), ["<x", "x=&a;&a;", ">x"]);
    }

    #[test]
    fn escaping_and_cutting() {
        assert_eq!(escape("a<b & \"c\""), "a&lt;b &amp; &quot;c&quot;");
        assert_eq!(cut("Grüße", 3), "Grü");
        assert_eq!(cut("ab", 3), "ab");
    }
}
