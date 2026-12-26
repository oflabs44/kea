//! The one button of Kea, for what one can do. A row of a list, a choice of a value, a link, and a sign are none.

use kea_client::theme::{CONTRAST, Colours, Rgb, contrast, mix, readable};
use rune::{Anim, Cursor, El, row, text, tok};

use crate::draw::rgb;
use crate::layout::{EDGE, LINE};
use crate::theme::Theme;

pub const HEIGHT: f32 = 28.0;
/// The least contrast between a strong colour at rest and under the mouse, in a dark theme and in a light one. The eye
/// needs more of it where the colours are dark.
const SEEN: (f32, f32) = (1.13, 1.25);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rank {
    /// What one mostly wants here: one of a group at most, and none on a card.
    Main,
    Other,
    /// Something is lost for ever.
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Is {
    Ready,
    /// Enter does it.
    Chosen,
    /// It cannot be done now.
    Off,
}

/// It lifts from its ground by its fill alone, so these are made from the theme, and a theme needs no role for them.
#[derive(Clone, Copy)]
struct Fills {
    rest: Rgb,
    /// Under the mouse.
    under: Rgb,
    pressed: Rgb,
    words: Rgb,
}

fn fills(rank: Rank, theme: &Colours) -> Fills {
    // The states are as far apart as the words allow. The press gives way first.
    let steps = [
        (1.0, 1.0),
        (1.0, 0.75),
        (1.0, 0.5),
        (1.0, 0.25),
        (0.5, 0.5),
        (0.25, 0.25),
    ];
    let steps = steps.map(|steps| stepped(rank, theme, steps));
    let [first, ..] = steps;
    let mut good = steps.into_iter().filter(|fills| fills.least() >= CONTRAST);
    good.next().unwrap_or(first)
}

fn stepped(rank: Rank, theme: &Colours, (up, down): (f32, f32)) -> Fills {
    let (ink, surface) = (theme.ink, theme.surface);
    let color = match rank {
        Rank::Main => theme.active,
        Rank::Other => mix(ink, surface, 0.16),
        Rank::Danger => theme.failed,
    };
    // Under the mouse it comes nearer, and a press puts it down.
    let (under, pressed) = match rank {
        Rank::Other => (mix(ink, color, 0.1 * up), mix(surface, color, 0.45 * down)),
        Rank::Main | Rank::Danger => {
            // A dark colour hardly changes with a little of a dark text, so it takes more, or some of the end.
            let end = if theme.is_light() { [0; 3] } else { [255; 3] };
            let least = if theme.is_light() { SEEN.1 } else { SEEN.0 };
            let ways = [(ink, 0.18), (ink, 0.3), (ink, 0.4), (end, 0.2), (end, 0.3)];
            let ways = ways.map(|(to, share)| mix(to, color, share * up));
            let seen = ways.iter().find(|way| contrast(**way, color) >= least);
            let under = *seen.unwrap_or(&ways[0]);
            (under, mix(surface, color, 0.2 * down))
        }
    };
    let fills = [color, under, pressed];
    let words = if rank == Rank::Other { ink } else { surface };
    let all = [words, [0; 3], [255; 3]].map(|end| {
        let words = readable(words, end, &fills, CONTRAST).unwrap_or(end);
        let [rest, under, pressed] = fills;
        Fills {
            rest,
            under,
            pressed,
            words,
        }
    });
    let [own, black, white] = all;
    let ends = if black.least() >= white.least() {
        black
    } else {
        white
    };
    if own.least() >= CONTRAST { own } else { ends }
}

impl Fills {
    /// The contrast of the words where it is the worst.
    fn least(&self) -> f32 {
        let all = [self.rest, self.under, self.pressed];
        (all.into_iter()).fold(f32::MAX, |least, fill| {
            least.min(contrast(self.words, fill))
        })
    }
}

/// The key of the element is the words, where no other one is given.
pub fn button(says: &str, rank: Rank, is: Is, theme: &Theme) -> El {
    let fills = fills(rank, theme);
    let words = |color| text(says.to_owned()).font(theme.medium).color(rgb(color));
    let button = row()
        .key(says.to_owned())
        .role("button")
        .label(says.to_owned())
        .h(HEIGHT)
        .px(EDGE - LINE)
        .center()
        .focusable(false);
    if is == Is::Off {
        let off = mix(theme.ink, theme.surface, 0.06);
        let button = button.disabled(true).fill(rgb(off)).border(LINE, rgb(off));
        return button.child(words(theme.quiet).nowrap());
    }
    // The line is always there, so nothing moves when the keys choose it.
    let line = match is {
        Is::Chosen => rgb(theme.ink),
        Is::Ready | Is::Off => rune::Color::TRANSPARENT,
    };
    button
        .cursor(Cursor::Pointer)
        .fill(rgb(fills.rest))
        .hover_fill(rgb(fills.under))
        .press_fill(rgb(fills.pressed))
        // It answers with the next frame. The way back is slow enough to see a fast click.
        .press_motion(Anim::INSTANT, tok::motion::SNAPPY)
        .border(LINE, line)
        .child(words(fills.words).nowrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_client::theme::{SHIPPED, read};

    #[test]
    fn one_can_read_each_button_in_each_state_and_see_the_states_apart() {
        let folder = std::env::temp_dir().join(format!("kea-buttons-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // They name three colours, and the accents are too near to the middle for the colour of the page.
        let own = [
            ("grey", "#5a5a5a", "#f4f4f4", "#8a8a8a"),
            ("pale", "#ffffff", "#767676", "#ffcc00"),
        ];
        for (name, surface, ink, active) in own {
            let text = format!("surface = \"{surface}\"\nink = \"{ink}\"\nactive = \"{active}\"\n");
            std::fs::write(folder.join(format!("{name}.toml")), text).unwrap();
        }
        let names = SHIPPED.iter().map(|(name, _)| *name);
        for name in names.chain(own.map(|(name, ..)| name)) {
            let theme = read(&folder, name).0.unwrap();
            for rank in [Rank::Main, Rank::Other, Rank::Danger] {
                let Fills {
                    rest,
                    under,
                    pressed,
                    words,
                } = fills(rank, &theme);
                let seen = [rest, under, pressed].map(|fill| contrast(words, fill));
                let is_shipped = SHIPPED.iter().any(|(shipped, _)| *shipped == name);
                assert!(
                    !is_shipped || contrast(rest, under) >= SEEN.0,
                    "{name} {rank:?}"
                );
                assert!(
                    seen.iter().all(|seen| *seen >= CONTRAST),
                    "{name} {rank:?} {seen:?}"
                );
                // Of three colours, the one for errors can end up as that of the text, and nothing is nearer.
                let is_text = rest == theme.ink;
                assert!(is_text || rest != under, "{name} {rank:?}");
                assert!(under != pressed && pressed != rest, "{name} {rank:?}");
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
