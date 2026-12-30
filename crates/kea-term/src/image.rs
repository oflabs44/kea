//! Images that a program shows in its terminal, by the Kitty protocol for them.
//!
//! The library keeps the pixels and says where they go. Two terminals show the same program: one in the server and
//! one in each window. The output gives both the same images. A picture of a screen gives only their [`Name`]s, or a
//! window that begins would wait for all their bytes before it shows any text. In the window, such an image is as
//! large as the real one, and has its name in the place of its pixels.
//!
//! Adapted from Kea v1 (branch `terminal-images`, `src/vt.rs`, see `NOTICE.md`).

use std::cell::{Cell as Flag, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::fmt::{self, Write as _};
use std::io::Cursor;
use std::panic;
use std::ptr;
use std::str::FromStr;
use std::sync::{Arc, Once};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use libghostty_vt_sys as ffi;
use xxhash_rust::xxh3::Xxh3Default;

use crate::{Error, Handle, Screen, check};

/// The longest side of an image, in pixels.
const MOST_SIDE: u32 = 4096;
/// The most pixels of one: a display with 4K. It takes 35 MB, and about 0.1 s to decode.
const MOST_PIXELS: u64 = 4096 * 2160;
/// The most memory for the pixels of one screen, in bytes. A terminal has two: a full-screen program has its own. The
/// oldest images go first.
pub const MOST_IMAGES: u64 = 64 << 20;
/// How many images a list has at most. Those of one pixel take nearly no memory, so a program can show very many.
const MOST_NAMED: usize = 1000;
/// The most Base64 of images in a picture that has them whole.
const MOST_WHOLE: usize = 4 << 20;
/// The protocol allows so much Base64 in one sequence.
const CHUNK: usize = 4096;

/// What a program writes into the cells where an image shows that moves with the text.
pub(crate) const PLACEHOLDER: char = '\u{10eeee}';

/// Begins the pixels of an image that has only its name.
const MARK: [u8; 16] = *b"\0kea image name\0";
/// The mark, the name, and nothing else.
const NAMED: usize = 32;

/// Which image it is, made of its pixels: the same one has the same name everywhere.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name([u8; 16]);

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", u128::from_be_bytes(self.0))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Name({self})")
    }
}

impl FromStr for Name {
    type Err = ();

    fn from_str(text: &str) -> Result<Name, ()> {
        let is_name = text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit());
        let number = u128::from_str_radix(text, 16).ok().filter(|_| is_name);
        number.map(|name| Name(name.to_be_bytes())).ok_or(())
    }
}

/// Pixels, row by row: red, green, blue, and alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Name {
    /// Of an image that is still a file, such as in the conversation of an agent. [`Image::name`] is of its pixels.
    pub fn of_file(bytes: &[u8]) -> Name {
        let mut hash = Xxh3Default::new();
        hash.update(bytes);
        Name(hash.digest128().to_be_bytes())
    }
}

impl Image {
    pub fn name(&self) -> Name {
        let mut hash = Xxh3Default::new();
        hash.update(&self.width.to_le_bytes());
        hash.update(&self.height.to_le_bytes());
        hash.update(&self.rgba);
        Name(hash.digest128().to_be_bytes())
    }

    /// An error is for a person.
    pub fn from_png(bytes: &[u8]) -> Result<Image, String> {
        let limits = png::Limits {
            bytes: MOST_IMAGES as usize,
        };
        let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
        let plain = png::Transformations::normalize_to_color8() | png::Transformations::ALPHA;
        decoder.set_transformations(plain);
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let (width, height) = reader.info().size();
        if !fits(width, height) {
            return Err(format!("{width} by {height} pixels are too many"));
        }
        let size = reader.output_buffer_size().ok_or("it is too large")?;
        let mut pixels = vec![0; size];
        let info = reader.next_frame(&mut pixels).map_err(|e| e.to_string())?;
        pixels.truncate(info.buffer_size());
        let rgba = match info.color_type {
            png::ColorType::Rgba => pixels,
            png::ColorType::GrayscaleAlpha => with_grey(&pixels),
            other => return Err(format!("{other:?} is not known")),
        };
        match rgba.len() == len(width, height) {
            true => Ok(Image {
                width,
                height,
                rgba,
            }),
            false => Err("some of its pixels are missing".to_owned()),
        }
    }

    fn png(&self) -> Result<Vec<u8>, png::EncodingError> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.rgba)?;
        writer.finish()?;
        Ok(out)
    }
}

fn fits(width: u32, height: u32) -> bool {
    let pixels = u64::from(width) * u64::from(height);
    pixels > 0 && width.max(height) <= MOST_SIDE && pixels <= MOST_PIXELS
}

/// Of the pixels of an image that [`fits`].
fn len(width: u32, height: u32) -> usize {
    width as usize * height as usize * 4
}

fn with_grey(pixels: &[u8]) -> Vec<u8> {
    let pixels = pixels.as_chunks::<2>().0.iter();
    pixels.flat_map(|&[l, a]| [l, l, l, a]).collect()
}

/// What a terminal has of an image.
#[derive(Debug, PartialEq, Eq)]
pub enum Has {
    Pixels(Image),
    /// Only this, from a picture of the screen.
    Name(Name),
}

