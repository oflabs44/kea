# The tasks of this repository, for every machine and for CI. `mise.toml` pins the tools.

[private]
default:
    @just --list

# Every check that CI runs: format, lint, tests, and which crate may depend on which
check: lint test timing

lint: lint-macos lint-worker
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo clippy -p kea-app --features timing --all-targets --locked -- -D warnings

# All tests, or those that the words choose: `just test editor::`, `just test --skip editor::`
test *words:
    cargo test --workspace --locked -- {{ words }}

timing:
    cargo test -p kea-app --features timing --locked timing::

# On Linux, the lint also runs for macOS: an import or a function that only one system uses fails here
[linux]
[private]
lint-macos:
    cargo clippy --target aarch64-apple-darwin --workspace --all-targets --locked -- -D warnings

[macos]
[private]
lint-macos:

# Makes the settings of Kea's Worker for 'cf', after a change of crates/kea/src/cloud/cloudflare.config.ts
worker:
    cd crates/kea/src/cloud && pnpm install --frozen-lockfile --ignore-scripts --no-optional --silent && node build.ts

[private]
lint-worker:
    #!/bin/sh
    set -eu
    made() { cat crates/kea/src/cloud/.cloudflare/output/v1/config.json crates/kea/src/cloud/.cloudflare/output/v1/workers/default/worker.config.json; }
    before=$(made)
    just worker
    if [ "$before" != "$(made)" ]; then
        echo "The settings of the Worker were older than cloudflare.config.ts. They are new now: commit them." >&2
        exit 1
    fi

# macOS: Kea.app in target/bundle, with the window and `kea` inside
[macos]
bundle:
    #!/bin/sh
    set -eu
    cargo build --release --locked -p kea -p kea-app
    target="${CARGO_TARGET_DIR:-target}"
    # Rune's CLI at the Rune revision of the app (`Cargo.toml`), installed into `target`.
    cargo install --locked --quiet --git https://github.com/anomalyco/rune --rev f8b0f946fa0c491f3bfc8fb157b4a9689f386430 --root "$target/rune-cli" rune-cli
    "$target/rune-cli/bin/rune" bundle -p kea-app --format app --bin-path "$target/release/kea-app" --out-dir "$target/bundle"
    app="$target/bundle/Kea.app"
    # The window starts the server with the `kea` beside it.
    cp "$target/release/kea" "$app/Contents/MacOS/kea"
    # With the "Kea Local Signing" certificate in the keychain, a fixed identity, so macOS keeps
    # Kea's permissions (Documents, Desktop) across builds; else the ad hoc signature.
    identity=-
    if security find-identity -p codesigning | grep -q '"Kea Local Signing"'; then
        identity='Kea Local Signing'
    fi
    # Inside first: the signature of the app covers that of `kea`.
    codesign --force --timestamp=none --sign "$identity" "$app/Contents/MacOS/kea"
    codesign --force --timestamp=none --sign "$identity" "$app"
    codesign --verify --deep --strict "$app"
    echo "$app"

# Linux: puts `kea` and `kea-app` below ~/.local/opt/kea, and Kea into the app launcher. Plugins there are updated
[linux]
install:
    #!/bin/sh
    set -eu
    cargo build --release --locked -p kea -p kea-app
    built="${CARGO_TARGET_DIR:-target}/release"
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    all="$HOME/.local/opt/kea"
    id=dev.oflabs.kea.dev
    # One folder for each version: a server that runs goes on with its own.
    version=$(git rev-parse --short=8 HEAD)
    mkdir -p "$all/$version" "$data/applications" "$data/icons/hicolor/scalable/apps"
    # A new file and a rename: a program that runs cannot be written over.
    for program in kea kea-app; do
        cp "$built/$program" "$all/$version/$program.new"
        mv -f "$all/$version/$program.new" "$all/$version/$program"
    done
    ln -sfn "$version" "$all/current.new"
    mv -fT "$all/current.new" "$all/current"
    cp assets/kea.svg "$data/icons/hicolor/scalable/apps/$id.svg"
    cat > "$data/applications/$id.desktop" <<END
    [Desktop Entry]
    Type=Application
    Name=Kea
    GenericName=Developer Environment
    Comment=Projects, terminals, editors, and agents that keep running
    Exec="$all/current/kea-app"
    Icon=$id
    Terminal=false
    Categories=Development;
    StartupWMClass=$id
    END
    echo "Installed $all/$version"
    # A plugin of the repository that was added from a copy below "$all/plugins" gets the files of this commit.
    # A copy and not a link: Kea does not load a plugin whose folder is a link.
    plugins=
    for source in plugins/*/; do
        name=$(basename "$source")
        [ -d "$all/plugins/$name" ] || continue
        git archive HEAD "plugins/$name" | tar -x -C "$all"
        plugins="$plugins $name"
    done
    # A server that runs is still the old one. What runs in its panes goes on (decision 4).
    if "$all/current/kea" server show >/dev/null 2>&1; then
        "$all/current/kea" server stop
        "$all/current/kea" server start
        # A new server takes no new right of a plugin by itself: 'load' does.
        for name in $plugins; do
            "$all/current/kea" plugin load "$name" || echo "Not loaded: $name" >&2
        done
    fi
    # The versions before go, but not one that a program still runs from, such as a worker or an open window.
    running=$(readlink /proc/[0-9]*/exe || true)
    for old in "$all"/*/kea; do
        old=${old%/kea}
        case "$old" in "$all/$version" | "$all/current") continue ;; esac
        case "$running" in *"$old/"*) continue ;; esac
        rm -r "$old"
        echo "Removed $old"
    done
