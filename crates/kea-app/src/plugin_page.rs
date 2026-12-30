//! The page of a plugin: its view in the place of the Board, for what belongs to no project. The view itself is the same
//! as in a pane (`view.rs`). Here is which plugins have one, on which computer, and what stands around it.

use kea_client::{PAGE_ICONS, PluginView};
use kea_term::Key;
use rune::{El, Icon, Tx, col, el, spacer, text};

use crate::call::Call;
use crate::draw::rgb;
use crate::ground;
use crate::layout::{self, OVER, Rect, STEP};
use crate::machine::{At, Machine, On};
use crate::order::Did;
use crate::shortcuts::InList;
use crate::sidebar;
use crate::theme::Theme;
use crate::tools;
use crate::view::{View, Where};
use crate::window::{Hears, NOTICE, Which, Window, bar, cross};

/// More have no room in the foot of the sidebar. The panel has them all.
const MOST_ICONS: usize = 2;

/// What a menu or a card of the page stays inside.
pub const KEY: &str = "plugin-page";

/// By its place in [`Window::plugin_pages`], which only grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId(usize);

/// One that a server has, or had while this window was open.
#[derive(Debug, Clone, PartialEq, Hash)]
pub struct PluginPage {
    pub plugin: String,
    pub title: String,
    pub icon: String,
    /// Whose plugin it shows. When no server has it any more, the last one.
    pub machine: At,
    pub is_there: bool,
}

/// In the style of the other signs, and in the order of [`PAGE_ICONS`].
static ICONS: [Icon; PAGE_ICONS.len()] = [
    Icon::svg(
        "page-pull-request",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4 5.75v4.5M5.75 12a1.75 1.75 0 1 1-3.5 0 1.75 1.75 0 0 1 3.5 0m0-8a1.75 1.75 0 1 1-3.5 0 1.75 1.75 0 0 1 3.5 0m8 8a1.75 1.75 0 1 1-3.5 0 1.75 1.75 0 0 1 3.5 0M12 10.25V6a2 2 0 0 0-2-2H8m1.75-2L7.75 4l2 2"/></svg>"#,
    ),
    Icon::svg(
        "page-branch",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4 5.75v4.5M5.75 12a1.75 1.75 0 1 1-3.5 0 1.75 1.75 0 0 1 3.5 0m0-8a1.75 1.75 0 1 1-3.5 0 1.75 1.75 0 0 1 3.5 0m8 0a1.75 1.75 0 1 1-3.5 0 1.75 1.75 0 0 1 3.5 0M12 5.75C12 9 4 7 4 10.25"/></svg>"#,
    ),
    Icon::svg(
        "page-list",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M5.5 4h9m-9 4h9m-9 4h9M1.5 4H3M1.5 8H3m-1.5 4H3"/></svg>"#,
    ),
    Icon::svg(
        "page-chart",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M2 2v12h12M5.75 11V8M9 11V4.5m3.25 6.5V6.5"/></svg>"#,
    ),
    Icon::svg(
        "page-clock",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M14.25 8a6.25 6.25 0 1 1-12.5 0 6.25 6.25 0 0 1 12.5 0M8 4.5V8l2.5 1.5"/></svg>"#,
    ),
    Icon::svg(
        "page-inbox",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 9.25 4 2.75h8l2.25 6.5v4H1.75zm0 0H5.5l1 1.75h3l1-1.75h3.75"/></svg>"#,
    ),
    Icon::svg(
        "page-star",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-linejoin="round" stroke-width="1.5" d="m8 1.75 1.9 3.95 4.35.6-3.15 3 .75 4.3L8 11.55 4.15 13.6l.75-4.3-3.15-3 4.35-.6z"/></svg>"#,
    ),
    Icon::svg(
        "page-globe",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M14.25 8a6.25 6.25 0 1 1-12.5 0 6.25 6.25 0 0 1 12.5 0M1.75 8h12.5M8 1.75c3.5 3.75 3.5 8.75 0 12.5-3.5-3.75-3.5-8.75 0-12.5"/></svg>"#,
    ),
    Icon::svg(
        "page-box",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-linejoin="round" stroke-width="1.5" d="m8 1.75 5.75 3v6.5L8 14.25l-5.75-3v-6.5zm-5.75 3L8 7.75l5.75-3M8 7.75v6.5"/></svg>"#,
    ),
    Icon::svg(
        "page-plugin",
        r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M5.5 1.75V5m5-3.25V5M3.25 5h9.5v2.5a4.75 4.75 0 0 1-9.5 0zM8 12.25v2.5"/></svg>"#,
    ),
];

/// One that a newer server knows looks as a plugin that names none.
pub fn sign(icon: &str) -> &'static Icon {
    let at = PAGE_ICONS.iter().position(|name| *name == icon);
    &ICONS[at.unwrap_or(PAGE_ICONS.len() - 1)]
}

/// The plugins with a page, by their names. Each one is there once: from the computer of the window, or else from the
/// first one that has it.
pub fn pages(machines: &[Machine]) -> Vec<PluginPage> {
    let mut pages: Vec<PluginPage> = Vec::new();
    for (at, machine) in machines.iter().enumerate() {
        let views = machine
            .server
            .last()
            .into_iter()
            .flat_map(|work| &work.views);
        for PluginView { plugin, page, .. } in views {
            if let Some(page) = page
                && !pages.iter().any(|one| one.plugin == *plugin)
            {
                pages.push(PluginPage {
                    plugin: plugin.clone(),
                    title: page.title.clone(),
                    icon: page.icon.clone(),
                    machine: At(at),
                    is_there: true,
                });
            }
        }
    }
    pages.sort_by(|a, b| a.plugin.cmp(&b.plugin));
    pages
}

