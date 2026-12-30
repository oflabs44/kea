//! The page of a plugin: its view in the place of the Board, for what belongs to no project. The view itself is the same
//! as in a pane (`view.rs`). Here is which plugins have one, and what stands around it.

use kea_client::{PAGE_ICONS, PluginView};
use kea_term::Key;
use rune::{Align, Cursor, El, Icon, Side, Tx, col, el, row, spacer, text};

use crate::call::Call;
use crate::draw::{floating, rgb};
use crate::ground;
use crate::layout::{self, OVER, Rect, STEP, round};
use crate::machine::{At, HERE, Machine, On};
use crate::order::Did;
use crate::panel::step;
use crate::shortcuts::InList;
use crate::sidebar;
use crate::tasks;
use crate::theme::Theme;
use crate::tools;
use crate::view::{View, Where};
use crate::window::{Hears, NOTICE, Which, Window, bar, cross};

/// More have no room in the foot of the sidebar. The panel has them all.
const MOST_ICONS: usize = 2;

/// What a menu or a card of the page stays inside.
pub const KEY: &str = "plugin-page";
/// The name of the account.
const SWITCH: &str = "plugin-page-account";

/// By its place in [`Window::plugin_pages`], which only grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId(usize);

/// By its place in [`Window::accounts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AccountId(usize);

/// One that the server here has, or had while this window was open.
#[derive(Debug, Clone, PartialEq, Hash)]
pub struct PluginPage {
    pub plugin: String,
    pub title: String,
    pub icon: String,
    pub is_there: bool,
    /// The account that it shows, and the computer that has it. The first one is the active one here, and then only the
    /// person changes it, for this window alone. `None`: it was never open, or nothing here says a name.
    pub chosen: Option<On<AccountId>>,
}

/// A row of the switch: only the name, because a person thinks of it and not of a computer.
#[derive(Debug, PartialEq)]
pub struct Account {
    pub name: String,
    /// That does the work.
    pub machine: At,
    is_connected: bool,
}

/// The name that the page acts with, and with more than one the way to the others. Kea draws it where the view has
/// `<Accounts />`, so the name is always the one that a press goes out with.
#[derive(Debug, Clone, PartialEq, Hash)]
pub struct Switch {
    page: PageId,
    shown: Option<String>,
    is_only: bool,
    /// Why nothing happens at its computer now.
    away: Option<&'static str>,
}

impl Switch {
    pub fn view(&self, theme: &Theme) -> El {
        let page = self.page;
        let away = self.away;
        let away = away.map(|why| text(why).font(theme.font).color(rgb(theme.quiet)).nowrap());
        let says = self.shown.as_deref().unwrap_or("Choose an account");
        let ink = if self.is_only { theme.quiet } else { theme.ink };
        let name = text(says.to_owned()).font(theme.font);
        let name = row()
            .h(layout::SMALL_BUTTON)
            .px(6.0)
            .items_center()
            .child(name.color(rgb(ink)).nowrap());
        let name = match self.is_only {
            true => name,
            false => name
                .key(SWITCH)
                .role("button")
                .label(format!("Switch the account, now {says}"))
                .gap(2.0)
                .radius(round::PART)
                .no_window_drag()
                .cursor(Cursor::Pointer)
                .hover_fill(ground::hover(theme))
                .on_press(move |s: &mut Window, tx: &mut Tx| s.open_accounts(page, tx))
                .child(rune::icon(&sidebar::OPEN, layout::icon::SMALL).color(rgb(theme.quiet))),
        };
        let all = row().items_center().gap(STEP);
        all.children(away).child(name)
    }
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

/// The plugins with a page, by their names. Only those of the computer of the window: a page of another computer shows
/// what is private there and acts with the logins there, so it comes only when the person switches to an account of it.
pub fn pages(machines: &[Machine]) -> Vec<PluginPage> {
    let here = machines.get(HERE.0);
    let work = here.and_then(|machine| machine.server.last());
    let views = work.into_iter().flat_map(|work| &work.views);
    let pages = views.filter_map(|PluginView { plugin, page, .. }| {
        let page = page.as_ref()?;
        Some(PluginPage {
            plugin: plugin.clone(),
            title: page.title.clone(),
            icon: page.icon.clone(),
            is_there: true,
            chosen: None,
        })
    });
    let mut pages: Vec<_> = pages.collect();
    pages.sort_by(|a, b| a.plugin.cmp(&b.plugin));
    pages
}

impl Window {
    /// Follows what the server here has now.
    pub fn take_pages(&mut self) -> bool {
        let now = pages(&self.machines);
        let mut all = self.plugin_pages.clone();
        for one in &mut all {
            match now.iter().find(|page| page.plugin == one.plugin) {
                Some(page) => {
                    let chosen = one.chosen;
                    one.clone_from(page);
                    one.chosen = chosen;
                }
                None => one.is_there = false,
            }
        }
        for page in now {
            if !all.iter().any(|one| one.plugin == page.plugin) {
                all.push(page);
            }
        }
        let mut is_new = all != self.plugin_pages;
        self.plugin_pages = all;
        if let Some(Which::Plugin(page)) = self.shown_page() {
            is_new |= self.begin_account(page);
        }
        is_new
    }

