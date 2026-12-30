# Notices

Code in this repository that comes from other projects.

| Where | From |
| --- | --- |
| `open_terminal`, `resize`, and `foreground` in `crates/kea-worker/src/sys.rs` | Kea v1, branch `kea-serve`: `crates/serve/src/pty.rs`, changed |
| `crates/kea-protocol/src/frame.rs`, `Text` in `crates/kea-protocol/src/text.rs` | Kea v1, branch `kea-serve`: `crates/serve/src/protocol.rs`, changed |
| `private_folder` in `crates/kea-server/src/lib.rs` | Kea v1, branch `kea-serve`: `src/control.rs`, changed |
| `foreign` in `crates/kea-server/src/environment.rs` | Kea v1, branch `kea-serve`: `src/pty.rs`, changed |
| `crates/kea-term/src/lib.rs` | Kea v1, branch `kea-serve`: `crates/serve/src/screen.rs` and `status.rs`, and `src/vt.rs`, changed |
| `quoted` in `crates/kea-server/src/dropped.rs` | Kea v1: `quoted_paths` in `src/term.rs`, changed |
| `crates/kea-server/src/login.rs` | Kea v1: `src/login_env.rs`, changed |
| `crates/kea-term/src/view.rs`, `crates/kea-term/src/mouse.rs` | Kea v1: `src/vt.rs`, changed |
| The message in `crates/kea-server/src/comments.rs` | Kea v1: `src/annotation.rs`, changed |
| `crates/kea-app/src/draw.rs` | Kea v1: `src/term.rs` and the drawing of rows in `src/main.rs`, changed |
| `crates/kea-app/src/keys.rs`, `crates/kea-app/src/timing.rs` | Kea v1: `src/keys.rs` and `src/timing.rs`, changed |
| `crates/kea-app/src/timing/press.rs`, `press/mac.rs` | Kea v1: `src/timing/keyboard.rs`, and Rune: `crates/rune/tests/macos_harness/menu_key_equivalent_macos.rs`, changed |
| `crates/kea-nvim/src/feed.rs`, `crates/kea-nvim/src/screen.rs` | Kea v1: `Feed` in `src/nvim.rs`, and the grids of `src/cells.rs`, changed |
| `crates/kea-app/src/editor.rs`, `crates/kea-app/src/editor/look.rs`, `crates/kea-app/src/editor/gutter.rs`, `crates/kea-app/src/glide.rs` | Kea v1: `src/cells.rs`, `src/glide.rs`, the groups of `src/theme.rs`, and the signs of `src/main.rs` and `src/popup.rs`, changed |
| `crates/kea-app/src/kinds.rs` | Kea v1: the signs in `src/pane.rs`, changed |
| `crates/kea-app/src/editor/card.rs` | Kea v1: how `src/popup.rs` lays out and measures a text, changed |
| `buttons` in `crates/kea-nvim/src/talk.rs` | Kea v1: the choices of `src/overlays.rs`, changed |
| `complete` in `crates/kea-server/src/editor.lua` | Kea v1: the completion as one types in `src/chrome.lua`, changed |
| `name` and the order of the keys in `crates/kea-nvim/src/hints.rs` | Kea v1: `src/hints.rs`, changed |
| `follow` in `crates/kea-app/src/editor/menu.rs` | Kea v1: the list in `src/overlays.rs`, changed |
| `keep_names` in `crates/kea-server/src/editor.lua` | Kea v1: `keep_theme_groups` in `src/chrome.lua`, changed |
| `crates/kea-server/src/editor.lua` | Kea v1: small pieces of `src/editor.lua`, changed |
| `crates/kea-client/src/look.rs`, `docs/settings.md` | Kea v1: the names, ranges, and texts of `settings.example.toml`, `src/settings.rs`, and `src/theme.rs`, changed |
| `crates/kea-server/src/person.rs` | Kea v1: `src/editor_state.rs`, its rule, changed |
| `crates/kea-claude/src/lock.rs`, `door.rs`, and `talk.rs` | Kea v1: `src/ide.rs`, changed |
| `crates/kea/claude-plugin/hooks/register.tsx`, `crates/kea-claude/src/label.rs` | Kea v1: `claude-plugin/hooks/register.tsx`, and `Label` in `src/ide.rs`, changed |
| `Report` in `crates/kea-server/src/resume.rs`, `on_unknown` in `crates/kea-term/src/lib.rs` | Kea v1: `crates/serve/src/resume.rs` and `screen.rs`, changed |
| `blink` in `crates/kea-app/src/window.rs` | Kea v1: `src/blink.rs`, changed |
| `assets/kea.svg`, `assets/kea.icns`, and `bundle` in `justfile` | Kea v1: `assets/`, and the task `bundle-mac` of `mise.toml`, changed |

## Kea v1

MIT License

Copyright (c) 2026 Oladayo Olufemi

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

# In the program

`crates/kea-term` builds libghostty-vt into Kea. Its source is not in this repository: the build downloads it and checks its SHA-256. Zig, which builds it, downloads uucode, Wuffs, and Highway, and two tools that only the build uses (translate_c and aro). It checks them by the hashes in the library's `build.zig.zon` files, and keeps them in `~/.cache/zig`.

