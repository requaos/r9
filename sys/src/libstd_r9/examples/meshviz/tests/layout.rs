use meshviz::layout::{
    EdgeKey, EdgeSample, GraphLayout, GraphModel, LayoutSyncStats, NodeCoord,
};
use r9_draw::Rectangle;

fn viewport() -> Rectangle {
    Rectangle::from_coords(0, 0, 800, 500)
}

fn sample(reporter: u32, conv: u32, a: u32, b: u32) -> EdgeSample {
    EdgeSample::fixture(reporter, conv, a, b)
}

fn build_graph(order: &[u32]) -> GraphModel {
    let mut graph = GraphModel::new(Some(1));
    for id in order {
        graph.add_node(*id, format!("node-{id}"));
    }
    let edges = [
        sample(1, 1, 1, 2),
        sample(1, 2, 2, 3),
        sample(2, 1, 3, 4),
        sample(3, 1, 4, 5),
    ];
    for edge in edges {
        graph.insert_edge(edge);
    }
    graph
}

#[test]
fn empty_graph_has_no_coords_edges_or_snapshot_primitives() {
    let graph = GraphModel::default();
    assert!(graph.is_empty());
    assert!(graph.node_ids().is_empty());

    let mut layout = GraphLayout::new();
    let stats = layout.sync(&graph);
    assert_eq!(stats, LayoutSyncStats::default());
    assert!(layout.coords.is_empty());
    layout.settle(&graph, 4);
    assert!(layout.coords.is_empty());

    let snapshot = layout.snapshot(&graph, viewport());
    assert!(snapshot.nodes.is_empty());
    assert!(snapshot.edges.is_empty());
    assert_eq!(snapshot.canvas, viewport());
}

#[test]
fn edge_identity_keeps_reciprocal_reporters_distinct() {
    let mut graph = GraphModel::new(Some(1));
    let key_a = graph.insert_edge(sample(1, 7, 1, 2));
    let key_b = graph.insert_edge(sample(2, 7, 1, 2));
    let key_reversed = graph.insert_edge(sample(1, 7, 2, 1));

    assert_eq!(key_a, EdgeKey::new(1, 7, 1, 2));
    assert_eq!(key_reversed, key_a);
    assert_ne!(key_a, key_b);
    assert_eq!(key_a.endpoints, (1, 2));
    assert_eq!(key_b.endpoints, (1, 2));
    assert_eq!(graph.edges.len(), 2);
    assert!(graph.edge(&key_a).is_some());
    assert!(graph.edge(&key_b).is_some());
}

#[test]
fn layout_is_deterministic_across_insertion_order_and_runs() {
    let graph_a = build_graph(&[1, 2, 3, 4, 5]);
    let graph_b = build_graph(&[5, 4, 3, 2, 1]);
    assert_eq!(graph_a.node_ids(), graph_b.node_ids());

    let mut layout_a = GraphLayout::new();
    layout_a.sync(&graph_a);
    layout_a.settle(&graph_a, 6);

    let mut layout_b = GraphLayout::new();
    layout_b.sync(&graph_b);
    layout_b.settle(&graph_b, 6);

    assert_eq!(layout_a.coords, layout_b.coords);
    assert_eq!(layout_a.steps, layout_b.steps);
    assert_eq!(
        layout_a.snapshot(&graph_a, viewport()),
        layout_b.snapshot(&graph_b, viewport())
    );
    assert_eq!(layout_a.coords.get(&1), Some(&NodeCoord::CENTER));

    let mut layout_c = GraphLayout::new();
    layout_c.sync(&graph_a);
    layout_c.settle(&graph_a, 6);
    assert_eq!(layout_a.coords, layout_c.coords);
}

