// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::str::FromStr;

const GENERATOR: &str = env!("CARGO_BIN_EXE_lavashell-keyboard-layout-generator");

const VALUES: &str = r#"<resources>
    <string-array name="predefined_layouts"><item>qwerty</item></string-array>
    <string-array name="predefined_layout_display_names"><item>QWERTY</item></string-array>
    <string-array name="subtype_locale_displayed_in_root_locale"><item>hi_ZZ</item></string-array>
    <string name="subtype_in_root_locale_hi_ZZ">Hinglish</string>
    <string-array name="locale_and_extra_value_to_keyboard_layout_set_map">
        <item>de:AsciiCapable</item><item>qwertz</item>
    </string-array>
</resources>"#;

const METHOD: &str = r#"<input-method xmlns:ime="urn:ime">
    <subtype ime:imeSubtypeLocale="de" ime:imeSubtypeExtraValue="KeyboardLayoutSet=test" />
</input-method>"#;

const LAYOUT_SET: &str = r#"<KeyboardLayoutSet xmlns:latin="urn:latin">
    <Element latin:elementName="alphabet" latin:elementKeyboard="@xml/kbd_test" />
    <Element latin:elementName="alphabetAutomaticShifted" latin:elementKeyboard="@xml/kbd_test" />
    <Element latin:elementName="alphabetManualShifted" latin:elementKeyboard="@xml/kbd_test" />
    <Element latin:elementName="alphabetShiftLocked" latin:elementKeyboard="@xml/kbd_test" />
    <Element latin:elementName="symbols" latin:elementKeyboard="@xml/kbd_test" />
    <Element latin:elementName="symbolsShifted" latin:elementKeyboard="@xml/kbd_test" />
</KeyboardLayoutSet>"#;

const KEYBOARD: &str = r#"<Keyboard xmlns:latin="urn:latin">
    <Row latin:keyWidth="10%p">
        <Key latin:keySpec="a" />
        <Key latin:keySpec="!icon/zwnj_key|&#x200C;" />
        <Key latin:keySpec="!icon/space_key|!code/key_space" latin:keyWidth="50%p" />
    </Row>
</Keyboard>"#;

const TEXTS: &str = r#"<resources><string name="keyspec_currency">$</string></resources>"#;

const NAME_ALIASES: &str = "# fixture\n200C;ZWNJ;abbreviation\n200D;ZERO WIDTH JOINER;alternate\n";

const PREPARSED_UCD: &str = concat!(
    "# fixture\n",
    "ucd;17.0.0\n",
    "cp;200C;Name_Alias=abbreviation=ZWNJ\n",
    "cp;200D;Name_Alias=alternate=ZERO WIDTH JOINER\n",
);

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("the test cannot prepare or read its files")]
    Files(#[from] std::io::Error),
    #[error("the generated file is no Rust token stream")]
    Lex(#[from] proc_macro2::LexError),
}

fn run(arguments: &[&OsStr]) -> Result<Output, Failure> {
    Ok(Command::new(GENERATOR).args(arguments).output()?)
}

fn entries(directory: &Path) -> Result<BTreeSet<OsString>, Failure> {
    Ok(fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?)
}

fn write(path: &Path, contents: &str) -> Result<(), Failure> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(fs::write(path, contents)?)
}

fn latinime_directory(directory: &Path) -> Result<PathBuf, Failure> {
    let root = directory.join("latinime");
    write(&root.join("java/res/values/donottranslate.xml"), VALUES)?;
    write(&root.join("java/res/xml/method.xml"), METHOD)?;
    write(
        &root.join("java/res/xml/keyboard_layout_set_test.xml"),
        LAYOUT_SET,
    )?;
    write(&root.join("java/res/xml/kbd_test.xml"), KEYBOARD)?;
    write(
        &root.join("tools/make-keyboard-text/res/values/donottranslate-more-keys.xml"),
        TEXTS,
    )?;
    Ok(root)
}

fn generated_code(source: &str) -> Result<Vec<TokenTree>, Failure> {
    Ok(TokenStream::from_str(source)?.into_iter().collect())
}

