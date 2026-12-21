//! Minimal zero-dependency XML helpers and URL percent-encoder tailored to the
//! Denon/Marantz Web Setup XML payloads (`docs/denon-web-spec.md`).

/// Display visibility reported by Denon Web Setup attributes (`display="1|2|3"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DisplayState {
    /// `display="1"` — hidden / not applicable.
    Hidden,
    /// `display="2"` — visible but greyed out / read-only.
    ReadOnly,
    /// `display="3"` (or attribute omitted) — active and editable.
    Editable,
}

impl DisplayState {
    pub fn from_attr(attr: Option<&str>) -> Self {
        match attr {
            Some("1") => Self::Hidden,
            Some("2") => Self::ReadOnly,
            _ => Self::Editable,
        }
    }

    pub fn is_editable(self) -> bool {
        self == Self::Editable
    }
}

/// One parsed `<Tag attr="val">text</Tag>` element (or self-closing `<Tag .../>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element<'a> {
    pub attrs: &'a str,
    pub body: &'a str,
}

impl<'a> Element<'a> {
    pub fn attr(&self, name: &str) -> Option<&'a str> {
        extract_attr(self.attrs, name)
    }

    pub fn display(&self) -> DisplayState {
        DisplayState::from_attr(self.attr("display"))
    }

    pub fn text(&self) -> String {
        unescape_xml(self.body.trim())
    }
}

/// Find the first `<tag ...>...</tag>` or `<tag .../>` in `xml`.
pub fn find_tag<'a>(xml: &'a str, tag: &str) -> Option<Element<'a>> {
    find_all_tags(xml, tag).into_iter().next()
}

/// Find all non-overlapping `<tag ...>...</tag>` or `<tag .../>` elements in `xml`.
pub fn find_all_tags<'a>(xml: &'a str, tag: &str) -> Vec<Element<'a>> {
    let open_needle = format!("<{tag}");
    let close_needle = format!("</{tag}>");
    let mut out = Vec::new();
    let mut pos = 0usize;

    while let Some(rel) = xml[pos..].find(&open_needle) {
        let start = pos + rel;
        let after_name = start + open_needle.len();
        // Ensure exact tag name boundary (`>`, `/`, or ASCII whitespace).
        let next_b = xml.as_bytes().get(after_name).copied();
        if !matches!(next_b, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = xml[after_name..].find('>') else { break };
        let gt = after_name + gt_rel;
        let raw_attrs = &xml[after_name..gt];
        if let Some(trimmed) = raw_attrs.strip_suffix('/') {
            out.push(Element { attrs: trimmed.trim(), body: "" });
            pos = gt + 1;
            continue;
        }
        let content_start = gt + 1;
        let Some(close_rel) = xml[content_start..].find(&close_needle) else { break };
        let content_end = content_start + close_rel;
        out.push(Element {
            attrs: raw_attrs.trim(),
            body: &xml[content_start..content_end],
        });
        pos = content_end + close_needle.len();
    }
    out
}

/// Extract text content of the first `<tag>...</tag>` in `xml`.
pub fn tag_text(xml: &str, tag: &str) -> Option<String> {
    find_tag(xml, tag).map(|e| e.text()).filter(|s| !s.is_empty())
}

/// Extract attribute value `name="value"` from a raw XML attribute slice.
pub fn extract_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = attrs.find(&needle)? + needle.len();
    let end = attrs[start..].find('"')?;
    Some(&attrs[start..start + end])
}

/// Escape text for safe inclusion inside an XML element or attribute.
pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Unescape standard XML character entities.
pub fn unescape_xml(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Build `<tag>body</tag>` (with raw pre-built inner XML).
pub fn elem(tag: &str, inner_xml: &str) -> String {
    format!("<{tag}>{inner_xml}</{tag}>")
}

/// Build `<tag attr="val">body</tag>`.
pub fn elem_attr(tag: &str, attr_name: &str, attr_val: &str, inner_xml: &str) -> String {
    format!("<{tag} {attr_name}=\"{}\">{inner_xml}</{tag}>", escape_xml(attr_val))
}

/// Percent-encode a string for Denon's `data=` query parameter (matches JS `encodeURIComponent`).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_self_closing_and_nested_tags_with_exact_name_boundaries() {
        let xml = r#"<Audyssey><MultEQ group="3" display="3">1</MultEQ><DynamicEQ display="3" gray="0">2</DynamicEQ><DiracLive display="1"/></Audyssey>"#;
        let eq = find_tag(xml, "MultEQ").unwrap();
        assert_eq!(eq.text(), "1");
        assert_eq!(eq.attr("group"), Some("3"));
        assert_eq!(eq.display(), DisplayState::Editable);

        let dl = find_tag(xml, "DiracLive").unwrap();
        assert_eq!(dl.display(), DisplayState::Hidden);
        assert_eq!(dl.text(), "");
    }
}
