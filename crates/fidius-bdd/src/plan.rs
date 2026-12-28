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

//! Reads the feature files before the run, to know what must run. Cucumber says
//! nothing about some of the scenarios that it leaves out.

use std::path::{Path, PathBuf};

use cucumber::gherkin::{Feature, GherkinEnv, Rule, Scenario};

use crate::{Runtime, Tags};

/// Each scenario that must run.
#[derive(Clone, Debug)]
pub struct Plan(Vec<(String, Tags)>);

impl Plan {
    /// Read each `.feature` file in the folder. The error lists what is wrong.
    pub fn read(folder: &Path) -> Result<Self, String> {
        let mut plan = Vec::new();
        let mut faults = Vec::new();
        for file in feature_files(folder).map_err(|e| format!("{}: {e}", folder.display()))? {
            match Feature::parse_path(&file, GherkinEnv::default()) {
                Ok(feature) => add_feature(&feature, &mut plan, &mut faults),
                Err(e) => faults.push(format!("{}: {e}", file.display())),
            }
        }
        if faults.is_empty() {
            Ok(Self(plan))
        } else {
            Err(faults.join("\n"))
        }
    }

    /// How many scenarios must run on the runtime.
    pub fn count(&self, runtime: Runtime, wanted: impl Fn(&str) -> bool) -> usize {
        let runs = |(name, tags): &&(String, Tags)| wanted(name) && tags.runs_on(runtime);
        self.0.iter().filter(runs).count()
    }
}

/// The tags of the scenario, with those of the feature and the rule around it.
pub fn tags(feature: &Feature, rule: Option<&Rule>, scenario: &Scenario) -> Result<Tags, String> {
    let rule = rule.into_iter().flat_map(|r| &r.tags);
    let all = feature.tags.iter().chain(rule).chain(&scenario.tags);
    Tags::parse(all.map(String::as_str)).map_err(|wrong| format!("{}: {wrong}", scenario.name))
}

fn feature_files(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            files.extend(feature_files(&path)?);
        } else if path.extension().is_some_and(|e| e == "feature") {
            files.push(path);
        }
    }
    Ok(files)
}

fn add_feature(feature: &Feature, plan: &mut Vec<(String, Tags)>, faults: &mut Vec<String>) {
    let rules = feature
        .rules
        .iter()
        .flat_map(|rule| rule.scenarios.iter().map(move |s| (Some(rule), s)));
    let scenarios: Vec<_> = feature
        .scenarios
        .iter()
        .map(|s| (None, s))
        .chain(rules)
        .collect();
    if scenarios.is_empty() {
        faults.push(format!("{}: no scenario", feature.name));
    }
    let backgrounds = feature
        .background
        .iter()
        .chain(feature.rules.iter().filter_map(|r| r.background.as_ref()));
    if backgrounds.into_iter().any(|b| b.description.is_some()) {
        faults.push(format!("{}: the background has free text", feature.name));
    }

    for (rule, scenario) in scenarios {
        let mut fault = |what: &str| faults.push(format!("{}: {what}", scenario.name));
        if scenario.steps.is_empty() {
            fault("no step");
        }
        if scenario.description.is_some() {
            fault("free text. Is it a step with a typing error?");
        }
        // One run for each row after the title row.
        let mut runs = usize::from(scenario.examples.is_empty());
        for examples in &scenario.examples {
            let rows = examples.table.as_ref().map_or(0, |t| t.rows.len());
            if rows < 2 {
                fault("examples with no row");
            }
            if !examples.tags.is_empty() {
                fault("a tag on examples. Put it on the scenario");
            }
            runs += rows.saturating_sub(1);
        }
        match tags(feature, rule, scenario) {
            Ok(tags) => plan.extend(std::iter::repeat_n((scenario.name.clone(), tags), runs)),
            Err(wrong) => faults.push(wrong),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(scenarios: &str) -> Result<Plan, String> {
        let folder = tempfile::tempdir().unwrap();
        let text = format!("Feature: a feature\n  Free text is good here.\n\n{scenarios}");
        std::fs::write(folder.path().join("a.feature"), text).unwrap();
        Plan::read(folder.path())
    }

    #[test]
    fn it_counts_the_scenarios_of_each_runtime() {
        let plan = read(
            "  Scenario: one\n    Given a\n\n  @wasm\n  Scenario Outline: two <n>\n    Given <n>\n\n    \
             Examples:\n      | n |\n      | 1 |\n      | 2 |\n",
        )
        .unwrap();
        assert_eq!(plan.count(Runtime::Native, |_| true), 1);
        assert_eq!(plan.count(Runtime::Wasm, |_| true), 3);
        assert_eq!(plan.count(Runtime::Wasm, |name| name.contains("two")), 2);
    }

    #[test]
    fn it_refuses_what_would_check_nothing() {
        for (scenario, fault) in [
            ("  Scenario: x\n", "no step"),
            ("  Scenario: x\n    Wehn a\n    Then b\n", "free text"),
            (
                "  Scenario Outline: x\n    Given <n>\n\n    Examples:\n      | n |\n",
                "no row",
            ),
            ("  @wsam\n  Scenario: x\n    Given a\n", "no such tag"),
            ("  @gap\n  Scenario: x\n    Given a\n", "name the task"),
            ("", "no scenario"),
            ("  Scenario: x\n    Given a\n    Wehn b\n", ""),
        ] {
            let error = read(scenario).expect_err(scenario);
            assert!(error.contains(fault), "{scenario}: {error}");
        }
    }

    #[test]
    fn a_folder_that_is_not_there_is_an_error() {
        assert!(Plan::read(Path::new("no-such-folder")).is_err());
    }
}