/// How a picture of a screen has its images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Images {
    None,
    /// For a terminal after [`Screen::take_names`], which gets the pixels in another way.
    Names,
    /// With their pixels, the newest first, up to a limit.
    Whole,
}

/// What was made of the images of a terminal, by their generation: the library gives each new content a new one.
#[derive(Default)]
pub(crate) struct Made {
    names: HashMap<u64, Name>,
    pngs: HashMap<u64, Arc<Vec<u8>>>,
}

/// Where a program put an image.
struct Placement {
    image: u32,
    id: u32,
    /// It shows where the program writes [`PLACEHOLDER`].
    is_virtual: bool,
    /// Its first cell on the screen, which can be above it. `None`: it is virtual, or shows nowhere.
    at: Option<(i32, i32)>,
    /// The columns and rows, as the program said them (0: it did not), and as they are.
    asked: [u32; 2],
    covers: [u32; 2],
    /// In pixels, from the corner of the first cell.
    offset: [u32; 2],
    /// Left, top, width, and height of the part of the image that shows. 0: all of it.
    source: [u32; 4],
    z: i32,
}

thread_local! {
    /// The terminal that this thread writes to takes names.
    static TAKES_NAMES: Flag<bool> = const { Flag::new(false) };
}

/// Lets the library read PNG. It has no decoder of its own.
pub(crate) fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let decode: unsafe extern "C" fn(
            *mut c_void,
            *const ffi::Allocator,
            *const u8,
            usize,
            *mut ffi::SysImage,
        ) -> bool = on_png;
        // SAFETY: DECODE_PNG takes the callback as it is. No terminal is there yet, so nobody uses the library.
        // Without the decoder, it refuses each PNG.
        let _ =
            unsafe { ffi::ghostty_sys_set(ffi::SysOption::DECODE_PNG, decode as *const c_void) };
    });
}

unsafe extern "C" fn on_png(
    _userdata: *mut c_void,
    allocator: *const ffi::Allocator,
    data: *const u8,
    size: usize,
    out: *mut ffi::SysImage,
) -> bool {
    if size == 0 {
        return false;
    }
    // SAFETY: The library gives so many bytes for the call.
    let bytes = unsafe { std::slice::from_raw_parts(data, size) };
    let named = TAKES_NAMES.get().then(|| read_name(bytes)).flatten();
    let (width, height, pixels) = match named {
        Some((name, width, height)) => (width, height, [MARK, name.0].concat()),
        // A panic must not go into the library.
        None => match panic::catch_unwind(|| Image::from_png(bytes)) {
            Ok(Ok(image)) => (image.width, image.height, image.rgba),
            Ok(Err(_)) | Err(_) => return false,
        },
    };
    let all = len(width, height);
    // SAFETY: The buffer is of the allocator of the library, which can refuse it, and has `all` bytes, of which
    // `pixels` has as many or fewer. `out` is valid for the call, and the library frees the buffer.
    unsafe {
        let buffer = ffi::ghostty_alloc(allocator, all);
        if buffer.is_null() {
            return false;
        }
        ptr::copy_nonoverlapping(pixels.as_ptr(), buffer, pixels.len());
        ptr::write_bytes(buffer.add(pixels.len()), 0, all - pixels.len());
        *out = ffi::SysImage {
            width,
            height,
            data: buffer,
            data_len: all,
        };
    }
    true
}

/// What stands for a PNG in a picture with names.
fn write_name(name: Name, width: u32, height: u32) -> String {
    format!("kea image {name} {width} {height}")
}

fn read_name(bytes: &[u8]) -> Option<(Name, u32, u32)> {
    let mut words = std::str::from_utf8(bytes)
        .ok()?
        .strip_prefix("kea image ")?
        .split(' ');
    let name = words.next()?.parse().ok()?;
    let mut side = || words.next()?.parse::<u32>().ok();
    let (width, height) = (side()?, side()?);
    (fits(width, height) && len(width, height) >= NAMED).then_some((name, width, height))
}

/// The images of the screen in front. The handles inside are valid until the terminal changes.
struct Storage<'a>(&'a Handle, ffi::KittyGraphics);