    /// The first time that somebody looks at the page, it is that of the active account of this computer.
    fn begin_account(&mut self, page: PageId) -> bool {
        if self.plugin_page(page).chosen.is_some() {
            return false;
        }
        let here = self.machines.get(HERE.0).and_then(|own| own.server.now());
        let plugin = &self.plugin_page(page).plugin;
        let own = here.and_then(|work| work.views.iter().find(|view| view.plugin == *plugin));
        let first = own.and_then(|view| view.accounts.first().cloned());
        first
            .inspect(|name| self.takes_account(page, HERE, name))
            .is_some()
    }

    fn takes_account(&mut self, page: PageId, machine: At, name: &str) {
        let known = self.accounts.iter().position(|own| own == name);
        let at = known.unwrap_or_else(|| {
            self.accounts.push(name.to_owned());
            self.accounts.len() - 1
        });
        self.plugin_pages[page.0].chosen = Some(machine.on(AccountId(at)));
    }

    /// The name of the account of a page.
    pub fn account_of(&self, place: Where) -> Option<&str> {
        match place {
            Where::Pane(_) | Where::Page(_, None) => None,
            Where::Page(_, Some(AccountId(at))) => Some(&self.accounts[at]),
        }
    }

    /// The view of a page, on the computer of its account.
    pub fn on_page(&self, page: PageId) -> On<Where> {
        match self.plugin_page(page).chosen {
            Some(chosen) => chosen.machine.on(Where::Page(page, Some(chosen.id))),
            None => HERE.on(Where::Page(page, None)),
        }
    }

    /// Between which the person can switch: of all connected computers, this one first. A name that is on two of them
    /// has one row. The one that shows stays, also when its computer is away.
    fn accounts(&self, page: PageId) -> Vec<Account> {
        let PluginPage { plugin, chosen, .. } = self.plugin_page(page);
        let mut all: Vec<Account> = Vec::new();
        for (at, Machine { server, .. }) in self.machines.iter().enumerate() {
            let machine = At(at);
            let is_connected = server.now().is_some();
            let is_chosen = chosen.is_some_and(|chosen| chosen.machine == machine);
            let work = server.last().filter(|_| is_connected || is_chosen);
            let views = work.into_iter().flat_map(|work| &work.views);
            let names = views.filter(|view| view.plugin == *plugin);
            for name in names.flat_map(|view| view.accounts.iter().cloned()) {
                let one = Account {
                    name,
                    machine,
                    is_connected,
                };
                match all.iter_mut().find(|own| own.name == one.name) {
                    Some(own) if !own.is_connected => *own = one,
                    Some(_) => {}
                    None => all.push(one),
                }
            }
        }
        if let Some(chosen) = chosen {
            let name = &self.accounts[chosen.id.0];
            if !all.iter().any(|own| own.name == *name) {
                all.push(Account {
                    name: name.clone(),
                    machine: chosen.machine,
                    is_connected: false,
                });
            }
        }
        all
    }

