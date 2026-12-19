//! The activation `boot-activate` runs (LB-1): the order of its lines, the
//! hooks around the units, and the `svc` files read where their consumers are.

use std::cell::RefCell;

use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_rebuild::activation::{
    HookRunner, ServiceFiles, activate, apply_service_files, hook_status, run_hooks,
};
use r9_rebuild::generation::{
    Hook, PHASE_ACTIVATION, PHASE_POST_BOOT, PHASE_PRE_ACTIVATION, compile_hooks,
};
use r9_rebuild::supervisor::{MockProcessLauncher, ResidentSystem, SupervisorState};

const HOOKS: &str = r#"
  boot.preActivationCommands = [ "bind -a '#l' /net" ];
  boot.postBootCommands = [ "echo hook01 up" ];
  system.activationScripts = { motd = "echo welcome"; sweep = "sweep -q"; };
"#;

fn hooks_of(body: &str) -> Vec<Hook> {
    let config = format!(
        "{{ ... }}: {{ networking = {{ sysname = \"hook01\"; domain = \"glenda.r9\"; }}; \
         mesh.authority.enable = true; {body} system.stateVersion = \"2026.12\"; }}"
    );
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", config);
    let evaluated =
        evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config");
    compile_hooks(&evaluated.spec).into_iter().map(|compiled| compiled.hook).collect()
}

/// A hook runner that answers from a table: the exit message a path's last component maps to.
#[derive(Default)]
struct ScriptedHooks {
    replies: Vec<(&'static str, &'static str)>,
    ran: Vec<String>,
}

impl HookRunner for ScriptedHooks {
    fn run(&mut self, path: &str) -> String {
        self.ran.push(path.to_owned());
        let name = path.rsplit('/').next().unwrap_or(path);
        self.replies
            .iter()
            .find(|(hook, _)| *hook == name)
            .map(|(_, message)| message.to_string())
            .unwrap_or_default()
    }
}

/// The `svc` files of one generation, and what was done with them.
#[derive(Default)]
struct FakeFiles {
    files: Vec<(&'static str, &'static str)>,
    env: Vec<(String, String)>,
    namespace: Vec<String>,
    namespace_errors: Vec<String>,
    zones: Vec<(&'static str, &'static str)>,
}

impl ServiceFiles for FakeFiles {
    fn service_file(&self, path: &str) -> Option<String> {
        self.files
            .iter()
            .find(|(name, _)| path.ends_with(&format!("/svc/{name}")))
            .map(|(_, text)| text.to_string())
    }

    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
        self.env.push((name.to_owned(), value.to_owned()));
        Ok(())
    }

    fn add_namespace(&mut self, path: &str) -> Result<Vec<String>, String> {
        self.namespace.push(path.to_owned());
        Ok(std::mem::take(&mut self.namespace_errors))
    }

    fn timezone(&self, zone: &str) -> Result<Option<String>, String> {
        Ok(self.zones.iter().find(|(known, _)| *known == zone).map(|(_, rules)| rules.to_string()))
    }
}

/// The generations a test has, the pointer and the bindings, as lists.
#[derive(Default)]
struct FakeSystem {
    units: Vec<(u32, Vec<r9_rebuild::generation::UnitSpec>)>,
    current: Vec<String>,
    binds: Vec<(Option<String>, String)>,
}

impl ResidentSystem for FakeSystem {
    fn units(
        &self,
        gen_id: &str,
    ) -> Result<Vec<r9_rebuild::generation::UnitSpec>, r9_rebuild::supervisor::SupervisorError>
    {
        let number: u32 = gen_id.trim_start_matches("gen-").parse().map_err(|_| {
            r9_rebuild::supervisor::SupervisorError::GenerationUnavailable {
                gen_id: gen_id.to_owned(),
                message: "not a generation".to_owned(),
            }
        })?;
        self.units
            .iter()
            .find(|(num, _)| *num == number)
            .map(|(_, units)| units.clone())
            .ok_or_else(|| r9_rebuild::supervisor::SupervisorError::GenerationUnavailable {
                gen_id: gen_id.to_owned(),
                message: "no service.manifest".to_owned(),
            })
    }

    fn set_current(&mut self, gen_id: &str) -> Result<(), r9_rebuild::supervisor::SupervisorError> {
        self.current.push(gen_id.to_owned());
        Ok(())
    }