impl<'a> Storage<'a> {
    fn of(terminal: &'a Handle) -> Result<Storage<'a>, Error> {
        let mut graphics: ffi::KittyGraphics = ptr::null_mut();
        // SAFETY: The terminal is valid, and KITTY_GRAPHICS writes a handle.
        check("ghostty_terminal_get", unsafe {
            let to = (&raw mut graphics).cast();
            ffi::ghostty_terminal_get(terminal.0, ffi::TerminalData::KITTY_GRAPHICS, to)
        })?;
        Ok(Storage(terminal, graphics))
    }

    /// Another one after each change of an image or a placement.
    fn generation(&self) -> Result<u64, Error> {
        let mut generation = 0;
        // SAFETY: The handle is valid, and GENERATION is a `uint64_t`.
        check("ghostty_kitty_graphics_get", unsafe {
            let to = (&raw mut generation).cast();
            ffi::ghostty_kitty_graphics_get(self.1, ffi::KittyGraphicsData::GENERATION, to)
        })?;
        Ok(generation)
    }

    /// NULL: there is none with this number.
    fn image(&self, id: u32) -> ffi::KittyGraphicsImage {
        // SAFETY: The handle is valid.
        unsafe { ffi::ghostty_kitty_graphics_image(self.1, id) }
    }

    /// The generation of an image. `None`: it is gone.
    fn generation_of(&self, id: u32) -> Result<Option<u64>, Error> {
        let image = self.image(id);
        if image.is_null() {
            return Ok(None);
        }
        // SAFETY: GENERATION is a `uint64_t`.
        unsafe { of_image(image, ffi::KittyGraphicsImageData::GENERATION) }.map(Some)
    }

    fn read(&self, id: u32) -> Result<Option<Has>, Error> {
        use ffi::KittyGraphicsImageData as Data;
        let image = self.image(id);
        if image.is_null() {
            return Ok(None);
        }
        // SAFETY: Each has the type that the library documents for it.
        let (width, height, format, pixels) = unsafe {
            (
                of_image::<u32>(image, Data::WIDTH)?,
                of_image::<u32>(image, Data::HEIGHT)?,
                of_image::<ffi::KittyImageFormat::Type>(image, Data::FORMAT)?,
                of_image::<ffi::String>(image, Data::PIXELS)?,
            )
        };
        if !fits(width, height) || pixels.len == 0 {
            return Ok(None);
        }
        // SAFETY: They are valid until the terminal changes, and copied before that.
        let pixels = unsafe { std::slice::from_raw_parts(pixels.ptr, pixels.len) };
        if let Some(name) = pixels
            .strip_prefix(&MARK)
            .and_then(|rest| rest.first_chunk())
        {
            return Ok(Some(Has::Name(Name(*name))));
        }
        let rgba = match format {
            ffi::KittyImageFormat::RGBA => pixels.to_vec(),
            ffi::KittyImageFormat::RGB => {
                let pixels = pixels.as_chunks::<3>().0.iter();
                pixels.flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
            }
            ffi::KittyImageFormat::GRAY_ALPHA => with_grey(pixels),
            ffi::KittyImageFormat::GRAY => pixels.iter().flat_map(|&l| [l, l, l, 255]).collect(),
            _ => return Ok(None),
        };
        let image = Image {
            width,
            height,
            rgba,
        };
        Ok((image.rgba.len() == len(width, height)).then_some(Has::Pixels(image)))
    }

    fn placements(&self) -> Result<Vec<Placement>, Error> {
        let mut iterator = ptr::null_mut();
        // SAFETY: The pointer to write to is valid, and NULL is the default allocator.
        check("ghostty_kitty_graphics_placement_iterator_new", unsafe {
            ffi::ghostty_kitty_graphics_placement_iterator_new(ptr::null(), &raw mut iterator)
        })?;
        // SAFETY: PLACEMENT_ITERATOR fills the iterator that it gets.
        let filled = check("ghostty_kitty_graphics_get", unsafe {
            let to = (&raw mut iterator).cast();
            ffi::ghostty_kitty_graphics_get(self.1, ffi::KittyGraphicsData::PLACEMENT_ITERATOR, to)
        });
        let mut all = Vec::new();
        let read = filled.and_then(|()| {
            // SAFETY: The iterator is valid, and nothing changes the terminal meanwhile.
            while unsafe { ffi::ghostty_kitty_graphics_placement_next(iterator) } {
                all.push(self.placement(iterator)?);
            }
            Ok(())
        });
        // SAFETY: It is freed once.
        unsafe { ffi::ghostty_kitty_graphics_placement_iterator_free(iterator) };
        read.map(|()| all)
    }

    fn placement(&self, at: ffi::KittyGraphicsPlacementIterator) -> Result<Placement, Error> {
        use ffi::KittyGraphicsPlacementData as Data;
        let number = |data| {
            let mut value = 0_u32;
            // SAFETY: The iterator is on a placement, and all that this is called for are a `uint32_t`.
            check("ghostty_kitty_graphics_placement_get", unsafe {
                ffi::ghostty_kitty_graphics_placement_get(at, data, (&raw mut value).cast())
            })?;
            Ok::<_, Error>(value)
        };
        let (mut is_virtual, mut z) = (false, 0_i32);
        // SAFETY: IS_VIRTUAL is a `bool`, and Z an `int32_t`.
        unsafe {
            let to = (&raw mut is_virtual).cast();
            let got = ffi::ghostty_kitty_graphics_placement_get(at, Data::IS_VIRTUAL, to);
            check("ghostty_kitty_graphics_placement_get", got)?;
            let got = ffi::ghostty_kitty_graphics_placement_get(at, Data::Z, (&raw mut z).cast());
            check("ghostty_kitty_graphics_placement_get", got)?;
        }
        let id = number(Data::IMAGE_ID)?;
        let (image, terminal) = (self.image(id), (self.0).0);
        let (mut col, mut row, mut covers) = (0, 0, [0, 0]);
        // SAFETY: All handles are of now, and NULL for an image is refused. So are the pointers to write to.
        let shows = !is_virtual
            && unsafe {
                let [cols, rows] = &mut covers;
                ffi::ghostty_kitty_graphics_placement_viewport_pos(
                    at,
                    image,
                    terminal,
                    &raw mut col,
                    &raw mut row,
                ) == ffi::Result::SUCCESS
                    && ffi::ghostty_kitty_graphics_placement_grid_size(
                        at, image, terminal, cols, rows,
                    ) == ffi::Result::SUCCESS
            };
        Ok(Placement {
            image: id,
            id: number(Data::PLACEMENT_ID)?,
            is_virtual,
            at: shows.then_some((col, row)),
            asked: [number(Data::COLUMNS)?, number(Data::ROWS)?],
            covers,
            offset: [number(Data::X_OFFSET)?, number(Data::Y_OFFSET)?],
            source: [
                number(Data::SOURCE_X)?,
                number(Data::SOURCE_Y)?,
                number(Data::SOURCE_WIDTH)?,
                number(Data::SOURCE_HEIGHT)?,
            ],
            z,
        })
    }
}

/// # Safety
///
/// The image is not NULL, and `T` must be the type that the library documents for `data`.
unsafe fn of_image<T: Default>(
    image: ffi::KittyGraphicsImage,
    data: ffi::KittyGraphicsImageData::Type,
) -> Result<T, Error> {
    let mut value = T::default();
    // SAFETY: The caller promises both.
    check("ghostty_kitty_graphics_image_get", unsafe {
        ffi::ghostty_kitty_graphics_image_get(image, data, (&raw mut value).cast())
    })?;
    Ok(value)
}

impl Placement {
    /// What puts it there again. The text is written, and the cursor can go anywhere.
    fn output(&self, cell_height: u16, height: u32) -> String {
        let mut out = String::new();
        let [mut left, mut top, wide, mut high] = self.source;
        let [cols, mut rows] = self.asked;
        let [right, mut down] = self.offset;
        let mut keys = String::from("a=p,q=2,C=1");
        if self.is_virtual {
            keys += ",U=1";
        } else if let Some((col, row)) = self.at {
            let above = row.min(0).unsigned_abs();
            if above > 0 {
                // It cannot begin above the screen, so only the part that shows is put there.
                let all = if high == 0 {
                    height.saturating_sub(top)
                } else {
                    high
                };
                let hidden = match rows {
                    0 => (above * u32::from(cell_height)).saturating_sub(down),
                    _ => {
                        (u64::from(all) * u64::from(above) / u64::from(self.covers[1].max(1)))
                            as u32
                    }
                };
                (top, high) = (top + hidden, all.saturating_sub(hidden).max(1));
                rows = rows.saturating_sub(above);
                down = 0;
            }
            let _ = write!(out, "\x1b[{};{}H", row.max(0) + 1, col.max(0) + 1);
        }
        (left, top) = (left.min(MOST_SIDE), top.min(MOST_SIDE));
        for (key, value) in [
            ("p", self.id),
            ("c", cols),
            ("r", rows),
            ("x", left),
            ("y", top),
            ("w", wide),
            ("h", high),
            ("X", right),
            ("Y", down),
        ] {
            if value > 0 {
                let _ = write!(keys, ",{key}={value}");
            }
        }
        if self.z != 0 {
            let _ = write!(keys, ",z={}", self.z);
        }
        let _ = write!(out, "\x1b_G{keys},i={}\x1b\\", self.image);
        out
    }
}

/// What gives an image to a terminal.
fn sent(id: u32, png: &[u8], out: &mut Vec<u8>) {
    let data = BASE64_STANDARD.encode(png);
    let mut head = format!("a=t,q=2,f=100,i={id},");
    let mut chunks = data.as_bytes().chunks(CHUNK).peekable();
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        out.extend(format!("\x1b_G{}m={more};", std::mem::take(&mut head)).bytes());
        out.extend(chunk);
        out.extend(b"\x1b\\");
    }
}

