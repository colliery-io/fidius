// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//! Code in the docs that comes from an example is the same as in the example,
//! which the build compiles (FIDIUS-T-0226).

const HOST_HOW_TO: &str = include_str!("../../docs/src/content/docs/how-to/host-application.md");
const LOAD_A_LIBRARY: &str = include_str!("../examples/10_load_a_library.rs");

/// The lines between `// docs: begin` and `// docs: end`, without the indent of
/// the function that holds them.
fn snippet(source: &str) -> String {
    let (_, rest) = source
        .split_once("// docs: begin\n")
        .expect("a begin marker");
    let (body, _) = rest.split_once("    // docs: end").expect("an end marker");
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
