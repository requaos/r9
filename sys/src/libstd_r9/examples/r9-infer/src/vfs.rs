//! The synthetic `/mnt/llm` 9P2000 namespace.
//!
//! ```text
//! /mnt/llm/ctl                  server controls (load, stages, temperature)
//! /mnt/llm/status               what the server holds
//! /mnt/llm/models               the loaded model
//! /mnt/llm/<session>/prompt     write text: it runs inference
//! /mnt/llm/<session>/output     read the generated text
//! /mnt/llm/<session>/ctl        session temperature, max_tokens, stages
//! ```
//!
//! Walking to an unknown name under the root creates that session.  A
//! session's `prompt` write is a complete turn: the engine resets its KV
//! cache, runs the configured pipeline and replaces `output`.

use std::collections::BTreeMap;
use std::sync::Arc;

use crypto::mac::blake3_hash;
use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};
use r9_rbac::PermMask;

use crate::gguf::GgufFile;
use crate::guardrail::{
    GuardrailError, GuardedInference, InferenceLimits, InferenceScope, PrincipalCapability,
    PrincipalKey,
};
use crate::model::{CpuBackend, GenerationConfig, InferError, LlamaConfig, ModelWeights, Sampler};
use crate::pipeline::Pipeline;
use crate::tokenizer::Tokenizer;

/// The server's default token budget for one turn.
pub const DEFAULT_MAX_TOKENS: usize = 16;
/// The server's default pipeline width.
pub const DEFAULT_STAGES: usize = 1;

/// A loaded model and its tokenizer.
#[derive(Clone)]
pub struct ModelRuntime {
    /// The dequantized weights.
    pub weights: Arc<ModelWeights>,
    /// The vocabulary.
    pub tokenizer: Arc<Tokenizer>,
    /// A human-readable name for `models`.
    pub label: String,
}

impl ModelRuntime {
    /// The deterministic demo model: two layers, byte vocabulary.
    pub fn demo() -> Result<ModelRuntime, InferError> {
        let config = LlamaConfig {
            n_layers: 2,
            n_heads: 2,
            n_kv_heads: 1,
            hidden: 8,
            ffn: 16,
            vocab: 256,
            max_seq: 128,
            norm_eps: 1e-5,
            rope_theta: 10_000.0,
        };
        let weights = ModelWeights::synthetic(config, 0x5eed_1234)?;
        Ok(ModelRuntime {
            weights: Arc::new(weights),
            tokenizer: Arc::new(Tokenizer::byte_level_demo()),
            label: format!("demo {}", config.n_layers),
        })
    }

    /// A model and tokenizer read from a GGUF file.
    pub fn from_gguf(file: &GgufFile, label: String) -> Result<ModelRuntime, InferError> {
        let weights = ModelWeights::from_gguf(file)?;
        let tokenizer =
            Tokenizer::from_gguf(file).map_err(|error| InferError::Config(error.to_string()))?;
        Ok(ModelRuntime { weights: Arc::new(weights), tokenizer: Arc::new(tokenizer), label })
    }
}

/// Where a fid points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// The namespace root.
    Root,
    /// The server's control file.
    Ctl,
    /// The status file.
    Status,
    /// The loaded-model file.
    Models,
    /// A session directory.
    Session(String),
    /// A session's prompt file.
    Prompt(String),
    /// A session's output file.
    Output(String),
    /// A session's control file.
    SessionCtl(String),
}

impl Node {
    fn session(&self) -> Option<&str> {
        match self {
            Node::Session(name)
            | Node::Prompt(name)
            | Node::Output(name)
            | Node::SessionCtl(name) => Some(name),
            _ => None,
        }
    }
}

/// A fid's namespace state.
#[derive(Clone, Debug, Default)]
pub struct Aux {
    /// The node the fid points at.
    pub node: Option<Node>,
}

