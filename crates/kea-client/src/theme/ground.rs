//! What lies on each ground of the window: words, thin lines, and the layers that say what is under the mouse and what
//! is chosen. One rule makes them from the few colours of a theme, so that one sees them in each theme.

use serde::Serialize;

use super::{CONTRAST, Colours, Rgb, contrast, mix, readable};

/// How much one sees a layer on what lies below it, at the least.
pub const HOVER: f32 = 1.17;
pub const PRESSED: f32 = 1.28;
pub const CHOSEN: f32 = 1.33;
pub const LINE: f32 = 1.22;
/// For text, a little more than it needs, because the colours of a screen are whole numbers.
const INK: f32 = 6.0;
const QUIET: f32 = CONTRAST + 0.1;

/// A thin layer: so much of a colour over whatever lies below it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    pub color: Rgb,
    pub share: f32,
}

impl Tint {
    pub fn over(self, ground: Rgb) -> Rgb {
        mix(self.color, ground, self.share)
    }

    /// The same colour with as little more of it as it takes to see it on all of these.
    fn seen(self, on: &[Rgb], least: f32) -> Tint {
        let mut more = (10u8..=30).map(|tenths| Tint {
            share: (self.share * f32::from(tenths) / 10.0).min(1.0),
            ..self
        });
        let is_seen = |tint: &Tint| on.iter().all(|on| contrast(tint.over(*on), *on) >= least);
        more.find(is_seen).unwrap_or(Tint {
            share: (self.share * 3.0).min(1.0),
            ..self
        })
    }
}

/// One ground, and what lies on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ground {
    pub color: Rgb,
    pub ink: Rgb,
    pub quiet: Rgb,
    /// Between two parts, and around what stands out.
    pub line: Tint,
    /// Behind several rows that belong together.
    pub card: Tint,
    /// Behind a field, a switch, or the values that one chooses from.
    pub control: Tint,
    /// Under the mouse.
    pub hover: Tint,
    /// The part of a control that is pressed in.
    pub pressed: Tint,
    /// The row of what one is in, and the line of a list that Enter takes.
    pub chosen: Tint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grounds {
    /// Panes, and their headers.
    pub content: Ground,
    pub sidebar: Ground,
    pub floats: Ground,
    /// The groups of rows on a page.
    pub page: Ground,
    /// The view of a plugin, which can stand on the content and on what floats.
    pub view: Ground,
    /// Behind the header of the active pane.
    pub header: Rgb,
}

/// How well one sees a layer where it lies.
#[derive(Debug, Serialize)]
pub struct Layer {
    pub layer: &'static str,
    pub on: &'static str,
    pub contrast: f32,
    /// What it has to have.
    pub least: f32,
}

impl Grounds {
    pub fn of(colours: &Colours) -> Grounds {
        let header = mix(colours.ink, colours.surface, 0.07);
        let card = |ground| card(colours).over(ground);
        let of = |on: &[Rgb]| Ground::of(colours, on);
        let mut floats = of(&[colours.floats, card(colours.floats)]);
        // What floats has a second share in a dark theme: a shadow says little there, so its line has to say more.
        if !colours.is_light() {
            floats.line.share = (floats.line.share * 1.5).min(1.0);
        }
        Grounds {
            content: of(&[colours.surface, header]),
            sidebar: of(&[colours.sidebar]),
            floats,
            page: of(&[colours.surface, card(colours.surface)]),
            view: of(&[colours.surface, colours.floats]),
            header,
        }
    }

    /// A layer of a view as a full colour, because a view can put it in the place of a ground. One sees it on both.
    pub fn plain(&self, layer: Tint) -> Rgb {
        let on = [self.content.color, self.floats.color];
        let seen = |color: Rgb| {
            on.map(|on| contrast(color, on))
                .into_iter()
                .fold(21.0, f32::min)
        };
        let [one, other] = on.map(|on| layer.over(on));
        if seen(one) >= seen(other) { one } else { other }
    }

