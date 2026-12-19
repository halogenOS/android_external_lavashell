// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn overlapping_holds_stay_active_until_every_hold_is_released() {
    let first = UniqueId::new();
    let second = UniqueId::new();
    let third = UniqueId::new();
    let mut holds = HeldBuffers::new();

    holds.hold(&[first.clone(), second.clone()]);
    assert!(holds.contains(&first));
    assert!(holds.contains(&second));
    assert!(!holds.contains(&third));

    holds.hold(std::slice::from_ref(&first));
    holds.release(&[first.clone(), second.clone(), third.clone()]);
    assert!(holds.contains(&first));
    assert!(!holds.contains(&second));
    assert!(!holds.contains(&third));

    holds.release(std::slice::from_ref(&first));
    assert!(!holds.contains(&first));

    holds.hold(&[first.clone(), second.clone()]);
    holds.clear();
    assert!(!holds.contains(&first));
    assert!(!holds.contains(&second));
}