#[test]
fn layout_additions_preserve_existing_coords_and_removals_clear_stale_entries() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "peer-2");
    graph.insert_edge(sample(1, 1, 1, 2));

    let mut layout = GraphLayout::new();
    let first = layout.sync(&graph);
    assert_eq!(first.added, 2);
    assert_eq_retained(&layout, &[1, 2]);
    let coord_2 = layout.coords[&2];

    graph.add_node(3, "peer-3");
    graph.insert_edge(sample(1, 2, 2, 3));
    let second = layout.sync(&graph);
    assert_eq!(second.added, 1);
    assert_eq!(second.removed, 0);
    assert_eq!(layout.coords[&2], coord_2);
    assert_eq!(layout.coords[&1], NodeCoord::CENTER);

    let removed_edges = graph.remove_reporter(1);
    assert_eq!(removed_edges, 2);
    graph.remove_node(3);
    let third = layout.sync(&graph);
    assert_eq!(third.removed, 1);
    assert_eq!(layout.coords.len(), 2);
    assert!(layout.coords.contains_key(&1));
    assert!(layout.coords.contains_key(&2));
    assert!(!layout.coords.contains_key(&3));

    let snapshot = layout.snapshot(&graph, viewport());
    assert_eq!(snapshot.nodes.len(), 2);
    assert!(snapshot.edges.is_empty());
}

fn assert_eq_retained(layout: &GraphLayout, ids: &[u32]) {
    assert_eq!(layout.coords.len(), ids.len());
    for id in ids {
        assert!(layout.coords.contains_key(id));
    }
}

#[test]
fn replace_reporter_table_prunes_stale_samples_only_for_that_reporter() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "peer-2");
    graph.add_node(3, "peer-3");
    let key_1 = graph.insert_edge(sample(1, 1, 1, 2));
    let key_1_stale = graph.insert_edge(sample(1, 2, 1, 3));
    let key_other = graph.insert_edge(sample(2, 1, 2, 3));

    let removed = graph.replace_reporter_table(1, [sample(1, 3, 1, 2)]);
    assert_eq!(removed, 2);
    assert!(!graph.edges.contains_key(&key_1));
    assert!(!graph.edges.contains_key(&key_1_stale));
    assert!(graph.edges.contains_key(&key_other));
    assert_eq!(graph.edges.len(), 2);
    assert!(graph.edges.contains_key(&EdgeKey::new(1, 3, 1, 2)));

    let removed_all = graph.remove_node(2);
    assert!(removed_all);
    assert!(!graph.edges.contains_key(&key_other));
    assert!(graph.edges.values().all(|edge| edge.reporter_node_id != 1));
    assert!(!graph.node_ids().contains(&2));
}

#[test]
fn resize_remaps_pixels_without_mutating_retained_normalized_coords() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "peer-2");
    graph.add_node(3, "peer-3");
    graph.insert_edge(sample(1, 1, 1, 2));
    graph.insert_edge(sample(1, 2, 1, 3));

    let mut layout = GraphLayout::new();
    layout.sync(&graph);
    layout.settle(&graph, 4);
    let coords_before = layout.coords.clone();

    let small = Rectangle::from_coords(0, 0, 400, 300);
    let large = Rectangle::from_coords(10, 20, 1010, 620);
    let snap_small = layout.snapshot(&graph, small);
    let snap_large = layout.snapshot(&graph, large);

    assert_eq!(layout.coords, coords_before);
    assert_eq!(layout.steps, 4);
    assert_eq_inside(&snap_small, small);
    assert_eq_inside(&snap_large, large);
    assert_ne!(snap_small.nodes, snap_large.nodes);
    assert_eq!(snap_small.edges.len(), 2);
    assert_eq!(snap_large.edges.len(), 2);

    let snap_again = layout.snapshot(&graph, large);
    assert_eq!(snap_large, snap_again);
}

fn assert_eq_inside(snapshot: &meshviz::layout::LayoutSnapshot, rect: Rectangle) {
    for point in snapshot.nodes.values() {
        assert!(rect.contains(*point));
    }
    for edge in snapshot.edges.values() {
        assert!(rect.contains(edge.curve.p0));
        assert!(rect.contains(edge.curve.p1));
    }
}

#[test]
fn graph_clear_removes_all_layout_coordinates() {
    let mut graph = GraphModel::new(Some(1));
    graph.add_node(2, "peer-2");
    graph.insert_edge(sample(1, 1, 1, 2));
    let mut layout = GraphLayout::new();
    layout.sync(&graph);
    assert_eq!(layout.coords.len(), 2);

    graph.clear();
    let stats = layout.sync(&graph);
    assert_eq!(stats.removed, 2);
    assert!(layout.coords.is_empty());
    assert!(layout.snapshot(&graph, viewport()).nodes.is_empty());
}
