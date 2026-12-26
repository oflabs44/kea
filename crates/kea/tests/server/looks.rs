//! Programs that ask their terminal for its colours, and for light or dark.

use std::fs;
use std::time::Duration;

use kea_protocol::client::{Ask, Look, PaneName, StreamId, Tell, encode_input};
use kea_protocol::state::PaneId;

use crate::client::{Client, Home, eventually};
use crate::editor::{Editors, neovims};
use crate::screens::{capture, home};
use crate::workers::tab;

/// Wants to hear of each change, and asks at each new line that it gets. All that it hears goes to a file.
const ASKS: &str = r#"$| = 1; system "stty raw -echo"; print "\e[?2031hready";
    open $to, ">>", "$ARGV[0]heard"; $to->autoflush(1);
    while (sysread STDIN, $in, 1000) { print $to $in =~ s/\r//gr;
        print "\e]11;?\e\\\e]4;1;?\e\\\e[?996n" if $in =~ /\r/ }"#;

const DARK: &str = "\x1b[?997;1n";
const LIGHT: &str = "\x1b[?997;2n";

/// Each of its colours is this number.
fn look(n: u8, light: bool) -> Look {
    let color = [n; 3];
    Look {
        text: color,
        background: color,
        cursor: color,
        palette: [color; 16],
        light,
    }
}

fn says(client: &mut Client, look: Look) {
    client.send(&Tell::Look(look).encode().unwrap());
    // The server has it when it answers this.
    client.state();
}

struct Program<'a> {
    home: &'a Home,
    pane: u64,
    /// What it heard until now.
    heard: String,
}

impl Program<'_> {
    /// It hears this and nothing else.
    fn hears(&mut self, news: &str) {
        self.heard += news;
        let heard = || fs::read_to_string(self.home.path.join("heard")).unwrap_or_default();
        eventually("the program hears it", || heard().len() >= self.heard.len());
        assert_eq!(heard(), self.heard);
    }

    fn asks(&mut self, answers: &str) {
        let pane = self.pane.to_string();
        self.home.run(&["pane", "press", &pane, "enter"]);
        self.hears(answers);
    }
}

fn colours(n: u8, scheme: &str) -> String {
    let rgb = format!("rgb:{n:02x}{n:02x}/{n:02x}{n:02x}/{n:02x}{n:02x}");
    format!("\x1b]11;{rgb}\x1b\\\x1b]4;1;{rgb}\x1b\\{scheme}")
}

#[test]
fn a_program_hears_the_look_of_the_window_that_had_the_keys_last() {
    let (home, server) = home();
    fs::write(home.path.join("asks.pl"), ASKS).unwrap();
    let pane = tab(&home, r#"exec perl "$0asks.pl" "$0""#);
    eventually("it runs", || {
        capture(&home, pane, &[])["screen"][0] == "ready"
    });
    home.run(&["pane", "hide", &pane.to_string()]);
    let other = tab(&home, "exec cat");
    let mut program = Program {
        home: &home,
        pane,
        heard: String::new(),
    };

    let (mut first, mut second) = (server.client(), server.client());
    says(&mut first, look(0x10, false));
    program.hears(DARK);
    program.asks(&colours(0x10, DARK));
    // Nothing is new, and then another window opens.
    says(&mut first, look(0x10, false));
    says(&mut second, look(0xe0, true));
    program.asks(&colours(0x10, DARK));

    // Somebody types there, in any pane.
    let stream = StreamId(1);
    let attach = Ask::Attach {
        stream,
        pane: PaneName::Id(PaneId(other)),
        size: None,
        from: None,
    };
    second.ask(&attach).unwrap();
    second.send(&encode_input(stream, b"x").unwrap());
    program.hears(LIGHT);
    says(&mut first, look(0x20, false));
    program.asks(&colours(0xe0, LIGHT));

    // It closes, and its look stays until the other one says something.
    drop(second);
    program.asks(&colours(0xe0, LIGHT));
    eventually("the server knows that it closed", || {
        says(&mut first, look(0x20, false));
        std::thread::sleep(Duration::from_millis(20));
        let heard = fs::read_to_string(home.path.join("heard")).unwrap();
        heard.len() > program.heard.len()
    });
    program.hears(DARK);

    // A new server knows no look, and the program is still the one of before.
    server.kill();
    let server = home.serve();
    says(&mut server.client(), look(0xf0, true));
    program.hears(LIGHT);
    program.asks(&colours(0xf0, LIGHT));
}

#[test]
fn neovim_is_light_in_a_light_window_unless_the_person_says_otherwise() {
    const SAW: &str = "vim.g.saw = vim.o.background";
    for folder in neovims() {
        for (own, dark, light) in [
            ("", "dark", "light"),
            ("vim.o.background = 'dark'", "dark", "dark"),
        ] {
            let editors = Editors::with_setup(&folder, Some(&format!("{SAW}\n{own}\n")));
            let mut window = editors.home.client();
            says(&mut window, look(0xe0, true));
            let pane = editors.edit("shop/a.txt", &[]);
            assert_eq!(editors.lua(&pane, "vim.g.saw"), "light");
            assert_eq!(editors.lua(&pane, "vim.o.background"), light);
            says(&mut window, look(0x10, false));
            eventually("it hears of the change", || {
                editors.lua(&pane, "vim.o.background") == dark
            });
        }
    }
}
