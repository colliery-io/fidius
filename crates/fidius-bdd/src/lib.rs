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

//! The behaviour features of fidius (COLLIERY-I-0741): `features/*.feature`.
//! `tests/bdd` runs them on native, Python and WASM plugins. See the how-to page
//! "Add a Behaviour Scenario".
//!
//! This library has the rules of the tags and of the report. They need no
//! plugin, so `cargo test --workspace` checks them.

use std::fmt;

#[cfg(feature = "suite")]
pub mod plan;

/// Where a plugin runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtime {
    Native,
    Python,
    Wasm,
}

impl Runtime {
    pub const ALL: [Self; 3] = [Self::Native, Self::Python, Self::Wasm];

    fn tag(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Python => "python",
            Self::Wasm => "wasm",
        }
    }
}

impl fmt::Display for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// What the tags of a scenario say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tags {
    /// The runtimes that the scenario is for. Empty: each one.
    only: Vec<Runtime>,
    /// The promises that do not hold: on which runtime (`None`: each one), and
    /// the task that owns the defect, or the decision that keeps it.
    gaps: Vec<(Option<Runtime>, String)>,
}

impl Tags {
    /// `native`, `python`, `wasm`: only this runtime. `gap:WHY` and
    /// `gap-wasm:WHY`: a known gap. Anything else is an error, so that a wrong
    /// word does not hide a scenario.
    pub fn parse<'a>(tags: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut parsed = Self::default();
        for tag in tags {
            if let Some(runtime) = Runtime::ALL.into_iter().find(|r| r.tag() == tag) {
                parsed.only.push(runtime);
                continue;
            }
            let (kind, why) = tag.split_once(':').unwrap_or((tag, ""));
            let runtime = match kind.strip_prefix("gap") {
                Some("") => None,
                Some(rest) => Some(
                    Runtime::ALL
                        .into_iter()
                        .find(|r| rest.strip_prefix('-') == Some(r.tag()))
                        .ok_or_else(|| format!("@{tag}: no such runtime"))?,
                ),
                None => return Err(format!("@{tag}: no such tag")),
            };
            if why.is_empty() {
                return Err(format!(
                    "@{tag}: name the task, as in @{kind}:FIDIUS-T-0001"
                ));
            }
            parsed.gaps.push((runtime, why.to_string()));
        }
        Ok(parsed)
    }

    pub fn runs_on(&self, runtime: Runtime) -> bool {
        self.only.is_empty() || self.only.contains(&runtime)
    }

    fn gap(&self, runtime: Runtime) -> Option<&str> {
        self.gaps
            .iter()
            .find(|(on, _)| on.is_none_or(|on| on == runtime))
            .map(|(_, why)| why.as_str())
    }
}

/// How a scenario ended.
pub enum Outcome {
    Held,
    /// A step ran and failed: the promise does not hold.
    Failed(String),
    /// The suite did not check the promise, for example because a step has no
    /// code. A gap tag does not excuse this.
    NotChecked(String),
}

/// The results of the scenarios, on each runtime.
#[derive(Default)]
pub struct Report {
    ran: Vec<Runtime>,
    held: Vec<Runtime>,
    gaps: Vec<String>,
    failures: Vec<String>,
}

impl Report {
    /// Add the result of one scenario.
    pub fn add(&mut self, runtime: Runtime, scenario: &str, tags: &Tags, outcome: Outcome) {
        self.ran.push(runtime);
        let name = format!("{runtime}: {scenario}");
        match (outcome, tags.gap(runtime)) {
            (Outcome::Held, None) => self.held.push(runtime),
            (Outcome::Held, Some(why)) => self
                .failures
                .push(format!("{name}: it holds now. Remove the gap tag ({why})")),
            (Outcome::Failed(error), Some(why)) => {
                self.gaps.push(format!("{name} ({why}): {error}"))
            }
            (Outcome::Failed(error), None) => self.failures.push(format!("{name}: {error}")),
            (Outcome::NotChecked(why), _) => {
                self.failures.push(format!("{name}: not checked, {why}"))
            }
        }
    }

