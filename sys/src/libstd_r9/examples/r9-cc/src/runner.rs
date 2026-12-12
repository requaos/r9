//! `/bin/rc` execution engine.
//!
//! Inline commands stay on the `rc -c` argument line; anything longer than
//! [`INLINE_ARG_LIMIT`] bytes (or spanning lines) spills to
//! `<stage_root>/cmd_<id>.rc` so no single argument exceeds r9's 128-byte
//! `exec` ceiling.  Background jobs detach every stdio handle, so a daemon
//! can never hold the responder's pipes open.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::proto::CcResponse;

/// r9's per-argument `exec` ceiling is 128 bytes; 96 leaves headroom.
pub const INLINE_ARG_LIMIT: usize = 96;
/// The Plan 9 shell.
pub const RC_PATH: &str = "/bin/rc";
/// The spill-file prefix (`cmd_<id>.rc`).
pub const SCRIPT_PREFIX: &str = "cmd_";

/// One prepared shell invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecPlan {
    pub program: PathBuf,
    pub argv: Vec<String>,
    pub script: Option<PathBuf>,
    pub background: bool,
}

/// One finished foreground invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// The execution seam: a real `std::process` implementation and host mocks.
pub trait CmdExecutor {
    fn run(&mut self, plan: &ExecPlan) -> io::Result<ExecOutput>;
    fn spawn_detached(&mut self, plan: &ExecPlan) -> io::Result<u32>;
}

/// The real executor.
#[derive(Clone, Copy, Debug, Default)]
pub struct CommandExecutor;

impl CmdExecutor for CommandExecutor {
    fn run(&mut self, plan: &ExecPlan) -> io::Result<ExecOutput> {
        let mut command = Command::new(&plan.program);
        command.args(&plan.argv).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = command.output()?;
        Ok(ExecOutput {
            code: output.status.code().unwrap_or(1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    fn spawn_detached(&mut self, plan: &ExecPlan) -> io::Result<u32> {
        let mut command = Command::new(&plan.program);
        command.args(&plan.argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let child = command.spawn()?;
        Ok(child.id())
    }
}

/// A deterministic executor for host tests.
#[derive(Debug, Default)]
pub struct MockExecutor {
    plans: Vec<ExecPlan>,
    outputs: VecDeque<ExecOutput>,
    pids: VecDeque<u32>,
}

impl MockExecutor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn queue_output(&mut self, output: ExecOutput) {
        self.outputs.push_back(output);
    }

    pub fn queue_pid(&mut self, pid: u32) {
        self.pids.push_back(pid);
    }

    pub fn plans(&self) -> &[ExecPlan] {
        &self.plans
    }

    pub fn take_plans(&mut self) -> Vec<ExecPlan> {
        std::mem::take(&mut self.plans)
    }
}

impl CmdExecutor for MockExecutor {
    fn run(&mut self, plan: &ExecPlan) -> io::Result<ExecOutput> {
        self.plans.push(plan.clone());
        Ok(self.outputs.pop_front().unwrap_or_default())
    }

    fn spawn_detached(&mut self, plan: &ExecPlan) -> io::Result<u32> {
        self.plans.push(plan.clone());
        Ok(self.pids.pop_front().unwrap_or(4242))
    }
}

/// A shell runner with its staging root and executor.
pub struct Runner<E: CmdExecutor> {
    stage_root: PathBuf,
    executor: E,
}

impl Runner<CommandExecutor> {
    pub fn new(stage_root: PathBuf) -> Self {
        Self { stage_root, executor: CommandExecutor }
    }
}

impl<E: CmdExecutor> Runner<E> {
    pub fn with_executor(stage_root: PathBuf, executor: E) -> Self {
        Self { stage_root, executor }
    }

    pub fn stage_root(&self) -> &Path {
        &self.stage_root
    }

    pub fn executor(&self) -> &E {
        &self.executor
    }

    pub fn executor_mut(&mut self) -> &mut E {
        &mut self.executor
    }

    /// A command spills when it exceeds the inline ceiling or spans lines.
    pub fn needs_spill(cmd: &str) -> bool {
        cmd.len() > INLINE_ARG_LIMIT || cmd.contains('\n')
    }

    /// The exact spill path (`<stage_root>/cmd_<id>.rc`).
    pub fn spill_path(&self, id: u64) -> PathBuf {
        self.stage_root.join(format!("{SCRIPT_PREFIX}{id}.rc"))
    }

    /// Build the plan without touching the filesystem.
    pub fn plan(&self, id: u64, cmd: &str, background: bool) -> ExecPlan {
        let script = Self::needs_spill(cmd).then(|| self.spill_path(id));
        let argv = match &script {
            Some(path) => vec![path.to_string_lossy().into_owned()],
            None => vec![String::from("-c"), cmd.to_owned()],
        };
        ExecPlan { program: PathBuf::from(RC_PATH), argv, script, background }
    }

    /// Execute one request, spilling and cleaning up as the plan requires.
    pub fn handle_exec(&mut self, id: u64, cmd: &str, background: bool) -> CcResponse {
        if let Err(e) = fs::create_dir_all(&self.stage_root) {
            return CcResponse::error(id, format!("create stage root failed: {e}"));
        }
        let plan = self.plan(id, cmd, background);
        if let Some(script) = &plan.script
            && let Err(e) = fs::write(script, cmd.as_bytes())
        {
            return CcResponse::error(id, format!("spill script write failed: {e}"));
        }
        if background {
            return match self.executor.spawn_detached(&plan) {
                Ok(pid) => CcResponse::ok(id, format!("{pid}\n").into_bytes()).with_pid(pid),
                Err(e) => CcResponse::error(id, format!("spawn {RC_PATH} failed: {e}")),
            };
        }
        let result = self.executor.run(&plan);
        if let Some(script) = &plan.script {
            let _ = fs::remove_file(script);
        }
        match result {
            Ok(output) => CcResponse {
                id,
                exit_code: output.code,
                stdout: output.stdout,
                stderr: output.stderr,
                pid: None,
            },
            Err(e) => CcResponse::error(id, format!("exec {RC_PATH} failed: {e}")),
        }
    }
}
