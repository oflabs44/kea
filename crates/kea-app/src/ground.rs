//! The grounds of the window, what lies on them, and the colours that one can read there. They are mixed from the few
//! colours of the theme, so that each theme has them.

use kea_client::theme::{Colours, Rgb, mix, readable};
use rune::{Color, El, Shadow, el};

use crate::draw::rgb;
use crate::layout::{LINE, round};
use crate::theme::Theme;

/// How much of the active colour is behind a chosen line of a list.
const PICKED: f32 = 0.2;
/// How much ink is behind the header of the active pane.
const ACTIVE: f32 = 0.07;
/// How strong a [`wash`] is, by what has it.
pub const CARD: f32 = 0.04;
pub const CONTROL: f32 = 0.07;
pub const HOVER: f32 = 0.08;
pub const CHOSEN: f32 = 0.14;

/// Behind what floats. In a dark theme, the shadow says little there, so it is brighter.
pub fn raised(colours: &Colours) -> Rgb {
    match colours.is_light() {
        true => colours.floats,
        false => mix(colours.active, colours.surface, 0.09),
    }
}

/// Over all that waits behind a box.
pub fn behind(theme: &Theme) -> Color {
    Color::srgb(0).alpha(if theme.is_light() { 0.18 } else { 0.4 })
}

/// Over a pane that takes what somebody drags there.
pub fn drops(theme: &Theme) -> Color {
    rgb(theme.active).alpha(0.15)
}

/// The colour of a [`wash`], and how much of it there is.
fn washes(theme: &Theme, share: f32) -> (Rgb, f32) {
    (mix(theme.active, theme.ink, 0.6), share * 1.3)
}

/// A thin layer over any ground.
pub fn wash(theme: &Theme, share: f32) -> Color {
    let (color, share) = washes(theme, share);
    rgb(color).alpha(share)
}

/// [`wash`] over this ground.
fn washed(theme: &Theme, ground: Rgb, share: f32) -> Rgb {
    let (color, share) = washes(theme, share);
    mix(color, ground, share)
}

/// The thin lines: below a header, between two panes, and around what floats.
pub fn hair(theme: &Theme) -> Color {
    wash(theme, if theme.is_light() { 0.13 } else { 0.10 })
}

/// The shadow of what floats.
pub fn lifted(card: El, theme: &Theme) -> El {
    let more = if theme.is_light() { 0.4 } else { 1.0 };
    let drop = |y, blur, share: f32| Shadow {
        y,
        blur,
        color: Color::srgb(0).alpha(share * more),
        ..Shadow::default()
    };
    card.box_shadow(drop(16.0, 48.0, 0.45))
        .box_shadow(drop(3.0, 8.0, 0.3))
}

/// A line of a list. When it is chosen or under the mouse, it has a ground with room around it.
pub fn line(line: El, is_chosen: bool, theme: &Theme) -> El {
    let ground = el()
        .pin(Some(6.0), Some(LINE), Some(6.0), Some(LINE))
        .radius(round::CONTROL);
    let ground = match is_chosen {
        true => ground.fill(rgb(theme.active).alpha(PICKED)),
        false => ground.fill(wash(theme, HOVER)).group_opacity(0.0, 1.0),
    };
    line.hover_group().child(ground)
}

/// The theme for words on these grounds: the ink and the quiet colour go as far as they have to, so that one can read
/// them on each.
fn on(theme: &Theme, grounds: &[Rgb]) -> Theme {
    let mut own = theme.clone();
    let end = if theme.is_light() { [0; 3] } else { [255; 3] };
    let ink = readable(theme.ink, end, grounds, 6.0).unwrap_or(end);
    own.colours.ink = ink;
    own.colours.quiet = readable(theme.quiet, ink, grounds, 4.6).unwrap_or(ink);
    own
}

/// The theme for the sidebar, with its ground as the `surface`: clearly another one than that of the content, more by
/// its brightness than by its colour.
pub fn of_sidebar(theme: &Theme) -> Theme {
    let ground = mix(theme.active, mix(theme.ink, theme.surface, 0.08), 0.04);
    let mut own = theme.clone();
    own.colours.surface = ground;
    let grounds = [
        ground,
        mix_chosen(&own),
        mix_team(&own),
        washed(theme, ground, HOVER),
    ];
    on(&own, &grounds)
}

/// The theme for lists and controls on a page, or on what floats.
pub fn on_cards(theme: &Theme, ground: Rgb) -> Theme {
    let card = washed(theme, ground, CARD);
    let picked = mix(theme.active, card, PICKED);
    let under = |ground| washed(theme, ground, CONTROL);
    on(theme, &[card, picked, under(card), under(picked)])
}

/// The theme for the header of a pane or a page.
pub fn in_header(theme: &Theme) -> Theme {
    on(theme, &[theme.surface, mix_active(theme)])
}

fn mix_active(theme: &Theme) -> Rgb {
    mix(theme.ink, theme.surface, ACTIVE)
}

/// Behind the header of the active pane.
pub fn active(theme: &Theme) -> Color {
    rgb(mix_active(theme))
}

fn mix_chosen(theme: &Theme) -> Rgb {
    let share = if theme.is_light() { 0.26 } else { 0.24 };
    mix(theme.active, theme.surface, share)
}

/// Behind the row of what one is in. `theme`: of [`of_sidebar`].
pub fn chosen(theme: &Theme) -> Color {
    rgb(mix_chosen(theme))
}

fn mix_team(theme: &Theme) -> Rgb {
    match theme.is_light() {
        true => mix([255; 3], theme.surface, 0.45),
        false => mix(theme.ink, theme.surface, 0.05),
    }
}

/// Behind an orchestrator and its agents. `theme`: of [`of_sidebar`].
pub fn team(theme: &Theme) -> Color {
    rgb(mix_team(theme))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_client::theme::{SHIPPED, contrast, read};

    #[test]
    fn words_are_easy_to_read_on_each_ground() {
        for (name, _) in SHIPPED {
            let colours = read(std::path::Path::new("/nowhere"), name).0.unwrap();
            let theme = Theme::new(&kea_client::Settings::default(), colours);
            let (sidebar, header) = (of_sidebar(&theme), in_header(&theme));
            let ground = sidebar.surface;
            let mut grounds = vec![
                ("sidebar", &sidebar, ground),
                ("team", &sidebar, mix_team(&sidebar)),
                ("row", &sidebar, mix_chosen(&sidebar)),
                ("button", &sidebar, washed(&sidebar, ground, HOVER)),
                ("content", &theme, theme.surface),
                ("header", &header, header.surface),
                ("active header", &header, mix_active(&header)),
            ];
            let page = on_cards(&theme, theme.surface);
            let over = on_cards(&theme, theme.floats);
            for (theme, ground) in [(&page, theme.surface), (&over, theme.floats)] {
                let card = washed(theme, ground, CARD);
                let picked = mix(theme.active, card, PICKED);
                grounds.extend([
                    ("card", theme, card),
                    ("control", theme, washed(theme, card, CONTROL)),
                    ("line", theme, picked),
                    ("control in a line", theme, washed(theme, picked, CONTROL)),
                ]);
            }
            for (of, theme, ground) in grounds {
                let least = contrast(theme.quiet, ground).min(contrast(theme.ink, ground));
                assert!(least >= 4.5, "{name}, {of}: {least}");
            }
        }
    }
}