/// One conversation's inference controls and buffers.
#[derive(Clone, Debug)]
pub struct Session {
    index: u64,
    prompt: Vec<u8>,
    output: Vec<u8>,
    temperature: f32,
    max_tokens: usize,
    stages: usize,
    turns: u64,
}

/// The `/mnt/llm` server.
///
/// The handler fails closed unless it is configured with a sealed-transport
/// bridge key and bound to a verified [`PrincipalCapability`] from that
/// bridge. `Tattach`'s `uname` is ignored for identity and control decisions.
pub struct LlmServer {
    runtime: Option<ModelRuntime>,
    default_temperature: f32,
    default_max_tokens: usize,
    default_stages: usize,
    sessions: BTreeMap<(PrincipalKey, String), Session>,
    next_session: u64,
    guardrails: Option<GuardedInference>,
    bound_capability: Option<PrincipalCapability>,
}

impl Default for LlmServer {
    fn default() -> LlmServer {
        LlmServer::new(None)
    }
}

fn vfs_ename(error: GuardrailError) -> String {
    match error {
        GuardrailError::MissingCapability | GuardrailError::InvalidCapability => {
            "permission denied: missing bridge capability".to_owned()
        }
        GuardrailError::InvalidIdentity => "permission denied: invalid identity".to_owned(),
        GuardrailError::ScopeDenied => "permission denied: scope".to_owned(),
        GuardrailError::StalePolicySequence => "stale policy sequence".to_owned(),
        GuardrailError::UnauthorizedModelControl => {
            "permission denied: model control".to_owned()
        }
        GuardrailError::PermissionDenied => "permission denied".to_owned(),
        GuardrailError::SessionLimitExceeded => "session limit exceeded".to_owned(),
        GuardrailError::PrincipalLimitExceeded => "principal limit exceeded".to_owned(),
        GuardrailError::SessionNotFound | GuardrailError::ForeignSession => {
            "no such session".to_owned()
        }
        GuardrailError::InvalidSessionName => "bad session name".to_owned(),
        GuardrailError::PromptEmpty => "empty prompt".to_owned(),
        GuardrailError::PromptTooLarge => "prompt too large".to_owned(),
        GuardrailError::OutputTooLarge => "output too large".to_owned(),
        GuardrailError::TokenBudgetExceeded => "token budget exceeded".to_owned(),
        GuardrailError::InvalidTokenRequest => "invalid token request".to_owned(),
        GuardrailError::ModelNotLoaded => "no model loaded".to_owned(),
        GuardrailError::InvalidModelLabel => "invalid model label".to_owned(),
    }
}

fn remote_scope(cap: Option<&PrincipalCapability>) -> std::result::Result<(), GuardrailError> {
    let cap = cap.ok_or(GuardrailError::MissingCapability)?;
    if cap.scope() != InferenceScope::RemoteLlm {
        return Err(GuardrailError::ScopeDenied);
    }
    Ok(())
}

impl LlmServer {
    /// A server over an optional runtime. Without [`Self::with_guardrails`] and
    /// a bound capability the handler fails closed.
    pub fn new(runtime: Option<ModelRuntime>) -> LlmServer {
        LlmServer {
            runtime,
            default_temperature: 0.0,
            default_max_tokens: DEFAULT_MAX_TOKENS,
            default_stages: DEFAULT_STAGES,
            sessions: BTreeMap::new(),
            next_session: 0,
            guardrails: None,
            bound_capability: None,
        }
    }

    /// A server with the deterministic demo model loaded.
    pub fn demo() -> std::result::Result<LlmServer, InferError> {
        Ok(LlmServer::new(Some(ModelRuntime::demo()?)))
    }

    /// Configure the sealed-transport capability bridge and admission limits.
    pub fn with_guardrails(mut self, bridge_key: [u8; 32], limits: InferenceLimits) -> Self {
        let label = self.runtime.as_ref().map(|runtime| runtime.label.clone());
        let mut guardrails = GuardedInference::new(bridge_key, limits);
        if let Some(label) = label {
            guardrails.preload_model_label(&label);
        }
        self.guardrails = Some(guardrails);
        self
    }

