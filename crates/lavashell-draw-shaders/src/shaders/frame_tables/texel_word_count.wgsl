// SPDX-License-Identifier: GPL-3.0-only
fn frame_word_count() -> u32 {
    let dimensions = textureDimensions(frame_words);
    return dimensions.x * dimensions.y;
}
