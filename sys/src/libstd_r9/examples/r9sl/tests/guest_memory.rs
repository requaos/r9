#![forbid(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use r9sl::mem::{GuestMemory, MemError, MemoryMap, VecMemory};

#[test]
fn reads_and_writes_round_trip_little_endian() {
    let mut mem = VecMemory::new(0x4000).unwrap();
    mem.write_bytes(0x100, b"hello guest").unwrap();
    let mut out = [0u8; 11];
    mem.read_bytes(0x100, &mut out).unwrap();
    assert_eq!(&out, b"hello guest");

    mem.write_u32(0x200, 0xdead_beef).unwrap();
    assert_eq!(mem.read_u32(0x200).unwrap(), 0xdead_beef);
    mem.write_u64(0x208, 0x0123_4567_89ab_cdef).unwrap();
    assert_eq!(mem.read_u64(0x208).unwrap(), 0x0123_4567_89ab_cdef);
    assert_eq!(mem.read_bytes(0x200, &mut []), Ok(()));
}

#[test]
fn hostile_gpas_are_refused_without_panics() {
    let mut mem = VecMemory::new(0x1000).unwrap();
    let cases: &[(u64, usize)] = &[
        (0x1000, 1),                // first byte past the end
        (0x1000, 0),                // empty access exactly at the end is legal
        (0x0fff, 2),                // straddles the end
        (u64::MAX, 1),              // address + length overflow
        (u64::MAX - 3, 8),          // overflow mid-range
        (0x8000_0000_0000_0000, 1), // far outside
    ];
    for &(gpa, len) in cases {
        let mut buf = vec![0u8; len];
        let read = catch_unwind(AssertUnwindSafe(|| mem.read_bytes(gpa, &mut buf)));
        assert!(read.is_ok(), "read_bytes({gpa:#x}, {len}) panicked");
        if gpa == 0x1000 && len == 0 {
            assert_eq!(read.unwrap(), Ok(()));
        } else {
            assert!(
                matches!(read.unwrap(), Err(MemError::OutOfBounds { .. })),
                "read_bytes({gpa:#x}, {len}) was not refused"
            );
        }
        let data = vec![0u8; len.max(1)];
        let write = catch_unwind(AssertUnwindSafe(|| mem.write_bytes(gpa, &data)));
        assert!(write.is_ok(), "write_bytes({gpa:#x}) panicked");
        assert!(
            matches!(write.unwrap(), Err(MemError::OutOfBounds { .. })),
            "write_bytes({gpa:#x}) was not refused"
        );
    }
    assert_eq!(
        mem.read_u32(u64::MAX - 1).unwrap_err(),
        MemError::OutOfBounds { gpa: u64::MAX - 1, len: 4 }
    );
}

#[test]
fn memory_map_validates_gpa_to_slot() {
    let mut map = MemoryMap::new();
    map.add(0, 0, 0x1_0000_0000, 7).unwrap();
    map.add(1, 0x1_0000_0000, 0x1000, 3).unwrap();

    let slot = map.slot_for(0xffff_ffff).unwrap();
    assert_eq!(slot.slot, 0);
    assert!(map.validate(0, 0x1_0000_0000).is_ok());
    assert!(map.validate(0xffff_ffff, 1).is_ok());
    assert!(map.validate(0x1_0000_0000, 0x1000).is_ok());
    assert!(matches!(map.validate(0xffff_fffe, 4), Err(MemError::OutOfBounds { .. })));
    assert!(matches!(map.validate(0x1_0000_1000, 1), Err(MemError::OutOfBounds { .. })));

    assert!(matches!(map.add(2, 0, 0x10, 1), Err(MemError::OverlappingSlot { .. })));
    assert!(matches!(map.add(3, u64::MAX - 0x10, 0x20, 1), Err(MemError::OutOfBounds { .. })));
    assert!(matches!(map.add(4, 0x2_0000_0000, 0, 1), Err(MemError::EmptySlot)));
}

#[test]
fn a_vec_memory_can_be_borrowed_as_guest_memory() {
    let mut owned = VecMemory::new(0x100).unwrap();
    let borrowed: &mut VecMemory = &mut owned;
    borrowed.write_u32(0x10, 42).unwrap();
    assert_eq!(owned.read_u32(0x10).unwrap(), 42);
}
