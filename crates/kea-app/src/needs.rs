//! The small panel at the top right for agents that wait for the person where they do not look. It says who and for
//! what, and a click goes there. What a task wants goes to its orchestrator, so it is not here.

use kea_client::{Need, PaneId, ProgramStatus, Reported};
use rune::{Anim, Cursor, Curve, Easing, El, Transition, Tx, col, row, text};

use crate::agent::Sign;
use crate::draw::{floating, rgb};
use crate::ground;
use crate::layout::{EDGE, ROW, Rect, SMALL_BUTTON, STEP, TITLE, round};
use crate::machine::{At, Machine, On};
use crate::sidebar;
use crate::team::Teams;
use crate::theme::{Theme, sized};
use crate::window::{Window, cross};

/// So long an agent waits before its row comes, in seconds. One that goes on by itself shows nothing.
const REST: f64 = 3.0;
/// The most lines. Of more agents, the last line says how many.
const MOST: usize = 4;
/// As wide as the card of the sidebar.
const WIDTH: f32 = 320.0;
const PAD: f32 = 6.0;
/// Between the two lines of a row.
const LINES: f32 = 2.0;
/// The most room for the name of a computer.
const PLACE: f32 = 90.0;
/// The box of a sign.
const SIGN: f32 = 20.0;
/// How long it takes to come and to go, in seconds.
const COMES: f32 = 0.18;
const GOES: f32 = 0.12;

/// An agent that waits for the person.
#[derive(Debug, PartialEq)]
struct Wait {
    pane: On<PaneId>,
    /// As its server says it. With another one, it waits for something new.
    since: Option<u64>,
    is: Is,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Is {
    New {
        until: f64,
    },
    Waits,
    /// The person closed the panel, which this one does not bring back.
    PutAway,
}

/// In the order in which this window heard of them, as the clocks of two machines differ.
#[derive(Default)]
pub struct Needs(Vec<Wait>);

fn wants(reported: &Reported) -> Option<Option<Need>> {
    match reported.status {
        ProgramStatus::Blocked { kind } => Some(kind),
        _ => None,
    }
}

impl Needs {
    /// Gives whether one has waited long enough now, and when the next one has.
    pub fn look(&mut self, machines: &[Machine], now: f64) -> (bool, Option<f64>) {
        let mut waiting = Vec::new();
        for (at, machine) in machines.iter().enumerate() {
            // Also of a machine that is away: when it is back, nothing is new.
            let statuses = machine.server.last().into_iter().flat_map(|w| &w.statuses);
            let blocked = statuses.filter(|one| wants(&one.reported).is_some());
            let at = At(at);
            waiting.extend(blocked.map(|one| (at.on(one.pane), one.reported.since)));
        }
        (self.0).retain(|wait| waiting.contains(&(wait.pane, wait.since)));
        waiting.retain(|(pane, _)| self.0.iter().all(|wait| wait.pane != *pane));
        waiting.sort_by_key(|(_, since)| *since);
        let until = now + REST;
        self.0.extend(waiting.into_iter().map(|(pane, since)| Wait {
            pane,
            since,
            is: Is::New { until },
        }));
        let mut came = false;
        let mut next: Option<f64> = None;
        for wait in &mut self.0 {
            match wait.is {
                Is::New { until } if until <= now => {
                    wait.is = Is::Waits;
                    came = true;
                }
                Is::New { until } => next = Some(next.map_or(until, |next| next.min(until))),
                Is::Waits | Is::PutAway => {}
            }
        }
        (came, next)
    }

    /// Those with a row. None, when the person closed the panel and nothing came since. `seen`: the panes in view.
    pub fn rows(&self, machines: &[Machine], seen: &[On<PaneId>]) -> Vec<On<PaneId>> {
        let is_there = |pane: On<PaneId>| machines[pane.machine.0].server.now().is_some();
        let rows = self.0.iter().filter(|wait| {
            !matches!(wait.is, Is::New { .. }) && !seen.contains(&wait.pane) && is_there(wait.pane)
        });
        let rows: Vec<_> = rows.collect();
        match rows.iter().any(|wait| wait.is == Is::Waits) {
            true => rows.iter().map(|wait| wait.pane).collect(),
            false => Vec::new(),
        }
    }

    pub fn put_away(&mut self) {
        for wait in &mut self.0 {
            if wait.is == Is::Waits {
                wait.is = Is::PutAway;
            }
        }
    }
}

/// What it waits for, in one word where Kea knows it.
fn word(need: Option<Need>) -> &'static str {
    match need {
        Some(Need::Permission) => "Permission",
        Some(Need::Question) => "Question",
        Some(Need::Auth) => "Sign-in",
        None => "Needs you",
    }
}

