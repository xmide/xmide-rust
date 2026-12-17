//! The tests and the modules written in one file, found in its tokens. They are enough: what
//! matters is at the level of the items, and a function that is half written does not hide
//! the others, as it would if the file was parsed.

use std::iter::Peekable;

use proc_macro2::{Delimiter, TokenStream, TokenTree, token_stream::IntoIter};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// A function with an attribute `#[test]`, or that ends so, as `#[tokio::test]`. The first
    /// line is 0.
    Test { name: String, line: u32 },
    Module {
        name: String,
        line: u32,
        /// Where its attribute `#[path]` says it is.
        path: Option<String>,
        /// What is in it, if it is written here and not in a file of its own.
        items: Option<Vec<Item>>,
    },
}

/// The tests and the modules in the text of a file. `None` if its tokens cannot be told, as
/// with a brace that is not closed.
pub fn items(text: &str) -> Option<Vec<Item>> {
    // A line for the shell is not Rust.
    let text = match text.starts_with("#!") && !text.starts_with("#![") {
        true => format!("//{text}"),
        false => text.to_owned(),
    };
    let items = text.parse().ok().map(items_in);
    // The library keeps the text of all it read, for the lines, until it is told not to.
    proc_macro2::extra::invalidate_current_thread_spans();
    items
}

fn items_in(tokens: TokenStream) -> Vec<Item> {
    let mut items = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    // What the attributes before an item say of it.
    let (mut is_test, mut path) = (false, None);
    while let Some(token) = tokens.next() {
        match &token {
            TokenTree::Punct(punct) if punct.as_char() == '#' => {
                // One of the file has a `!`, and is of no item.
                if let Some(TokenTree::Group(attribute)) = tokens.peek() {
                    let attribute = Attribute::of(attribute.stream());
                    is_test |= attribute.name == "test";
                    path = attribute.path.or(path);
                }
                tokens.next();
            }
            TokenTree::Ident(word) if word == "fn" || word == "mod" => {
                let line = word.span().start().line.saturating_sub(1);
                let line = u32::try_from(line).unwrap_or(u32::MAX);
                // Without a name it is a type, as in `type Callback = fn();`.
                let Some(name) = name(&mut tokens) else {
                    continue;
                };
                if word == "mod" {
                    let items_of = match tokens.next() {
                        Some(TokenTree::Group(body)) => Some(items_in(body.stream())),
                        _ => None,
                    };
                    let path = path.take();
                    items.push(Item::Module {
                        name,
                        line,
                        path,
                        items: items_of,
                    });
                } else if is_test {
                    items.push(Item::Test { name, line });
                }
                (is_test, path) = (false, None);
            }
            // The end of an item, so that its attributes are not taken for the next one's.
            TokenTree::Punct(punct) if punct.as_char() == ';' => (is_test, path) = (false, None),
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                (is_test, path) = (false, None);
            }
            _ => {}
        }
    }
    items
}

fn name(tokens: &mut Peekable<IntoIter>) -> Option<String> {
    let Some(TokenTree::Ident(name)) = tokens.peek() else {
        return None;
    };
    let name = name.to_string();
    tokens.next();
    Some(name)
}

struct Attribute {
    /// The last part of its name: `test` for `tokio::test`.
    name: String,
    /// The text of `path = "..."`.
    path: Option<String>,
}

impl Attribute {
    fn of(tokens: TokenStream) -> Self {
        let (mut name, mut path) = (String::new(), None);
        for token in tokens {
            match token {
                TokenTree::Ident(part) => name = part.to_string(),
                TokenTree::Punct(punct) if matches!(punct.as_char(), ':' | '=') => {}
                TokenTree::Literal(text) if name == "path" => {
                    let text = text.to_string();
                    let text = text.trim_start_matches('r').trim_matches(['#', '"']);
                    path = Some(text.to_owned());
                }
                // Its arguments.
                _ => break,
            }
        }
        Self { name, path }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test(name: &str, line: u32) -> Item {
        let name = name.into();
        Item::Test { name, line }
    }

    fn module(name: &str, line: u32, path: Option<&str>, items: Option<Vec<Item>>) -> Item {
        Item::Module {
            name: name.into(),
            line,
            path: path.map(Into::into),
            items,
        }
    }

    #[test]
    fn the_tests_have_their_lines_and_modules() {
        let text = r##"#![allow(dead_code)]
mod cart;
#[path = "../common/mod.rs"]
mod common;

/// #[test] in a comment
fn no_test() { let text = "#[test] fn in_text() {}"; }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "{")]
    fn adds_up() {}

    #[tokio::test(flavor = "multi_thread")]
    pub(crate) async fn waits() -> Result<(), Error> {}

    mod deep { #[test] fn inside() {} }

    fn helper() {}
}
"##;
        let deep = module("deep", 19, None, Some(vec![test("inside", 19)]));
        let inside = vec![test("adds_up", 14), test("waits", 17), deep];
        let expected = [
            module("cart", 1, None, None),
            module("common", 3, Some("../common/mod.rs"), None),
            module("tests", 9, None, Some(inside)),
        ];
        assert_eq!(items(text).unwrap(), expected);
        // The lines of another file start again.
        assert_eq!(items("#[test] fn a() {}").unwrap(), [test("a", 0)]);
    }

    #[test]
    fn an_attribute_is_only_of_its_item() {
        let text = "#[test] struct A;\nfn b() {}\n#[test] struct C {}\nfn d() {}
            type E = fn();\n#[test_case(1)] fn f() {}\n#[cfg(test)] fn g() {}";
        assert_eq!(items(text).unwrap(), []);
    }

    #[test]
    fn a_file_being_written_still_has_its_tests() {
        let half = "fn half() -> { let x = }\n#[test] fn whole() {}";
        assert_eq!(items(half).unwrap(), [test("whole", 1)]);
        assert_eq!(items("mod tests {"), None);
        let script = "#!/usr/bin/env run-cargo-script\n#[test] fn runs() {}";
        assert_eq!(items(script).unwrap(), [test("runs", 1)]);
    }
}
