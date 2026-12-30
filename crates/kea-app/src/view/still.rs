//! `kea-app --picture-view`: the view of a pane as a PNG, for `kea pane capture --picture`. The server runs it and
//! gives it everything. The drawing code is that of the window. Rune paints on the CPU, so it needs no screen, no
//! window, and no graphics card.

use std::collections::BTreeMap;
use std::fs::DirBuilder;
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_client::theme::{self, Colours};
use kea_client::{PaneId, Profile, Settings};
use rune::{App, AppSpec, Cx, El, Tx, col, el};
use rune_kit_core::diff::DiffState;
use serde::Deserialize;
use serde_json::{Value, json};

use super::diff::{self, Did, Holds};
use super::parts::{self, pictures};
use super::picture::{self, Picture};
use super::{Drawn, Engine, Shows, View, Where, key};
use crate::draw::rgb;
use crate::link::Wake;
use crate::machine::{HERE, On};
use crate::plugin_page::Switch;
use crate::theme::{FONTS, Theme};

/// The pane of a usual window, in points.
const WIDTH: u32 = 640;
/// How high it is with a diff in it.
const PANE: u32 = 900;
const WIDTHS: std::ops::RangeInclusive<u32> = 100..=1600;
/// Also where a page without a given height ends.
const HEIGHTS: std::ops::RangeInclusive<u32> = 50..=3000;
/// Pixels of a point.
const SCALE: u32 = 2;

#[derive(Deserialize)]
struct Asks {
    profile: String,
    code: String,
    state: String,
    /// What the plugin keeps in memory only.
    memory: Option<String>,
    /// `light`, `dark`, or the name of a theme. Without it, that of the settings.
    theme: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    /// What the server read for the view, by name: `picture` in base64, or `not` and why.
    #[serde(default)]
    pictures: BTreeMap<String, Value>,
    /// The answer of the command of its diff: `text`, or `not` and why.
    patch: Option<Value>,
}

/// Prints one of `png` (base64), `need` (the pictures to give it with the
/// next run), `asks` (the command whose answer to give it), `wrong` (the view cannot be drawn), or `not` (why there is no picture).
pub fn still() -> String {
    let mut asks = String::new();
    let asks = std::io::stdin()
        .read_to_string(&mut asks)
        .map_err(|e| e.to_string())
        .and_then(|_| {
            serde_json::from_str::<Asks>(&asks).map_err(|e| format!("the input is wrong: {e}"))
        });
    let says = asks.and_then(of);
    says.unwrap_or_else(|why| json!({ "not": why })).to_string()
}

fn of(asks: Asks) -> Result<Value, String> {
    let theme = theme_of(&asks.profile, asks.theme.as_deref())?;
    let within = |name: &str, asked: u32, limits: std::ops::RangeInclusive<u32>| {
        if limits.contains(&asked) {
            return Ok(asked);
        }
        Err(format!(
            "the {name} of a picture is from {} to {} points",
            limits.start(),
            limits.end()
        ))
    };
    let width = within("width", asks.width.unwrap_or(WIDTH), WIDTHS)?;
    let height = asks
        .height
        .map(|h| within("height", h, HEIGHTS))
        .transpose()?;

    let pane = HERE.on(Where::Pane(PaneId(0)));
    let mut view = View::new(pane, String::new());
    let draw = Engine::start(&asks.code).and_then(|mut engine| {
        if let Some(memory) = &asks.memory {
            engine.remember(memory)?;
        }
        engine.draw(&asks.state, &view.texts)
    });
    let parts = match draw {
        Ok(parts) => parts,
        Err(why) => return Ok(json!({ "wrong": why })),
    };
    view.shows = Shows::Drawn(Drawn { parts, number: 1 });
    view.keep_fields();
    let shown: Vec<String> = pictures(view.parts())
        .iter()
        .map(|&n| n.to_owned())
        .collect();
    let need: Vec<_> = (shown.iter())
        .filter(|name| !asks.pictures.contains_key(*name))
        .collect();
    if !need.is_empty() {
        return Ok(json!({ "need": need }));
    }
    decode(&mut view, &asks.pictures)?;
    let mut height = height;
    if let Some(own) = parts::diff(view.parts()) {
        let diff::Asks { command, args } = &own.asks;
        let Some(patch) = &asks.patch else {
            let args = Value::from(args.clone()).to_string();
            return Ok(json!({ "asks": { "command": command, "args": args } }));
        };
        let said = |name: &str| Some(patch.get(name)?.as_str()?.to_owned());
        let patch = said("text").ok_or_else(|| said("not").unwrap_or_default());
        view.diff = Some(diff::Shown::of(own, width as f32, patch));
        // It has no height of its own.
        height = height.or(Some(PANE));
    }
    let whole = format!("{}-whole", key(pane));
    let png = paint(view, theme, width, height, whole)?;
    // Nothing else: the server takes only one of these.
    Ok(json!({ "png": BASE64_STANDARD.encode(png) }))
}