    fn bind_generation(
        &mut self,
        from: Option<&str>,
        to: &str,
    ) -> Result<(), r9_rebuild::supervisor::SupervisorError> {
        self.binds.push((from.map(str::to_owned), to.to_owned()));
        Ok(())
    }
}

fn unit(id: &str, hash: &str) -> r9_rebuild::generation::UnitSpec {
    r9_rebuild::generation::UnitSpec {
        id: id.to_owned(),
        kind: r9_rebuild::generation::UnitKind::Daemon,
        unit_hash: hash.to_owned(),
        bin: format!("/bin/{id}"),
        args: Vec::new(),
    }
}

/// gen-0001 and gen-0002 with one unit each, a state that has none.
fn fresh() -> (SupervisorState<MockProcessLauncher>, FakeSystem) {
    let system = FakeSystem {
        units: vec![(1, vec![unit("discover", "d1")]), (2, vec![unit("discover", "d2")])],
        ..Default::default()
    };
    (SupervisorState::new(MockProcessLauncher::new()), system)
}

/// What the activation did, in order: every line it said, and every hook it ran.
fn activate_into(
    state: &mut SupervisorState<MockProcessLauncher>,
    system: &mut FakeSystem,
    hooks: &[Hook],
    runner: &mut ScriptedHooks,
    files: &mut FakeFiles,
    gen_id: &str,
) -> (Result<(), String>, Vec<String>) {
    let lines = RefCell::new(Vec::new());
    let result = {
        let mut out = |line: &str| lines.borrow_mut().push(line.to_owned());
        activate(state, system, files, hooks, runner, gen_id, &mut out)
    };
    (result, lines.into_inner())
}

#[test]
fn the_activation_runs_its_phases_in_order_and_says_ready_last() {
    let (mut state, mut system) = fresh();
    let hooks = hooks_of(HOOKS);
    let mut runner = ScriptedHooks::default();
    let mut files = FakeFiles::default();
    let (result, lines) =
        activate_into(&mut state, &mut system, &hooks, &mut runner, &mut files, "gen-0001");
    result.unwrap();
    assert_eq!(
        lines,
        [
            "r9-hook boot.preActivationCommands ok",
            "r9-hook system.activationScripts/motd ok",
            "r9-hook system.activationScripts/sweep ok",
            "r9-sup: OK gen=gen-0001 kept=0 stopped=0 reloaded=0 started=1",
            "r9-hook boot.postBootCommands ok",
            "r9-system: ready gen-0001",
        ]
    );
    // The hooks ran from the generation, before the unit and after it.
    assert_eq!(
        runner.ran,
        [
            "/cfg/r9/generations/gen-0001/hooks/boot.preActivationCommands",
            "/cfg/r9/generations/gen-0001/hooks/system.activationScripts/motd",
            "/cfg/r9/generations/gen-0001/hooks/system.activationScripts/sweep",
            "/cfg/r9/generations/gen-0001/hooks/boot.postBootCommands",
        ]
    );
    assert_eq!(system.binds, vec![(None, "gen-0001".to_owned())]);
    assert!(state.backend().is_running("discover"));
}

#[test]
fn a_hook_that_fails_stops_the_activation_before_the_units_start() {
    let (mut state, mut system) = fresh();
    let hooks = hooks_of(HOOKS);
    let mut runner = ScriptedHooks { replies: vec![("motd", "1")], ..Default::default() };
    let (result, lines) = activate_into(
        &mut state,
        &mut system,
        &hooks,
        &mut runner,
        &mut FakeFiles::default(),
        "gen-0001",
    );
    assert_eq!(result, Err("system.activationScripts/motd".to_owned()));
    assert_eq!(
        lines,
        [
            "r9-hook boot.preActivationCommands ok",
            "r9-hook system.activationScripts/motd FAIL 1",
            "r9-system: FAIL system.activationScripts/motd",
        ]
    );
    // sweep, the unit and post-boot never ran.
    assert_eq!(runner.ran.len(), 2);
    assert!(state.active_ids().is_empty());
    assert!(state.backend().start_order().is_empty());
}

