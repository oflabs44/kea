//! The signs of the kinds of symbols, for the picker and the completion menu. They are from Kea v1 (`src/pane.rs`, see
//! `NOTICE.md`).

use rune::Icon;

macro_rules! signs {
    ($($name:ident $path:literal)*) => {
        $(pub static $name: Icon = Icon::svg(
            concat!("kind-", stringify!($name)),
            concat!(r#"<svg viewBox="0 0 12 12"><path fill="none" stroke="currentColor" d=""#, $path, r#""/></svg>"#),
        );)*
    };
}

signs! {
    CUBE "M6 1.25l4.25 2.25v5L6 10.75 1.75 8.5v-5zM1.75 3.5 6 5.75l4.25-2.25M6 5.75v5"
    VARIABLE "M3.5 2H2v8h1.5M8.5 2H10v8H8.5M4.75 4.75l2.5 2.5M7.25 4.75l-2.5 2.5"
    FIELD "M6 1.5 10.5 6 6 10.5 1.5 6z"
    TYPE "M1.75 2h8.5v8h-8.5zM1.75 5h8.5"
    ENUM "M2 3h1M5 3h5M2 6h1M5 6h5M2 9h1M5 9h5"
    CONSTANT "M1.75 2h8.5v8h-8.5zM4 5h4M4 7h4"
    MODULE "M4.5 1.5h-1L3 2v3L2 6l1 1v3l.5.5h1M7.5 1.5h1L9 2v3l1 1-1 1v3l-.5.5h-1"
    KEYWORD "M6.5 6a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zM6.5 6h4v2M8.5 6v2"
    SNIPPET "M4 3.5 1.5 6 4 8.5M8 3.5 10.5 6 8 8.5M7 2.5l-2 7"
    TEXT "M2 3h8M2 6h8M2 9h5"
    COLOR "M6 1.5c2 2.5 3.25 4 3.25 5.75a3.25 3.25 0 0 1-6.5 0C2.75 5.5 4 4 6 1.5z"
    EVENT "M7 1.25 3 6.5h3l-1 4.25L9 5.5H6z"
    OPERATOR "M6 2v4.5M3.75 4.25h4.5M3.75 9h4.5"
    REFERENCE "M3 9l6-6M4.5 3H9v4.5"
}

/// By the names of the protocol of language servers, and the letters of Neovim (`:help complete-items`).
pub fn sign(kind: &str) -> Option<&'static Icon> {
    Some(match kind {
        "Function" | "Method" | "Constructor" | "Macro" | "f" | "d" => &CUBE,
        "Variable" | "v" => &VARIABLE,
        "Field" | "Property" | "Key" | "m" => &FIELD,
        "Class" | "Interface" | "Struct" | "Object" | "TypeParameter" | "t" => &TYPE,
        "Enum" | "EnumMember" => &ENUM,
        "Constant" | "Value" | "Unit" | "String" | "Number" | "Boolean" | "Array" | "Null" => {
            &CONSTANT
        }
        "Module" | "Namespace" | "Package" | "File" => &MODULE,
        "Keyword" => &KEYWORD,
        "Snippet" => &SNIPPET,
        "Text" => &TEXT,
        "Color" => &COLOR,
        "Event" => &EVENT,
        "Operator" => &OPERATOR,
        "Reference" => &REFERENCE,
        _ => return None,
    })
}
