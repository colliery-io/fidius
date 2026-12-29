// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//! Code in the docs that comes from an example is the same as in the example,
//! which the build compiles (FIDIUS-T-0226).

const HOST_HOW_TO: &str = include_str!("../../docs/src/content/docs/how-to/host-application.md");
const LOAD_A_LIBRARY: &str = include_str!("../examples/10_load_a_library.rs");

/// The lines between `// docs: begin` and `// docs: end`, without the indent of
/// the function that holds them.
fn snippet(source: &str) -> String {
    between(source, "// docs: begin\n", "    // docs: end")
}

/// The lines between `// docs: begin <part>` and `// docs: end <part>`.
fn named_snippet(source: &str, part: &str) -> String {
    let (begin, end) = (
        format!("// docs: begin {part}\n"),
        format!("    // docs: end {part}\n"),
    );
    between(source, &begin, &end)
}

fn between(source: &str, begin: &str, end: &str) -> String {
    let (_, rest) = source.split_once(begin).expect("a begin marker");
    let (body, _) = rest.split_once(end).expect("an end marker");
    body.lines()
        .map(|line| line.strip_prefix("    ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_host_how_to_has_the_code_of_the_example() {
    let snippet = snippet(LOAD_A_LIBRARY);
    assert!(snippet.contains("host.load("));
    assert!(
        HOST_HOW_TO.contains(&format!("```rust\n{snippet}\n```")),
        "how-to/host-application.md must have this code block:\n{snippet}"
    );
}

const CATALOG_HOW_TO: &str = include_str!("../../docs/src/content/docs/how-to/plugin-catalog.md");
const CATALOG: &str = include_str!("../examples/11_catalog.rs");

#[test]
fn the_catalog_how_to_has_the_code_of_the_example() {
    for part in ["open", "publish", "build", "load", "versions", "manager"] {
        let snippet = named_snippet(CATALOG, part);
        assert!(
            CATALOG_HOW_TO.contains(&format!("```rust\n{snippet}\n```")),
            "how-to/plugin-catalog.md must have this code block:\n{snippet}"
        );
    }
}
