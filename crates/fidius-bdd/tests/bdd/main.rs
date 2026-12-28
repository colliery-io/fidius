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
mod evolving;
mod flows;
mod limits;
mod packages;
mod trust;

use std::path::Path;
use std::process::ExitCode;
use std::sync::{Mutex, PoisonError};

use cucumber::event::ScenarioFinished;
use cucumber::writer::Stats as _;
use cucumber::World as _;
use fidius_bdd::plan::{self, Plan};
use fidius_bdd::{Outcome, Report, Runtime};

/// The runtime of the scenarios that run now.
static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime::Native);
static REPORT: Mutex<Option<Report>> = Mutex::new(None);

/// What the steps of one scenario share.
#[derive(cucumber::World, Debug)]
#[world(init = Self::new)]
pub struct Host {
    pub runtime: Runtime,
    pub calling: calling::State,
    pub evolving: evolving::State,
    pub trust: trust::State,
    pub packages: packages::State,
    pub limits: limits::State,
    pub flows: flows::State,
}

impl Host {
    fn new() -> Self {
        Self {
            runtime: *RUNTIME.lock().unwrap(),
            calling: calling::State::default(),
            evolving: evolving::State::default(),
            trust: trust::State::default(),
            packages: packages::State::default(),
            limits: limits::State::default(),
            flows: flows::State::default(),
        }
    }
}

/// Several features have this step.
#[cucumber::when("the host loads it")]
fn the_host_loads_it(host: &mut Host) {
    if host.limits.is_ready() {
        limits::the_host_loads_it(host);
    } else if host.packages.is_ready() {
        packages::the_host_loads_it(host);
    } else if host.trust.is_ready() {
        trust::the_host_loads_it(host);
    } else {
        evolving::the_host_loads_it(host);
    }
}

fn report<T>(with: impl FnOnce(&mut Report) -> T) -> T {
    let mut report = REPORT.lock().unwrap_or_else(PoisonError::into_inner);
    with(report.get_or_insert_with(Report::default))
}

fn outcome_of(end: &ScenarioFinished) -> Outcome {
    match end {
        ScenarioFinished::StepPassed => Outcome::Held,
        // The first line: the output above has the rest.
        ScenarioFinished::StepFailed(_, _, error) => {
            let error = error.to_string();
            let line = error.lines().next().unwrap_or_default();
            Outcome::Failed(line.replace("Step panicked. Captured output: ", ""))
        }
        ScenarioFinished::StepSkipped => Outcome::NotChecked("a step has no code".to_string()),
        ScenarioFinished::BeforeHookFailed(_) => {
            Outcome::NotChecked("the setup failed".to_string())
        }
    }
}

/// `--name TEXT`: only the scenarios with this text in their name. Not the
/// options of cucumber: some of them leave scenarios out with no word.
fn name_option() -> Result<Option<String>, String> {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next(), args.next()) {
        (None, _, _) => Ok(None),
        (Some("--name"), Some(name), None) => Ok(Some(name)),
        _ => Err("usage: bdd [--name TEXT]".to_string()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let features = Path::new(env!("CARGO_MANIFEST_DIR")).join("features");
    let (name, plan) = match name_option().and_then(|name| Ok((name, Plan::read(&features)?))) {
        Ok(ready) => ready,
        Err(faults) => {
            eprintln!("{faults}");
            return ExitCode::FAILURE;
        }
    };
    // Before the first plugin, and before Python starts.
    let marks = tempfile::tempdir().expect("a folder for marks");
    std::env::set_var("FIDIUS_BDD_MARKS", marks.path());
    let wanted = move |scenario: &str| name.as_ref().is_none_or(|name| scenario.contains(name));

    for runtime in Runtime::ALL {
        println!("\n=== {runtime} ===\n");
        *RUNTIME.lock().unwrap() = runtime;
        let (runs, wanted_here) = (plan.clone(), wanted.clone());
        let writer = Host::cucumber()
            .with_cli(cucumber::cli::Opts::<_, _, _>::default())
            .max_concurrent_scenarios(1)
            .after(move |feature, rule, scenario, end, _| {
                let tags = plan::tags(feature, rule, scenario);
                report(|r| match tags {
                    Ok(tags) => r.add(runtime, &scenario.name, &tags, outcome_of(end)),
                    Err(wrong) => r.fail(wrong),
                });
                Box::pin(async {})
            })
            .filter_run(features.clone(), move |feature, rule, scenario| {
                wanted_here(&scenario.name)
                    && plan::tags(feature, rule, scenario).is_ok_and(|t| t.runs_on(runtime))
            })
            .await;
        report(|r| {
            r.expect(runtime, runs.count(runtime, &wanted));
            if writer.parsing_errors() > 0 {
                r.fail("a feature file cannot be read");
            }
        });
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
