use meshviz::layout::{
    build_coverage_plan, flatten_quadratic, mask_digest, rasterize_capsules, staged_row_stride,
    AtlasInsertError, CoverageAtlas, EdgeCurveRequest, EdgeKey, FxPoint, GeneratedTile,
    GraphCoveragePlan, NodeMaskRequest, Quadratic, TileKey, TileKind, TileOwner, ATLAS_MAX_BYTES,
    FLATTEN_TOLERANCE_QUARTER_PX, FX_SCALE, MAX_FLATTEN_SEGMENTS, MAX_SEGMENTS_PER_GRAPH,
    MAX_TILES_PER_GRAPH, MAX_TILE_DIM,
};
use r9_draw::{Point, Rectangle};

fn edge_key(reporter: u32, conv: u32, a: u32, b: u32) -> EdgeKey {
    EdgeKey::new(reporter, conv, a, b)
}

fn plan_for_small_graph() -> GraphCoveragePlan {
    let canvas = Rectangle::from_coords(0, 0, 192, 128);
    let curves = vec![
        EdgeCurveRequest {
            key: edge_key(1, 2, 2, 3),
            curve: Quadratic {
                p0: Point::new(36, 44),
                ctrl: Point::new(96, 96),
                p1: Point::new(156, 44),
            },
            halo: true,
            core_radius_px: 2,
            halo_radius_px: 6,
        },
        EdgeCurveRequest {
            key: edge_key(1, 1, 1, 2),
            curve: Quadratic {
                p0: Point::new(36, 84),
                ctrl: Point::new(96, 36),
                p1: Point::new(156, 84),
            },
            halo: true,
            core_radius_px: 2,
            halo_radius_px: 6,
        },
    ];
    let nodes = vec![
        NodeMaskRequest { id: 3, center: Point::new(156, 84), radius_px: 5 },
        NodeMaskRequest { id: 1, center: Point::new(36, 84), radius_px: 5 },
    ];
    build_coverage_plan(&curves, &nodes, canvas)
}

#[test]
fn quadratic_flattening_is_bounded_and_deterministic() {
    let curve = Quadratic {
        p0: Point::new(0, 0),
        ctrl: Point::new(50, 80),
        p1: Point::new(100, 0),
    };
    let first = flatten_quadratic(curve);
    let second = flatten_quadratic(curve);
    assert_eq!(first, second);
    assert!(first.len() >= 2);
    assert!(first.len() <= MAX_FLATTEN_SEGMENTS + 1);
    assert_eq!(first.first(), Some(&FxPoint::from_px(0, 0)));
    assert_eq!(first.last(), Some(&FxPoint::from_px(100, 0)));
    assert!(first.len() > 2, "curved control point must subdivide");

    let straight = Quadratic {
        p0: Point::new(0, 0),
        ctrl: Point::new(50, 0),
        p1: Point::new(100, 0),
    };
    let flat = flatten_quadratic(straight);
    assert_eq!(flat.len(), 2, "collinear quadratic flattens to one segment");

    let extreme = Quadratic {
        p0: Point::new(0, 0),
        ctrl: Point::new(10_000, 10_000),
        p1: Point::new(1, 1),
    };
    let capped = flatten_quadratic(extreme);
    assert_eq!(capped.len() - 1, MAX_FLATTEN_SEGMENTS);
    assert!(capped.len() - 1 <= MAX_FLATTEN_SEGMENTS);
    assert_eq!(FLATTEN_TOLERANCE_QUARTER_PX, 64);
}

#[test]
fn capsule_coverage_masks_are_deterministic_and_logical_width_exact() {
    let segments = [(
        FxPoint::from_px(8, 32),
        FxPoint::from_px(56, 32),
    )];
    let mask_a =
        rasterize_capsules(Point::new(0, 0), 64, 64, &segments, 3 * FX_SCALE);
    let mask_b =
        rasterize_capsules(Point::new(0, 0), 64, 64, &segments, 3 * FX_SCALE);
    assert_eq!(mask_a, mask_b);
    assert_eq!(mask_a.len(), usize::from(64u16) * usize::from(64u16));
    assert!(mask_a.iter().any(|pixel| *pixel > 0));
    assert!(mask_a.iter().any(|pixel| *pixel == 255));
    assert_eq!(mask_digest(64, 64, &mask_a), mask_digest(64, 64, &mask_b));
    assert_ne!(
        mask_digest(64, 64, &mask_a),
        mask_digest(64, 63, &mask_a[..64 * 63])
    );

    let mask_thicker =
        rasterize_capsules(Point::new(0, 0), 64, 64, &segments, 5 * FX_SCALE);
    assert_ne!(
        mask_digest(64, 64, &mask_a),
        mask_digest(64, 64, &mask_thicker)
    );

    let tiny = rasterize_capsules(Point::new(0, 0), 17, 5, &segments, FX_SCALE);
    assert_eq!(tiny.len(), 17 * 5);
    assert_eq!(staged_row_stride(17), 64);
    assert_eq!(staged_row_stride(64), 64);
    assert_eq!(staged_row_stride(1), 64);

    // Circle masks use the same capsule/round-join path via a zero-length segment.
    let circle_segment = [(FxPoint::from_px(16, 16), FxPoint::from_px(16, 16))];
    let circle =
        rasterize_capsules(Point::new(0, 0), 32, 32, &circle_segment, 6 * FX_SCALE);
    assert!(circle.iter().any(|pixel| *pixel == 255));
    assert_eq!(circle[16 * 32 + 16], 255);
    assert_eq!(circle[0], 0);
}

