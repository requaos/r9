//! Offline WC-4/5/6 size comparison, not a wire-format implementation.

use ds::lz4::{LZ4_HASH_ENTRIES, LZ4_PAGE_SIZE as PAGE, compress_4k, decompress_4k};
use port::chan::wire::packet_len;
use std::io::{self, Read};

const MSIZE: u32 = 65_536;
const RSTREAM_PARAMS: usize = 16;
const CREDIT_TLV: usize = 8;

fn size(payload: usize) -> usize {
    packet_len(CREDIT_TLV, RSTREAM_PARAMS + payload, MSIZE).unwrap() as usize
}

fn measure(label: &str, mut input: impl Read) -> io::Result<()> {
    let per_batch = (MSIZE as usize - size(0)) / PAGE;
    let mut batch = vec![0; per_batch * PAGE];
    let mut dict = [0; LZ4_HASH_ENTRIES];
    let mut block = [0; PAGE];
    let mut decoded = [0; PAGE];
    let (mut useful, mut single, mut packed, mut sparse, mut compressed) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    loop {
        let mut used = 0;
        while used < batch.len() {
            match input.read(&mut batch[used..]) {
                Ok(0) => break,
                Ok(n) => used += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if used == 0 {
            break;
        }
        useful += used as u64;
        packed += size(used) as u64;
        let mut skip_zero = used;
        let mut lz4 = used;
        for chunk in batch[..used].chunks(PAGE) {
            single += size(chunk.len()) as u64;
            let Ok(page) = <&[u8; PAGE]>::try_from(chunk) else { continue };
            if page.iter().all(|&b| b == 0) {
                skip_zero -= PAGE;
                lz4 -= PAGE;
            } else if let Some(n) = compress_4k(page, &mut block[..PAGE - 1], &mut dict) {
                decompress_4k(&block[..n], &mut decoded).unwrap();
                assert_eq!(page, &decoded);
                lz4 -= PAGE - n;
            }
        }
        // Model a 4-byte logical count plus one 16-bit stored length per chunk.
        let table = 4 + 2 * used.div_ceil(PAGE);
        sparse += size(used.min(skip_zero + table)) as u64;
        compressed += size(used.min(lz4 + table)) as u64;
    }
    println!(
        "{label}: useful={useful} single={single} packed={packed} sparse={sparse} sparse_lz4={compressed}"
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let mut data = vec![0u8; 256 * PAGE];
    measure("zero", data.as_slice())?;
    let mut state = 1u64;
    for byte in &mut data {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        *byte = (state >> 56) as u8;
    }
    measure("random", data.as_slice())?;
    for (i, chunk) in data.chunks_mut(PAGE).enumerate() {
        match i % 4 {
            0 | 1 => chunk.fill(0),
            2 => chunk.fill(0x5a),
            _ => (),
        }
    }
    measure("mixed+tail", &data[..data.len() - 1])?;
    for path in std::env::args().skip(1) {
        measure(&path, std::fs::File::open(&path)?)?;
    }
    Ok(())
}
