// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn format_table_indices_match_atlas_format_all() {
    for (index, format) in AtlasFormat::ALL.into_iter().enumerate() {
        assert_eq!(format.index(), index);
    }
    let mut table = FormatTable::<usize>::default();
    for (index, format) in AtlasFormat::ALL.into_iter().enumerate() {
        *table.get_mut(format) = index + 1;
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
    table.clear();
    assert!(table.iter().all(|(_, &value)| value == 0));
}
