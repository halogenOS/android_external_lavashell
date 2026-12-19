// SPDX-License-Identifier: GPL-3.0-only
// https://pkg.go.dev/text/scanner

#[cfg(test)]
mod tests;

const LINE_OPEN: &str = "//";
const BLOCK_OPEN: &str = "/*";
const BLOCK_CLOSE: &str = "*/";
const QUOTE: char = '"';
const BACKQUOTE: char = '`';
const ESCAPE: char = '\\';

pub struct BlueprintComment<'text> {
    pub row: usize,
    pub text: &'text str,
}

pub fn blueprint_comments(text: &str) -> Vec<BlueprintComment<'_>> {
    let mut comments = Vec::new();
    let mut at = 0;
    while let Some(rest) = text.get(at..).filter(|rest| !rest.is_empty()) {
        let length = if rest.starts_with(LINE_OPEN) {
            rest.find('\n').unwrap_or(rest.len())
        } else if let Some(block) = rest.strip_prefix(BLOCK_OPEN) {
            block
                .find(BLOCK_CLOSE)
                .map_or(rest.len(), |end| BLOCK_OPEN.len() + end + BLOCK_CLOSE.len())
        } else {
            at += token_length(rest);
            continue;
        };
        comments.push(BlueprintComment {
            row: text[..at].matches('\n').count(),
            text: &rest[..length],
        });
        at += length;
    }
    comments
}

fn token_length(rest: &str) -> usize {
    if let Some(string) = rest.strip_prefix(QUOTE) {
        QUOTE.len_utf8() + quoted_length(string)
    } else if let Some(raw) = rest.strip_prefix(BACKQUOTE) {
        raw.find(BACKQUOTE)
            .map_or(rest.len(), |end| 2 * BACKQUOTE.len_utf8() + end)
    } else {
        rest.chars().next().map_or(1, char::len_utf8)
    }
}

fn quoted_length(string: &str) -> usize {
    let mut escaped = false;
    for (index, character) in string.char_indices() {
        match character {
            '\n' => return index,
            QUOTE if !escaped => return index + QUOTE.len_utf8(),
            ESCAPE if !escaped => escaped = true,
            _ => escaped = false,
        }
    }
    string.len()
}
