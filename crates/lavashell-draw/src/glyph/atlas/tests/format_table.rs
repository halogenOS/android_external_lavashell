// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn format_table_maps_every_atlas_format() {
    let mut table = FormatTable::<usize>::default();
    for (index, format) in AtlasFormat::ALL.into_iter().enumerate() {
        assert_eq!(*table.get(format), 0);
        *table.get_mut(format) = index + 1;
        assert_eq!(*table.get(format), index + 1);
    }
    let pairs: Vec<_> = table
        .iter()
        .map(|(format, &value)| (format, value))
        .collect();
    let expected: Vec<_> = AtlasFormat::ALL
        .into_iter()
        .enumerate()
        .map(|(index, format)| (format, index + 1))
        .collect();
    assert_eq!(pairs, expected);

    let mut visited = Vec::new();
    for (format, value) in table.iter_mut() {
        visited.push(format);
        *value *= 10;
    }
    assert_eq!(visited, AtlasFormat::ALL);
    for (index, format) in AtlasFormat::ALL.into_iter().enumerate() {
        assert_eq!(*table.get(format), (index + 1) * 10);
    }

    table.clear();
    assert!(table.iter().all(|(_, &value)| value == 0));
}
