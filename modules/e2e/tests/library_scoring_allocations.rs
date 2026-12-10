//! Looking for steps like the texts of a request (`POST /projects/{key}/library/steps/similar`)
//! compares every step of the library with every text, and the texts with each other: at the caps,
//! 1000 steps and 200 texts of up to 2000 characters (TEAM-101). Each text is made ready once
//! (`Boilerplate::text`), so scoring a pair allocates nothing. Its own test binary: the allocator
//! that counts is the whole process's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use hub_mod_e2e::library::{similarity, Boilerplate, ScoredText, NEAR_COPY_AT_LEAST};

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
    // A project's wording in every text, and words of each text's own: most pairs are told apart
    // without the wording, which is the way that made sets of their own for every pair, and some
    // are near copies.
    let own = ["cart", "checkout", "invoice", "quantity", "coupon", "orders", "profile", "language", "shipping", "refund", "discount", "warehouse"];
    let texts: Vec<(String, String)> = (0..60)
        .map(|n| {
            let (a, b, c) = (own[n % 12], own[(n / 12 * 5 + n + 3) % 12], own[(n * 7 + 1) % 12]);
            (
                format!("Check the {a} {b} report {n}"),
                format!("Open the page https://shop.example.com/admin, upload the sample file, click save, then fill in the {a} and {c} fields of order {n}"),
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

    // Both ways out of the scoring were taken: near copies scored as they are, and pairs scored
    // without the project's wording.
    let (mut near, mut told) = (0, 0);
    for (a, (a_title, a_instruction)) in ready.iter().zip(&texts) {
        for (b, (b_title, b_instruction)) in ready.iter().zip(&texts) {
            let whole = similarity(a_title, a_instruction, b_title, b_instruction);
            near += usize::from(whole >= NEAR_COPY_AT_LEAST);
            told += usize::from(whole < NEAR_COPY_AT_LEAST && boilerplate.score(a, b) != whole);
        }
    }
    let pairs = ready.len() * ready.len();
    assert!(near > ready.len() && 2 * told > pairs, "{pairs} pairs: {near} near copies, {told} told apart without the wording");
}