    /// Say how many scenarios had to run. Another number is a failure.
    pub fn expect(&mut self, runtime: Runtime, scenarios: usize) {
        let ran = self.ran.iter().filter(|r| **r == runtime).count();
        if ran != scenarios {
            self.failures
                .push(format!("{runtime}: {ran} scenarios ran, not {scenarios}"));
        }
    }

    /// Add a fault of the suite itself, for example a feature that cannot be read.
    pub fn fail(&mut self, fault: impl Into<String>) {
        self.failures.push(fault.into());
    }

    /// Whether each promise holds, or is a known gap. No scenario: no.
    pub fn passes(&self) -> bool {
        self.failures.is_empty() && !self.ran.is_empty()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for runtime in Runtime::ALL {
            let held = self.held.iter().filter(|r| **r == runtime).count();
            writeln!(f, "{runtime}: {held} hold")?;
        }
        for (title, lines) in [("Known gaps", &self.gaps), ("Failures", &self.failures)] {
            if !lines.is_empty() {
                writeln!(f, "\n{title}:")?;
                for line in lines {
                    writeln!(f, "- {line}")?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(tags: &[&str]) -> Tags {
        Tags::parse(tags.iter().copied()).unwrap()
    }

    fn report(tag: &[&str], outcome: Outcome) -> Report {
        let mut report = Report::default();
        report.add(Runtime::Wasm, "a promise", &tags(tag), outcome);
        report
    }

    fn failed() -> Outcome {
        Outcome::Failed("no".to_string())
    }

    #[test]
    fn a_scenario_runs_on_each_runtime_or_on_those_it_names() {
        assert!(Runtime::ALL.iter().all(|r| tags(&[]).runs_on(*r)));
        assert!(tags(&["native", "wasm"]).runs_on(Runtime::Wasm));
        assert!(!tags(&["native", "wasm"]).runs_on(Runtime::Python));
    }

    #[test]
    fn a_wrong_tag_is_an_error() {
        for tag in ["wsam", "gap", "gap-wasm", "gap-wsam:FIDIUS-T-0001"] {
            assert!(Tags::parse([tag]).is_err(), "{tag}");
        }
    }

    #[test]
    fn a_failure_fails_the_suite_and_names_the_runtime() {
        let report = report(&[], failed());
        assert!(!report.passes());
        assert!(report.to_string().contains("- wasm: a promise: no"));
    }

    #[test]
    fn a_known_gap_does_not_fail_the_suite_and_is_listed() {
        for tag in ["gap:FIDIUS-T-0001", "gap-wasm:FIDIUS-T-0001"] {
            let report = report(&[tag], failed());
            assert!(report.passes());
            assert!(report
                .to_string()
                .contains("- wasm: a promise (FIDIUS-T-0001): no"));
        }
    }

    #[test]
    fn a_gap_that_holds_fails_the_suite() {
        assert!(!report(&["gap:FIDIUS-T-0001"], Outcome::Held).passes());
    }

    #[test]
    fn a_gap_on_another_runtime_hides_nothing() {
        assert!(!report(&["gap-python:FIDIUS-T-0001"], failed()).passes());
        assert!(report(&["gap-python:FIDIUS-T-0001"], Outcome::Held).passes());
    }

    #[test]
    fn a_gap_does_not_hide_a_scenario_that_checks_nothing() {
        let outcome = Outcome::NotChecked("a step has no code".to_string());
        assert!(!report(&["gap:FIDIUS-T-0001"], outcome).passes());
    }

    #[test]
    fn a_scenario_that_did_not_run_fails_the_suite() {
        let mut report = report(&[], Outcome::Held);
        report.expect(Runtime::Wasm, 1);
        assert!(report.passes());
        report.expect(Runtime::Python, 1);
        assert!(!report.passes());
    }

    #[test]
    fn a_suite_with_no_scenario_fails() {
        assert!(!Report::default().passes());
    }
}
