//! The Node that plugins run in: one pinned version from nodejs.org, for all profiles of the user. Kea never takes
//! the one on the PATH (decision 1).
//!
//! `curl` and `tar` of the system do the work. The checksum is Kea's own, so nothing depends on what they are.

use std::env::consts::{ARCH, OS};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Child;

use kea_protocol::text::Environment;
use sha2::{Digest, Sha256};

use super::{on_path, watched};

/// Beside the folders of the profiles. None of them can have this name, because a profile has no `_`.
const FOLDER: &str = "kea_node";
/// Twice as large as the archive. What is larger has a wrong checksum.
const MOST: u64 = 128 << 20;

pub struct Pin<'a> {
    version: &'a str,
    /// As nodejs.org calls it.
    system: &'a str,
    /// SHA-256 of the `.tar.gz`.
    sum: &'a str,
}

impl Pin<'static> {
    /// For another version, take the checksums from its `SHASUMS256.txt`, and check the signature of that file.
    pub fn here() -> Result<Pin<'static>, String> {
        let (system, sum) = match (OS, ARCH) {
            ("linux", "x86_64") => (
                "linux-x64",
                "1866b4e5a0116e006cdffd40c32980429760613406df18fa5e8900efd0a662cd",
            ),
            ("linux", "aarch64") => (
                "linux-arm64",
                "445cbe20f8dd106dabd470c81bcb0f7758684dac81dc2b68dffcb8af6de927b5",
            ),
            ("macos", "aarch64") => (
                "darwin-arm64",
                "61736b6519adcc3142aba5a7cffe0763cd750f96b58a27ea4c95f109d9fe6515",
            ),
            ("macos", "x86_64") => (
                "darwin-x64",
                "e03baed9ebdf74d98987bff133984d3546458ace517fe6669c6e995ff0c61a32",
            ),
            _ => {
                return Err(format!(
                    "plugins need Node, and Kea has none for {OS} {ARCH}"
                ));
            }
        };
        let version = "26.15.1";
        Ok(Pin {
            version,
            system,
            sum,
        })
    }
}

impl Pin<'_> {
    fn name(&self) -> String {
        format!("node-v{}-{}", self.version, self.system)
    }

    /// The program. `profile`: the folder of one.
    pub fn path(&self, profile: &Path) -> PathBuf {
        profile.with_file_name(FOLDER).join(self.name())
    }

    /// For a person who waits.
    pub fn comes(&self) -> String {
        let version = self.version;
        format!("Kea downloads Node {version} for its plugins, about 60 MB. It does this only once")
    }

    /// Whether a file is the program of an older version than this.
    fn is_after(&self, name: &str) -> bool {
        let numbers = |version: &str| -> Option<Vec<u32>> {
            version.split('.').map(|part| part.parse().ok()).collect()
        };
        let version = name.strip_prefix("node-v");
        let version = version.and_then(|rest| rest.strip_suffix(self.system)?.strip_suffix('-'));
        let version = version.and_then(numbers);
        version.is_some_and(|version| Some(version) < numbers(self.version))
    }
}

/// Puts the program at `node`, which is [`Pin::path`], in a folder that is there. It blocks for as long as the network needs.
pub fn get(pin: &Pin, node: &Path, env: &Environment) -> Result<(), String> {
    let around = node.parent().expect("`Pin::path` made it");
    let got = in_turn(pin, node, around, env);
    got.map_err(|why| {
        let version = pin.version;
        format!(
            "plugins need Node {version}, and Kea could not get it: {why}, and load the plugin again"
        )
    })
}

fn in_turn(pin: &Pin, node: &Path, around: &Path, env: &Environment) -> Result<(), String> {
    let no_disk = |e: io::Error| {
        let around = around.display();
        format!("{e}. Check that you may write in {around}, and that 250 MB are free there")
    };
    let new = around.join("new");
    let begin = || {
        // The system gives it back also when this server is killed.
        let alone = File::create(around.join("lock"))?;
        alone.lock()?;
        // Of one that was killed in the middle.
        match fs::remove_dir_all(&new) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => fs::create_dir(&new)?,
        }
        Ok(alone)
    };
    let _alone = begin().map_err(no_disk)?;
    // The server of another profile can have been faster.
    let got = match node.exists() {
        true => Ok(()),
        false => fetch(pin, &new, env, no_disk).and_then(|()| {
            let place = || {
                // Or a power cut could leave the name without all of the file.
                File::open(new.join("node"))?.sync_all()?;
                fs::rename(new.join("node"), node)?;
                File::open(around)?.sync_all()
            };
            place().map_err(no_disk)?;
            remove_older(pin, around);
            Ok(())
        }),
    };
    let _ = fs::remove_dir_all(&new);
    got
}