    /// For a command. The page shows already.
    pub fn switch_to(&mut self, name: &str, tx: &mut Tx) {
        let Some(Which::Plugin(page)) = self.shown_page() else {
            return;
        };
        let all = self.accounts(page).into_iter();
        let named = all
            .filter(|own| own.is_connected)
            .find(|own| own.name == name);
        match named {
            Some(Account { machine, .. }) => self.takes_account(page, machine, name),
            None => {
                let why = format!("No connected computer is signed in as '{name}'.");
                self.complain(&why, tx.clock());
            }
        }
    }

    fn open_accounts(&mut self, page: PageId, tx: &mut Tx) {
        self.click_place(self.on_page(page), tx);
        let shown = self.account_of(self.on_page(page).id);
        let all = self.accounts(page);
        let at = all.iter().position(|own| Some(&own.name[..]) == shown);
        self.accounts_at = Some(at.unwrap_or(0));
    }

    /// The line at `nth`.
    fn pick_account(&mut self, page: PageId, nth: usize) {
        self.accounts_at = None;
        if let Some(Account { name, machine, .. }) = self.accounts(page).into_iter().nth(nth) {
            self.takes_account(page, machine, &name);
        }
    }

    pub fn plugin_page(&self, page: PageId) -> &PluginPage {
        &self.plugin_pages[page.0]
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
            let why = format!("No plugin '{plugin}' with a page is on this computer.");
            return self.complain(&why, tx.clock());
        };
        self.begin_account(PageId(at));
        self.show_page(Which::Plugin(PageId(at)), tx.clock());
    }

    /// A key while the page shows.
    pub fn plugin_page_hears(&mut self, page: PageId, did: &Did, tx: &mut Tx) {
        let place = self.on_page(page);
        let does = match did {
            Did::Key(key) => self.shortcuts.now.in_card(key),
            Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
        };
        if let Some(nth) = self.accounts_at {
            let last = self.accounts(page).len().saturating_sub(1);
            match does {
                Some(InList::Close) => self.accounts_at = None,
                Some(does) if does.steps().is_some() => {
                    self.accounts_at = Some(step(nth, does.steps().unwrap_or(0), last));
                }
                Some(_) if !tx.key_repeat() => self.pick_account(page, nth),
                _ => {}
            }
            return;
        }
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
        // The name is never hidden: without a place in the view, it stands here.
        let switch = self
            .switch(page)
            .filter(|_| !view.is_some_and(View::has_accounts));
        let switch = switch.map(|switch| switch.view(theme).ml(STEP));
        let bar = bar.children(switch).child(close);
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
            .children(self.accounts_menu(page).into_iter().flatten())
    }

    /// `None`: the plugin says no names.
    pub fn switch(&self, page: PageId) -> Option<Switch> {
        let place = self.on_page(page);
        let shown = self.account_of(place.id);
        let count = self.accounts(page).len();
        let away = self.machines[place.machine.0].server.trouble();
        (count > 0).then(|| Switch {
            page,
            shown: shown.map(str::to_owned),
            is_only: shown.is_some() && count == 1,
            away: away.filter(|_| shown.is_some()),
        })
    }

    /// The small list below the name, and what closes it with a click beside it.
    fn accounts_menu(&self, page: PageId) -> Option<[El; 2]> {
        let nth = self.accounts_at?;
        let shown = self.account_of(self.on_page(page).id);
        let theme = &self.theme.on(&self.theme.grounds.floats);
        let rows = self.accounts(page).into_iter().enumerate();
        let rows = rows.map(|(at, Account { name, .. })| {
            let is_shown = shown == Some(&name[..]);
            let line = tasks::choice(name, is_shown, at == nth, theme);
            line.on_press(move |s: &mut Window, _: &mut Tx| s.pick_account(page, at))
        });
        let menu = col().key("plugin-page-accounts").role("menu").padding(4.0);
        let menu = floating(menu.children(rows.collect::<Vec<_>>()), theme);
        let menu = menu.anchored(SWITCH, Side::Bottom, Align::End, 4.0);
        let beside = el().key("plugin-page-beside").absolute(0.0, 0.0);
        let beside = beside.w_full().h_full().anchored_backdrop(SWITCH);
        let beside = beside.on_press(|s: &mut Window, _: &mut Tx| s.accounts_at = None);
        Some([beside, menu])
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
