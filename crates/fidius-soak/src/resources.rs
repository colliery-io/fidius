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

//! Resource numbers of this process: resident memory, threads and open file
//! descriptors.
//!
//! Linux reads `/proc/self`. macOS asks `ps` for memory and threads and lists
//! `/dev/fd`. A number that cannot be read is `None`, and its bound is skipped.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Sample {
    /// Seconds since the start of the run.
    pub t_s: f64,
    pub rss_kib: Option<u64>,
    pub threads: Option<u64>,
    pub fds: Option<u64>,
}

pub fn sample(t_s: f64) -> Sample {
    Sample {
        t_s,
        rss_kib: rss_kib(),
        threads: threads(),
        fds: fds(),
    }
}

#[cfg(target_os = "linux")]
fn status_field(name: &str) -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    s.lines()
        .find(|l| l.starts_with(name))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(target_os = "linux")]
fn rss_kib() -> Option<u64> {
    status_field("VmRSS:")
}

#[cfg(target_os = "linux")]
fn threads() -> Option<u64> {
    status_field("Threads:")
}

#[cfg(target_os = "linux")]
fn fds() -> Option<u64> {
    Some(std::fs::read_dir("/proc/self/fd").ok()?.count() as u64)
}

#[cfg(target_os = "macos")]
fn ps(args: &[&str]) -> Option<String> {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(args)
        .args(["-p", &pid])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "macos")]
fn rss_kib() -> Option<u64> {
    ps(&["-o", "rss="])?.trim().parse().ok()
}

#[cfg(target_os = "macos")]
fn threads() -> Option<u64> {
    // `ps -M` prints a header, then one line for each thread.
    let lines = ps(&["-M"])?.lines().count() as u64;
    lines.checked_sub(1)
}

#[cfg(target_os = "macos")]
fn fds() -> Option<u64> {
    // The listing itself opens one descriptor; take it off.
    let n = std::fs::read_dir("/dev/fd").ok()?.count() as u64;
    n.checked_sub(1)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rss_kib() -> Option<u64> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn threads() -> Option<u64> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn fds() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_platform_reports_each_number() {
        let s = super::sample(0.0);
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(s.rss_kib.unwrap() > 0);
            assert!(s.threads.unwrap() >= 1);
            assert!(s.fds.unwrap() >= 3);
        }
    }

    #[test]
    fn open_files_show_in_the_fd_count() {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return;
        }
        let before = super::fds().unwrap();
        let files: Vec<_> = (0..20)
            .map(|_| std::fs::File::open(env!("CARGO_MANIFEST_PATH")).unwrap())
            .collect();
        let during = super::fds().unwrap();
        drop(files);
        // Other tests of this binary open and close files at the same time,
        // so the count can move by a few either way: allow 5. (It failed once
        // in CI with no tolerance: 7 -> 16 for 10 files.)
        assert!(
            during >= before + 15,
            "before {before}, with 20 more files {during}"
        );
    }
}