impl Screen {
    /// From now on, it takes the images of a picture with [`Images::Names`].
    pub fn take_names(&mut self) {
        self.takes_names = true;
    }

    /// Writes with the rules of this terminal for images.
    pub(crate) fn write_with_images(&self, output: &[u8]) {
        TAKES_NAMES.set(self.takes_names);
        self.terminal.write(output);
        TAKES_NAMES.set(false);
    }

    /// The most memory for the images of each of its two screens. The oldest go when it is less than before.
    pub fn limit_images(&mut self, most: u64) -> Result<(), Error> {
        if std::mem::replace(&mut self.most_images, most) == most {
            return Ok(());
        }
        // SAFETY: The terminal is valid, and the library copies the `uint64_t`.
        check("ghostty_terminal_set", unsafe {
            let option = ffi::TerminalOption::KITTY_IMAGE_STORAGE_LIMIT;
            ffi::ghostty_terminal_set(self.terminal.0, option, (&raw const most).cast())
        })
    }

    /// Another number after each change of an image, or of where one is put.
    pub fn images_changed(&self) -> Result<u64, Error> {
        Storage::of(&self.terminal)?.generation()
    }

    /// Each image that is put somewhere, with its generation.
    pub fn images(&self) -> Result<Vec<(u32, u64)>, Error> {
        let storage = Storage::of(&self.terminal)?;
        let ids: BTreeSet<_> = (storage.placements()?.iter())
            .map(|one| one.image)
            .collect();
        let with = |id| {
            Ok(storage
                .generation_of(id)?
                .map(|generation| (id, generation)))
        };
        ids.into_iter()
            .filter_map(|id| with(id).transpose())
            .collect()
    }

