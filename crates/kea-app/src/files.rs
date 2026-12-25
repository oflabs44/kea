//! The signs of files, by their names: those of the design (`docs/design/app.js`), which are from Material Icon
//! Theme (see `NOTICE.md`). They keep their own colours.

use rune::Icon;

/// The sign of a kind of file, by its place in [`SIGNS`].
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub struct File(usize);

macro_rules! signs {
    ($($name:literal: $files:expr,)*) => {
        /// Each with the names and the endings of its files.
        static SIGNS: &[(&[&str], Icon)] = &[
            $((&$files, Icon::svg(concat!("file-", $name), include_str!(concat!("../files/", $name, ".svg")))),)*
        ];
    };
}

signs! {
    // Every other file.
    "file": [],
    "just": ["justfile"],
    "makefile": ["Makefile"],
    "docker": ["Dockerfile"],
    "package-json": ["package.json"],
    "git": [".gitignore"],
    "markdown": [".md"],
    "typescript": [".ts"],
    "typescript-react": [".tsx"],
    "javascript": [".js"],
    "rust": [".rs"],
    "svelte": [".svelte"],
    "astro": [".astro"],
    "css": [".css"],
    "html": [".html"],
    "go": [".go"],
    "php": [".php"],
    "python": [".py"],
    "lua": [".lua"],
    "toml": [".toml"],
    "json": [".json"],
    "yaml": [".yml", ".yaml"],
    "image": [".png"],
    "bash": [".sh"],
    "lock": [".lock"],
}

pub static FOLDER: Icon = Icon::svg("folder", include_str!("../files/folder.svg"));

/// The sign of what this path names. A folder has a `/` at its end.
pub fn sign(path: &str) -> &'static Icon {
    match path.ends_with('/') {
        true => &FOLDER,
        false => File::of(path.rsplit('/').next().unwrap_or(path)).icon(),
    }
}

impl File {
    /// `name`: without its folder.
    pub fn of(name: &str) -> File {
        let ending = name.rfind('.').map_or("", |at| &name[at..]);
        let find = |what: &str| {
            let mut signs = SIGNS.iter();
            signs.position(|(files, _)| files.contains(&what))
        };
        File(find(name).or_else(|| find(ending)).unwrap_or(0))
    }

    pub fn icon(self) -> &'static Icon {
        &SIGNS[self.0].1
    }
}