/// Leaves the program in `new`, and nothing there was run or unpacked before its checksum was right.
fn fetch(
    pin: &Pin,
    new: &Path,
    env: &Environment,
    no_disk: impl Fn(io::Error) -> String,
) -> Result<(), String> {
    let (name, version) = (pin.name(), pin.version);
    let archive = new.join("node.tar.gz");
    let start = |program: &str, args: &[&str]| {
        let found = on_path(env, program).ok_or_else(|| {
            format!("no '{program}' is on the PATH of your login shell. Install it")
        })?;
        let mut command = watched(env.clone(), &found);
        let child = command.args(args).current_dir(new).spawn();
        child.map_err(|e| format!("cannot run '{program}': {e}. Mend that"))
    };

    let url = format!("https://nodejs.org/dist/v{version}/{name}.tar.gz");
    // No limit for the whole, because a slow network is no error. One that stands still is.
    let patience = [
        "--connect-timeout",
        "20",
        "--speed-limit",
        "1000",
        "--speed-time",
        "30",
    ];
    let args = [&["-fsSL", "--proto", "=https"], &patience[..], &[&url]].concat();
    let mut curl = start("curl", &args)?;
    let from = curl.stdout.take().expect("it is a pipe");
    let copied = File::create(&archive).and_then(|to| copy(from.take(MOST), to));
    let sum = match copied {
        Ok(sum) => sum,
        Err(e) => {
            // This closes its input, which ends it.
            let _ = curl.wait();
            return Err(no_disk(e));
        }
    };
    ends(curl).map_err(|why| format!("{why}. Check the network"))?;
    if sum != pin.sum {
        let why = "what came from nodejs.org has a wrong checksum, so Kea threw it away. A network that wants a \
                   sign-in can answer in its place. Check the network";
        return Err(why.to_owned());
    }

    let program = format!("{name}/bin/node");
    let tar = start(
        "tar",
        &["-xzf", "node.tar.gz", "--strip-components=2", &program],
    )?;
    ends(tar).map_err(|why| no_disk(io::Error::other(why)))
}

/// Gives the checksum of all that went through.
fn copy(mut from: impl Read, mut to: File) -> io::Result<String> {
    let mut sum = Sha256::new();
    let mut piece = vec![0; 64 << 10];
    loop {
        match from.read(&mut piece)? {
            0 => return Ok(format!("{:x}", sum.finalize())),
            some => {
                sum.update(&piece[..some]);
                to.write_all(&piece[..some])?;
            }
        }
    }
}

/// Waits for the end of a [`watched`] program. An error is what it said first.
fn ends(mut child: Child) -> Result<(), String> {
    let input = child.stdin.take();
    let status = child.wait().map_err(|e| e.to_string())?;
    // Ends the process beside it, which has the pipe for the errors too.
    drop(input);
    let mut said = Vec::new();
    let errors = child.stderr.take().expect("it is a pipe");
    let _ = errors.take(64 << 10).read_to_end(&mut said);
    if status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&said);
    let first = said.lines().map(str::trim).find(|line| !line.is_empty());
    Err(first.map_or_else(
        || format!("it ended ({status})"),
        |line| line.trim_end_matches('.').to_owned(),
    ))
}

