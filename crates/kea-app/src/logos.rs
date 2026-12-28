//! The logos that a person has for agents: `logos/<agent>.svg`, beside the settings of this window.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock, mpsc};

use kea_client::Profile;
use rune::{OwnedIcon, admit_icon_svg};

use crate::follow;
use crate::link::Wake;

/// In bytes. Rune takes no larger icon.
const LARGEST: u64 = 32 << 10;

/// Those that can be shown, and what is wrong with the first of the others.
#[derive(Default)]
pub struct Read {
    logos: Vec<OwnedIcon>,
    pub trouble: Option<String>,
}

/// Those that count now. The signs are made in many places, and all of them show the same.
static NOW: RwLock<Vec<OwnedIcon>> = RwLock::new(Vec::new());

/// Of an agent, as it calls itself. The number is another one after each reading.
pub fn of(app: &str) -> Option<u64> {
    let now = NOW.read().unwrap_or_else(PoisonError::into_inner);
    Some(now.iter().find(|logo| logo.name() == app)?.id())
}

/// The one with this number, if it still counts.
pub fn get(id: u64) -> Option<OwnedIcon> {
    let now = NOW.read().unwrap_or_else(PoisonError::into_inner);
    now.iter().find(|logo| logo.id() == id).cloned()
}

impl Read {
    /// From now on these count. What is wrong is left.
    pub fn show(self) -> Option<String> {
        *NOW.write().unwrap_or_else(PoisonError::into_inner) = self.logos;
        self.trouble
    }
}

/// Reads the folder, and again after each change in it.
pub fn follow(profile: &Profile, wake: Wake) -> Result<(Read, mpsc::Receiver<Read>), String> {
    Ok(follow::follow(profile.logos()?, read, wake))
}

/// With the files that it read. Without the folder, there are none.
fn read(folder: &Path) -> (Read, Vec<PathBuf>) {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let is_logo = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().as_encoded_bytes();
        name.ends_with(b".svg") && !name.starts_with(b".")
    };
    let mut files: Vec<_> = entries.map(|entry| entry.path()).filter(is_logo).collect();
    files.sort();
    let mut all = Read::default();
    for path in &files {
        let app = path.file_stem().unwrap_or_default().to_string_lossy();
        match logo(&app, path) {
            Ok(logo) => all.logos.push(logo),
            Err(why) => {
                let says =
                    format!("logos/{app}.svg: {why}. Until it is right, the usual sign shows.");
                all.trouble.get_or_insert(says);
            }
        }
    }
    (all, files)
}

fn logo(app: &str, path: &Path) -> Result<OwnedIcon, String> {
    let cannot = |e: std::io::Error| format!("cannot read it: {e}");
    // To open a pipe would wait for a writer.
    if !fs::metadata(path).map_err(cannot)?.is_file() {
        return Err("it is not a file".to_owned());
    }
    let mut svg = String::new();
    let file = File::open(path).map_err(cannot)?;
    (file.take(LARGEST + 1).read_to_string(&mut svg)).map_err(cannot)?;
    if svg.len() as u64 > LARGEST {
        return Err("it is larger than 32 KiB".to_owned());
    }
    let clean = admit_icon_svg(&svg).map_err(|why| why.to_string())?;
    // It would draw the window again and again.
    if clean.animated {
        return Err("it moves".to_owned());
    }
    Ok(OwnedIcon::from_sanitized(app, clean))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Sign;
    use kea_client::{Content, Reported};
    use serde_json::json;

    #[test]
    fn a_broken_logo_is_named_and_the_others_show() {
        let folder = std::env::temp_dir().join(format!("kea-logos-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let ring = r##"<svg viewBox="0 0 8 4"><circle cx="4" cy="2" r="2" fill="#3366cc"/></svg>"##;
        let put = |name: &str, svg: &str| fs::write(folder.join(name), svg).unwrap();
        put("made-up.svg", ring);
        put("._made-up.svg", "what macOS leaves on other disks");
        let sign = |app: &str| {
            let said = json!({ "state": "idle", "app": app });
            let said: Reported = serde_json::from_value(said).unwrap();
            Sign::of(&Content::Empty, Some(&said))
        };
        assert_eq!(sign("made-up"), Sign::Agent);
        assert_eq!(read(&folder).0.show(), None);
        assert!(matches!(sign("made-up"), Sign::Own(_)));
        assert_eq!(sign("another"), Sign::Agent);
        let script = r#"<svg viewBox="0 0 8 8"><script>1</script></svg>"#;
        let large = format!("{ring}{}", " ".repeat(LARGEST as usize));
        let moves = r#"<svg viewBox="0 0 8 8"><circle cx="4" cy="4" r="2"><animate attributeName="r" values="1;2" dur="1s" repeatCount="indefinite"/></circle></svg>"#;
        for broken in [script, &large, moves, "", "no svg"] {
            put("another.svg", broken);
            let says = read(&folder).0.show().unwrap();
            assert!(says.starts_with("logos/another.svg: "), "{says}");
            assert_eq!(sign("another"), Sign::Agent);
            assert!(matches!(sign("made-up"), Sign::Own(_)));
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
