use super::{HelpLink, help_link};
use wasm_bindgen::JsCast;
use web_sys::{DomParser, Element, SupportedType, js_sys};

// Package authors control help pages. Keep text structure only, without scripts, styles or ids.
pub(crate) const ELEMENTS: &[&str] = &[
    "a",
    "abbr",
    "b",
    "blockquote",
    "br",
    "code",
    "dd",
    "div",
    "dl",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "kbd",
    "li",
    "ol",
    "p",
    "pre",
    "samp",
    "small",
    "span",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tr",
    "ul",
    "var",
];

pub fn render(target: &Element, package: &str, html: &str, has_examples: bool) {
    let page = DomParser::new()
        .unwrap()
        .parse_from_string(html, SupportedType::TextHtml)
        .unwrap();
    let body = page.body().unwrap();
    // Rd2HTML wraps the article in its own main element. The workbench already has one.
    let root = body.query_selector("main").unwrap().unwrap_or(body.into());
    let nodes = root.query_selector_all("*").unwrap();
    for i in 0..nodes.length() {
        let node: Element = nodes.item(i).unwrap().unchecked_into();
        if !ELEMENTS.contains(&node.tag_name().to_ascii_lowercase().as_str()) {
            node.remove();
            continue;
        }
        let href = node
            .tag_name()
            .eq_ignore_ascii_case("a")
            .then(|| node.get_attribute("href"))
            .flatten();
        for name in node.get_attribute_names() {
            node.remove_attribute(&name.as_string().unwrap()).unwrap();
        }
        if let Some(href) = href {
            link(&node, package, &href, has_examples);
        }
    }
    target.set_text_content(None);
    while let Some(child) = root.first_child() {
        target.append_child(&child).unwrap();
    }
    target.set_scroll_top(0);
}

fn link(node: &Element, package: &str, href: &str, has_examples: bool) {
    if href.starts_with("../Example/") {
        if has_examples {
            node.set_attribute("href", "#").unwrap();
            node.set_attribute("data-run-examples", "true").unwrap();
        } else {
            node.remove();
        }
    } else if href.starts_with("https://") || href.starts_with("http://") {
        node.set_attribute("href", href).unwrap();
    } else if let Some(parsed) = help_link(package, href) {
        match parsed {
            HelpLink::Topic(package, topic) => {
                if let Ok(topic) = js_sys::decode_uri_component(topic) {
                    node.set_attribute("href", "#").unwrap();
                    node.set_attribute("data-package", package).unwrap();
                    node.set_attribute("data-topic", &String::from(topic))
                        .unwrap();
                }
            }
            HelpLink::Vignette(package, item) => {
                if let Ok(item) = js_sys::decode_uri_component(item) {
                    node.set_attribute("href", "#").unwrap();
                    node.set_attribute("data-package", package).unwrap();
                    node.set_attribute("data-vignette", &String::from(item))
                        .unwrap();
                }
            }
        }
    }
}
