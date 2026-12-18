use ds::bulk::lz4::{Scratch, expand};
use ds::bulk::{Error, LZ4, Layout, MAX_CHUNKS, MAX_LOGICAL, PAGE, ZERO};
use ds::lz4::{LZ4_HASH_ENTRIES, compress_4k};

fn noise(len: usize) -> Vec<u8> {
    let mut state = 1u64;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 56) as u8
        })
        .collect()
}

fn independent_block(page: &[u8]) -> Vec<u8> {
    let mut dict = vec![0; LZ4_HASH_ENTRIES];
    let mut block = vec![0; PAGE - 1];
    let n =
        compress_4k(page.try_into().unwrap(), &mut block, dict.as_mut_slice().try_into().unwrap())
            .unwrap();
    block.truncate(n);
    block
}

fn round_trip(scratch: &mut Scratch, data: &[u8]) -> (Layout, Vec<u8>) {
    let (layout, stored) = scratch.pack(data).unwrap().unwrap();
    let mut value = vec![0; layout.value_len()];
    layout.write(&mut value).unwrap();
    assert_eq!(layout.stored_len(), stored.len());
    assert!(stored.len() + (4 + value.len()).next_multiple_of(8) < data.len());
    assert_eq!(expand(&Layout::parse(&value).unwrap(), &stored).unwrap(), data);
    (layout, stored)
}

#[test]
fn limits_and_raw_fallback() {
    let mut scratch = Scratch::new().unwrap();
    assert_eq!(scratch.pack(&[]), Err(Error::Invalid));
    assert_eq!(scratch.pack(&vec![0; MAX_LOGICAL + 1]), Err(Error::Invalid));
    let bytes = noise(MAX_LOGICAL);
    for n in [1, PAGE - 1, PAGE, PAGE + 1, MAX_LOGICAL - 1, MAX_LOGICAL] {
        assert_eq!(scratch.pack(&bytes[..n]), Ok(None));
    }
    assert_eq!(scratch.pack(&vec![0; PAGE - 1]), Ok(None));
}

#[test]
fn explicit_zeros_never_absorb_a_short_tail() {
    let mut scratch = Scratch::new().unwrap();
    let data = vec![0; MAX_LOGICAL];
    let (layout, stored) = round_trip(&mut scratch, &data);
    assert_eq!(layout.flags(), ZERO);
    assert_eq!(layout.lengths(), &[0; MAX_CHUNKS]);
    assert!(stored.is_empty());
    for tail in [1, 26, PAGE - 1] {
        let (layout, stored) = round_trip(&mut scratch, &data[..PAGE + tail]);
        assert_eq!(layout.flags(), ZERO);
        assert_eq!(layout.lengths(), &[0, tail as u16]);
        assert_eq!(stored, vec![0; tail]);
    }
}

#[test]
fn sparse_struct_pages_are_independent_across_chunks_and_calls() {
    let mut page = vec![0; PAGE];
    for (i, record) in page.chunks_mut(64).enumerate() {
        record[8..12].copy_from_slice(&(i as u32).to_le_bytes());
    }
    let block = independent_block(&page);
    let mut scratch = Scratch::new().unwrap();
    let (layout, stored) = round_trip(&mut scratch, &page.repeat(MAX_CHUNKS));
    assert_eq!(layout.flags(), LZ4);
    assert_eq!(stored, block.repeat(MAX_CHUNKS));
    assert_eq!(scratch.pack(&noise(MAX_LOGICAL)), Ok(None));
    assert_eq!(round_trip(&mut scratch, &page).1, block);
}

#[test]
fn mixed_raw_runs_and_tail_are_preserved_in_order() {
    let mut data = noise(MAX_LOGICAL - 1);
    data[2 * PAGE..3 * PAGE].fill(0);
    data[5 * PAGE..6 * PAGE].fill(0x5a);
    data[7 * PAGE..].fill(0);
    let block = independent_block(&data[5 * PAGE..6 * PAGE]);
    let (layout, stored) = round_trip(&mut Scratch::new().unwrap(), &data);
    let p = PAGE as u16;
    assert_eq!(layout.flags(), ZERO | LZ4);
    assert_eq!(layout.lengths(), &[p, p, 0, p, p, block.len() as u16, p, p - 1]);
    assert_eq!(
        stored,
        [&data[..2 * PAGE], &data[3 * PAGE..5 * PAGE], &block, &data[6 * PAGE..]].concat()
    );
}

#[test]
fn local_gain_threshold_does_not_restrict_peers() {
    let mut scratch = Scratch::new().unwrap();
    for gain in [1, 63, 64] {
        let mut page = noise(PAGE);
        page[..gain + 22].fill(0x5a);
        let block = independent_block(&page);
        assert_eq!(block.len(), PAGE - gain);
        assert_eq!(scratch.pack(&page).unwrap().is_some(), gain >= 64);
        let peer = Layout::new(2 * PAGE, &[0, block.len() as u16]).unwrap();
        assert_eq!(expand(&peer, &block).unwrap(), [vec![0; PAGE], page].concat());
    }
}

#[test]
fn reject_implicit_zeros_and_wrong_stored_size() {
    let zero = vec![0; PAGE];
    let compressed = independent_block(&zero);
    for bytes in [&zero, &compressed] {
        let layout = Layout::new(2 * PAGE, &[0, bytes.len() as u16]).unwrap();
        assert_eq!(expand(&layout, bytes), Err(Error::Invalid));
    }
    let (layout, mut stored) = round_trip(&mut Scratch::new().unwrap(), &vec![7; PAGE]);
    for n in 0..stored.len() {
        assert_eq!(expand(&layout, &stored[..n]), Err(Error::Invalid));
    }
    stored.push(0);
    assert_eq!(expand(&layout, &stored), Err(Error::Invalid));
}

#[test]
fn malformed_last_block_cannot_refer_back_or_publish_a_prefix() {
    let good = independent_block(&vec![7; PAGE]);
    let mut overflow = vec![0x1f, 42, 1, 0];
    overflow.extend([255; 17]);
    overflow.push(0);
    for bad in [&[0, 1, 0][..], &[0x10, 42, 0, 0], &[0xf0, 255], &[0x10, 42], &overflow] {
        let layout = Layout::new(2 * PAGE, &[good.len() as u16, bad.len() as u16]).unwrap();
        assert_eq!(expand(&layout, &[&good[..], bad].concat()), Err(Error::Invalid));
    }
}

#[test]
fn arbitrary_block_lengths_have_bounded_expansion() {
    let random = noise(2 * PAGE);
    let mut lengths = [0; MAX_CHUNKS];
    for n in (1..PAGE).step_by(if cfg!(miri) { 257 } else { 1 }) {
        lengths[MAX_CHUNKS - 1] = n as u16;
        let layout = Layout::new(MAX_LOGICAL, &lengths).unwrap();
        match expand(&layout, &random[n..2 * n]) {
            Ok(data) => {
                assert_eq!(data.len(), MAX_LOGICAL);
                assert!(data[..MAX_LOGICAL - PAGE].iter().all(|&b| b == 0));
            }
            Err(e) => assert_eq!(e, Error::Invalid),
        }
    }
}