    /// Bind this connection's verified sealed-transport capability. The
    /// capability is re-verified on every operation.
    pub fn bind_capability(&mut self, capability: PrincipalCapability) {
        self.bound_capability = Some(capability);
    }

    pub fn clear_capability(&mut self) {
        self.bound_capability = None;
    }

    /// The loaded runtime, if any.
    pub fn runtime(&self) -> Option<&ModelRuntime> {
        self.runtime.as_ref()
    }

    fn guard(&self) -> std::result::Result<&GuardedInference, GuardrailError> {
        self.guardrails.as_ref().ok_or(GuardrailError::MissingCapability)
    }

    fn guard_mut(&mut self) -> std::result::Result<&mut GuardedInference, GuardrailError> {
        self.guardrails.as_mut().ok_or(GuardrailError::MissingCapability)
    }

    fn require_bound_cap(&self) -> std::result::Result<PrincipalKey, GuardrailError> {
        let cap = self.bound_capability;
        let guard = self.guard()?;
        let verified = guard.verify(cap.as_ref())?;
        remote_scope(Some(verified))?;
        Ok(verified.key())
    }

    fn read_key(&self, cap: Option<&PrincipalCapability>) -> Option<PrincipalKey> {
        let guardrails = self.guardrails.as_ref()?;
        let verified = guardrails.verify(cap).ok()?;
        if verified.scope() != InferenceScope::RemoteLlm {
            return None;
        }
        Some(verified.key())
    }

    /// Create a session for an authenticated principal by name.
    pub fn create_session(
        &mut self,
        cap: Option<&PrincipalCapability>,
        name: &str,
    ) -> Result<()> {
        remote_scope(cap).map_err(vfs_ename)?;
        let key = {
            let guard = self.guard_mut().map_err(vfs_ename)?;
            guard.create_session(cap, name).map_err(vfs_ename)?;
            guard.verify(cap).map_err(vfs_ename)?.key()
        };
        self.ensure_session(key, name)
    }

    /// Replace a session's prompt and run one bounded turn.
    pub fn submit_prompt(
        &mut self,
        cap: Option<&PrincipalCapability>,
        name: &str,
        prompt: &[u8],
        requested_tokens: usize,
    ) -> Result<()> {
        remote_scope(cap).map_err(vfs_ename)?;
        let key = {
            let guard = self.guard_mut().map_err(vfs_ename)?;
            guard.create_session(cap, name).map_err(vfs_ename)?;
            guard
                .submit_prompt(cap, name, prompt, requested_tokens)
                .map_err(vfs_ename)?;
            guard.verify(cap).map_err(vfs_ename)?.key()
        };
        self.ensure_session(key, name)?;
        {
            let session = self
                .sessions
                .get_mut(&(key, name.to_owned()))
                .ok_or_else(|| format!("no session {name}"))?;
            session.prompt.clear();
            session.prompt.extend_from_slice(prompt);
            session.max_tokens = requested_tokens;
        }
        self.run_turn_for(key, name)
    }

    /// A session's last output, only for its owning verified principal.
    pub fn session_output(
        &self,
        cap: Option<&PrincipalCapability>,
        name: &str,
    ) -> Option<&[u8]> {
        let key = self.read_key(cap)?;
        self.session(key, name).map(|session| session.output.as_slice())
    }

    /// A session's prompt bytes, only for its owning verified principal.
    pub fn session_prompt(
        &self,
        cap: Option<&PrincipalCapability>,
        name: &str,
    ) -> Option<&[u8]> {
        let key = self.read_key(cap)?;
        self.session(key, name).map(|session| session.prompt.as_slice())
    }