impl Window {
    /// Follows what the servers have now.
    pub fn take_pages(&mut self) -> bool {
        let now = pages(&self.machines);
        let mut all = self.plugin_pages.clone();
        for one in &mut all {
            match now.iter().find(|page| page.plugin == one.plugin) {
                Some(page) => one.clone_from(page),
                None => one.is_there = false,
            }
        }
        for page in now {
            if !all.iter().any(|one| one.plugin == page.plugin) {
                all.push(page);
            }
        }
        let is_new = all != self.plugin_pages;
        self.plugin_pages = all;
        is_new
    }

    pub fn plugin_page(&self, page: PageId) -> &PluginPage {
        &self.plugin_pages[page.0]
    }

    /// The view of a page, on the computer whose plugin it shows.
    pub fn on_page(&self, page: PageId) -> On<Where> {
        self.plugin_page(page).machine.on(Where::Page(page))
    }

    /// Those with an icon beside the Board.
    pub fn page_tools(&self) -> Vec<tools::Which> {
        let there = self.plugin_pages.iter().enumerate();
        let mut there: Vec<_> = there.filter(|(_, page)| page.is_there).collect();
        there.sort_by(|(_, a), (_, b)| a.plugin.cmp(&b.plugin));
        let icons = there.into_iter().take(MOST_ICONS);
        let icons = icons.map(|(at, page)| tools::Which::Plugin(PageId(at), page.clone()));
        icons.collect()
    }

    /// Opens the page of this plugin, or closes it when it shows.
    pub fn turn_page(&mut self, plugin: &str, tx: &mut Tx) {
        let shown = match self.shown_page() {
            Some(Which::Plugin(page)) => Some(&self.plugin_page(page).plugin[..]),
            _ => None,
        };
        match shown == Some(plugin) {
            true => self.close_page(tx),
            false => self.open_plugin_page(plugin, tx),
        }
    }

    pub fn open_plugin_page(&mut self, plugin: &str, tx: &mut Tx) {
        self.take_pages();
        let mut all = self.plugin_pages.iter();
        let Some(at) = all.position(|page| page.plugin == plugin && page.is_there) else {
            let why = format!("No plugin '{plugin}' with a page is here.");
            return self.complain(&why, tx.clock());
        };
        self.show_page(Which::Plugin(PageId(at)), tx.clock());
    }

    /// A key while the page shows.
    pub fn plugin_page_hears(&mut self, page: PageId, did: &Did, tx: &mut Tx) {
        let place = self.on_page(page);
        let does = match did {
            Did::Key(key) => self.shortcuts.now.in_card(key),
            Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
        };
        // A letter can still be for a field that went away while somebody wrote in it. Escape never is.
        let is_lost = self.view_in(place).is_some_and(View::is_lost);
        let is_inside = self.view_in(place).is_some_and(View::is_in_diff);
        let closes = does == Some(InList::Close)
            && !is_inside
            && (!is_lost || matches!(did, Did::Key(Key::ESCAPE)))
            && !tx.key_repeat();
        match closes {
            true if self.view_closes(place, tx) => {}
            true => self.close_page(tx),
            false => self.view_hears(place, did, tx),
        }
    }

    /// `at`: its place. `buttons`: as for [`bar`].
    pub fn plugin_page_view(&self, page: PageId, at: Rect, buttons: (f32, f32)) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let PluginPage { title, icon, .. } = self.plugin_page(page);
        let close = cross(format!("Close {title}"), true, theme);
        let close = close.on_press(|s: &mut Window, tx: &mut Tx| s.close_page(tx));
        let place = self.on_page(page);
        let view = self.view_in(place);
        let typing = match &self.hears {
            Hears::Field(of, name) if *of == place => Some(&name[..]),
            _ => None,
        };
        let bar = bar(buttons).window_drag();
        let bar = match view.and_then(|view| view.head_view(true, typing, theme)) {
            Some(head) => bar.child(head).children(self.wrong(at.w / 2.0)),
            None => {
                let name = text(title.clone()).font(theme.medium).color(rgb(theme.ink));
                bar.child(sidebar::sign_of_page(sign(icon), theme.ink))
                    .child(name.ml(STEP - OVER).min_w(0.0).truncate())
                    .children(self.wrong(at.w / 2.0))
                    .child(spacer())
            }
        };
        let bar = bar.child(close);
        let body = el().w_full().grow(1.0).min_h(0.0).clip_corners([0.0; 4]);
        let body = body.children(view.map(|view| view.view(self, true, typing, theme)));
        let notice = view.and_then(View::notice);
        col()
            .key(KEY)
            .w_full()
            .h_full()
            .label(title.clone())
            // Beside a field, a click ends the writing in it.
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| s.click_place(place, tx))
            .child(bar)
            .child(body)
            .children(notice.map(|says| below(says, theme)))
    }
}

/// What is wrong with the view, as at the bottom of a pane.
fn below(says: String, theme: &Theme) -> El {
    let says = text(says).font(theme.font).color(rgb(theme.ink));
    col()
        .w_full()
        .px(layout::INNER)
        .py(NOTICE)
        .border_sides([layout::HAIR, 0.0, 0.0, 0.0], ground::hair(theme))
        .child(says.wrap().w_full())
}

/// What a key or a click calls to open and close it.
pub fn call(page: &PluginPage) -> Call {
    Call::Page(page.plugin.clone())
}