    /// Each different image that is put somewhere, also far before the screen, in the order in which they came. With
    /// its width and height. Of very many, only the last [`MOST_NAMED`].
    pub fn named_images(&self) -> Result<Vec<(Name, u32, u32)>, Error> {
        let storage = Storage::of(&self.terminal)?;
        let mut images = self.images()?;
        images.sort_unstable_by_key(|(_, generation)| *generation);
        let mut all = Vec::new();
        let mut known = HashSet::new();
        for (id, generation) in images.split_off(images.len().saturating_sub(MOST_NAMED)) {
            if let Some(image) = self.name(&storage, id, generation)?
                && known.insert(image.0)
            {
                all.push(image);
            }
        }
        Ok(all)
    }

    /// `None`: it is gone.
    pub fn image(&self, id: u32) -> Result<Option<Has>, Error> {
        Storage::of(&self.terminal)?.read(id)
    }

    /// The PNG of an image that a picture named. `None`: it is gone.
    pub fn png(&self, name: Name) -> Result<Option<Arc<Vec<u8>>>, Error> {
        let storage = Storage::of(&self.terminal)?;
        for (id, generation) in self.images()? {
            if self
                .name(&storage, id, generation)?
                .is_some_and(|(known, ..)| known == name)
            {
                return self.packed(&storage, id, generation);
            }
        }
        Ok(None)
    }

    fn name(
        &self,
        storage: &Storage,
        id: u32,
        generation: u64,
    ) -> Result<Option<(Name, u32, u32)>, Error> {
        use ffi::KittyGraphicsImageData as Data;
        let known = self.made.borrow().names.get(&generation).copied();
        let name = match known {
            Some(name) => name,
            None => match storage.read(id)? {
                Some(Has::Pixels(image)) => image.name(),
                Some(Has::Name(name)) => name,
                None => return Ok(None),
            },
        };
        self.made.borrow_mut().names.insert(generation, name);
        let image = storage.image(id);
        // SAFETY: It was just there, and both are a `uint32_t`.
        let size = unsafe {
            (
                of_image(image, Data::WIDTH)?,
                of_image(image, Data::HEIGHT)?,
            )
        };
        Ok(Some((name, size.0, size.1)))
    }

    fn packed(
        &self,
        storage: &Storage,
        id: u32,
        generation: u64,
    ) -> Result<Option<Arc<Vec<u8>>>, Error> {
        if let Some(png) = self.made.borrow().pngs.get(&generation) {
            return Ok(Some(png.clone()));
        }
        let Some(Has::Pixels(image)) = storage.read(id)? else {
            return Ok(None);
        };
        let png = image.png().ok().map(Arc::new);
        if let Some(png) = &png {
            let pngs = &mut self.made.borrow_mut().pngs;
            let all: usize = pngs.values().map(|png| png.len()).sum();
            if all + png.len() > MOST_WHOLE {
                pngs.clear();
            }
            pngs.insert(generation, png.clone());
        }
        Ok(png)
    }

    /// Writes the images of the screen in front, and where they are, to `out`. `only`: those whose number ends with
    /// one of these 24 bits, and only where the program wrote [`PLACEHOLDER`].
    pub(crate) fn write_images(
        &self,
        how: Images,
        only: Option<&BTreeSet<u32>>,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        if how == Images::None {
            return Ok(());
        }
        let storage = Storage::of(&self.terminal)?;
        let placements = storage.placements()?;
        let is_wanted = |one: &&Placement| match only {
            Some(ids) => one.is_virtual && ids.contains(&(one.image & 0xff_ffff)),
            None => one.is_virtual || one.at.is_some(),
        };
        let ids: BTreeSet<_> = placements
            .iter()
            .filter(is_wanted)
            .map(|one| one.image)
            .collect();
        let mut images = Vec::new();
        for id in ids {
            images.extend(
                storage
                    .generation_of(id)?
                    .map(|generation| (generation, id)),
            );
        }
        // The newest first.
        images.sort_unstable_by(|a, b| b.cmp(a));
        let mut has = HashMap::new();
        let mut parts: Vec<Vec<u8>> = Vec::new();
        for (generation, id) in images {
            let Some((name, width, height)) = self.name(&storage, id, generation)? else {
                continue;
            };
            let mut part = Vec::new();
            // A few pixels have no room for a name.
            if how == Images::Names && len(width, height) >= NAMED {
                sent(id, write_name(name, width, height).as_bytes(), &mut part);
            } else if let Some(png) = self.packed(&storage, id, generation)? {
                sent(id, &png, &mut part);
            }
            let all: usize = parts.iter().map(Vec::len).sum();
            if all + part.len() > MOST_WHOLE {
                break;
            }
            has.insert(id, height);
            parts.push(part);
        }
        // The oldest first, as the program sent them: the library drops them in this order.
        parts.into_iter().rev().for_each(|part| out.extend(part));
        for one in placements.iter().filter(is_wanted) {
            if let Some(height) = has.get(&one.image) {
                out.extend(one.output(self.cell.1, *height).bytes());
            }
        }
        if only.is_none() {
            let there: BTreeSet<_> = self.images()?.into_iter().map(|(_, now)| now).collect();
            let made = &mut *self.made.borrow_mut();
            made.names
                .retain(|generation, _| there.contains(generation));
            made.pngs.retain(|generation, _| there.contains(generation));
        }
        Ok(())
    }
}