#[test]
fn coverage_plan_orders_tiles_deterministically_and_respects_tile_limits() {
    let plan = plan_for_small_graph();
    assert!(!plan.tiles.is_empty());
    assert!(plan.total_segments > 0);
    assert!(plan.total_segments <= MAX_SEGMENTS_PER_GRAPH);

    let mut seen_tiles = 0;
    for (idx, tile) in plan.tiles.iter().enumerate() {
        assert!(tile.width > 0 && tile.height > 0);
        assert!(tile.width <= MAX_TILE_DIM);
        assert!(tile.height <= MAX_TILE_DIM);
        assert_eq!(tile.mask.len(), usize::from(tile.width) * usize::from(tile.height));
        assert_eq!(tile.digest, mask_digest(tile.width, tile.height, &tile.mask));
        let canvas = Rectangle::from_coords(0, 0, 192, 128);
        assert!(canvas.contains_rect(tile.bounds));
        if idx > 0 {
            let prev = &plan.tiles[idx - 1];
            assert!(prev.key.kind.rank() <= tile.key.kind.rank());
            if prev.key.kind == tile.key.kind {
                assert!(prev.key.owner <= tile.key.owner);
            }
            if prev.key.kind == tile.key.kind && prev.key.owner == tile.key.owner {
                assert!(
                    (prev.key.tile_y, prev.key.tile_x) <= (tile.key.tile_y, tile.key.tile_x)
                );
            }
        }
        seen_tiles += 1;
    }
    assert!(seen_tiles <= MAX_TILES_PER_GRAPH);

    let reordered = {
        let canvas = Rectangle::from_coords(0, 0, 192, 128);
        let curves = vec![
            EdgeCurveRequest {
                key: edge_key(1, 1, 1, 2),
                curve: Quadratic {
                    p0: Point::new(36, 84),
                    ctrl: Point::new(96, 36),
                    p1: Point::new(156, 84),
                },
                halo: true,
                core_radius_px: 2,
                halo_radius_px: 6,
            },
            EdgeCurveRequest {
                key: edge_key(1, 2, 2, 3),
                curve: Quadratic {
                    p0: Point::new(36, 44),
                    ctrl: Point::new(96, 96),
                    p1: Point::new(156, 44),
                },
                halo: true,
                core_radius_px: 2,
                halo_radius_px: 6,
            },
        ];
        let nodes = vec![
            NodeMaskRequest { id: 1, center: Point::new(36, 84), radius_px: 5 },
            NodeMaskRequest { id: 3, center: Point::new(156, 84), radius_px: 5 },
        ];
        build_coverage_plan(&curves, &nodes, canvas)
    };
    assert_eq!(plan, reordered);
}

#[test]
fn tile_budget_fails_closed_at_256_tiles() {
    assert_eq!(MAX_TILES_PER_GRAPH, 256);
    assert_eq!(MAX_TILE_DIM, 64);
    let canvas = Rectangle::from_coords(0, 0, 1, 1);
    let curves: Vec<EdgeCurveRequest> = (0..140)
        .map(|idx| EdgeCurveRequest {
            key: edge_key(1, idx, 1, 2),
            curve: Quadratic {
                p0: Point::new(0, 0),
                ctrl: Point::new(0, 0),
                p1: Point::new(0, 0),
            },
            halo: true,
            core_radius_px: 1,
            halo_radius_px: 1,
        })
        .collect();
    let plan = build_coverage_plan(&curves, &[], canvas);
    assert!(plan.tiles.len() <= MAX_TILES_PER_GRAPH);
    assert_eq!(plan.tiles.len(), MAX_TILES_PER_GRAPH);
    assert!(plan.omitted_tiles > 0);
    assert!(plan.tiles.iter().all(|tile| tile.width <= MAX_TILE_DIM && tile.height <= MAX_TILE_DIM));
}

#[test]
fn segment_budget_fails_closed_at_4096_segments() {
    assert_eq!(MAX_SEGMENTS_PER_GRAPH, 4096);
    let canvas = Rectangle::from_coords(0, 0, 1, 1);
    let curves: Vec<EdgeCurveRequest> = (0..66)
        .map(|idx| EdgeCurveRequest {
            key: edge_key(1, idx, 1, 2),
            curve: Quadratic {
                p0: Point::new(0, 0),
                ctrl: Point::new(10_000, 10_000),
                p1: Point::new(1, 1),
            },
            halo: false,
            core_radius_px: 1,
            halo_radius_px: 1,
        })
        .collect();
    let plan = build_coverage_plan(&curves, &[], canvas);
    assert!(plan.total_segments <= MAX_SEGMENTS_PER_GRAPH);
    assert_eq!(plan.total_segments, MAX_SEGMENTS_PER_GRAPH);
    assert_eq!(plan.omitted_edges, 2);
    assert_eq!(plan.tiles.len(), 64);
}

