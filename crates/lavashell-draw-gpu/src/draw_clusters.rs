// SPDX-License-Identifier: GPL-3.0-only
use crate::pixel_ranges::{covers_no_pixels, non_empty_overlap};
use lavashell_draw::PixelRange;
use std::ops::Range;

pub(crate) struct DrawCluster<Item> {
    pub(crate) written: PixelRange,
    pub(crate) items: Vec<Item>,
}

struct Cluster<Item> {
    written: PixelRange,
    items: Vec<(usize, Item)>,
    backdrop: bool,
}

pub(crate) struct DrawClusters<Item> {
    clusters: Vec<Cluster<Item>>,
    spare_items: Vec<Vec<(usize, Item)>>,
    next_order: usize,
}

enum ClusterOverlap {
    None,
    Single(usize),
    Multiple,
}

fn ranges_overlap(a: &PixelRange, b: &PixelRange) -> bool {
    non_empty_overlap(a, b).is_some()
}

fn union_span(a: &Range<u32>, b: &Range<u32>) -> Range<u32> {
    a.start.min(b.start)..a.end.max(b.end)
}

fn union_range(a: &PixelRange, b: &PixelRange) -> PixelRange {
    PixelRange {
        columns: union_span(&a.columns, &b.columns),
        rows: union_span(&a.rows, &b.rows),
    }
}

