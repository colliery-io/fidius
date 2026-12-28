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

//! Runs each feature once for each runtime.

mod calling;
mod driver;

use std::process::ExitCode;
use std::sync::{Mutex, PoisonError};

use cucumber::event::ScenarioFinished;
use cucumber::gherkin::{Feature, Rule, Scenario};
use cucumber::writer::Stats as _;
use cucumber::World as _;
use fidius_bdd::{Report, Runtime, Tags};

/// The runtime of the scenarios that run now.
static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime::Native);
static REPORT: Mutex<Option<Report>> = Mutex::new(None);

/// What the steps of one scenario share.
#[derive(cucumber::World, Debug)]
#[world(init = Self::new)]
pub struct Host {
    pub runtime: Runtime,
    pub calling: calling::State,
}

impl Host {
    fn new() -> Self {
        Self {
            runtime: *RUNTIME.lock().unwrap(),
            calling: calling::State::default(),
        }
    }
}

fn report<T>(with: impl FnOnce(&mut Report) -> T) -> T {
    let mut report = REPORT.lock().unwrap_or_else(PoisonError::into_inner);
    with(report.get_or_insert_with(Report::default))
}

/// The tags of the scenario, with those of the feature and the rule around it.
fn tags(feature: &Feature, rule: Option<&Rule>, scenario: &Scenario) -> Result<Tags, String> {
    let rule = rule.into_iter().flat_map(|r| &r.tags);
    Tags::parse(
        feature
            .tags
            .iter()
            .chain(rule)
            .chain(&scenario.tags)
            .map(String::as_str),
    )
}

fn error_of(end: &ScenarioFinished) -> Option<String> {
    match end {
        ScenarioFinished::StepPassed => None,
        ScenarioFinished::StepSkipped => Some("a step has no code".to_string()),
        // The first line: the output above has the rest.
        ScenarioFinished::StepFailed(_, _, error) => {
            Some(error.to_string().lines().take(1).collect())
        }
        ScenarioFinished::BeforeHookFailed(_) => Some("the setup failed".to_string()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let features = concat!(env!("CARGO_MANIFEST_DIR"), "/features");
    for runtime in Runtime::ALL {
        println!("\n=== {runtime} ===\n");
        *RUNTIME.lock().unwrap() = runtime;
        let writer = Host::cucumber()
            .max_concurrent_scenarios(1)
            .after(move |feature, rule, scenario, end, _| {
                if let Ok(tags) = tags(feature, rule, scenario) {
                    report(|r| r.add(runtime, &scenario.name, &tags, error_of(end)));
                }
                Box::pin(async {})
            })
            .filter_run(features, move |feature, rule, scenario| {
                match tags(feature, rule, scenario) {
                    Ok(tags) => tags.runs_on(runtime),
                    Err(wrong) => {
                        report(|r| r.fail(format!("{}: {wrong}", scenario.name)));
                        false
                    }
                }
            })
            .await;
        if writer.parsing_errors() > 0 {
            report(|r| r.fail("a feature file cannot be read"));
        }
    }

    report(|r| {
        println!("\n=== The promises of fidius ===\n\n{r}");
        if r.passes() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    })
}