#[test]
fn a_failing_post_boot_hook_stops_after_the_units_started() {
    let (mut state, mut system) = fresh();
    let hooks = hooks_of(HOOKS);
    let mut runner = ScriptedHooks {
        replies: vec![("boot.postBootCommands", "rc: echo: no")],
        ..Default::default()
    };
    let (result, lines) = activate_into(
        &mut state,
        &mut system,
        &hooks,
        &mut runner,
        &mut FakeFiles::default(),
        "gen-0001",
    );
    assert_eq!(result, Err("boot.postBootCommands".to_owned()));
    assert_eq!(
        lines,
        [
            "r9-hook boot.preActivationCommands ok",
            "r9-hook system.activationScripts/motd ok",
            "r9-hook system.activationScripts/sweep ok",
            "r9-sup: OK gen=gen-0001 kept=0 stopped=0 reloaded=0 started=1",
            "r9-hook boot.postBootCommands FAIL rc: echo: no",
            "r9-system: FAIL boot.postBootCommands",
        ]
    );
    assert!(state.backend().is_running("discover"));
    assert!(!lines.iter().any(|line| line.starts_with("r9-system: ready")));
}

#[test]
fn a_hook_declared_continue_on_error_fails_and_the_activation_goes_on() {
    let (mut state, mut system) = fresh();
    let hooks = hooks_of(&format!(
        "{HOOKS} system.activationContinueOnError = [ \"system.activationScripts/motd\" \"boot.postBootCommands\" ];"
    ));
    let tolerated: Vec<(String, bool)> =
        hooks.iter().map(|hook| (hook.id(), hook.continue_on_error)).collect();
    assert_eq!(
        tolerated,
        [
            ("boot.preActivationCommands".to_owned(), false),
            ("system.activationScripts/motd".to_owned(), true),
            ("system.activationScripts/sweep".to_owned(), false),
            ("boot.postBootCommands".to_owned(), true),
        ]
    );
    let mut runner = ScriptedHooks {
        replies: vec![("motd", "1"), ("boot.postBootCommands", "2")],
        ..Default::default()
    };
    let (result, lines) = activate_into(
        &mut state,
        &mut system,
        &hooks,
        &mut runner,
        &mut FakeFiles::default(),
        "gen-0001",
    );
    result.unwrap();
    assert_eq!(
        lines,
        [
            "r9-hook boot.preActivationCommands ok",
            "r9-hook system.activationScripts/motd FAIL 1",
            "r9-hook system.activationScripts/sweep ok",
            "r9-sup: OK gen=gen-0001 kept=0 stopped=0 reloaded=0 started=1",
            "r9-hook boot.postBootCommands FAIL 2",
            "r9-system: ready gen-0001",
        ]
    );
}

#[test]
fn an_empty_phase_runs_no_hook_and_says_nothing_for_it() {
    let (mut state, mut system) = fresh();
    let hooks = hooks_of("system.activationScripts.motd = \"true\";");
    assert_eq!(hooks.len(), 1);
    let mut runner = ScriptedHooks::default();
    let (result, lines) = activate_into(
        &mut state,
        &mut system,
        &hooks,
        &mut runner,
        &mut FakeFiles::default(),
        "gen-0002",
    );
    result.unwrap();
    assert_eq!(
        lines,
        [
            "r9-hook system.activationScripts/motd ok",
            "r9-sup: OK gen=gen-0002 kept=0 stopped=0 reloaded=0 started=1",
            "r9-system: ready gen-0002",
        ]
    );
    assert_eq!(system.binds, vec![(None, "gen-0002".to_owned())]);
}

#[test]
fn a_missing_generation_or_a_unit_that_will_not_start_fails_with_its_cause() {
    let (mut state, mut system) = fresh();
    let (result, lines) = activate_into(
        &mut state,
        &mut system,
        &[],
        &mut ScriptedHooks::default(),
        &mut FakeFiles::default(),
        "gen-0009",
    );
    assert_eq!(result, Err("units".to_owned()));
    assert!(lines[0].starts_with("r9-system: FAIL units: generation 'gen-0009': "), "{lines:?}");
    assert_eq!(lines.len(), 1);

    let (mut state, mut system) = fresh();
    state.backend_mut().fail_next_start("discover");
    let (result, lines) = activate_into(
        &mut state,
        &mut system,
        &[],
        &mut ScriptedHooks::default(),
        &mut FakeFiles::default(),
        "gen-0001",
    );
    assert_eq!(result, Err("units".to_owned()));
    assert!(
        lines[0].starts_with(
            "r9-system: FAIL units: reconciliation failed: failed to start unit 'discover'"
        ),
        "{lines:?}"
    );
    assert_eq!(lines.len(), 1);
}