    /// A session's completed turns, only for its owning verified principal.
    pub fn session_turns(
        &self,
        cap: Option<&PrincipalCapability>,
        name: &str,
    ) -> Option<u64> {
        let key = self.read_key(cap)?;
        self.session(key, name).map(|session| session.turns)
    }

    /// How many sessions exist across all principals (bounded by limits).
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    fn session(&self, key: PrincipalKey, name: &str) -> Option<&Session> {
        self.sessions.get(&(key, name.to_owned()))
    }

    fn session_mut(&mut self, key: PrincipalKey, name: &str) -> Result<&mut Session> {
        self.sessions
            .get_mut(&(key, name.to_owned()))
            .ok_or_else(|| format!("no session {name}"))
    }

    fn ensure_session(&mut self, key: PrincipalKey, name: &str) -> Result<()> {
        if !valid_session_name(name) {
            return Err("bad session name".into());
        }
        if !self.sessions.contains_key(&(key, name.to_owned())) {
            let index = self.next_session;
            self.next_session += 1;
            self.sessions.insert(
                (key, name.to_owned()),
                Session {
                    index,
                    prompt: Vec::new(),
                    output: Vec::new(),
                    temperature: self.default_temperature,
                    max_tokens: self.default_max_tokens,
                    stages: self.default_stages,
                    turns: 0,
                },
            );
        }
        Ok(())
    }

    fn require_owned(
        &self,
        key: PrincipalKey,
        name: &str,
    ) -> std::result::Result<(), GuardrailError> {
        let guard = self.guard()?;
        let cap = self.bound_capability;
        let sessions = guard.list_sessions(cap.as_ref())?;
        if sessions.iter().any(|session| session.name == name && session.owner == key) {
            Ok(())
        } else {
            Err(GuardrailError::SessionNotFound)
        }
    }