fn theme_of(profile: &str, asked: Option<&str>) -> Result<Theme, String> {
    let profile = Profile::choose(Some(profile.into()))?;
    // With wrong settings or a wrong theme, the window goes on with Kea's own look.
    let settings = std::fs::read_to_string(profile.settings()?).unwrap_or_default();
    let settings = Settings::read(&settings, &profile).unwrap_or_default();
    let folder = profile.themes()?;
    let own = || theme::read(&folder, &settings.theme).colours;
    let colours = match asked {
        None => own().unwrap_or_else(|_| Colours::of_kea()),
        Some(kind @ ("light" | "dark")) => match own() {
            Ok(own) if own.is_light() == (kind == "light") => own,
            _ => theme::read(&folder, &format!("kea-{kind}")).colours?,
        },
        Some(name) => theme::read(&folder, name).colours?,
    };
    Ok(Theme::new(&settings, colours))
}

/// Waits until the pictures are read. The window reads them between its frames.
fn decode(view: &mut View, given: &BTreeMap<String, Value>) -> Result<(), String> {
    let (says, told) = mpsc::channel();
    let says = Mutex::new(says);
    let wake: Wake = Arc::new(move || {
        let _ = says.lock().unwrap_or_else(PoisonError::into_inner).send(());
    });
    for (name, sent) in given {
        let one = match sent.get("not").and_then(Value::as_str) {
            Some(why) => Picture::Not(why.to_owned()),
            None => picture::read(sent.get("picture"), &wake),
        };
        view.pictures.insert(name.clone(), one);
        // One at a time, so that the limit of memory holds.
        loop {
            let has = picture::size(&view.pictures);
            picture::take(&mut view.pictures, has, &wake);
            if !matches!(view.pictures.get(name), Some(Picture::Reads(_))) {
                break;
            }
            told.recv_timeout(Duration::from_secs(5))
                .map_err(|_| format!("the picture {name} was not read in 5 seconds"))?;
        }
    }
    Ok(())
}

struct Still {
    view: View,
    theme: Theme,
    /// Else it ends with the picture.
    is_whole: bool,
    no_diff: DiffState,
}

impl Holds for Still {
    fn view(&self, _: On<Where>) -> Option<&View> {
        Some(&self.view)
    }

    fn switch(&self, _: On<Where>) -> Option<Switch> {
        None
    }

    fn diff(&self, _: On<Where>) -> &DiffState {
        let shown = self.view.diff.as_ref();
        shown.map_or(&self.no_diff, diff::Shown::state)
    }

    fn change_diff(&mut self, _: On<Where>) -> &mut DiffState {
        let shown = self.view.diff.as_mut();
        shown.map_or(&mut self.no_diff, diff::Shown::change)
    }

    fn sized_diff(&mut self, _: On<Where>, width: f32) {
        self.view.sized_diff(width);
    }

    // Nobody presses anything.
    fn did_in_diff(&mut self, _: On<Where>, _: Did, _: &mut Tx) {}
    fn sees_file(&mut self, _: On<Where>) {}
    fn pressed_diff(&mut self, _: On<Where>, _: &mut Tx) {}
}

