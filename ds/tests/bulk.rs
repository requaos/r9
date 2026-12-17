use ds::bulk::{Error, Layout, MAX_CHUNKS, MAX_LOGICAL, PAGE, ZERO};

#[test]
fn every_sparse_pattern_round_trips_with_an_exact_tail() {
    for pages in 1..=MAX_CHUNKS {
        for mask in 0..1usize << pages {
            let mut data = vec![0; pages * PAGE];
            for (i, page) in data.chunks_exact_mut(PAGE).enumerate() {
                if mask & (1 << i) == 0 {
                    page[PAGE - 1] = i as u8 + 1;
                }
            }
            if pages < MAX_CHUNKS {
                data.extend([0, 7, 0, 0]);
            }
            let Some(layout) = Layout::sparse(&data) else {
                assert_eq!(mask, 0);
                continue;
            };
            let mut value = [0; 24];
            let len = layout.write(&mut value).unwrap();
            let parsed = Layout::parse(&value[..len]).unwrap();
            assert_eq!(parsed, layout);
            assert_eq!(layout.flags(), ZERO);
            let packed = layout.pack_sparse(&data).unwrap();
            assert_eq!(packed.len() + mask.count_ones() as usize * PAGE, data.len());
            assert_eq!(parsed.expand_sparse(&packed).unwrap(), data);
        }
    }
}

#[test]
fn explicit_zero_requires_a_complete_page_and_proof_at_pack_time() {
    assert!(Layout::sparse(&[0; PAGE - 1]).is_none());
    assert!(Layout::sparse(&vec![0; MAX_LOGICAL + 1]).is_none());
    let page = Layout::new(PAGE, &[0]).unwrap();
    assert_eq!(page.expand_sparse(&[]).unwrap(), vec![0; PAGE]);
    assert_eq!(page.expand_sparse(&[0]), Err(Error::Invalid));
    assert_eq!(page.pack_sparse(&[1; PAGE]), Err(Error::Invalid));
    let noncanonical = Layout::new(PAGE * 2, &[0, PAGE as u16]).unwrap();
    assert_eq!(noncanonical.expand_sparse(&[0; PAGE]), Err(Error::Invalid));
    assert_eq!(noncanonical.pack_sparse(&[0; PAGE * 2]), Err(Error::Invalid));
    let zero_tail = Layout::new(PAGE + 3, &[0, 3]).unwrap();
    assert_eq!(zero_tail.expand_sparse(&[0; 3]).unwrap(), vec![0; PAGE + 3]);
    assert_eq!(Layout::new(PAGE + 1, &[0, 0]), Err(Error::Invalid));
    assert_eq!(Layout::new(PAGE, &[4080]), Err(Error::NotSmaller));
    assert_eq!(Layout::new(PAGE, &[4079]).unwrap().expand_sparse(&[]), Err(Error::Unsupported));
}

#[test]
fn exact_value_and_strict_structure() {
    let layout = Layout::new(8195, &[0, 4096, 3]).unwrap();
    let mut value = [0; 14];
    assert_eq!(layout.write(&mut value), Ok(14));
    assert_eq!(value, [1, 1, 3, 0, 3, 32, 0, 0, 0, 0, 0, 16, 3, 0]);
    for i in 0..value.len() {
        assert!(Layout::parse(&value[..i]).is_err());
    }
    for (i, v) in [(0, 2), (1, 0), (1, 3), (1, 5), (2, 9), (4, 4), (6, 1), (11, 17), (12, 2)] {
        let mut bad = value;
        bad[i] = v;
        assert!(Layout::parse(&bad).is_err(), "index {i}");
    }
    assert!(Layout::parse(&[&value[..], &[0, 0]].concat()).is_err());
}
