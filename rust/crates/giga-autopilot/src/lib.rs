//! The auto-applier (`core/auto_applier.py`, `core/gates.py`, `core/worker_output.py`).
//!
//! [`manager::AutoApplyManager`] is the one object the server and the CLI talk to. Threads: every
//! task that uses the browser runs in a thread of its own (the autopilot loop, a single run, a batch,
//! a search, a profile check), but only one at a time: `claim` reserves the browser (also against other
//! processes, with flock(2) on `data/automation.lock`) and `release` frees it.
//!
//! Safety rules the code keeps (docs/rust-port/processes.md, "Threads and locks"):
//! * an unattended run never waits for the user: a login wall, robot test or question means "skip";
//! * a run that may have pressed Submit is never retried (that could apply twice);
//! * a used-up usage limit pauses everything until the reset, and the same job is tried again then.

mod captcha_watch;
pub mod gates;
pub mod jobs;
pub mod lockfile;
pub mod manager;
pub mod outcome;
pub mod searches;
pub mod worker;
pub mod worker_output;