/// Only files, and only with the names that [`get`] gives. A newer one stays for a newer Kea, or two versions of Kea
/// would take turns with the download. What still runs goes on without its file.
fn remove_older(pin: &Pin, around: &Path) {
    let all = fs::read_dir(around).into_iter().flatten().flatten();
    for file in all.filter(|file| file.file_type().is_ok_and(|kind| kind.is_file())) {
        if file
            .file_name()
            .to_str()
            .is_some_and(|name| pin.is_after(name))
        {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    use kea_protocol::text::Text;

    use super::*;

    /// A folder with a small archive in the place of nodejs.org, which `curl` gives, and the place of a profile.
    struct Site {
        folder: PathBuf,
        sum: String,
    }

    impl Site {
        fn new() -> Site {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let folder =
                std::env::temp_dir().join(format!("kea-node-{}-{count}", std::process::id()));
            let made = folder.join("node-v3.10.0-test/bin");
            fs::create_dir_all(&made).unwrap();
            fs::create_dir_all(folder.join("bin")).unwrap();
            fs::create_dir(folder.join(FOLDER)).unwrap();
            fs::write(made.join("node"), "the real one").unwrap();
            fs::set_permissions(made.join("node"), fs::Permissions::from_mode(0o755)).unwrap();
            let mut tar = Command::new("tar");
            tar.args(["-czf", "good", "node-v3.10.0-test"]);
            assert!(tar.current_dir(&folder).status().unwrap().success());
            let good = File::open(folder.join("good")).unwrap();
            let sum = copy(good, File::create(folder.join("copy")).unwrap()).unwrap();
            let site = Site { folder, sum };
            site.answers("sleep 0.3; cat good");
            site
        }

        fn answers(&self, does: &str) {
            let folder = self.folder.display();
            let script = format!("#!/bin/sh\ncd '{folder}'\necho \"$@\" >> asked\n{does}\n");
            let curl = self.folder.join("bin/curl");
            fs::write(&curl, script).unwrap();
            fs::set_permissions(curl, fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn get(&self) -> Result<PathBuf, String> {
            let (version, system) = ("3.10.0", "test");
            let sum = &self.sum;
            let pin = Pin {
                version,
                system,
                sum,
            };
            let node = pin.path(&self.folder.join("kea-dev"));
            let path = format!("{}:/usr/bin:/bin", self.folder.join("bin").display());
            let env = Environment(vec![(Text::Utf8("PATH".into()), Text::Utf8(path))]);
            get(&pin, &node, &env).map(|()| node)
        }

        fn asked(&self) -> usize {
            let asked = fs::read_to_string(self.folder.join("asked"));
            asked.unwrap_or_default().lines().count()
        }

        fn has(&self) -> Vec<String> {
            let all = fs::read_dir(self.folder.join(FOLDER)).unwrap();
            let mut all: Vec<_> = (all.flatten())
                .map(|file| file.file_name().into_string().unwrap())
                .collect();
            all.sort();
            all
        }
    }

    impl Drop for Site {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn many_at_the_same_time_get_one_whole_node() {
        let site = Site::new();
        // As a server leaves it that was killed.
        let own = site.folder.join(FOLDER);
        fs::create_dir_all(own.join("new")).unwrap();
        fs::write(own.join("new/node"), "half").unwrap();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let node = site.get().unwrap();
                    assert_eq!(fs::read_to_string(&node).unwrap(), "the real one");
                    let mode = fs::metadata(&node).unwrap().permissions().mode();
                    assert_ne!(mode & 0o100, 0, "it cannot run");
                });
            }
        });
        assert_eq!(site.asked(), 1);
        assert_eq!(site.has(), ["lock", "node-v3.10.0-test"]);
    }

    #[test]
    fn what_is_not_the_real_one_is_never_there_and_the_next_try_begins_anew() {
        let site = Site::new();
        let cases = [
            ("cat good; echo more", "wrong checksum"),
            ("head -c 100 good", "wrong checksum"),
            (
                "echo 'curl: (6) no host' >&2; exit 6",
                "curl: (6) no host. Check the network",
            ),
            ("cat good; exit 18", "Check the network"),
        ];
        for (does, named) in cases {
            site.answers(does);
            let why = site.get().unwrap_err();
            assert!(why.contains(named), "{does}: {why}");
            assert_eq!(site.has(), ["lock"], "{does}");
        }
        site.answers("cat good");
        site.get().unwrap();
    }

    #[test]
    fn only_older_ones_that_kea_got_are_removed() {
        let site = Site::new();
        let own = site.folder.join(FOLDER);
        let stay = [
            "node-v3.11.0-test",
            "node-v3.2.0-other",
            "node-vmine-test",
            "notes",
        ];
        fs::create_dir_all(own.join("node-v2.0.0-test")).unwrap();
        for name in stay.iter().chain(&["node-v3.9.1-test"]) {
            fs::write(own.join(name), "").unwrap();
        }
        site.get().unwrap();
        let mut left = [
            &stay[..],
            &["lock", "node-v2.0.0-test", "node-v3.10.0-test"],
        ]
        .concat();
        left.sort();
        assert_eq!(site.has(), left);
    }
}
