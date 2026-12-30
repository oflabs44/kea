//! The images of the conversation in a pane, as large as its agent has them. A terminal often has only small ones.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, PoisonError};

use kea_protocol::client::PaneImage;
use kea_term::Name;

use super::claude::{Index, Unreadable};
use super::{MOST_KEPT, Reads, Source, find, of_pane, on_the_disk};
use crate::core::Core;
use crate::model::PaneRef;

/// So many does a list have at most, the last ones.
const MOST: usize = 1000;

/// The images of a conversation, and the step of each one.
pub struct Images {
    id: String,
    index: Index,
    all: Vec<(PaneImage, usize)>,
}

impl Images {
    fn of(id: &str, file: &Path) -> Result<Images, Unreadable> {
        let index = Index::of(file, None)?;
        let mut all = Vec::new();
        let mut known = HashSet::new();
        for step in 0..index.body() {
            for (_, bytes) in index.pictures(step)? {
                let name = Name::of_file(&bytes);
                if let Some(size) = size(&bytes)
                    && known.insert(name)
                {
                    all.push((name, size, step));
                }
            }
        }
        let last = all.split_off(all.len().saturating_sub(MOST)).into_iter();
        let all = (last.zip(1..)).map(|((name, (width, height), step), number)| {
            let image = PaneImage {
                number,
                image: name.to_string(),
                width,
                height,
            };
            (image, step)
        });
        let (id, all) = (id.to_owned(), all.collect());
        Ok(Images { id, index, all })
    }

    fn bytes(&self, name: &str) -> Option<Vec<u8>> {
        let (_, step) = self.all.iter().find(|(one, _)| one.image == name)?;
        let mut pictures = self.index.pictures(*step).ok()?.into_iter();
        pictures.find_map(|(_, bytes)| (Name::of_file(&bytes).to_string() == name).then_some(bytes))
    }
}

/// In their order. None when there is no conversation that Kea can read.
pub async fn list(core: &Core, pane: &PaneRef) -> Vec<PaneImage> {
    let images = look(core, pane, |home, reads, id| {
        let (file, _) = find(home, id)?;
        let images = reads.images(id, &file)?;
        Some(images.all.iter().map(|(image, _)| image.clone()).collect())
    });
    images.await.unwrap_or_default()
}

/// The file of one that the list named.
pub async fn one(core: &Core, pane: &PaneRef, name: &str) -> Option<Vec<u8>> {
    let name = name.to_owned();
    let bytes = look(core, pane, move |home, reads, id| {
        // The one that made the list. The agent can write on while the parts of an image go out.
        let known = reads.known(|images| images.id == id);
        let images = match known {
            Some(images) => images,
            None => reads.images(id, &find(home, id)?.0)?,
        };
        images.bytes(&name)
    });
    bytes.await
}

async fn look<T: Send + 'static>(
    core: &Core,
    pane: &PaneRef,
    takes: impl FnOnce(&Path, &Reads, &str) -> Option<T> + Send + 'static,
) -> Option<T> {
    let Ok(Source::Id(id, _)) = of_pane(core, pane) else {
        return None;
    };
    let (home, reads) = (core.home.clone(), core.conversations.clone());
    let done = on_the_disk(core, move || Ok(takes(&home, &reads, &id)));
    done.await.ok().flatten()
}

impl Reads {
    fn known(&self, is_it: impl Fn(&Images) -> bool) -> Option<Arc<Images>> {
        let all = self.images.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().find(|images| is_it(images)).cloned()
    }

    /// All that the file has now.
    fn images(&self, id: &str, file: &Path) -> Option<Arc<Images>> {
        let len = file.metadata().ok()?.len();
        if let Some(known) = self.known(|images| images.index.is_of(file, len)) {
            return Some(known);
        }
        let images = Arc::new(Images::of(id, file).ok()?);
        let mut all = self.images.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|images| images.id != id);
        if all.len() == MOST_KEPT {
            all.remove(0);
        }
        all.push(images.clone());
        Some(images)
    }
}

/// The width and height in the head of a PNG or a JPEG. Claude Code has no others, so those are left out.
fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    let two = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let four = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        return Some((four(16)?, four(20)?));
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    loop {
        let kind = *bytes.get(at + 1)?;
        // The start of a frame, and not the tables that have a number between those.
        if matches!(kind, 0xc0..=0xcf) && !matches!(kind, 0xc4 | 0xc8 | 0xcc) {
            return Some((two(at + 7)?.into(), two(at + 5)?.into()));
        }
        at += 2 + usize::from(two(at + 2)?);
    }
}
