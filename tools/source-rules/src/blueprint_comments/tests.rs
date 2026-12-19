// SPDX-License-Identifier: GPL-3.0-only
use super::blueprint_comments;

fn found(text: &str) -> Vec<(usize, &str)> {
    blueprint_comments(text)
        .into_iter()
        .map(|comment| (comment.row, comment.text))
        .collect()
}

#[test]
fn line_comments_report_their_zero_based_row_and_text() {
    let text = concat!(
        "// SPDX-License-Identifier: GPL-3.0-only\n",
        "rust_library {\n",
        "    name: \"demo\", // trailing\n",
        "}\n",
    );
    assert_eq!(
        found(text),
        [
            (0, "// SPDX-License-Identifier: GPL-3.0-only"),
            (2, "// trailing"),
        ]
    );
}

#[test]
fn block_comments_span_lines_and_keep_subsequent_rows_accurate() {
    let text = concat!(
        "/* first\n",
        "   second */\n",
        "rust_binary {\n",
        "    /* inline */ name: \"app\",\n",
        "}\n",
    );
    assert_eq!(
        found(text),
        [(0, "/* first\n   second */"), (3, "/* inline */")]
    );
}

#[test]
fn block_comments_do_not_nest() {
    let text = "/* outer /* inner */ name: \"x\", // after\n";
    assert_eq!(found(text), [(0, "/* outer /* inner */"), (0, "// after")]);
}

#[test]
fn double_quoted_strings_ignore_comment_markers_across_escaped_quotes() {
    let text = concat!(
        "a: \"foo\\\"//bar\",\n",
        "b: \"/* inside */\",\n",
        "c: \"slash\\\\\" // outside\n",
    );
    assert_eq!(found(text), [(2, "// outside")]);
}

#[test]
fn raw_backtick_strings_ignore_comment_markers_and_backslashes() {
    let text = concat!(
        "a: `//not a comment`,\n",
        "b: `first\n",
        "/* also not a comment */\n",
        "\\` // after\n",
    );
    assert_eq!(found(text), [(3, "// after")]);
}

#[test]
fn unterminated_block_comments_run_to_the_end_of_the_file() {
    let text = "rust_library {\n/* never closed\n// inside\n";
    assert_eq!(found(text), [(1, "/* never closed\n// inside\n")]);
}
