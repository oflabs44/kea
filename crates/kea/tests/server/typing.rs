//! How long a key takes from a client to its echo, beside panes that write as much as they can. The
//! server and the workers are real processes. `KEA_TEST_LONG=1` measures every case, and `other` or `shop`
//! those of one project.

use std::io::Write;
use std::time::Duration;

use kea_client::{Connection, News, PaneId, PaneName, Stream};
use tokio::time::{Instant, sleep, timeout};

use crate::client::Home;
use crate::screens::home_alone;
use crate::streams::{block_on, open};

/// Cheap for the terminal library, dear, and each 1,000 times dearer than text.
const FLOODS: [&str; 3] = [
    "exec yes",
    "exec cat /dev/urandom",
    r#"exec perl -e '$x = "\e[?40h" . "\e[?3h\e[?3l" x 6000; syswrite(STDOUT, $x) while 1'"#,
];

fn pane(home: &Home, project: &str, script: &str) -> u64 {
    let run = [
        "tab",
        "new",
        project,
        "--",
        "sh",
        "-c",
        script,
        &home.mark(),
    ];
    home.run(&run)["pane"].as_u64().unwrap()
}

async fn attach(connection: &Connection, pane: u64) -> Stream {
    let pane = PaneName::Id(PaneId(pane));
    connection.attach(pane, None, None).await.unwrap()
}

/// The times of so many keys, sorted, or of what 4 seconds are enough for. The client shows all panes over one connection.
async fn type_keys(home: &Home, quiet: u64, floods: &[u64], keys: usize) -> Vec<Duration> {
    let connection = open(home).await;
    for flood in floods {
        let mut stream = attach(&connection, *flood).await;
        // The flood goes on, also for a client that does not draw it.
        tokio::spawn(async move { while stream.output.next().await.is_ok() {} });
    }
    let mut stream = attach(&connection, quiet).await;
    while !matches!(stream.output.next().await, Ok(News::Screen { .. })) {}
    while timeout(Duration::from_millis(200), stream.output.next())
        .await
        .is_ok()
    {}
    let mut times = Vec::new();
    let until = Instant::now() + Duration::from_secs(4);
    for key in 0..keys {
        if Instant::now() > until {
            break;
        }
        let begin = Instant::now();
        stream.input.send(b"x").await;
        while !matches!(stream.output.next().await.unwrap(), News::Output(_)) {}
        times.push(begin.elapsed());
        // Not in step with anything.
        sleep(Duration::from_millis(8 + key as u64 % 5)).await;
    }
    times.sort();
    times
}

fn say(what: &str, times: &[Duration]) {
    let at = |part: usize| times[(times.len() - 1) * part / 100].as_secs_f64() * 1000.0;
    let (median, late, worst) = (at(50), at(95), at(100));
    let line = format!("{what:<34} {median:6.2} ms  {late:6.2} ms  {worst:7.2} ms\n");
    // Not `println!`, which the test harness keeps to itself.
    std::io::stderr().write_all(line.as_bytes()).unwrap();
}

#[test]
fn a_key_is_fast_beside_every_flood() {
    let part = std::env::var("KEA_TEST_LONG").ok();
    let long = part.is_some();
    let (home, _server) = home_alone();
    home.run(&[
        "project",
        "new",
        "--local",
        "other",
        "--folder",
        &home.mark(),
    ]);
    let quiet = pane(&home, "shop", "exec cat");
    let keys = if long { 200 } else { 40 };
    let counts: &[usize] = if long { &[1, 3, 10] } else { &[4] };
    let alone = block_on(type_keys(&home, quiet, &[], keys));
    say("no flood", &alone);
    for project in ["other", "shop"] {
        if part
            .as_ref()
            .is_some_and(|part| part != "1" && part != project)
        {
            continue;
        }
        for (name, flood) in ["yes", "urandom", "costly"].iter().zip(FLOODS) {
            for count in counts {
                let floods: Vec<_> = (0..*count).map(|_| pane(&home, project, flood)).collect();
                if long {
                    std::thread::sleep(Duration::from_millis(500));
                }
                let times = block_on(type_keys(&home, quiet, &floods, keys));
                let place = if project == "shop" { "same" } else { "other" };
                say(&format!("{count} {name}, {place} project"), &times);
                let begin = std::time::Instant::now();
                home.run(&["pane", "end", &floods[0].to_string()]);
                let took = begin.elapsed();
                assert!(took < Duration::from_secs(3), "the end took {took:?}");
                if long {
                    say("  the end of one", &[took]);
                }
                for flood in &floods[1..] {
                    home.run(&["pane", "end", &flood.to_string()]);
                }
                // Far more than it takes, and far less than when one stream stops another.
                let median = times[times.len() / 2];
                let worst = times[times.len() - 1];
                assert!(long || median < Duration::from_millis(100), "{median:?}");
                assert!(long || worst < Duration::from_secs(3), "{worst:?}");
            }
        }
    }
}