| What | Licence |
| --- | --- |
| [libghostty-vt](https://github.com/ghostty-org/ghostty) 1.1.0 | MIT, Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors |
| [Zig](https://ziglang.org) 0.17.1, whose runtime (`compiler_rt`) and standard library are in libghostty-vt | MIT, Copyright (c) Zig contributors |
| [libghostty-vt-sys](https://github.com/uzaaft/libghostty-rs), its Rust bindings | MIT, Copyright (c) 2026 Uzair Aftab, Leah Amelia Chen |
| [uucode](https://github.com/jacobsandlund/uucode), in libghostty-vt | MIT, Copyright (c) 2026 Jacob Sandlund. It has data of Unicode, Inc. ([Unicode License](https://www.unicode.org/license.txt)) and code of Bjoern Hoehrmann (MIT) |
| [simdutf](https://github.com/simdutf/simdutf), in libghostty-vt | MIT or Apache 2.0, Copyright 2021 The simdutf authors |
| [Wuffs](https://github.com/google/wuffs), in libghostty-vt | MIT or Apache 2.0, Copyright 2023 The Wuffs Authors |
| [Highway](https://github.com/google/highway), in libghostty-vt | BSD 3-Clause (below) or Apache 2.0, Copyright (c) The Highway Project Authors |
| [png](https://github.com/image-rs/image-png) 0.18, for the images that programs show | MIT or Apache 2.0, Copyright (c) 2015 nwin |
| [xxhash-rust](https://github.com/DoumanAsh/xxhash-rust) 0.8, which names them | BSL 1.0, Copyright (c) Douman |
| [ripgrep's libraries](https://github.com/BurntSushi/ripgrep): `ignore`, `globset`, `grep-searcher`, `grep-regex`, `grep-matcher` | MIT or Unlicense, Copyright (c) 2015 Andrew Gallant |
| [frizbee](https://github.com/saghen/frizbee) | MIT, Copyright (c) 2024 Liam Dyer |
| [encoding_rs](https://github.com/hsivonen/encoding_rs), in ripgrep's libraries | MIT or Apache 2.0, Copyright Mozilla Foundation, and for its data BSD 3-Clause, Copyright (c) WHATWG (Apple, Google, Mozilla, Microsoft) |
| [Rune](https://github.com/anomalyco/rune) and its `rune-highlights`, `rune-kit-core`, `rune-markdown`, and `rune-psychoscript`, in `kea-app` only | MIT, Copyright (c) 2026 Anomaly. It has the font [Inter](https://github.com/rsms/inter) (SIL Open Font License 1.1, Copyright (c) 2016 The Inter Project Authors) |
| [Highlights](https://www.npmjs.com/package/@pierre/highlights) 0.7.0, translated to Rust in `rune-highlights`, in `kea-app` only | Apache 2.0, Copyright 2025 Pierre Computer Company: `docs/design/licences/Highlights-LICENSE.txt` |
| [PsychoScript](https://github.com/anomalyco/psychoscript) 0.9.0, the script engine of `rune-psychoscript` | MIT, Copyright (c) 2026 Anomaly |
| [Oxc](https://github.com/oxc-project/oxc) 0.159, its parser | MIT, Copyright (c) Boshen and the Oxc contributors |
| [Instrument Sans](https://github.com/Instrument/instrument-sans), in `kea-app` only | SIL Open Font License 1.1: `docs/design/licences/InstrumentSans-OFL.txt` |
| The colours of [One Dark Pro](https://github.com/Binaryify/OneDark-Pro) in `crates/kea-client/themes/one-dark-pro.toml`, from its `themes/OneDark-Pro.json` at commit `c2f18e25bd971c25dbbdb15df153d5fefd62b5cf` | MIT, Copyright (c) 2013-2022 Binaryify |
| The colours of [OpenCode](https://github.com/anomalyco/opencode) in `crates/kea-client/themes/opencode.toml` and `opencode-light.toml`, from its `packages/desktop` at commit `4b0d5eb93337a740b5ab0e028ddd18af134e0a10` | MIT, Copyright (c) 2025 opencode |
| [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) 2.304, in `kea-app` only | SIL Open Font License 1.1: `docs/design/licences/JetBrainsMono-OFL.txt` |
| The file icons in `crates/kea-app/files/`, from [Material Icon Theme](https://github.com/material-extensions/vscode-material-icon-theme) | MIT: `docs/design/licences/MaterialIconTheme-LICENSE.txt` |

The MIT licence of all that have it:

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

The BSD licence of Highway. That of the data in encoding_rs is the same, with "Copyright © WHATWG (Apple, Google, Mozilla, Microsoft)":

Copyright (c) The Highway Project Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1.  Redistributions of source code must retain the above copyright notice, this
    list of conditions and the following disclaimer.

2.  Redistributions in binary form must reproduce the above copyright notice,
    this list of conditions and the following disclaimer in the documentation
    and/or other materials provided with the distribution.

3.  Neither the name of the copyright holder nor the names of its
    contributors may be used to endorse or promote products derived from
    this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

# Logos of agents

**Pi** has its own logo, in the app (`crates/kea-app/logos/pi-logo-on-dark.svg`). It is a mark of Earendil. The file is from Pi's [press kit](https://pi.dev/press-kit), unchanged. Its `BRAND-GUIDELINES.md` (read on 26 December 2026) says:

- One may use the name and the unmodified supplied logos "to accurately identify or discuss Pi", and not suggest that Earendil sponsors or endorses Kea.
- No other colour, effect, crop, or proportion. So Kea puts no dot and no light on it, and never dims it.
- The file for a dark or a light background, to match it. The two coloured ones are the same, so Kea has one of them for all themes. The one-colour files are for "a layout where all logos are monochrome".
- A quarter of its width stays free on each side.

**Claude's** logo is not used. The [guidelines](https://www.anthropic.com/legal/trademark-guidelines) of Anthropic (read on 24 December 2026) allow it only in materials that they approved before. So Claude has Kea's own sign, as all other agents do. A person can put a logo into [a folder of their own](docs/settings.md#logos-of-agents), and none of those is in this repository or in a build.
