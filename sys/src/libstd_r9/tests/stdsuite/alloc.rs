//! The allocator (plan 09-17): dlmalloc over the break for what is
//! small, and a layout of two mebibytes or more whole pages of one
//! `shared` segment, taken at its first touch and given back at its free.

use std::alloc::{Layout, alloc, dealloc};

/// The smallest layout the arena serves: two mebibytes.
const ARENA: usize = 2 * 1024 * 1024;

/// A box, a vector and a string come and go, and keep what they hold.
#[test]
fn a_box_a_vec_and_a_string_round_trip() {
    let boxed = Box::new([1u8, 2, 3]);
    assert_eq!(*boxed, [1, 2, 3]);
    let mut vector = vec![0u32; 100];
    for (n, slot) in vector.iter_mut().enumerate() {
        *slot = n as u32;
    }
    assert_eq!(vector[99], 99);
    drop(vector);
    let text = format!("{}-{}", "the suite", 7);
    assert_eq!(text, "the suite-7");
}

/// A buffer of the arena's size is written and read whole: every page of
/// it is the test's.
#[test]
fn a_large_buffer_is_written_and_read_whole() {
    let mut buffer = vec![0u32; ARENA / 4];
    for (n, slot) in buffer.iter_mut().enumerate() {
        *slot = (n as u32).wrapping_mul(3);
    }
    for (n, slot) in buffer.iter().enumerate() {
        assert_eq!(*slot, (n as u32).wrapping_mul(3), "the word at {n} is not what was written");
    }
    drop(buffer);
    // The same layout again: the pages freed are served a second time.
    let again = vec![9u32; ARENA / 4];
    assert_eq!(again[ARENA / 4 - 1], 9);
}

/// A thread's allocations are its own to make and the family's to read.
#[test]
fn a_thread_allocates_and_the_spawner_reads_it() {
    let made = std::thread::spawn(|| vec![7u8; ARENA]).join().unwrap();
    assert_eq!(made.len(), ARENA);
    assert!(made.iter().all(|&byte| byte == 7));
}

/// Many small allocations come and go, round after round: the heap's own
/// bookkeeping does not run out or leak the count.
#[test]
fn many_small_allocations_come_and_go() {
    for _ in 0..20 {
        let held: Vec<Box<[u8; 100]>> = (0..5000).map(|_| Box::new([7u8; 100])).collect();
        assert_eq!(held.len(), 5000);
        assert!(held.iter().all(|boxed| boxed[99] == 7));
        drop(held);
    }
}

/// A vector grown is one vector, and what it held is still there.
#[test]
fn a_vector_grown_keeps_what_it_held() {
    let mut vector = Vec::with_capacity(16);
    for n in 0..300_000u32 {
        vector.push(n);
    }
    assert_eq!(vector.len(), 300_000);
    assert_eq!(vector[299_999], 299_999);
    assert_eq!(vector.iter().map(|&n| u64::from(n)).sum::<u64>(), 300_000 * 299_999 / 2);
    vector.truncate(10);
    vector.shrink_to_fit();
    assert_eq!(vector, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
}

/// `try_reserve` answers: what the allocator can serve it reserves, and
/// what nothing can is an `Err`, the vector as it was.
#[test]
fn try_reserve_answers_and_leaves_the_vector() {
    let mut vector: Vec<u8> = Vec::new();
    vector.try_reserve(1 << 20).unwrap();
    assert!(vector.capacity() >= 1 << 20);
    assert_eq!(vector.len(), 0, "reserving pushed something");
    vector.push(1);
    assert_eq!(vector, [1]);
    assert!(Vec::<u8>::new().try_reserve(usize::MAX).is_err(), "a byte per address was reserved");
}

/// An alignment above the page is served — by the heap, where the segment
/// cannot.
#[test]
fn an_alignment_above_the_page_is_served() {
    #[repr(align(8192))]
    struct Page;
    let boxed = Box::new(Page);
    let address = &*boxed as *const Page as usize;
    assert_eq!(address % 8192, 0, "the allocation is at {address:#x}");
}

/// The allocator's raw pair is symmetric, for a layout of the heap and
/// for the one layout that is no allocation at all (a zero-sized type).
#[test]
fn alloc_and_dealloc_by_layout_are_symmetric() {
    // SAFETY: `layout` is the layout of the value written through the
    // pointer, and it is deallocated with the same layout, once.
    unsafe {
        let layout = Layout::new::<[u64; 4]>();
        let pointer = alloc(layout);
        assert!(!pointer.is_null());
        (pointer as *mut [u64; 4]).write([1, 2, 3, 4]);
        assert_eq!((pointer as *const [u64; 4]).read(), [1, 2, 3, 4]);
        dealloc(pointer, layout);
    }
    // SAFETY: a zero-sized layout asks for no memory; the pointer is
    // deallocated with the same layout.
    unsafe {
        let layout = Layout::new::<()>();
        let pointer = alloc(layout);
        assert!(!pointer.is_null());
        dealloc(pointer, layout);
    }
}