fn test_tile(id: u32, width: u16, height: u16) -> GeneratedTile {
    let mask = vec![255u8; usize::from(width) * usize::from(height)];
    let digest = mask_digest(width, height, &mask);
    GeneratedTile {
        key: TileKey {
            kind: TileKind::NodeMask,
            owner: TileOwner::Node(id),
            tile_x: 0,
            tile_y: 0,
        },
        bounds: Rectangle::from_coords(0, 0, i32::from(width), i32::from(height)),
        width,
        height,
        mask,
        digest,
    }
}

#[test]
fn atlas_budget_is_one_mib_and_rejects_oversized_tiles() {
    let atlas = CoverageAtlas::new();
    assert_eq!(ATLAS_MAX_BYTES, 1024 * 1024);
    assert_eq!(atlas.max_bytes(), 1024 * 1024);
    assert_eq!(atlas.used_bytes(), 0);

    let mut tiny = CoverageAtlas::with_limit(16);
    tiny.begin_frame(1);
    let tile = test_tile(1, 4, 4);
    assert_eq!(tiny.insert_or_pin(&tile), Ok(()));
    assert_eq!(tiny.used_bytes(), 16);
    let second = test_tile(2, 4, 4);
    assert_eq!(tiny.insert_or_pin(&second), Err(AtlasInsertError::BudgetExhausted));
    assert_eq!(tiny.get(&tile.key).map(|entry| entry.generation), Some(1));

    let mut sixty_four = CoverageAtlas::new();
    sixty_four.begin_frame(1);
    let max_tile = test_tile(9, 64, 64);
    assert_eq!(sixty_four.insert_or_pin(&max_tile), Ok(()));
    assert_eq!(sixty_four.used_bytes(), 4096);

    let mut too_wide = test_tile(7, 65, 1);
    too_wide.width = 65;
    assert_eq!(
        CoverageAtlas::with_limit(1024).insert_or_pin(&too_wide),
        Err(AtlasInsertError::TileTooLarge)
    );
}

#[test]
fn atlas_protects_current_frame_tiles_and_evicts_stale_lru_only() {
    let mut atlas = CoverageAtlas::with_limit(512);
    let a = test_tile(1, 16, 16);
    let b = test_tile(2, 16, 16);
    let c = test_tile(3, 16, 16);
    let d = test_tile(4, 16, 16);
    let e = test_tile(5, 16, 16);
    let f = test_tile(6, 16, 16);

    atlas.begin_frame(1);
    assert_eq!(atlas.insert_or_pin(&a), Ok(()));
    assert_eq!(atlas.insert_or_pin(&b), Ok(()));
    assert_eq!(atlas.used_bytes(), 512);
    assert!(atlas.is_current_frame_pinned(&a.key));
    assert_eq!(atlas.insert_or_pin(&c), Err(AtlasInsertError::BudgetExhausted));
    assert!(atlas.contains(&a.key));
    assert!(atlas.contains(&b.key));
    assert_eq!(atlas.stats.rejected, 1);

    atlas.begin_frame(2);
    assert!(!atlas.is_current_frame_pinned(&a.key));
    assert_eq!(atlas.insert_or_pin(&d), Ok(()));
    assert!(!atlas.contains(&a.key), "oldest stale generation tile is evicted first");
    assert!(atlas.contains(&b.key), "newer stale tile remains until needed");
    assert!(atlas.contains(&d.key));
    assert_eq!(atlas.used_bytes(), 512);
    assert!(atlas.stats.evictions >= 1);

    atlas.begin_frame(3);
    assert_eq!(atlas.insert_or_pin(&b), Ok(()));
    assert!(atlas.is_current_frame_pinned(&b.key));
    assert_eq!(atlas.insert_or_pin(&e), Ok(()));
    assert!(!atlas.contains(&d.key), "stale tile evicted while current-frame tile stays pinned");
    assert!(atlas.contains(&b.key));
    assert!(atlas.contains(&e.key));
    assert_eq!(atlas.insert_or_pin(&f), Err(AtlasInsertError::BudgetExhausted));
    assert!(atlas.contains(&b.key));
    assert!(atlas.contains(&e.key));
    assert!(!atlas.contains(&f.key));
    assert_eq!(atlas.stats.pins, 1);

    let removed = atlas.evict_stale();
    assert_eq!(removed, 0, "both remaining tiles are pinned by the current frame");
    atlas.begin_frame(4);
    assert!(!atlas.is_current_frame_pinned(&b.key));
    let removed_next = atlas.evict_stale();
    assert_eq!(removed_next, 2);
    assert!(atlas.is_empty());
    assert_eq!(atlas.used_bytes(), 0);
}