    fn named(&self) -> [(&'static str, &Ground, Rgb); 5] {
        [
            ("surface", &self.content, self.content.color),
            ("the active header", &self.content, self.header),
            ("sidebar", &self.sidebar, self.sidebar.color),
            ("floats", &self.floats, self.floats.color),
            (
                "a card of a page",
                &self.page,
                self.page.card.over(self.page.color),
            ),
        ]
    }

    /// Each layer on each ground, the one that one sees worst first.
    pub fn layers(&self) -> Vec<Layer> {
        let mut all = Vec::new();
        for (on, ground, color) in self.named() {
            for (layer, tint, least) in [
                ("under the mouse", ground.hover, HOVER),
                ("chosen", ground.chosen, CHOSEN),
                ("thin line", ground.line, LINE),
            ] {
                let contrast = contrast(tint.over(color), color);
                all.push(Layer {
                    layer,
                    on,
                    contrast,
                    least,
                });
            }
        }
        all.sort_by(|one, other| {
            (one.contrast / one.least).total_cmp(&(other.contrast / other.least))
        });
        all
    }

    /// The words on each ground, also under the mouse and where it is chosen: the text, its colour, and what is behind.
    pub(super) fn words(&self) -> Vec<(&'static str, Rgb, &'static str, Rgb)> {
        let mut all = Vec::new();
        for (on, ground, color) in self.named() {
            let worst = [color, ground.hover.over(color), ground.chosen.over(color)];
            for (text, ink) in [("ink", ground.ink), ("quiet", ground.quiet)] {
                let worst = worst
                    .into_iter()
                    .min_by(|a, b| contrast(ink, *a).total_cmp(&contrast(ink, *b)));
                all.push((text, ink, on, worst.unwrap_or(color)));
            }
        }
        all
    }
}

fn wash(colours: &Colours, share: f32) -> Tint {
    Tint {
        color: mix(colours.tint, colours.ink, 0.6),
        share,
    }
}

fn card(colours: &Colours) -> Tint {
    wash(colours, 0.05)
}

impl Ground {
    /// `on`: the ground, and what else its rows stand on.
    fn of(colours: &Colours, on: &[Rgb]) -> Ground {
        let control = wash(colours, 0.09);
        let chosen = Tint {
            color: colours.tint,
            share: 0.2,
        };
        let chosen = chosen.seen(on, CHOSEN);
        let hover = wash(colours, 0.1).seen(on, HOVER);
        // Greyish: the ink alone, without the accent.
        let line = Tint {
            color: colours.ink,
            share: if colours.is_light() { 0.14 } else { 0.11 },
        };
        let line = line.seen(on, LINE);

        let picked: Vec<_> = on.iter().map(|on| chosen.over(*on)).collect();
        let controls: Vec<_> = on
            .iter()
            .chain(&picked)
            .map(|on| control.over(*on))
            .collect();
        let pressed = wash(colours, 0.18).seen(&controls, PRESSED);

        let mut behind = on.to_vec();
        behind.extend(on.iter().map(|on| hover.over(*on)));
        behind.extend(picked);
        behind.extend(&controls);
        let end = if colours.is_light() { [0; 3] } else { [255; 3] };
        let mut behind_ink = behind.clone();
        behind_ink.extend(controls.iter().map(|on| pressed.over(*on)));
        let ink = readable(colours.ink, end, &behind_ink, INK).unwrap_or(end);
        Ground {
            color: on[0],
            ink,
            quiet: readable(colours.quiet, ink, &behind, QUIET).unwrap_or(ink),
            line,
            card: card(colours),
            control,
            hover,
            pressed,
            chosen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SHIPPED, made, read, written};
    use super::*;

    #[test]
    fn a_neutral_tint_makes_every_ground_neutral() {
        for name in ["opencode", "opencode-light"] {
            let colours = read(std::path::Path::new("/none"), name).colours.unwrap();
            let grounds = Grounds::of(&colours);
            for ground in [
                grounds.content,
                grounds.sidebar,
                grounds.floats,
                grounds.page,
                grounds.view,
            ] {
                let layers = [
                    ground.line,
                    ground.card,
                    ground.control,
                    ground.hover,
                    ground.pressed,
                    ground.chosen,
                ];
                let layers = layers.map(|layer| layer.color);
                for [r, g, b] in layers.into_iter().chain([ground.color, grounds.header]) {
                    assert!(r == g && g == b, "{name}: {:?}", [r, g, b]);
                }
            }
        }
    }

    #[test]
    fn one_sees_each_layer_and_reads_the_words_on_it() {
        let mut all: Vec<_> = SHIPPED
            .map(|(name, _)| read(std::path::Path::new("/none"), name).colours.unwrap())
            .into();
        // A theme needs only three colours. Some of these are hard: no dark end, a weak ink, and a dark accent.
        for [surface, ink, active] in [
            ["#000000", "#ffffff", "#ff8800"],
            ["#ffffff", "#000000", "#0044aa"],
            ["#0b0e14", "#d0d6de", "#1f5fc0"],
            ["#e6ebec", "#27343a", "#2f6b78"],
            ["#fdf6e3", "#4b5b62", "#1f6fa8"],
        ] {
            let text = format!("surface = '{surface}'\nink = '{ink}'\nactive = '{active}'");
            all.push(made(&written(&text).unwrap().colours).unwrap());
        }
        for colours in all {
            let grounds = Grounds::of(&colours);
            for layer in grounds.layers() {
                assert!(
                    layer.contrast >= layer.least,
                    "{:?}: {layer:?}",
                    colours.surface
                );
            }
            for (text, ink, on, behind) in grounds.words() {
                let least = contrast(ink, behind);
                assert!(
                    least >= CONTRAST,
                    "{:?}: {text} on {on}: {least}",
                    colours.surface
                );
            }
            let view = grounds.view;
            for (layer, least) in [(view.hover, HOVER), (view.chosen, CHOSEN)] {
                let color = grounds.plain(layer);
                for on in [colours.surface, colours.floats] {
                    assert!(contrast(color, on) >= least, "{:?}", colours.surface);
                }
                assert!(
                    contrast(view.quiet, color) >= CONTRAST,
                    "{:?}",
                    colours.surface
                );
            }
            for ground in [grounds.floats, grounds.page] {
                // A setting that is chosen, with the value that is chosen in it.
                let control = ground
                    .control
                    .over(ground.chosen.over(ground.card.over(ground.color)));
                assert!(contrast(ground.quiet, control) >= CONTRAST);
                let pressed = ground.pressed.over(control);
                assert!(
                    contrast(pressed, control) >= PRESSED
                        && contrast(ground.ink, pressed) >= CONTRAST
                );
            }
        }
    }
}