fn defines_layout(tokens: &[TokenTree], constant: &str) -> bool {
    tokens.windows(3).any(|window| match window {
        [
            TokenTree::Ident(keyword),
            TokenTree::Ident(target),
            TokenTree::Group(body),
        ] if keyword == "impl"
            && target == "ShippedLayouts"
            && body.delimiter() == Delimiter::Brace =>
        {
            let members: Vec<TokenTree> = body.stream().into_iter().collect();
            members.windows(3).any(|member| {
                matches!(
                    member,
                    [
                        TokenTree::Ident(visibility),
                        TokenTree::Ident(item),
                        TokenTree::Ident(name),
                    ] if visibility == "pub" && item == "const" && name == constant
                )
            })
        }
        _ => false,
    })
}

#[test]
fn the_command_fails_with_usage_when_arguments_are_missing_or_invalid() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let latinime = directory.path().join("latinime");
    let aliases = directory.path().join("NameAliases.txt");
    let output = directory.path().join("shipped.rs");
    let extra = OsStr::new("extra");
    let unknown = OsStr::new("--unknown");
    for arguments in [
        vec![],
        vec![latinime.as_os_str()],
        vec![latinime.as_os_str(), aliases.as_os_str()],
        vec![
            unknown,
            latinime.as_os_str(),
            aliases.as_os_str(),
            output.as_os_str(),
        ],
        vec![
            latinime.as_os_str(),
            aliases.as_os_str(),
            output.as_os_str(),
            extra,
        ],
    ] {
        let run = run(&arguments)?;
        assert_eq!(run.status.code(), Some(1), "{arguments:?}");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(stderr.contains("LATINIME_DIRECTORY"), "{stderr}");
        assert!(stderr.contains("--ppucd"), "{stderr}");
    }
    Ok(())
}

#[test]
fn the_command_writes_shipped_layouts_from_name_aliases_and_leaves_no_staging_file()
-> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let latinime = latinime_directory(directory.path())?;
    let aliases = directory.path().join("NameAliases.txt");
    fs::write(&aliases, NAME_ALIASES)?;
    let output = directory.path().join("shipped.rs");
    let run = run(&[
        latinime.as_os_str(),
        aliases.as_os_str(),
        output.as_os_str(),
    ])?;
    assert!(run.status.success(), "{run:?}");
    let source = fs::read_to_string(&output)?;
    let code = generated_code(&source)?;
    assert!(defines_layout(&code, "ALL"));
    assert!(defines_layout(&code, "DE_TEST"));
    assert!(source.contains("ZWNJ"));
    assert_eq!(
        entries(directory.path())?,
        BTreeSet::from([
            "NameAliases.txt".into(),
            "latinime".into(),
            "shipped.rs".into(),
        ])
    );
    Ok(())
}

#[test]
fn the_command_with_ppucd_writes_identical_output_and_replaces_an_existing_file()
-> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let latinime = latinime_directory(directory.path())?;
    let aliases = directory.path().join("NameAliases.txt");
    let ppucd = directory.path().join("ppucd.txt");
    fs::write(&aliases, NAME_ALIASES)?;
    fs::write(&ppucd, PREPARSED_UCD)?;
    let from_aliases = directory.path().join("from_aliases.rs");
    let from_ppucd = directory.path().join("from_ppucd.rs");
    fs::write(&from_ppucd, "stale")?;

    let default_run = run(&[
        latinime.as_os_str(),
        aliases.as_os_str(),
        from_aliases.as_os_str(),
    ])?;
    assert!(default_run.status.success(), "{default_run:?}");

    let ppucd_run = run(&[
        OsStr::new("--ppucd"),
        latinime.as_os_str(),
        ppucd.as_os_str(),
        from_ppucd.as_os_str(),
    ])?;
    assert!(ppucd_run.status.success(), "{ppucd_run:?}");

    let expected = fs::read_to_string(&from_aliases)?;
    let actual = fs::read_to_string(&from_ppucd)?;
    assert_eq!(actual, expected);
    assert!(defines_layout(&generated_code(&actual)?, "DE_TEST"));
    assert_eq!(
        entries(directory.path())?,
        BTreeSet::from([
            "NameAliases.txt".into(),
            "from_aliases.rs".into(),
            "from_ppucd.rs".into(),
            "latinime".into(),
            "ppucd.txt".into(),
        ])
    );
    Ok(())
}
