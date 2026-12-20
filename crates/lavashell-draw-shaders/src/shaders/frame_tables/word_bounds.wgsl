// SPDX-License-Identifier: GPL-3.0-only
fn remaining_frame_words(start: u32) -> u32 {
    let total = frame_word_count();
    return total - min(start, total);
}