#[test]
fn hook_status_is_one_line_of_at_most_200_bytes() {
    assert_eq!(hook_status("1"), "1");
    assert_eq!(
        hook_status("  rc: cd:  '/nope'\n does not\nexist "),
        "rc: cd: '/nope' does not exist"
    );
    assert_eq!(hook_status(""), "failed");
    let long = "x".repeat(500);
    let cut = hook_status(&long);
    assert_eq!(cut.len(), 203);
    assert!(cut.starts_with(&"x".repeat(200)));
    assert!(cut.ends_with("..."));
    // A multi-byte character is not cut in half.
    let wide = hook_status(&"é".repeat(200));
    assert!(wide.len() <= 203);
}

#[test]
fn run_hooks_runs_one_phase_and_names_the_hook_that_stopped_it() {
    let hooks = hooks_of(HOOKS);
    let mut ran = Vec::new();
    let mut runner =
        ScriptedHooks { replies: vec![("sweep", "sweep: no arena")], ..Default::default() };
    let mut lines = Vec::new();
    let result = run_hooks(
        &hooks,
        &[PHASE_PRE_ACTIVATION, PHASE_ACTIVATION],
        "/cfg/r9/generations/gen-0007",
        &mut runner,
        &mut |line: &str| lines.push(line.to_owned()),
    );
    assert_eq!(result, Err("system.activationScripts/sweep".to_owned()));
    assert_eq!(
        lines,
        [
            "r9-hook boot.preActivationCommands ok",
            "r9-hook system.activationScripts/motd ok",
            "r9-hook system.activationScripts/sweep FAIL sweep: no arena",
        ]
    );
    std::mem::swap(&mut ran, &mut runner.ran);
    assert!(
        ran.iter().all(|path| path.starts_with("/cfg/r9/generations/gen-0007/hooks/")),
        "{ran:?}"
    );
    assert_eq!(ran.len(), 3);
    assert!(!ran.iter().any(|path| path.ends_with("boot.postBootCommands")));

    // The phase asked for is the phase run.
    let mut lines = Vec::new();
    run_hooks(&hooks, &[PHASE_POST_BOOT], "/g", &mut runner, &mut |line: &str| {
        lines.push(line.to_owned())
    })
    .unwrap();
    assert_eq!(lines, ["r9-hook boot.postBootCommands ok"]);
}

/// Applies the `svc` files of a generation and returns what the activation said.
fn apply_into(files: &mut impl ServiceFiles, gen_dir: &str) -> Vec<String> {
    let mut lines = Vec::new();
    apply_service_files(files, gen_dir, &mut |line: &str| lines.push(line.to_owned()));
    lines
}

#[test]
fn env_seed_goes_into_the_environment_and_a_bad_line_is_named() {
    let mut files = FakeFiles {
        files: vec![("env.seed", "PATH=/bin\nbroken line\nR9_LIVE_GEN=2\n=empty\nbad/name=1\n")],
        ..Default::default()
    };
    let mut lines = Vec::new();
    lines.extend(apply_into(&mut files, "/cfg/r9/generations/gen-0002"));
    assert_eq!(
        files.env,
        [("PATH".to_owned(), "/bin".to_owned()), ("R9_LIVE_GEN".to_owned(), "2".to_owned())]
    );
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].contains("env.seed:2:"), "{lines:?}");
    assert!(lines[1].contains("env.seed:4:"), "{lines:?}");
    assert!(lines[2].contains("env.seed:5:"), "{lines:?}");
}

