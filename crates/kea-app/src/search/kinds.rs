//! The signs of the kinds of symbols. They are from Kea v1 (`src/pane.rs`, see `NOTICE.md`).

use rune::Icon;

macro_rules! signs {
    ($($name:ident $path:literal)*) => {
        $(static $name: Icon = Icon::svg(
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
}

/// By the names of the protocol of language servers.
pub fn sign(kind: &str) -> &'static Icon {
    match kind {
        "Function" | "Method" | "Constructor" => &CUBE,
        "Variable" => &VARIABLE,
        "Class" | "Interface" | "Struct" | "Object" | "TypeParameter" => &TYPE,
        "Enum" | "EnumMember" => &ENUM,
        "Constant" | "String" | "Number" | "Boolean" | "Array" | "Null" => &CONSTANT,
        "Module" | "Namespace" | "Package" | "File" => &MODULE,
        _ => &FIELD,
    }
}