/// How many of `all` agents get a row. The others are in one line. `tall`: a row, `below`: the pane below the panel.
fn shown(all: usize, tall: f32, below: f32) -> usize {
    let most = match 2.0 * PAD + (MOST - 1) as f32 * tall > below / 2.0 {
        true => 2,
        false if all <= MOST => MOST,
        false => MOST - 1,
    };
    all.min(most)
}

/// `rows`: from [`Needs::rows`]. `keys`: those that go to the next one. `area`: of the panes. `below`: how tall the
/// pane below the panel is. `here`: the machine of the project in the window.
pub fn view(
    machines: &[Machine],
    rows: &[On<PaneId>],
    keys: &str,
    area: Rect,
    below: f32,
    here: At,
    theme: &Theme,
) -> Option<El> {
    let theme = &theme.on(&theme.grounds.floats);
    let teams = Teams::new(machines);
    let whole: Vec<_> = (rows.iter())
        .filter_map(|id| {
            let (_, pane) = sidebar::find(machines, *id)?;
            let reported = &teams.reported(*id)?.reported;
            Some((*id, pane, reported, teams.called(*id)?))
        })
        .collect();
    if whole.is_empty() {
        return None;
    }
    // As in the card of the sidebar.
    let body = sized(theme.font, -1.0);
    let tall = theme.medium.line_height + LINES + body.line_height + 2.0 * STEP;
    let shown = shown(whole.len(), tall, below);
    let width = WIDTH.min(area.w - 2.0 * EDGE);
    let quiet = |says: String| text(says).font(body).color(rgb(theme.quiet)).nowrap();
    let line = |id: On<PaneId>| {
        let line = row()
            .role("button")
            .focusable(false)
            .cursor(Cursor::Pointer)
            .w_full()
            .px(STEP)
            .gap(STEP)
            .radius(round::CONTROL)
            .hover_fill(ground::hover(theme));
        line.on_press(move |s: &mut Window, tx: &mut Tx| s.go_to_waiting_agent(id, tx))
    };
    let mut lines: Vec<_> = (whole[..shown].iter().enumerate())
        .map(|(at, (id, pane, reported, name))| {
            let word = word(wants(reported).flatten());
            let asks = reported.asks.as_deref().unwrap_or(word);
            let sign = Sign::of(&pane.content, Some(reported));
            let strong = text(name.clone()).font(theme.medium).color(rgb(theme.ink));
            let strong = strong.nowrap().w_full().truncate();
            // The cross stands at the end of the first name.
            let strong = strong.pr(if at == 0 { SIGN + STEP } else { 0.0 });
            let asks = quiet(asks.to_owned()).grow(1.0).min_w(0.0).truncate();
            // Where it is, when that is another computer than the one of the project in the window.
            let place = (id.machine != here).then(|| {
                let name = machines[id.machine.0].name.clone();
                quiet(name).max_w(PLACE).truncate()
            });
            let asks = row().w_full().gap(2.0 * STEP).child(asks).children(place);
            line(*id)
                .key(format!("needs-{}-{}", id.machine.0, id.id.0))
                .label(format!(
                    "Go to {name}. {word}: {}",
                    reported.asks.as_deref().unwrap_or_default()
                ))
                .py(STEP)
                .items_start()
                .child(sign.view(Some(reported.status), true, theme))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(LINES)
                        .child(strong)
                        .child(asks),
                )
        })
        .collect();
    if let Some((next, ..)) = whole.get(shown) {
        let more = format!("{} more", whole.len() - shown);
        let more = line(*next)
            .key("needs-more")
            .label(format!("{more}. Go to the next one"))
            .h(ROW)
            .items_center()
            // Below the names.
            .child(quiet(more).ml(SIGN + STEP).grow(1.0))
            .child(quiet(keys.to_owned()));
        lines.push(more);
    }
    let close = cross("Put away until something new waits".to_owned(), true, theme)
        .role("button")
        .focusable(false)
        .absolute(width - EDGE - SMALL_BUTTON + 5.0, PAD + 6.0)
        .on_press(|s: &mut Window, _: &mut Tx| s.needs.put_away());
    let rows = col().w_full().instant_changes().children(lines);
    let panel = col()
        .key("needs")
        .role("status")
        .label("Agents that wait for you")
        .absolute(area.x + area.w - EDGE - width, area.y + TITLE + EDGE)
        .w(width)
        .px(PAD)
        .py(PAD)
        .focusable(false)
        // A click between the rows is not for the pane below.
        .on_press(|_: &mut Window, _: &mut Tx| {})
        .child(rows)
        .child(close);
    // All else in the window is there at once. This comes by itself, so it comes calmly, and it never moves.
    let panel = floating(panel, theme)
        .animated_changes()
        .frame_motion(Anim::INSTANT)
        .transition(Transition::opacity())
        .transition_motion(
            Curve::tween(COMES, Easing::EASE_OUT),
            Curve::tween(GOES, Easing::EASE_OUT),
        );
    Some(panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Work;
    use crate::machine::HERE;
    use crate::window::tests::machine;
    use serde_json::json;

    /// The panes that are blocked, and since when.
    fn mac(blocked: &[(u64, u64)]) -> [Machine; 1] {
        let status = |(pane, since): &(u64, u64)| {
            let says =
                json!({ "pane": pane, "state": "blocked", "kind": "permission", "since": since });
            serde_json::from_value(says).unwrap()
        };
        let statuses = blocked.iter().map(status).collect();
        [machine(
            "mac",
            Work {
                statuses,
                ..Work::default()
            },
        )]
    }

    #[test]
    fn a_low_pane_gets_two_rows_at_most() {
        let of = |below| [1, 2, 3, 4, 6].map(|all| shown(all, 55.0, below));
        assert_eq!(of(700.0), [1, 2, 3, 4, 3]);
        assert_eq!(of(300.0), [1, 2, 2, 2, 2]);
    }

    fn rows(needs: &Needs, machines: &[Machine], seen: &[u64]) -> Vec<u64> {
        let seen: Vec<_> = seen.iter().map(|pane| HERE.on(PaneId(*pane))).collect();
        let rows = needs.rows(machines, &seen).into_iter();
        rows.map(|pane| pane.id.0).collect()
    }

    #[test]
    fn one_that_goes_on_soon_never_shows_and_the_oldest_is_first() {
        let mut needs = Needs::default();
        assert_eq!(needs.look(&mac(&[(1, 50)]), 10.0), (false, Some(13.0)));
        assert_eq!(needs.look(&mac(&[]), 12.0), (false, None));
        let two = mac(&[(2, 70), (3, 60)]);
        needs.look(&two, 20.0);
        assert!(rows(&needs, &two, &[]).is_empty());
        assert_eq!(needs.look(&two, 23.0), (true, None));
        assert_eq!(rows(&needs, &two, &[]), [3, 2]);
        // It goes on.
        let one = mac(&[(2, 70)]);
        needs.look(&one, 24.0);
        assert_eq!(rows(&needs, &one, &[]), [2]);
        // The next thing that it waits for has to last as long again.
        let again = mac(&[(2, 90)]);
        assert_eq!(needs.look(&again, 30.0), (false, Some(33.0)));
        assert!(rows(&needs, &again, &[]).is_empty());
    }

    #[test]
    fn one_in_view_has_no_row_and_a_closed_panel_comes_back_only_with_a_new_one() {
        let mut needs = Needs::default();
        let two = mac(&[(1, 50), (2, 60)]);
        needs.look(&two, 0.0);
        needs.look(&two, REST);
        assert_eq!(rows(&needs, &two, &[1]), [2]);
        needs.put_away();
        assert!(rows(&needs, &two, &[]).is_empty());
        let three = mac(&[(1, 50), (2, 60), (3, 70)]);
        needs.look(&three, 10.0);
        assert!(rows(&needs, &three, &[]).is_empty());
        needs.look(&three, 10.0 + REST);
        // Where the person looks, nothing comes back for it.
        assert!(rows(&needs, &three, &[3]).is_empty());
        assert_eq!(rows(&needs, &three, &[]), [1, 2, 3]);
    }

    #[test]
    fn one_of_a_machine_that_is_away_has_no_row_and_is_not_new_when_it_is_back() {
        let mut needs = Needs::default();
        let mut one = mac(&[(1, 50)]);
        needs.look(&one, 0.0);
        needs.look(&one, REST);
        let there = one[0].server.clone();
        one[0].server = crate::link::Server::Away {
            since: 0,
            why: "no route".to_owned(),
            work: there.last().cloned(),
            is_hurried: false,
        };
        assert_eq!(needs.look(&one, 10.0), (false, None));
        assert!(rows(&needs, &one, &[]).is_empty());
        one[0].server = there;
        assert_eq!(needs.look(&one, 20.0), (false, None));
        assert_eq!(rows(&needs, &one, &[]), [1]);
    }
}