#[test]
fn the_timezone_is_taken_from_the_root_s_zone_or_left_as_init_set_it() {
    let mut lines = Vec::new();
    let mut files = FakeFiles {
        files: vec![("timezone", "EST -18000 EDT -14400\n")],
        zones: vec![("EST -18000 EDT -14400", "EST -18000 EDT -14400\n")],
        ..Default::default()
    };
    lines.extend(apply_into(&mut files, "/cfg/r9/generations/gen-0001"));
    assert_eq!(files.env, [("timezone".to_owned(), "EST -18000 EDT -14400\n".to_owned())]);
    assert!(lines.is_empty(), "{lines:?}");

    let mut lines = Vec::new();
    let mut files =
        FakeFiles { files: vec![("timezone", "America/New_York\n")], ..Default::default() };
    lines.extend(apply_into(&mut files, "/cfg/r9/generations/gen-0001"));
    assert!(files.env.is_empty());
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("America/New_York")
            && lines[0].contains("/adm/timezone/America/New_York"),
        "{lines:?}"
    );

    // No timezone file is no word.
    let mut lines = Vec::new();
    lines.extend(apply_into(&mut FakeFiles::default(), "/cfg/r9/generations/gen-0001"));
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
fn namespace_extra_is_applied_to_the_name_space_and_its_failures_are_said() {
    let mut files = FakeFiles {
        files: vec![("namespace.extra", "# a comment\nbind -b /usr /n/usr\n")],
        namespace_errors: vec!["x:2: bind: no".to_owned()],
        ..Default::default()
    };
    let mut lines = Vec::new();
    lines.extend(apply_into(&mut files, "/cfg/r9/generations/gen-0003"));
    assert_eq!(files.namespace, ["/cfg/r9/generations/gen-0003/svc/namespace.extra".to_owned()]);
    assert_eq!(lines, ["r9-sup: namespace.extra: x:2: bind: no".to_owned()]);

    // Blank, it is not read at all.
    let mut files =
        FakeFiles { files: vec![("namespace.extra", "\n# nothing\n")], ..Default::default() };
    let mut lines = Vec::new();
    lines.extend(apply_into(&mut files, "/g"));
    assert!(files.namespace.is_empty());
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
fn plan9_ini_frag_is_not_read_and_a_missing_svc_file_is_no_failure() {
    let mut files = FakeFiles {
        files: vec![("plan9.ini.frag", "bootargs=fossil!#S/sdF0/data\n")],
        ..Default::default()
    };
    let mut lines = Vec::new();
    lines.extend(apply_into(&mut files, "/g"));
    assert!(lines.is_empty(), "{lines:?}");
    assert!(files.env.is_empty() && files.namespace.is_empty());
}

#[test]
fn the_svc_files_are_applied_between_the_pre_activation_hooks_and_the_scripts() {
    /// Says "hook" for the phase of each hook file it is given.
    struct Tracing<'a>(&'a RefCell<Vec<String>>);
    impl HookRunner for Tracing<'_> {
        fn run(&mut self, path: &str) -> String {
            let phase = ["preActivationCommands", "activationScripts", "postBootCommands"]
                .into_iter()
                .find(|part| path.contains(part))
                .unwrap_or("?");
            self.0.borrow_mut().push(format!("hook:{phase}"));
            String::new()
        }
    }
    /// Says "svc" when its files are first asked for.
    struct TracingFiles<'a>(&'a RefCell<Vec<String>>);
    impl ServiceFiles for TracingFiles<'_> {
        fn service_file(&self, _path: &str) -> Option<String> {
            let mut said = self.0.borrow_mut();
            if !said.iter().any(|entry| entry == "svc") {
                said.push("svc".to_owned());
            }
            None
        }
        fn set_env(&mut self, _name: &str, _value: &str) -> Result<(), String> {
            Ok(())
        }
        fn add_namespace(&mut self, _path: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn timezone(&self, _zone: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
    }

    let (mut state, mut system) = fresh();
    let hooks = hooks_of(HOOKS);
    let said = RefCell::new(Vec::new());
    let mut runner = Tracing(&said);
    let mut files = TracingFiles(&said);
    let mut out = |line: &str| {
        if line.starts_with("r9-sup: OK") {
            said.borrow_mut().push("units".to_owned());
        }
    };
    activate(&mut state, &mut system, &mut files, &hooks, &mut runner, "gen-0001", &mut out)
        .unwrap();
    assert_eq!(
        said.into_inner(),
        [
            "hook:preActivationCommands",
            "svc",
            "hook:activationScripts",
            "hook:activationScripts",
            "units",
            "hook:postBootCommands",
        ]
    );
}