    fn root_ctl(
        &mut self,
        cap: Option<&PrincipalCapability>,
        text: &str,
    ) -> Result<String> {
        {
            let guard = self.guard().map_err(vfs_ename)?;
            guard.require_model_control(cap).map_err(vfs_ename)?;
        }
        let mut replies = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut words = line.split_ascii_whitespace();
            let Some(command) = words.next() else { continue };
            match command {
                "load" => {
                    let path = words.next().ok_or("load needs a GGUF path")?;
                    let bytes = std::fs::read(path).map_err(|error| format!("{path}: {error}"))?;
                    let file = GgufFile::parse(&bytes).map_err(|error| error.to_string())?;
                    let runtime = ModelRuntime::from_gguf(&file, path.to_owned())
                        .map_err(|error| error.to_string())?;
                    let label = runtime.label.clone();
                    self.guard_mut()
                        .map_err(vfs_ename)?
                        .load_model(cap, &label)
                        .map_err(vfs_ename)?;
                    self.runtime = Some(runtime);
                    replies.push(format!("loaded {path}"));
                }
                "demo" => {
                    let runtime = ModelRuntime::demo().map_err(|error| error.to_string())?;
                    self.guard_mut()
                        .map_err(vfs_ename)?
                        .load_model(cap, "demo")
                        .map_err(vfs_ename)?;
                    self.runtime = Some(runtime);
                    replies.push("loaded demo".to_owned());
                }
                "unload" => {
                    self.guard_mut()
                        .map_err(vfs_ename)?
                        .reset_model(cap)
                        .map_err(vfs_ename)?;
                    self.runtime = None;
                    replies.push("model unloaded".to_owned());
                }
                "stages" => {
                    let value = words
                        .next()
                        .ok_or("stages needs a count")?
                        .parse::<usize>()
                        .map_err(|_| "stages needs a count")?;
                    if value == 0 {
                        return Err("stages must be positive".into());
                    }
                    self.default_stages = value;
                    replies.push(format!("stages {value}"));
                }
                "temperature" => {
                    let value = words
                        .next()
                        .ok_or("temperature needs a value")?
                        .parse::<f32>()
                        .map_err(|_| "temperature needs a number")?;
                    if !(value.is_finite() && value >= 0.0) {
                        return Err("temperature must be a finite non-negative number".into());
                    }
                    self.default_temperature = value;
                    replies.push(format!("temperature {value}"));
                }
                "max_tokens" => {
                    let value = words
                        .next()
                        .ok_or("max_tokens needs a count")?
                        .parse::<usize>()
                        .map_err(|_| "max_tokens needs a count")?;
                    self.default_max_tokens = value;
                    replies.push(format!("max_tokens {value}"));
                }
                "reset" => {
                    let key = self
                        .guard()
                        .map_err(vfs_ename)?
                        .authorize(cap)
                        .map_err(vfs_ename)?;
                    let _ = self
                        .guard_mut()
                        .map_err(vfs_ename)?
                        .reset_sessions(cap)
                        .map_err(vfs_ename)?;
                    self.sessions.retain(|(owner, _), _| *owner != key);
                    replies.push("sessions cleared".to_owned());
                }
                other => return Err(format!("unknown ctl command {other}")),
            }
        }
        Ok(replies.join("\n") + if replies.is_empty() { "" } else { "\n" })
    }

    fn session_ctl(&mut self, key: PrincipalKey, name: &str, text: &str) -> Result<String> {
        let mut replies = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut words = line.split_ascii_whitespace();
            let Some(command) = words.next() else { continue };
            let session = self.session_mut(key, name)?;
            match command {
                "temperature" => {
                    let value = words
                        .next()
                        .ok_or("temperature needs a value")?
                        .parse::<f32>()
                        .map_err(|_| "temperature needs a number")?;
                    if !(value.is_finite() && value >= 0.0) {
                        return Err("temperature must be a finite non-negative number".into());
                    }
                    session.temperature = value;
                    replies.push(format!("temperature {value}"));
                }
                "max_tokens" => {
                    let value = words
                        .next()
                        .ok_or("max_tokens needs a count")?
                        .parse::<usize>()
                        .map_err(|_| "max_tokens needs a count")?;
                    session.max_tokens = value;
                    replies.push(format!("max_tokens {value}"));
                }
                "stages" => {
                    let value = words
                        .next()
                        .ok_or("stages needs a count")?
                        .parse::<usize>()
                        .map_err(|_| "stages needs a count")?;
                    if value == 0 {
                        return Err("stages must be positive".into());
                    }
                    session.stages = value;
                    replies.push(format!("stages {value}"));
                }
                other => return Err(format!("unknown session ctl command {other}")),
            }
        }
        Ok(replies.join("\n") + if replies.is_empty() { "" } else { "\n" })
    }

    /// Run one turn for an already-admitted session and replace its output.
    fn run_turn_for(&mut self, key: PrincipalKey, name: &str) -> Result<()> {
        let runtime = self.runtime.clone().ok_or("no model loaded")?;
        let session = self
            .session(key, name)
            .ok_or_else(|| format!("no session {name}"))?;
        let prompt = String::from_utf8_lossy(&session.prompt).into_owned();
        let ids = runtime.tokenizer.encode(&prompt, true);
        if ids.is_empty() {
            return Err("the prompt encodes to nothing".into());
        }
        let stages = session.stages;
        let temperature = session.temperature;
        let max_tokens = session.max_tokens;
        let seed = turn_seed(&prompt, session.index, session.turns);
        let model = Arc::clone(&runtime.weights);
        let mut pipeline = if stages <= 1 {
            Pipeline::single(model, Box::new(CpuBackend))
        } else {
            Pipeline::split_cpu(model, stages)
        }
        .map_err(|error| error.to_string())?;
        let mut generation =
            GenerationConfig { max_tokens, sampler: Sampler { temperature, top_p: 1.0, seed } };
        let generated = pipeline
            .generate(&ids, &mut generation, runtime.tokenizer.eos())
            .map_err(|error| error.to_string())?;
        let text = runtime.tokenizer.decode(&generated);
        if let Some(guardrails) = self.guardrails.as_ref()
            && text.len() > guardrails.limits().max_output_bytes
        {
            return Err("output too large".into());
        }
        let session = self.session_mut(key, name)?;
        session.output = text.into_bytes();
        session.turns += 1;
        Ok(())
    }

    fn status_text(&self, key: PrincipalKey) -> String {
        let mut out = String::from("r9-infer /mnt/llm\n");
        match &self.runtime {
            Some(runtime) => {
                let config = runtime.weights.config;
                out.push_str(&format!("model: {}\n", runtime.label));
                out.push_str(&format!(
                    "config: layers={} heads={} kv_heads={} hidden={} ffn={} vocab={} max_seq={}\n",
                    config.n_layers,
                    config.n_heads,
                    config.n_kv_heads,
                    config.hidden,
                    config.ffn,
                    config.vocab,
                    config.max_seq
                ));
            }
            None => out.push_str("model: none\n"),
        }
        let own_sessions = self.sessions.keys().filter(|(owner, _)| *owner == key).count();
        out.push_str(&format!(
            "stages: {}\ntemperature: {}\nmax_tokens: {}\nsessions: {}\n",
            self.default_stages,
            self.default_temperature,
            self.default_max_tokens,
            own_sessions
        ));
        out
    }

    fn models_text(&self) -> String {
        match &self.runtime {
            Some(runtime) => {
                let config = runtime.weights.config;
                format!(
                    "{} layers={} vocab={} hidden={}\n",
                    runtime.label, config.n_layers, config.vocab, config.hidden
                )
            }
            None => "none\n".to_owned(),
        }
    }

    fn session_ctl_text(&self, key: PrincipalKey, name: &str) -> Result<String> {
        let session = self
            .session(key, name)
            .ok_or_else(|| format!("no session {name}"))?;
        Ok(format!(
            "temperature {}\nmax_tokens {}\nstages {}\nturns {}\n",
            session.temperature, session.max_tokens, session.stages, session.turns
        ))
    }

    fn qid(&self, key: PrincipalKey, node: &Node) -> Qid {
        let (path, length, dir) = match node {
            Node::Root => (1, 0, true),
            Node::Ctl => (2, self.ctl_text().len(), false),
            Node::Status => (3, self.status_text(key).len(), false),
            Node::Models => (4, self.models_text().len(), false),
            Node::Session(name) => {
                let base = self.session_base(key, name);
                (base, 0, true)
            }
            Node::Prompt(name) => {
                let base = self.session_base(key, name);
                let length = self.session(key, name).map_or(0, |session| session.prompt.len());
                (base + 1, length, false)
            }
            Node::Output(name) => {
                let base = self.session_base(key, name);
                let length = self.session(key, name).map_or(0, |session| session.output.len());
                (base + 2, length, false)
            }
            Node::SessionCtl(name) => {
                let base = self.session_base(key, name);
                let length = self
                    .session_ctl_text(key, name)
                    .map_or(0, |text| text.len());
                (base + 3, length, false)
            }
        };
        let length = u32::try_from(length).unwrap_or(u32::MAX);
        let kind = if dir { Qid::QTDIR } else { Qid::QTFILE };
        Qid::new(kind, length, path)
    }

    fn session_base(&self, key: PrincipalKey, name: &str) -> u64 {
        let index = self.session(key, name).map_or(1, |session| session.index);
        0x1000 + index * 4
    }

    fn ctl_text(&self) -> String {
        "load <gguf path>\ndemo\nunload\nstages <n>\ntemperature <f32>\nmax_tokens <n>\nreset\n"
            .to_owned()
    }

    fn stat_for(&self, key: PrincipalKey, node: &Node) -> Stat {
        let (name, mode) = match node {
            Node::Root => (b"llm".to_vec(), DMDIR | 0o555),
            Node::Ctl => (b"ctl".to_vec(), 0o666),
            Node::Status => (b"status".to_vec(), 0o444),
            Node::Models => (b"models".to_vec(), 0o444),
            Node::Session(name) => (name.as_bytes().to_vec(), DMDIR | 0o555),
            Node::Prompt(_) => (b"prompt".to_vec(), 0o666),
            Node::Output(_) => (b"output".to_vec(), 0o444),
            Node::SessionCtl(_) => (b"ctl".to_vec(), 0o666),
        };
        let qid = self.qid(key, node);
        let length = i64::from(qid.vers);
        Stat {
            r#type: 0,
            dev: 0,
            qid,
            mode,
            atime: 0,
            mtime: 0,
            length,
            name,
            uid: b"llm".to_vec(),
            gid: b"llm".to_vec(),
            muid: b"llm".to_vec(),
        }
    }

    fn list_stats(&self, key: PrincipalKey, nodes: &[Node]) -> Vec<u8> {
        let mut out = Vec::new();
        for node in nodes {
            if let Some(bytes) = self.stat_for(key, node).to_vec() {
                out.extend_from_slice(&bytes);
            }
        }
        out
    }

    fn read_node(&self, key: PrincipalKey, node: &Node) -> Result<Vec<u8>> {
        match node {
            Node::Root => {
                let mut children = vec![Node::Ctl, Node::Status, Node::Models];
                for (_, name) in self.sessions.keys().filter(|(owner, _)| *owner == key) {
                    children.push(Node::Session(name.clone()));
                }
                Ok(self.list_stats(key, &children))
            }
            Node::Session(name) => Ok(self.list_stats(
                key,
                &[
                    Node::Prompt(name.clone()),
                    Node::Output(name.clone()),
                    Node::SessionCtl(name.clone()),
                ],
            )),
            Node::Ctl => Ok(self.ctl_text().into_bytes()),
            Node::Status => Ok(self.status_text(key).into_bytes()),
            Node::Models => Ok(self.models_text().into_bytes()),
            Node::Prompt(name) => {
                Ok(self.session(key, name).map_or_else(Vec::new, |s| s.prompt.clone()))
            }
            Node::Output(name) => {
                Ok(self.session(key, name).map_or_else(Vec::new, |s| s.output.clone()))
            }
            Node::SessionCtl(name) => self.session_ctl_text(key, name).map(String::into_bytes),
        }
    }
}