/// Whether a program is in the middle of sending an image in several sequences. A picture of the screen cannot have
/// the parts that came, so whoever gets one now never gets that image.
#[derive(Default)]
pub struct Sending {
    at: At,
    /// Of the sequence that is read now.
    goes_on: bool,
    /// The one before said that another one follows.
    waits: bool,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum At {
    #[default]
    Outside,
    /// So much of `ESC _ G` came.
    Begins(u8),
    /// Before a key.
    Key,
    /// After `m`, and after `m=`.
    More(u8),
    /// In another key or a value.
    Other,
    /// In the pixels.
    Data,
}

impl Sending {
    /// Takes the next output.
    pub fn read(&mut self, output: &[u8]) {
        for &byte in output {
            self.at = match (self.at, byte) {
                (At::Key | At::More(_) | At::Other | At::Data, 0x1b | 0x18 | 0x1a) => {
                    self.waits = self.goes_on && byte == 0x1b;
                    match byte {
                        0x1b => At::Begins(1),
                        _ => At::Outside,
                    }
                }
                (_, 0x1b) => At::Begins(1),
                (At::Begins(1), b'_') => At::Begins(2),
                (At::Begins(2), b'G') => {
                    self.goes_on = false;
                    At::Key
                }
                (At::Key, b'm') => At::More(1),
                (At::More(1), b'=') => At::More(2),
                (At::More(2), b'1') => {
                    self.goes_on = true;
                    At::Other
                }
                (At::Key | At::More(_) | At::Other, b',') => At::Key,
                (At::Key | At::More(_) | At::Other, b';') | (At::Data, _) => At::Data,
                (At::Key | At::More(_) | At::Other, _) => At::Other,
                (At::Outside | At::Begins(_), _) => At::Outside,
            };
        }
    }

    pub fn is_open(&self) -> bool {
        self.waits
    }

    /// Whether the last output ended inside of one of these sequences.
    pub fn is_inside(&self) -> bool {
        !matches!(self.at, At::Outside | At::Begins(_))
    }
}

/// The cells of images are blank for a reader.
pub(crate) fn without_placeholders(text: &str) -> Option<String> {
    if !text.contains(PLACEHOLDER) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut is_in = false;
    for c in text.chars() {
        // Marks above the character say which part of the image it shows.
        is_in = c == PLACEHOLDER || (is_in && is_mark(c));
        match c {
            PLACEHOLDER => out.push(' '),
            _ if is_in => {}
            c => out.push(c),
        }
    }
    Some(out)
}

/// The protocol has 297 of them, all marks above a letter. Only their blocks count here.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{487}' | '\u{592}'..='\u{5c7}' | '\u{610}'..='\u{8ff}'
        | '\u{951}'..='\u{954}' | '\u{f82}'..='\u{f87}' | '\u{135d}'..='\u{135f}' | '\u{17dd}' | '\u{193a}'
        | '\u{1a17}' | '\u{1a75}'..='\u{1a7c}' | '\u{1b6b}'..='\u{1b73}' | '\u{1cd0}'..='\u{1ce0}'
        | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20f0}' | '\u{2cef}'..='\u{2cf1}' | '\u{2de0}'..='\u{2dff}'
        | '\u{a66f}'..='\u{a67d}' | '\u{a6f0}'..='\u{a6f1}' | '\u{a8e0}'..='\u{a8f1}' | '\u{aab0}'..='\u{aac1}'
        | '\u{fe20}'..='\u{fe26}' | '\u{10a0f}' | '\u{10a38}' | '\u{1d185}'..='\u{1d244}')
}

