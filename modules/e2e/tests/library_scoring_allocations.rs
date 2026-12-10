//! Looking for steps like the texts of a request (`POST /projects/{key}/library/steps/similar`)
//! compares every step of the library with every text, and the texts with each other: at the caps,
//! 1000 steps and 200 texts of up to 2000 characters (TEAM-101). Each text is made ready once
//! (`Boilerplate::text`), so scoring a pair allocates nothing. Its own test binary: the allocator
//! that counts is the whole process's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use hub_mod_e2e::library::{Boilerplate, ScoredText};

/// The system's allocator, counting the allocations made on each thread.
struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

fn allocations() -> usize {
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn scoring_two_texts_made_ready_allocates_nothing() {
    // A project's wording in every text, and words of each text's own.
    let texts: Vec<(String, String)> = (0..60)
        .map(|n| {
            (
                format!("Check report {n} in the admin panel"),
                format!("Open the page https://shop.example.com/admin, upload the sample file number {n}, click save and check that the downloaded file {} is right", n * 7),
            )
        })
        .collect();
    let mut boilerplate = Boilerplate::of(texts.iter().map(|(title, instruction)| (title.as_str(), instruction.as_str())));
    let ready: Vec<ScoredText> = texts.iter().map(|(title, instruction)| boilerplate.text(title, instruction)).collect();

    let before = allocations();
    let mut total = 0.0;
    for a in &ready {
        for b in &ready {
            total += boilerplate.score(a, b);
        }
    }
    let made = allocations() - before;

    assert_eq!(made, 0, "{made} allocations to score {} pairs", ready.len() * ready.len());
    // Each text is like itself, and the pairs were scored.
    assert!(total >= ready.len() as f64, "{total}");
}
