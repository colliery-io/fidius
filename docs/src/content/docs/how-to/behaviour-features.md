---
title: "Add a Behaviour Scenario"
---

<!--
Copyright 2026 Colliery, Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

The promises of fidius are in feature files, in `crates/fidius-bdd/features/`.
Each scenario runs on a native, a Python and a WASM plugin, and CI runs them on
each pull request. A test checks code. A scenario says what a host or an author
can count on.

## Run the features

You need the WASM targets, and a Python that `pyo3` can use:

```sh
rustup target add wasm32-wasip2 wasm32-wasip3
angreal bdd
```

Set `PYO3_PYTHON` to choose the Python. To run some scenarios only, give a part
of the name, with the same capitals:

```sh
angreal bdd --name crashes
```

The end of the output lists how many scenarios hold on each runtime, the known
gaps and the failures.

## Add a scenario

1. Write the scenario in a feature file. Say what the user does and sees, not how
   the code works:

   ```gherkin
   Scenario: A plugin reports an error
     When the plugin returns an error with a code, a message and details
     Then the host gets a plugin error with that code, message and details
   ```

2. Write a function for each new step, in the file of the feature in
   `crates/fidius-bdd/tests/bdd/`. A step uses the public API, as a host does. It
   does not ask which runtime it is on.
3. If the plugin needs a new method, add it to the interface in `tests/bdd/`, in
   the Rust plugin and in the Python plugin. The Rust plugin is the native plugin
   and the WASM plugin.
4. Run the features.

The suite fails when it did not check a scenario: a step with no function, a
scenario with no step, a table of examples with no row, a tag with a wrong word.
A scenario has no free text, because a step with a typing error looks like text.
Put a comment above the scenario.

## Tags

| Tag | Meaning |
|---|---|
| `@native`, `@python`, `@wasm` | The scenario is for this runtime only. Two tags: for both. No tag: for each one. |
| `@gap:FIDIUS-T-0001` | The promise does not hold yet. The task owns the defect. |
| `@gap-wasm:FIDIUS-T-0001` | The same, on one runtime only. |

A scenario with a gap tag still runs. When a step fails, the suite passes and
lists the scenario with its error. Give a gap its own scenario: the steps after
the one that fails do not run. When it passes, the suite fails: remove the tag. When no task will close the
gap, name the decision in place of the task.

When a new scenario fails, first find out if the promise or the code is wrong. If
the code is wrong, record the defect as a task, and use its code in the tag.
