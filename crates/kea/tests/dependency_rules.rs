//! Which crate may depend on which: the table in `docs/architecture.md`, section 4.
//!
//! It asks `cargo tree`, for every target and with every feature, about what ends up in the
//! product: normal and build dependencies. Dev-dependencies are free.

use std::path::Path;
use std::process::Command;

/// Each Kea crate, and the Kea crates it may depend on. A crate that is not here is an error.
const MAY_DEPEND_ON: &[(&str, &[&str])] = &[
    ("kea-protocol", &[]),
    ("kea-term", &[]),
    ("kea-worker", &["kea-protocol"]),
    ("kea-nvim", &["kea-protocol"]),
    ("kea-claude", &["kea-protocol"]),
    (
        "kea-server",
        &["kea-protocol", "kea-term", "kea-nvim", "kea-claude"],
    ),
    ("kea-client", &["kea-protocol"]),
    ("kea", &["kea-server", "kea-worker", "kea-client"]),
    (
        "kea-app",
        &["kea-protocol", "kea-client", "kea-term", "kea-nvim"],
    ),
];

/// The only crate that may have Rune (`rune` and `rune-*`), directly or through another crate.
const MAY_HAVE_RUNE: &str = "kea-app";

/// These never have an async runtime, also not through another crate.
const NO_ASYNC_RUNTIME: &[&str] = &["kea-protocol", "kea-worker"];

const ASYNC_RUNTIMES: &[&str] = &[
    "tokio",
    "async-std",
    "smol",
    "async-executor",
    "async-io",
    "futures-executor",
    "compio",
    "glommio",
    "monoio",
];

/// The names that `cargo tree` prints for the workspace in `root`.
fn tree(root: &Path, args: &[&str]) -> Vec<String> {
    let out = Command::new(env!("CARGO"))
        .current_dir(root)
        .args(["tree", "--prefix", "none", "--edges", "normal,build"])
        .args(["--target", "all", "--all-features"])
        .args(args)
        .output()
        .expect("cargo starts");
    assert!(
        out.status.success(),
        "cargo tree {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // A line is `name v1.2.3 (where)`.
    String::from_utf8(out.stdout)
        .expect("cargo prints UTF-8")
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// Every broken rule in the workspace in `root`, sorted.
fn broken_rules(root: &Path) -> Vec<String> {
    let mut broken = Vec::new();
    let members = tree(root, &["--workspace", "--depth", "0"]);
    for name in &members {
        let Some((_, allowed)) = MAY_DEPEND_ON.iter().find(|(n, _)| n == name) else {
            broken.push(format!("{name} is not in the table"));
            continue;
        };
        for dep in tree(root, &["--package", name, "--depth", "1"]) {
            if dep != *name && members.contains(&dep) && !allowed.contains(&dep.as_str()) {
                broken.push(format!("{name} must not depend on {dep}"));
            }
        }
        for dep in tree(root, &["--package", name]) {
            let rune = dep == "rune" || dep.starts_with("rune-");
            let runtime = ASYNC_RUNTIMES.contains(&dep.as_str());
            if (rune && name != MAY_HAVE_RUNE)
                || (runtime && NO_ASYNC_RUNTIME.contains(&name.as_str()))
            {
                broken.push(format!("{name} must not have {dep}"));
            }
        }
    }
    broken.sort();
    broken.dedup();
    broken
}

#[test]
fn kea_follows_the_table() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert_eq!(broken_rules(&root), Vec::<String>::new());
}

/// The check itself, on a small workspace that breaks each rule in a way that is easy to miss.
#[test]
fn each_broken_rule_is_found() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("broken-rules");
    let krate = |name: &str, dependencies: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        let manifest =
            format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
        std::fs::write(dir.join("Cargo.toml"), manifest + dependencies).unwrap();
    };
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"kea*\"]\nexclude = [\"tokio\", \"rune-core\", \"helper\"]\n",
    )
    .unwrap();

    // Stand-ins from outside the workspace, so that the test needs no network.
    krate("tokio", "");
    krate("rune-core", "");
    krate("helper", "[dependencies]\ntokio.path = \"../tokio\"\n");

    // Through another crate.
    krate(
        "kea-protocol",
        "[dependencies]\nhelper.path = \"../helper\"\n",
    );
    // Only on another system, and only with a feature.
    krate(
        "kea-worker",
        "[target.'cfg(windows)'.dependencies]\nkea-term.path = \"../kea-term\"\n\
         [dependencies]\nrune-core = { path = \"../rune-core\", optional = true }\n",
    );
    // Allowed: a runtime outside the worker and the protocol, and any dev-dependency.
    krate(
        "kea-term",
        "[dependencies]\ntokio.path = \"../tokio\"\n\
         [dev-dependencies]\nkea-app.path = \"../kea-app\"\n",
    );
    // Allowed: Rune in the app.
    krate(
        "kea-app",
        "[dependencies]\nrune-core.path = \"../rune-core\"\n",
    );
    krate("kea-extra", "");

    assert_eq!(
        broken_rules(&root),
        [
            "kea-extra is not in the table",
            "kea-protocol must not have tokio",
            "kea-worker must not depend on kea-term",
            "kea-worker must not have rune-core",
            "kea-worker must not have tokio",
        ]
    );
}
