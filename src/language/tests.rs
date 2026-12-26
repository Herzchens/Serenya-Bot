use super::*;

#[test]
fn placeholders_are_filled_and_braces_escaped() {
    let mut catalog = Catalog::english();
    catalog
        .messages
        .insert("t".into(), "{n} of {{x}} in {where}".into());
    let out = catalog.render("t", &[("n", "3".into()), ("where", "here".into())]);
    assert_eq!(out, "3 of {x} in here");
}

#[test]
fn a_missing_key_shows_its_name() {
    assert_eq!(Catalog::english().render("no.such.key", &[]), "no.such.key");
}

#[test]
fn a_translation_replaces_only_what_it_defines() {
    let mut catalog = Catalog::english();
    catalog.messages.insert("a".into(), "one {n}".into());
    catalog.messages.insert("b".into(), "two".into());
    let given = catalog.clone();
    let loaded = catalog
        .apply(&given, "vi.toml", "a = \"mot {n}\"\nextra = \"x\"\n")
        .unwrap();
    assert_eq!(loaded.replaced, 1);
    assert_eq!(loaded.unknown, ["extra"]);
    assert_eq!(catalog.render("a", &[("n", "1".into())]), "mot 1");
    assert_eq!(catalog.render("b", &[]), "two");
}

#[test]
fn a_translation_cannot_invent_placeholders_or_break_braces() {
    let mut catalog = Catalog::english();
    catalog.messages.insert("a".into(), "one {n}".into());
    let given = catalog.clone();
    for bad in [
        "a = \"{other}\"",
        "a = \"{\"",
        "a = \"}\"",
        "a = 3",
        "a = [",
    ] {
        assert!(catalog.apply(&given, "x.toml", bad).is_err(), "{bad}");
    }
}

#[test]
fn nested_tables_become_dotted_keys() {
    let parsed = parse("[queue]\ncleared = \"ok\"\n[queue.deep]\nx = \"y\"\n").unwrap();
    assert_eq!(
        parsed,
        [
            ("queue.cleared".into(), "ok".into()),
            ("queue.deep.x".into(), "y".into())
        ]
    );
}

/// What TOML allows for a message reads the same however it is written, and
/// what it does not allow names the line.
#[test]
fn every_way_to_write_a_message_is_read() {
    let parsed = parse(concat!(
        "# note\r\n",
        "a.b = 'lit \\n' # after\r\n",
        "\"quoted.key\" = \"t\\u00e9\\t\\\"x\\\"\"\n",
        "m = \"\"\"\nfirst\nsecond \\\n   joined\"\"\"\n",
        "[ t . 'u' ]\n",
        "v = \"\"\n",
    ))
    .unwrap();
    let expected = [
        ("a.b", "lit \\n"),
        ("quoted.key", "t\u{e9}\t\"x\""),
        ("m", "first\nsecond joined"),
        ("t.u.v", ""),
    ];
    let parsed: Vec<_> = parsed
        .iter()
        .map(|(key, text)| (key.as_str(), text.as_str()))
        .collect();
    assert_eq!(parsed, expected);

    for bad in [
        "x = \"1\"\nx = \"2\"",
        "x = \"1\"\nx.y = \"2\"",
        "x.y = \"1\"\nx = \"2\"",
        "x = \"1\"\n[x]\ny = \"2\"",
        "[x]\n[x]",
        "x = \"1",
        "x \"1\"",
        "x = \"\\q\"",
        "x = [\"1\"]",
        "x = { y = \"1\" }",
        "[[x]]\ny = \"1\"",
        "x = true",
        "x = \"1\" y = \"2\"",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    let why = parse("a = \"1\"\nb = \"\\q\"").unwrap_err();
    assert!(why.contains("line 2"), "{why}");
}

#[test]
fn the_folder_is_optional_for_what_is_built_in_and_required_for_another_language() {
    let dir = std::env::temp_dir().join("serenya-language-test-missing");
    assert!(Catalog::load(&dir, "en").is_ok());
    let (vietnamese, _) = Catalog::load(&dir, "vi").unwrap();
    assert_eq!(vietnamese.render("no", &[]), "không");
    assert!(Catalog::load(&dir, "de").is_err());
}

fn sources(dir: &std::path::Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs")
            && !path.ends_with("language/tests.rs")
        {
            out.push(std::fs::read_to_string(&path).unwrap());
        }
    }
}