pub(crate) type Kept = RefCell<Made>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Has as Rows, Layer, Piece, View, Wrapped};

    const CELL: (u16, u16) = (10, 20);

    fn screen() -> Screen {
        let mut screen = Screen::new(20, 6).unwrap();
        screen.resize(20, 6, CELL).unwrap();
        screen
    }

    fn image(width: u32, height: u32) -> Image {
        let rgba = (0..width * height).flat_map(|n| [n as u8, (n >> 8) as u8, 3, 255]);
        Image {
            width,
            height,
            rgba: rgba.collect(),
        }
    }

    /// An image as Claude Code 2.1.356 sends one of 4 by 2 cells with the number 5: in chunks, for cells that say where.
    fn claude(png: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        sent(5, png, &mut out);
        let text = String::from_utf8(out).unwrap();
        text.replacen("a=t,q=2,", "a=T,U=1,q=1,c=4,r=2,p=1,", 1)
            .into_bytes()
    }

    /// The cells for it.
    fn cells() -> String {
        let row = |row: char| {
            let cols = ['\u{305}', '\u{30d}', '\u{30e}', '\u{310}'];
            cols.map(|col| format!("{PLACEHOLDER}{row}{col}")).concat()
        };
        format!(
            "\x1b[38;2;0;0;5m{}\r\n{}\x1b[39m",
            row('\u{305}'),
            row('\u{30d}')
        )
    }

    fn with_image() -> Screen {
        let mut screen = screen();
        assert_eq!(screen.write(&claude(&image(40, 40).png().unwrap())), b"");
        screen.write(cells().as_bytes());
        screen
    }

    fn pieces(screen: &mut Screen) -> Vec<(u16, Piece)> {
        let mut view = View::new().unwrap();
        view.update(screen).unwrap();
        view.pieces().to_vec()
    }

    /// The rows with a part of an image, and where that part begins in it.
    fn rows(screen: &mut Screen) -> Vec<(u16, f32)> {
        let pieces = pieces(screen).into_iter();
        pieces.map(|(row, piece)| (row, piece.source[1])).collect()
    }

    /// What a window makes of a picture of this screen.
    fn window(screen: &Screen, images: Images) -> Screen {
        let mut picture = Vec::new();
        assert!(
            screen
                .picture(Rows::ScreenOnly, images, usize::MAX, &mut picture)
                .unwrap()
        );
        let (cols, rows) = screen.size().unwrap();
        let mut window = Screen::new(cols, rows).unwrap();
        window.resize(cols, rows, CELL).unwrap();
        window.take_names();
        assert_eq!(window.write(&picture), b"");
        window
    }

    #[test]
    fn a_program_that_asks_for_images_hears_yes_and_no_file_is_read() {
        let mut screen = screen();
        // What Claude Code asks.
        let answer = screen.write(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
        assert!(answer.starts_with(b"\x1b_Gi=31;OK\x1b\\"), "{answer:?}");
        let path = std::env::temp_dir().join(format!("kea-image-{}.png", std::process::id()));
        std::fs::write(&path, image(4, 4).png().unwrap()).unwrap();
        let name = BASE64_STANDARD.encode(path.to_str().unwrap());
        for from in ["f", "t", "s"] {
            let sent = format!("\x1b_Ga=T,t={from},f=100,i=6;{name}\x1b\\");
            let answer = String::from_utf8(screen.write(sent.as_bytes())).unwrap();
            assert!(
                answer.starts_with("\x1b_Gi=6") && !answer.contains("OK"),
                "{answer:?}"
            );
        }
        assert_eq!(screen.images().unwrap(), []);
        // It is not deleted either, as a temporary file is after it was read.
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_broken_or_huge_image_is_refused() {
        let good = image(40, 40).png().unwrap();
        let wide = image(MOST_SIDE + 1, 1).png().unwrap();
        // It says that it is huge, and has nothing.
        let mut huge = good.clone();
        huge[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        // Only a window takes a name.
        let named = write_name(image(40, 40).name(), 40, 40).into_bytes();
        for bad in [&good[..good.len() / 2], b"no png", &wide, &huge, &named] {
            let mut screen = screen();
            let answer = String::from_utf8(screen.write(&claude(bad))).unwrap();
            assert!(
                answer.starts_with("\x1b_Gi=5") && !answer.contains("OK"),
                "{answer:?}"
            );
            screen.write(cells().as_bytes());
            assert_eq!(rows(&mut screen), []);
        }
    }

    #[test]
    fn an_image_goes_with_its_cells() {
        let mut screen = with_image();
        assert_eq!(rows(&mut screen), [(0, 0.0), (1, 20.0)]);
        let (_, piece) = pieces(&mut screen)[1];
        assert_eq!(piece.place, [0.0, 0.0, 4.0, 1.0]);
        assert_eq!(
            (piece.source, piece.layer),
            ([0.0, 20.0, 40.0, 20.0], Layer::AboveText)
        );
        screen.write(b"\x1b[6;1H\n");
        assert_eq!(rows(&mut screen), [(0, 20.0)]);
        screen.scroll(-1).unwrap();
        assert_eq!(rows(&mut screen), [(0, 0.0), (1, 20.0)]);
        screen.scroll_to_end().unwrap();
        // The alternate screen has its own.
        screen.write(b"\x1b[?1049h");
        assert_eq!(rows(&mut screen), []);
        screen.write(b"\x1b[?1049l");
        assert_eq!(rows(&mut screen).len(), 1);
        screen.write(b"\x1b[H\x1b[2J");
        assert_eq!(rows(&mut screen), []);
        screen.write(cells().as_bytes());
        assert_eq!(rows(&mut screen).len(), 2);
        screen.write(b"\x1b_Ga=d,d=I,i=5,q=2\x1b\\");
        assert_eq!(rows(&mut screen), []);
    }

    #[test]
    fn a_picture_has_the_images_by_name_or_whole() {
        let mut screen = with_image();
        let name = image(40, 40).name();
        let mut named = window(&screen, Images::Names);
        assert_eq!(rows(&mut named), rows(&mut screen));
        let [(id, _)] = named.images().unwrap()[..] else {
            panic!("one image");
        };
        assert_eq!(named.image(id).unwrap(), Some(Has::Name(name)));
        let png = screen.png(name).unwrap().unwrap();
        assert_eq!(Image::from_png(&png), Ok(image(40, 40)));
        let whole = window(&screen, Images::Whole);
        assert_eq!(whole.image(id).unwrap(), Some(Has::Pixels(image(40, 40))));
        assert_eq!(rows(&mut window(&screen, Images::None)), []);
        // A few pixels have no room for a name.
        let mut small = self::screen();
        small.write(&claude(&image(2, 2).png().unwrap()));
        let has = window(&small, Images::Names).image(5).unwrap();
        assert_eq!(has, Some(Has::Pixels(image(2, 2))));
    }

    #[test]
    fn an_image_at_a_cell_is_at_the_same_place_in_a_picture() {
        for size in ["", ",c=6,r=4", ",x=8,y=4,w=30,h=60,X=3,Y=5,z=-1"] {
            let mut screen = screen();
            let mut sent = Vec::new();
            self::sent(9, &image(50, 80).png().unwrap(), &mut sent);
            screen.write(&sent);
            screen.write(format!("\r\n   \x1b_Ga=p,i=9,q=2{size}\x1b\\").as_bytes());
            for _ in 0..4 {
                let (here, there) = (
                    pieces(&mut screen),
                    pieces(&mut window(&screen, Images::Names)),
                );
                assert!(!here.is_empty());
                assert_eq!(here.len(), there.len(), "{size}");
                for ((row, a), (same, b)) in here.iter().zip(&there) {
                    assert_eq!((row, a.layer, a.z), (same, b.layer, b.z));
                    let numbers = a.place.iter().chain(&a.source);
                    for (a, b) in numbers.zip(b.place.iter().chain(&b.source)) {
                        assert!((a - b).abs() < 1.1, "{size}: {here:?} {there:?}");
                    }
                }
                screen.write(b"\x1b[6;1H\n");
            }
        }
    }

    #[test]
    fn earlier_rows_have_their_images() {
        let mut screen = screen();
        // The oldest row comes in a part of its own.
        screen.write(b"text\r\n");
        screen.write(&claude(&image(40, 40).png().unwrap()));
        screen.write(cells().as_bytes());
        screen.write(&b"\r\n".repeat(20));
        let mark = screen.mark().unwrap();
        let earlier = screen.earlier(&mark, 500, 64 << 10).unwrap().unwrap();
        let mut part = Screen::new(20, earlier.rows as u16).unwrap();
        part.resize(20, earlier.rows as u16, CELL).unwrap();
        part.take_names();
        part.write(&earlier.output);
        assert_eq!(rows(&mut part), [(0, 0.0), (1, 20.0)]);
        // None are named where none show.
        screen.write(&b"text\r\n".repeat(20));
        let mark = screen.mark().unwrap();
        let earlier = screen.earlier(&mark, 10, 64 << 10).unwrap().unwrap();
        assert!(!earlier.output.contains(&b'G'));
    }

    #[test]
    fn a_reader_sees_blanks_where_an_image_is() {
        let mut screen = with_image();
        screen.write(b" text");
        let shown = screen.shown(0, Wrapped::Rows).unwrap();
        assert_eq!(shown.screen[1], "     text");
    }

    #[test]
    fn the_oldest_images_go_when_there_are_too_many() {
        let mut screen = screen();
        for id in 1..=4 {
            let mut out = Vec::new();
            sent(id, &image(100, 100).png().unwrap(), &mut out);
            screen.write(&out);
            screen.write(format!("\x1b_Ga=p,U=1,q=2,i={id}\x1b\\").as_bytes());
        }
        assert_eq!(screen.images().unwrap().len(), 4);
        screen.limit_images(100_000).unwrap();
        let ids: Vec<_> = screen
            .images()
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, [3, 4]);
    }

    #[test]
    fn a_list_has_each_image_once_and_of_very_many_the_last_ones() {
        let mut screen = screen();
        let shows = |screen: &mut Screen, red: usize| {
            let (one, two) = ((red % 256) as u8, (red / 256) as u8);
            let pixel = BASE64_STANDARD.encode([one, two, 0, 255]);
            screen.write(format!("\x1b[H\x1b_Ga=T,q=2,f=32,s=1,v=1;{pixel}\x1b\\").as_bytes());
        };
        let name = |red: usize| {
            let rgba = vec![(red % 256) as u8, (red / 256) as u8, 0, 255];
            let (width, height) = (1, 1);
            Image {
                width,
                height,
                rgba,
            }
            .name()
        };
        for red in [0, 1, 0] {
            shows(&mut screen, red);
        }
        let all = screen.named_images().unwrap();
        assert_eq!(all, [(name(0), 1, 1), (name(1), 1, 1)]);
        for red in 2..=MOST_NAMED + 2 {
            shows(&mut screen, red);
        }
        let all = screen.named_images().unwrap();
        assert_eq!(all.len(), MOST_NAMED);
        assert_eq!(all.last(), Some(&(name(MOST_NAMED + 2), 1, 1)));
    }

    #[test]
    fn one_knows_when_an_image_is_on_its_way() {
        let png = image(100, 100).png().unwrap();
        let mut out = b"text \x1b[1mm=1\x1b]2;m=1\x1b\\".to_vec();
        let begin = out.len();
        sent(1, &png, &mut out);
        assert!(out.len() > begin + CHUNK);
        let mut sending = Sending::default();
        let open: Vec<_> = (out.iter())
            .map(|byte| {
                sending.read(&[*byte]);
                sending.is_open()
            })
            .collect();
        assert!(open[..begin + CHUNK].iter().all(|open| !open));
        assert!(open.contains(&true));
        assert_eq!(open.last(), Some(&false));
    }
}