fn draw(still: &Still, _: &mut Cx<Still>) -> El {
    let pane = match still.is_whole {
        true => col()
            .w_full()
            .h_full()
            .child(still.view.whole(still, &still.theme)),
        false => still.view.view(still, false, None, &still.theme),
    };
    el().w_full()
        .h_full()
        .fill(rgb(still.theme.surface))
        .child(pane)
}

/// `whole`: the key of what a page without a given height is cut to.
fn paint(
    view: View,
    theme: Theme,
    width: u32,
    height: Option<u32>,
    whole: String,
) -> Result<Vec<u8>, String> {
    // Rune writes a picture to a file only. The folder is a new one, so nobody else can put a link there.
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |since| since.as_nanos());
    let folder = format!("kea-picture-{}-{now}", std::process::id());
    let folder = std::env::temp_dir().join(folder);
    (DirBuilder::new().mode(0o700).create(&folder))
        .map_err(|e| format!("cannot make a folder for the picture: {e}"))?;
    let file = folder.join("view.png");
    let mut args = vec![
        "--snap".to_owned(),
        file.display().to_string(),
        // The layout tells a Markdown its width, and only the next draw has its text.
        "--settle".to_owned(),
        "--size".to_owned(),
        format!("{width}x{}", height.unwrap_or(*HEIGHTS.end())),
        "--scale".to_owned(),
        SCALE.to_string(),
        "--theme".to_owned(),
        if theme.is_light() { "light" } else { "dark" }.to_owned(),
    ];
    if height.is_none() {
        args.extend(["--crop".to_owned(), whole]);
    }
    let mut spec = AppSpec::without_init("Kea", (width as f32, 600.0), draw);
    spec.fonts = FONTS;
    let ran = App::new(spec)
        .args(args)
        .with_state(Still {
            view,
            theme,
            is_whole: height.is_none(),
            no_diff: DiffState::default(),
        })
        .try_run();
    let png = ran.and_then(|()| std::fs::read(&file).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir(&folder);
    png.map_err(|why| format!("Rune cannot make the picture: {why}"))
}

#[cfg(test)]
mod tests {
    use rune::image::png_rgba_bytes;

    use super::*;

    /// Rune paints on the CPU when there is no graphics card, so this needs none.
    #[test]
    fn a_picture_has_the_colours_of_the_theme_and_is_as_high_as_the_page() {
        let code = r##"export const render = () =>
            <col><box fill="#ff0000" w={50} h={40} /><picture src="dot.png" label="A dot" w={20} h={20} /></col>;"##;
        let green = rune::encode_png_rgba8(1, 1, &[0, 255, 0, 255]).unwrap();
        let draws = |theme: &str, height: Option<u32>, pictures: Value| {
            let asks = json!({
                "profile": "dev", "code": code, "state": "null", "theme": theme,
                "width": 100, "height": height, "pictures": pictures,
            });
            of(serde_json::from_value(asks).unwrap()).unwrap()
        };
        assert_eq!(
            draws("kea-dark", None, json!({})),
            json!({ "need": ["dot.png"] })
        );

        let given = json!({ "dot.png": { "picture": BASE64_STANDARD.encode(green) } });
        let pixels = |says: Value| {
            let png = BASE64_STANDARD
                .decode(says["png"].as_str().unwrap())
                .unwrap();
            png_rgba_bytes(&png).unwrap()
        };
        let at = |(width, _, all): &(u32, u32, Vec<u8>), x: u32, y: u32| {
            let from = ((y * width + x) * 4) as usize;
            all[from..from + 3].to_vec()
        };
        let page = pixels(draws("kea-dark", None, given.clone()));
        // Two pixels for each point, and no higher than the two parts.
        assert_eq!((page.0, page.1), (200, 120));
        assert_eq!(at(&page, 10, 10), [255, 0, 0]);
        assert_eq!(at(&page, 10, 100), [0, 255, 0]);
        let surface = |name: &str| {
            theme::read(std::path::Path::new("/nothing"), name)
                .colours
                .unwrap()
                .surface
        };
        assert_eq!(at(&page, 190, 10), surface("kea-dark"));
        let higher = pixels(draws("kea-light", Some(100), given));
        assert_eq!((higher.0, higher.1), (200, 200));
        assert_eq!(at(&higher, 100, 190), surface("kea-light"));
    }
}
