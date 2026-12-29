//! How often a picture asks for a large block. It has a binary of its own, because it counts what the
//! whole process asks for.
#![expect(unsafe_code, reason = "an allocator is unsafe")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use kea_term::{Has, Images, Screen};

const LARGE: usize = 64 << 10;
static COUNT: AtomicUsize = AtomicUsize::new(0);

struct Counts;

fn count(size: usize) {
    if size >= LARGE {
        COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: Everything goes to the allocator of the system as it is.
unsafe impl GlobalAlloc for Counts {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: The caller keeps the rules of this function, which are the same.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: As in `alloc`, and the block came from there.
        unsafe { System.dealloc(block, layout) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        // SAFETY: As in `dealloc`.
        unsafe { System.realloc(block, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counts = Counts;

/// It does not see what the library itself asks for.
#[test]
fn a_second_picture_needs_no_new_large_block() {
    let mut screen = Screen::new(80, 24).unwrap();
    let row: String = (0..80).map(|n| format!("\x1b[38;5;{n}mx")).collect();
    screen.write((row + "\r\n").repeat(2000).as_bytes());
    let mut picture = Vec::new();
    let mut large = || {
        let before = COUNT.load(Ordering::Relaxed);
        assert_eq!(
            screen.picture(Has::All, Images::None, usize::MAX, &mut picture),
            Ok(true)
        );
        assert!(picture.len() > 10 * LARGE);
        COUNT.load(Ordering::Relaxed) - before
    };
    assert_ne!(
        large(),
        0,
        "the first one makes the block, or this counts nothing"
    );
    assert_eq!(large(), 0);
}