/// Every key the code asks for is in the English file, and the other way round.
#[test]
fn the_english_file_and_the_code_agree_on_the_keys() {
    let mut files = Vec::new();
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let code = files.join("\n");
    let mut used = BTreeSet::new();
    for (at, _) in code.match_indices("tr!(") {
        // Not `include_str!(` and the like.
        if code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let part = code[at + 4..].trim_start();
        if let Some(rest) = part.strip_prefix('"')
            && let Some(end) = rest.find('"')
        {
            used.insert(rest[..end].to_owned());
        }
    }
    let catalog = Catalog::english();
    let missing: Vec<_> = used.iter().filter(|k| !catalog.contains(k)).collect();
    assert!(
        missing.is_empty(),
        "used but not in language/en.toml: {missing:?}"
    );
    let unused: Vec<_> = catalog
        .messages
        .keys()
        .filter(|k| {
            !k.starts_with("count.")
                && ![
                    "event.",
                    "button.",
                    "advanced.",
                    "command.",
                    "group.",
                    "permission.",
                ]
                .iter()
                .any(|p| k.starts_with(p))
                && !used.contains(*k)
        })
        .collect();
    assert!(
        unused.is_empty(),
        "in language/en.toml but not used: {unused:?}"
    );
}

#[test]
fn the_vietnamese_file_says_everything() {
    let english = Catalog::english();
    let written: BTreeSet<_> = parse(VIETNAMESE)
        .unwrap()
        .into_iter()
        .map(|m| m.0)
        .collect();
    let missing: Vec<_> = english
        .messages
        .keys()
        .filter(|k| !written.contains(*k))
        .collect();
    assert!(missing.is_empty(), "not in language/vi.toml: {missing:?}");
}

/// Every catalog shipped in `language/` applies cleanly: no stray key, no
/// placeholder the English message does not have.
#[test]
fn the_shipped_catalogs_are_valid() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("language");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "toml") {
            let mut catalog = Catalog::english();
            let loaded = catalog
                .apply(
                    &Catalog::english(),
                    &path.display().to_string(),
                    &std::fs::read_to_string(&path).unwrap(),
                )
                .unwrap();
            assert!(
                loaded.unknown.is_empty(),
                "{}: {:?}",
                path.display(),
                loaded.unknown
            );
        }
    }
}

#[test]
fn a_catalog_file_in_the_folder_changes_the_messages() {
    let dir = std::env::temp_dir().join(format!("serenya-language-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("xx.toml"), "queue.shuffled = \"Mixed.\"\n").unwrap();
    let (catalog, loaded) = Catalog::load(&dir, "xx").unwrap();
    assert_eq!(loaded.last().unwrap().replaced, 1);
    assert_eq!(catalog.render("queue.shuffled", &[]), "Mixed.");
    assert_eq!(catalog.render("queue.empty", &[]), "The queue is empty.");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_chosen_language_that_is_gone_is_the_common_one() {
    let shown = |code| named(code).render("settings.automatic", &[]);
    assert_eq!(shown("no-such-language"), crate::tr!("settings.automatic"));
    assert_ne!(shown("vi"), shown("en"));
    let inside = spoken_in(Some(named("vi")), || crate::tr!("settings.automatic"));
    assert_eq!(inside, shown("vi"));
}

/// The messages in the folder may be those of an older version, whose text
/// had fewer values in it than the bot gives now.
#[test]
fn reworded_english_does_not_cost_a_translation() {
    let dir = std::env::temp_dir().join(format!("serenya-language-old-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("en.toml"),
        "benchmark.probe_failed = \"failed after {ms} ms\"\n",
    )
    .unwrap();
    let vietnamese = Catalog::load(&dir, "vi").map(|(catalog, _)| catalog);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(vietnamese.unwrap().render("no", &[]), "không");
}

#[test]
fn a_mistake_in_the_folder_leaves_a_built_in_language_as_it_is() {
    let dir = std::env::temp_dir().join(format!("serenya-language-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("vi.toml"), "no = \"{what}\"\n").unwrap();
    std::fs::write(dir.join("xx.toml"), "no = \"{what}\"\n").unwrap();
    let common = Arc::new(Catalog::english());
    let shown = |code| chosen(&dir, code, &common).render("no", &[]);
    let (vietnamese, other) = (shown("vi"), shown("xx"));
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(vietnamese, "không");
    assert_eq!(other, common.render("no", &[]));
}