impl<Item> DrawClusters<Item> {
    pub(crate) const fn new() -> Self {
        Self {
            clusters: Vec::new(),
            spare_items: Vec::new(),
            next_order: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        let mut clusters = std::mem::take(&mut self.clusters);
        for cluster in clusters.drain(..) {
            self.recycle_items(cluster.items);
        }
        self.clusters = clusters;
        self.next_order = 0;
    }

    pub(crate) fn try_drain_items<E>(
        &mut self,
        mut visit: impl FnMut(&mut Vec<(usize, Item)>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut clusters = std::mem::take(&mut self.clusters);
        let mut result = Ok(());
        for mut cluster in clusters.drain(..) {
            if result.is_ok() {
                result = visit(&mut cluster.items);
            }
            self.recycle_items(cluster.items);
        }
        self.clusters = clusters;
        self.next_order = 0;
        result
    }

    fn take_items(&mut self, first: Option<(usize, Item)>) -> Vec<(usize, Item)> {
        let mut items = self.spare_items.pop().unwrap_or_default();
        if let Some(entry) = first {
            items.push(entry);
        }
        items
    }

    fn recycle_items(&mut self, mut items: Vec<(usize, Item)>) {
        if items.capacity() > 0 {
            items.clear();
            self.spare_items.push(items);
        }
    }

    pub(crate) fn seed_backdrop(&mut self, written: PixelRange) {
        self.push_merging(None, written, true);
    }

    pub(crate) fn push_backdrop(&mut self, item: Item, written: PixelRange) {
        self.push_merging(Some(item), written, true);
    }

    pub(crate) fn push_following(&mut self, item: Item, written: PixelRange) {
        if covers_no_pixels(&written) {
            return;
        }
        match self.classify_overlap(&written) {
            ClusterOverlap::None => {
                if let Some(index) = self.reusable_non_backdrop(&written) {
                    let order = self.take_order();
                    let cluster = &mut self.clusters[index];
                    cluster.written = union_range(&cluster.written, &written);
                    cluster.items.push((order, item));
                    return;
                }
                let order = self.take_order();
                let items = self.take_items(Some((order, item)));
                self.clusters.push(Cluster {
                    written,
                    items,
                    backdrop: false,
                });
            }
            ClusterOverlap::Single(index) => {
                self.push_into_single_or_merge(index, Some(item), written, false);
            }
            ClusterOverlap::Multiple => {
                self.merge_into_clusters(Some(item), written, false);
            }
        }
    }

    pub(crate) fn take_overlapping<'region>(
        &mut self,
        regions: impl IntoIterator<Item = &'region PixelRange>,
    ) -> Vec<DrawCluster<Item>> {
        let regions: Vec<&PixelRange> = regions.into_iter().collect();
        let mut taken = Vec::new();
        let mut kept = Vec::with_capacity(self.clusters.len());
        for cluster in self.clusters.drain(..) {
            let overlaps = regions
                .iter()
                .any(|region| ranges_overlap(&cluster.written, region));
            if overlaps {
                taken.push(cluster.into_draw_cluster());
            } else {
                kept.push(cluster);
            }
        }
        self.clusters = kept;
        taken
    }

    pub(crate) fn take_all(&mut self) -> Vec<DrawCluster<Item>> {
        self.clusters
            .drain(..)
            .map(Cluster::into_draw_cluster)
            .collect()
    }

    const fn take_order(&mut self) -> usize {
        let order = self.next_order;
        self.next_order += 1;
        order
    }

    fn classify_overlap(&self, written: &PixelRange) -> ClusterOverlap {
        let mut hit = ClusterOverlap::None;
        for (index, cluster) in self.clusters.iter().enumerate() {
            if ranges_overlap(&cluster.written, written) {
                match hit {
                    ClusterOverlap::None => hit = ClusterOverlap::Single(index),
                    ClusterOverlap::Single(_first) => return ClusterOverlap::Multiple,
                    ClusterOverlap::Multiple => return ClusterOverlap::Multiple,
                }
            }
        }
        hit
    }

    fn overlaps_other_cluster(&self, index: usize, written: &PixelRange) -> bool {
        self.clusters
            .iter()
            .enumerate()
            .any(|(other_index, other)| {
                other_index != index && ranges_overlap(written, &other.written)
            })
    }

    fn reusable_non_backdrop(&self, written: &PixelRange) -> Option<usize> {
        self.clusters
            .iter()
            .enumerate()
            .filter(|(_index, cluster)| !cluster.backdrop)
            .find_map(|(index, cluster)| {
                let expanded = union_range(&cluster.written, written);
                (!self.overlaps_other_cluster(index, &expanded)).then_some(index)
            })
    }

    fn push_merging(&mut self, item: Option<Item>, written: PixelRange, backdrop: bool) {
        if covers_no_pixels(&written) {
            return;
        }
        match self.classify_overlap(&written) {
            ClusterOverlap::None => {
                let entry = item.map(|item| (self.take_order(), item));
                let items = self.take_items(entry);
                self.clusters.push(Cluster {
                    written,
                    items,
                    backdrop,
                });
            }
            ClusterOverlap::Single(index) => {
                self.push_into_single_or_merge(index, item, written, backdrop);
            }
            ClusterOverlap::Multiple => {
                self.merge_into_clusters(item, written, backdrop);
            }
        }
    }

    fn push_into_single_or_merge(
        &mut self,
        index: usize,
        item: Option<Item>,
        written: PixelRange,
        backdrop: bool,
    ) {
        let expanded = union_range(&self.clusters[index].written, &written);
        if !self.overlaps_other_cluster(index, &expanded) {
            let entry = item.map(|item| (self.take_order(), item));
            let cluster = &mut self.clusters[index];
            cluster.written = expanded;
            cluster.backdrop = cluster.backdrop || backdrop;
            if let Some(entry) = entry {
                cluster.items.push(entry);
            }
            return;
        }
        self.merge_into_clusters(item, written, backdrop);
    }

    fn merge_into_clusters(&mut self, item: Option<Item>, written: PixelRange, backdrop: bool) {
        let mut merged_written = written;
        let entry = item.map(|item| (self.take_order(), item));
        let mut merged_items = self.take_items(entry);
        let mut merged_backdrop = backdrop;
        let mut insert_at = self.clusters.len();
        loop {
            let mut changed = false;
            let mut kept = Vec::with_capacity(self.clusters.len());
            let mut clusters = std::mem::take(&mut self.clusters);
            for mut cluster in clusters.drain(..) {
                if ranges_overlap(&cluster.written, &merged_written) {
                    insert_at = insert_at.min(kept.len());
                    merged_written = union_range(&merged_written, &cluster.written);
                    merged_items.append(&mut cluster.items);
                    self.recycle_items(cluster.items);
                    merged_backdrop = merged_backdrop || cluster.backdrop;
                    changed = true;
                } else {
                    kept.push(cluster);
                }
            }
            self.clusters = kept;
            if !changed {
                break;
            }
        }
        merged_items.sort_by_key(|(item_order, _item)| *item_order);
        self.clusters.insert(
            insert_at.min(self.clusters.len()),
            Cluster {
                written: merged_written,
                items: merged_items,
                backdrop: merged_backdrop,
            },
        );
    }
}

impl<Item> Cluster<Item> {
    fn into_draw_cluster(self) -> DrawCluster<Item> {
        DrawCluster {
            written: self.written,
            items: self.items.into_iter().map(|(_order, item)| item).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(x0: u32, y0: u32, x1: u32, y1: u32) -> PixelRange {
        PixelRange {
            columns: x0..x1,
            rows: y0..y1,
        }
    }

    #[test]
    fn try_drain_items_visits_in_order_and_recycles_item_buffers() -> Result<(), ()> {
        let mut clusters = DrawClusters::new();
        clusters.seed_backdrop(range(0, 0, 20, 20));
        clusters.seed_backdrop(range(40, 0, 60, 20));
        clusters.push_following(10_u32, range(2, 2, 10, 10));
        clusters.push_following(20_u32, range(42, 2, 50, 10));
        clusters.push_following(30_u32, range(5, 5, 15, 15));

        let mut seen = Vec::new();
        let mut drained_ptrs = Vec::new();
        clusters.try_drain_items(|items| -> Result<(), ()> {
            drained_ptrs.push(items.as_ptr());
            seen.push(
                items
                    .drain(..)
                    .map(|(_order, item)| item)
                    .collect::<Vec<_>>(),
            );
            Ok(())
        })?;
        assert_eq!(seen, vec![vec![10, 30], vec![20]]);
        assert!(clusters.clusters.is_empty());
        assert_eq!(clusters.next_order, 0);
        assert_eq!(clusters.spare_items.len(), 2);

        clusters.seed_backdrop(range(0, 0, 20, 20));
        clusters.seed_backdrop(range(40, 0, 60, 20));
        assert_eq!(clusters.spare_items.len(), 0);
        assert!(drained_ptrs.contains(&clusters.clusters[0].items.as_ptr()));
        assert!(drained_ptrs.contains(&clusters.clusters[1].items.as_ptr()));
        Ok(())
    }

    #[test]
    fn try_drain_items_recycles_remaining_clusters_and_resets_state_on_error() {
        let mut clusters = DrawClusters::new();
        clusters.seed_backdrop(range(0, 0, 20, 20));
        clusters.seed_backdrop(range(40, 0, 60, 20));
        clusters.seed_backdrop(range(80, 0, 100, 20));
        clusters.push_following(1_u32, range(2, 2, 10, 10));
        clusters.push_following(2_u32, range(42, 2, 50, 10));
        clusters.push_following(3_u32, range(82, 2, 90, 10));

        let mut visited = 0_usize;
        let outcome = clusters.try_drain_items(|items| {
            visited += 1;
            if visited == 1 {
                items.clear();
                Err(42_u32)
            } else {
                Ok(())
            }
        });
        assert_eq!(outcome, Err(42));
        assert_eq!(visited, 1);
        assert!(clusters.clusters.is_empty());
        assert_eq!(clusters.next_order, 0);
        assert_eq!(clusters.spare_items.len(), 3);
        assert!(clusters.spare_items.iter().all(Vec::is_empty));

        clusters.push_following(9_u32, range(2, 2, 10, 10));
        clusters.clear();
        assert!(clusters.clusters.is_empty());
        assert_eq!(clusters.next_order, 0);
        assert_eq!(clusters.spare_items.len(), 3);
    }
}
