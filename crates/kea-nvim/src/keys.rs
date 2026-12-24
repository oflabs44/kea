//! Keys as Neovim writes them, see `:help key-notation`.

/// A text as keys that type it, each character for itself.
pub fn typed(text: &str) -> String {
    text.replace('<', "<lt>")
}

/// A key by the name that Kea has for it, such as `ctrl+c` or `pageup`.
pub fn named(name: &str) -> String {
    let mut modifiers = String::new();
    let mut rest = name;
    // A `+` at the end is the key itself, as in `ctrl++`.
    while let Some((first, after)) = rest.split_once('+').filter(|(_, after)| !after.is_empty()) {
        modifiers += match &*first.to_ascii_lowercase() {
            "ctrl" => "C-",
            "alt" => "M-",
            "shift" => "S-",
            "super" => "D-",
            _ => break,
        };
        rest = after;
    }
    let key = match &*rest.to_ascii_lowercase() {
        "enter" => "CR",
        "tab" => "Tab",
        "escape" | "esc" => "Esc",
        "space" | " " => "Space",
        "backspace" => "BS",
        "delete" => "Del",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        "<" => "lt",
        function if is_function(function) => {
            return format!("<{modifiers}{}>", function.to_uppercase());
        }
        _ if modifiers.is_empty() => return rest.to_owned(),
        // Shift and a letter is the large letter. Neovim takes `<S-a>` for something else.
        _ if modifiers == "S-" => return rest.to_uppercase(),
        _ => rest,
    };
    format!("<{modifiers}{key}>")
}

fn is_function(key: &str) -> bool {
    let number = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok());
    number.is_some_and(|n| (1..=24).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_the_keys_of_neovim() {
        let keys = [
            ("a", "a"),
            ("<", "<lt>"),
            ("ctrl+c", "<C-c>"),
            ("ctrl++", "<C-+>"),
            ("+", "+"),
            ("shift+tab", "<S-Tab>"),
            ("shift+a", "A"),
            ("ctrl+shift+f5", "<C-S-F5>"),
            ("f", "f"),
            ("esc", "<Esc>"),
        ];
        for (name, key) in keys {
            assert_eq!(named(name), key, "{name}");
        }
    }
}
