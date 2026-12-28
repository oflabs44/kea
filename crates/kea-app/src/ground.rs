//! How the window draws the layers on its grounds. Their colours come from the theme: `kea_client::theme::ground`.

use kea_client::theme::ground::Tint;
use rune::{Color, El, Shadow, el};

use crate::draw::rgb;
use crate::layout::{HAIR, INSET, LINE, round};
use crate::theme::Theme;

pub fn layer(tint: Tint) -> Color {
    rgb(tint.color).alpha(tint.share)
}

pub fn card(theme: &Theme) -> Color {
    layer(theme.ground.card)
}

pub fn control(theme: &Theme) -> Color {
    layer(theme.ground.control)
}

pub fn hover(theme: &Theme) -> Color {
    layer(theme.ground.hover)
}

pub fn pressed(theme: &Theme) -> Color {
    layer(theme.ground.pressed)
}

pub fn chosen(theme: &Theme) -> Color {
    layer(theme.ground.chosen)
}

/// The colour of the thin lines: between two parts, and around what stands out.
pub fn hair(theme: &Theme) -> Color {
    layer(theme.ground.line)
}

/// The thin line around what stands out from what lies behind it.
pub fn outlined(part: El, theme: &Theme) -> El {
    part.border(HAIR, hair(theme))
}

/// The thin line at these sides of a part: top, right, bottom, left.
pub fn edged(part: El, sides: [bool; 4], theme: &Theme) -> El {
    let widths = sides.map(|is_there| if is_there { HAIR } else { 0.0 });
    part.border_sides(widths, hair(theme))
}

/// A line between two parts below each other. It takes [`LINE`] of room.
pub fn across(theme: &Theme) -> El {
    edged(el().w_full().h(LINE), [true, false, false, false], theme)
}

/// Over all that waits behind a box.
pub fn behind(theme: &Theme) -> Color {
    Color::srgb(0).alpha(if theme.is_light() { 0.18 } else { 0.4 })
}

/// Over a pane that takes what somebody drags there.
pub fn drops(theme: &Theme) -> Color {
    rgb(theme.active).alpha(0.15)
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
    line_within(line, INSET, is_chosen, theme)
}

/// [`line`], with so much of the line free at the left and the right of its ground.
pub fn line_within(line: El, side: f32, is_chosen: bool, theme: &Theme) -> El {
    let ground = el()
        .pin(Some(side), Some(LINE), Some(side), Some(LINE))
        .radius(round::CONTROL);
    let ground = match is_chosen {
        true => ground.fill(chosen(theme)),
        false => ground.fill(hover(theme)).group_opacity(0.0, 1.0),
    };
    line.hover_group().child(ground)
}
