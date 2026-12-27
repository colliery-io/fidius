// Copyright 2026 Colliery, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The code of the tutorials builds and runs as it is written in the docs
//! (FIDIUS-T-0238). The tutorials are a chain: "Optional Methods" changes the
//! workspace of "Your First Plugin".

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const FIRST_PLUGIN: &str =
    include_str!("../../../docs/src/content/docs/tutorials/your-first-plugin.md");
const WHITE_LABEL: &str =
    include_str!("../../../docs/src/content/docs/how-to/white-label-interface.md");
const OPTIONAL_METHODS: &str =
    include_str!("../../../docs/src/content/docs/tutorials/optional-methods.md");

/// The first code block after `heading`.
fn block_after<'a>(page: &'a str, heading: &str) -> &'a str {
    let (_, rest) = page
        .split_once(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("no heading `{heading}`"));
    let (_, rest) = rest.split_once("\n```").expect("a code block");
    let (_, code) = rest.split_once('\n').unwrap();
    code.split_once("```").expect("the end of the code block").0
}

/// The crates of this checkout take the place of crates.io.
fn patch() -> String {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let crates = crates.canonicalize().unwrap();
    let mut patch = "\n[patch.crates-io]\n".to_string();
    for name in [
        "fidius",
        "fidius-core",
        "fidius-guest",
        "fidius-host",
        "fidius-macro",
    ] {
        let path = crates.join(name);
        patch.push_str(&format!("{name} = {{ path = {path:?} }}\n"));
    }
    patch
}

struct Workspace {
    tmp: tempfile::TempDir,
}

impl Workspace {
    fn write(&self, path: &str, content: &str) {
        let path = self.tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// Write a manifest of a page. The version of fidius in it becomes the
    /// version of this checkout, so that this test does not fail in the middle
    /// of a version bump. `.github/scripts/check_docs_versions.py` checks the
    /// versions of the pages.
    fn write_manifest(&self, path: &str, content: &str) {
        let content: String = content
            .lines()
            .map(|line| match line.split_once(" = \"") {
                Some((name, _)) if name.starts_with("fidius") => {
                    format!("{name} = \"{}\"\n", env!("CARGO_PKG_VERSION"))
                }
                _ => format!("{line}\n"),
            })
            .collect();
        self.write(path, &content);
    }

    fn target(&self) -> PathBuf {
        self.tmp.path().join("target")
    }

    fn cargo(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO"))
            .args(args)
            .current_dir(self.tmp.path())
            .env("CARGO_TARGET_DIR", self.target())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cargo {args:?} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn run_host(&self, plugins: &Path) -> String {
        let plugins = plugins.to_str().unwrap();
        self.cargo(&["run", "-q", "--bin", "calculator-host", "--", plugins])
    }
}

#[test]
fn the_calculator_tutorials_build_and_run() {
    let ws = Workspace {
        tmp: tempfile::TempDir::new().unwrap(),
    };

    // Your First Plugin.
    let (_, rest) = FIRST_PLUGIN
        .split_once("# Cargo.toml\n[workspace]")
        .expect("the manifest of the workspace");
    let mut root = format!("[workspace]{}", rest.split_once("```").unwrap().0);
    root.push_str(&patch());
    ws.write("Cargo.toml", &root);
    for name in ["interface", "plugin", "host"] {
        let manifest = format!("calculator-{name}/Cargo.toml");
        ws.write_manifest(
            &manifest,
            block_after(FIRST_PLUGIN, &format!("### {manifest}")),
        );
        let file = if name == "host" { "main" } else { "lib" };
        let source = format!("calculator-{name}/src/{file}.rs");
        ws.write(&source, block_after(FIRST_PLUGIN, &format!("### {source}")));
    }
    ws.cargo(&["build"]);
    let built = ws.target().join("debug");
    let out = ws.run_host(&built);
    assert!(out.contains("Loaded plugin: BasicCalculator"), "{out}");
    assert!(out.contains("add(3, 7) = 10"), "{out}");

    // Optional Methods. Keep the old library, then change the three crates.
    let library = format!(
        "{}calculator_plugin{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let old = ws.tmp.path().join("old");
    fs::create_dir(&old).unwrap();
    fs::copy(built.join(&library), old.join(&library)).unwrap();
    for (heading, path) in [
        (
            "## Step 1: Add the optional method to the interface",
            "calculator-interface/src/lib.rs",
        ),
        (
            "## Step 2: Implement the optional method in the plugin",
            "calculator-plugin/src/lib.rs",
        ),
        (
            "## Step 3: Call the optional method from the host",
            "calculator-host/src/main.rs",
        ),
    ] {
        ws.write(path, block_after(OPTIONAL_METHODS, heading));
    }
    ws.cargo(&["build"]);
    let out = ws.run_host(&built);
    assert!(out.contains("multiply(4, 5) = 20"), "{out}");
    let out = ws.run_host(&old);
    assert!(out.contains("add(3, 7) = 10"), "{out}");
    assert!(
        out.contains("multiply is not supported by this plugin"),
        "{out}"
    );

    // A new plugin without the method.
    let heading = "## Step 6: Leave the method out of a new plugin";
    ws.write(
        "calculator-plugin/src/lib.rs",
        block_after(OPTIONAL_METHODS, heading),
    );
    ws.cargo(&["build"]);
    let out = ws.run_host(&built);
    assert!(out.contains("add(3, 7) = 10"), "{out}");
    assert!(
        out.contains("multiply is not supported by this plugin"),
        "{out}"
    );
}

#[test]
fn the_white_label_how_to_builds() {
    let ws = Workspace {
        tmp: tempfile::TempDir::new().unwrap(),
    };
    let members = "[workspace]\nresolver = \"2\"\nmembers = [\"cloacina-plugin\", \"plugin\"]\n";
    ws.write("Cargo.toml", &format!("{members}{}", patch()));
    // The interface crate as `fidius init-interface` writes it.
    ws.write(
        "cloacina-plugin/Cargo.toml",
        &format!(
            "[package]\nname = \"cloacina-plugin\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n\
             [features]\nhost = [\"fidius/host\"]\n\n[dependencies]\nfidius = \"{}\"\n",
            env!("CARGO_PKG_VERSION")
        ),
    );
    let interface = block_after(WHITE_LABEL, "Edit `cloacina-plugin/src/lib.rs`:");
    ws.write("cloacina-plugin/src/lib.rs", interface);
    let manifest = block_after(WHITE_LABEL, "A plugin author's `Cargo.toml`:");
    ws.write(
        "plugin/Cargo.toml",
        &manifest.replace(
            "cloacina-plugin = \"1.0\"",
            "cloacina-plugin = { path = \"../cloacina-plugin\" }",
        ),
    );
    let plugin = block_after(WHITE_LABEL, "Their `src/lib.rs`:");
    ws.write("plugin/src/lib.rs", plugin);
    ws.cargo(&["build"]);
}