fn valid_session_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn turn_seed(prompt: &str, session: u64, turn: u64) -> u64 {
    let mut input = Vec::with_capacity(prompt.len() + 16);
    input.extend_from_slice(&session.to_le_bytes());
    input.extend_from_slice(&turn.to_le_bytes());
    input.extend_from_slice(prompt.as_bytes());
    let digest = blake3_hash(&input);
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

fn slice_read(data: &[u8], offset: i64, buf: &mut [u8]) -> Result<usize> {
    let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
    if offset > data.len() {
        return Err("bad offset".into());
    }
    let len = (data.len() - offset).min(buf.len());
    buf[..len].copy_from_slice(&data[offset..offset + len]);
    Ok(len)
}

impl Handler for LlmServer {
    type Aux = Aux;

    fn name(&self) -> &str {
        "r9-infer"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        let key = self.require_bound_cap().map_err(vfs_ename)?;
        fid.aux = Some(Aux { node: Some(Node::Root) });
        Ok(self.qid(key, &Node::Root))
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let key = self.require_bound_cap().map_err(vfs_ename)?;
        let name = std::str::from_utf8(name).map_err(|_| "bad name".to_string())?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| "unknown fid".to_string())?;
        let next = match node {
            Node::Root => match name {
                "ctl" => Node::Ctl,
                "status" => Node::Status,
                "models" => Node::Models,
                other => {
                    let cap = self.bound_capability;
                    self.guard_mut()
                        .map_err(vfs_ename)?
                        .create_session(cap.as_ref(), other)
                        .map_err(vfs_ename)?;
                    self.ensure_session(key, other)?;
                    Node::Session(other.to_owned())
                }
            },
            Node::Session(session) => {
                self.require_owned(key, &session).map_err(vfs_ename)?;
                match name {
                    "prompt" => Node::Prompt(session),
                    "output" => Node::Output(session),
                    "ctl" => Node::SessionCtl(session),
                    _ => return Err("no such file".into()),
                }
            }
            _ => return Err("not a directory".into()),
        };
        let qid = self.qid(key, &next);
        fid.aux = Some(Aux { node: Some(next) });
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let key = self.require_bound_cap().map_err(vfs_ename)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| "unknown fid".to_string())?;
        if let Some(name) = node.session() {
            self.require_owned(key, name).map_err(vfs_ename)?;
        }
        let access = mode & 3;
        let allowed = match node {
            Node::Root | Node::Session(_) => access == r9_9p::OREAD,
            Node::Ctl | Node::SessionCtl(_) => true,
            Node::Prompt(_) => access != r9_9p::OREAD,
            Node::Output(_) => access != r9_9p::OWRITE,
            Node::Status | Node::Models => access == r9_9p::OREAD,
        };
        if !allowed {
            return Err("permission denied".into());
        }
        Ok((self.qid(key, &node), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let key = self.require_bound_cap().map_err(vfs_ename)?;
        let cap = self.bound_capability;
        {
            let guard = self.guard().map_err(vfs_ename)?;
            guard
                .require_permission(cap.as_ref(), PermMask::READ)
                .map_err(vfs_ename)?;
        }
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| "unknown fid".to_string())?;
        if let Some(name) = node.session() {
            self.require_owned(key, name).map_err(vfs_ename)?;
        }
        if let Node::Output(name) = &node {
            self.guard()
                .map_err(vfs_ename)?
                .read_output(cap.as_ref(), name)
                .map_err(vfs_ename)?;
        }
        let data = self.read_node(key, &node)?;
        slice_read(&data, offset, buf)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        let key = self.require_bound_cap().map_err(vfs_ename)?;
        let cap = self.bound_capability;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| "unknown fid".to_string())?;
        let count = u32::try_from(data.len()).map_err(|_| "write is too long".to_string())?;
        match node {
            Node::Ctl => {
                let text = std::str::from_utf8(data).map_err(|_| "ctl is not UTF-8".to_string())?;
                self.root_ctl(cap.as_ref(), text)?;
                Ok(count)
            }
            Node::SessionCtl(name) => {
                self.require_owned(key, &name).map_err(vfs_ename)?;
                let text = std::str::from_utf8(data).map_err(|_| "ctl is not UTF-8".to_string())?;
                self.session_ctl(key, &name, text)?;
                Ok(count)
            }
            Node::Prompt(name) => {
                self.require_owned(key, &name).map_err(vfs_ename)?;
                let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
                let existing = self
                    .session(key, &name)
                    .ok_or_else(|| format!("no session {name}"))?;
                if offset != 0 && offset != existing.prompt.len() {
                    return Err("bad offset".into());
                }
                let requested_tokens = existing.max_tokens;
                let mut candidate = if offset == 0 {
                    Vec::new()
                } else {
                    existing.prompt.clone()
                };
                candidate.extend_from_slice(data);
                self.submit_prompt(cap.as_ref(), &name, &candidate, requested_tokens)?;
                Ok(count)
            }
            _ => Err("write prohibited".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        let key = self.require_bound_cap().map_err(vfs_ename)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.as_ref())
            .ok_or_else(|| "unknown fid".to_string())?;
        if let Some(name) = node.session() {
            self.require_owned(key, name).map_err(vfs_ename)?;
        }
        Ok(self.stat_for(key, node))
    }
}
