use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const BOOTSTRAP: &str = "[mem-bootstrap-v2]: call Noema recall_context at startup with task-relevant queries, include_preferences=true, record_usage=false, and no known revision. Retain preferences_revision alongside the returned preference bodies. On later recall_context calls, send known_preferences_revision only while those bodies remain available in the same model context. preferences_unchanged=true means retain the previous preference view; preferences_unchanged=false with a revision means replace it, including an empty array. Task searches still run. Omit the revision after a new session, compaction/context loss, a cortex or server change, or a body-limit change unless the matching view has explicitly been restored. Application memory alone is insufficient. If a server returns no revision, use its full response and do not reuse an older token. If recall_context is unavailable, call get_instructions and follow its startup policy. Surface tool failures explicitly.";

/// Oh My Pi prefixes MCP tools as `mcp__{server}_{tool}`, so the bootstrap rule
/// must name `mcp__noema_recall_context` / `mcp__noema_get_instructions`. The
/// trailing note keeps small local models from probing tools or reaching for a
/// built-in such as `manage_skill` during bootstrap.
const OHMYPI_BOOTSTRAP: &str = "[mem-bootstrap-v2]: call mcp__noema_recall_context at startup with task-relevant queries, include_preferences=true, record_usage=false, and no known revision. Retain preferences_revision alongside the returned preference bodies. On later mcp__noema_recall_context calls, send known_preferences_revision only while those bodies remain available in the same model context. preferences_unchanged=true means retain the previous preference view; preferences_unchanged=false with a revision means replace it, including an empty array. Task searches still run. Omit the revision after a new session, compaction/context loss, a cortex or server change, or a body-limit change unless the matching view has explicitly been restored. Application memory alone is insufficient. If a server returns no revision, use its full response and do not reuse an older token. If mcp__noema_recall_context is unavailable, call mcp__noema_get_instructions and follow its startup policy. Surface tool failures explicitly. Do not probe tools and do not call manage_skill for bootstrap.";

/// The Oh My Pi rule shipped before tool names were prefixed for Oh My Pi.
/// Existing installs carry this exact text; it is recognized as stock so an
/// upgrade rewrites it in place instead of reporting drift.
const LEGACY_OHMYPI_RULE: &str = "---\ndescription: Load Noema memory policy for every Oh My Pi agent session\nalwaysApply: true\n---\n\n[mem-bootstrap-v2]: call Noema recall_context at startup with task-relevant queries, include_preferences=true, record_usage=false, and no known revision. Retain preferences_revision alongside the returned preference bodies. On later recall_context calls, send known_preferences_revision only while those bodies remain available in the same model context. preferences_unchanged=true means retain the previous preference view; preferences_unchanged=false with a revision means replace it, including an empty array. Task searches still run. Omit the revision after a new session, compaction/context loss, a cortex or server change, or a body-limit change unless the matching view has explicitly been restored. Application memory alone is insufficient. If a server returns no revision, use its full response and do not reuse an older token. If recall_context is unavailable, call get_instructions and follow its startup policy. Surface tool failures explicitly.\n";
const CODEX_START: &str = "# >>> noema integrate codex v1";
const CODEX_END: &str = "# <<< noema integrate codex v1";
const CODEX_CONTINUITY_PROFILE_MARKER: &str = "noema-managed-codex-continuity-v1";
const CODEX_CONTINUITY_PROFILE_NAME: &str = "noema-continuity";
const CODEX_PREFETCH_MARKER: &str = "noema-managed-codex-prefetch-v1";
const CODEX_PREFERENCE_MARKER: &str = "noema-managed-codex-preferences-v1";
const CODEX_PREFETCH_TIMEOUT_SECS: u64 = 15;
const CODEX_PREFETCH_CONTEXT_LIMIT: u64 = 2_500;
const CODEX_PREFERENCE_CONTEXT_LIMIT: u64 = 32_000;
const CODEX_PREFERENCE_LIMIT: u64 = 24;
const CLAUDE_HOOK_MARKER: &str = "noema-managed-session-bootstrap-v1";
const CURSOR_HOOK_COMMAND: &str = "./hooks/noema-bootstrap.sh";
const CURSOR_HOOK_MARKER: &str = "noema-managed-cursor-bootstrap-v2";
const CURSOR_HOOK_TIMEOUT_SECS: u64 = 15;
const CURSOR_PREFERENCE_BANNER: &str = "[noema-user-preferences-v1]";
const LEGACY_OPENCODE_PLUGIN_V1: &str = r#"import type { Plugin } from "@opencode-ai/plugin"

const bootstrap =
  "[mem-bootstrap-v1]: read and follow ~/.config/noema/noema-memory.md at session start (canonical Memory policy). Surface tool failures explicitly."

export const NoemaSessionBootstrap: Plugin = async () => ({
  "experimental.chat.system.transform": async (_input, output) => {
    output.system.push(bootstrap)
  },
})
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Codex,
    ClaudeCode,
    Cursor,
    OpenCode,
    OhMyPi,
}

impl Client {
    pub const ALL: [Self; 5] = [
        Self::Codex,
        Self::ClaudeCode,
        Self::Cursor,
        Self::OpenCode,
        Self::OhMyPi,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::Cursor => "cursor",
            Self::OpenCode => "opencode",
            Self::OhMyPi => "ohmypi",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Codex => "Codex MCP configuration and SessionStart hook",
            Self::ClaudeCode => "Claude Code MCP configuration and SessionStart hook",
            Self::Cursor => "Cursor MCP configuration and local/cloud bootstrap",
            Self::OpenCode => "OpenCode MCP configuration and bootstrap plugin",
            Self::OhMyPi => "Oh My Pi native MCP configuration and startup rule",
        }
    }
}

impl fmt::Display for Client {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Stdio,
    Http,
}

impl Transport {
    pub fn name(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// MCP tool surface selection. HTTP clients pick a role endpoint path; stdio
/// clients pick the same surface through `NOEMA_MCP_TOOL_PROFILE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Everyday agent memory work.
    Agent,
    /// Agent tools plus diagnosis and maintenance.
    Maintainer,
    /// Agent tools plus deliberate memory consolidation.
    Curator,
    /// Cortex identity and event exchange.
    Federation,
    /// Complete interface, including tools added in future versions.
    Full,
}

impl Role {
    pub const ALL: [Self; 5] = [
        Self::Agent,
        Self::Maintainer,
        Self::Curator,
        Self::Federation,
        Self::Full,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Maintainer => "maintainer",
            Self::Curator => "curator",
            Self::Federation => "federation",
            Self::Full => "full",
        }
    }

    /// HTTP endpoint path for this role. `/mcp` is the full interface.
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Full => "/mcp",
            Self::Agent => "/mcp/agent",
            Self::Maintainer => "/mcp/maintainer",
            Self::Curator => "/mcp/curator",
            Self::Federation => "/mcp/federation",
        }
    }

    /// Resolve a URL path to a role. Only the exact documented paths match;
    /// a bare host with no path (`""` or `"/"`) is not a valid role endpoint.
    pub fn from_endpoint(path: &str) -> Option<Self> {
        let path = path.trim_end_matches('/');
        Self::ALL.into_iter().find(|role| role.endpoint() == path)
    }

    /// The full compatibility surface, used when no role is selected.
    pub fn full() -> Self {
        Self::Full
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Debug, Clone)]
pub struct Target {
    pub client: Client,
    pub scope: Scope,
    pub project_root: PathBuf,
    pub home: PathBuf,
    pub xdg_config_home: Option<PathBuf>,
    pub ohmypi_agent_dir: Option<PathBuf>,
}

impl Target {
    pub fn from_environment(client: Client, scope: Scope) -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME is not set")?;
        let cwd = std::env::current_dir().context("resolving current directory")?;
        let ohmypi_agent_dir = if client == Client::OhMyPi && scope == Scope::User {
            Some(ohmypi_agent_dir(&home)?)
        } else {
            None
        };
        Ok(Self {
            client,
            scope,
            project_root: find_project_root(&cwd),
            home,
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            ohmypi_agent_dir,
        })
    }

    fn codex_config(&self) -> PathBuf {
        match self.scope {
            Scope::User => self.home.join(".codex/config.toml"),
            Scope::Project => self.project_root.join(".codex/config.toml"),
        }
    }

    fn codex_hooks(&self) -> PathBuf {
        match self.scope {
            Scope::User => self.home.join(".codex/hooks.json"),
            Scope::Project => self.project_root.join(".codex/hooks.json"),
        }
    }

    fn codex_continuity_profile(&self) -> PathBuf {
        self.codex_config()
            .with_file_name(format!("{CODEX_CONTINUITY_PROFILE_NAME}.config.toml"))
    }

    fn claude_mcp_config(&self) -> PathBuf {
        match self.scope {
            Scope::User => self.home.join(".claude.json"),
            Scope::Project => self.project_root.join(".mcp.json"),
        }
    }

    fn claude_settings(&self) -> PathBuf {
        match self.scope {
            Scope::User => self.home.join(".claude/settings.json"),
            Scope::Project => self.project_root.join(".claude/settings.json"),
        }
    }

    fn opencode_root(&self) -> PathBuf {
        match self.scope {
            Scope::User => self
                .xdg_config_home
                .clone()
                .unwrap_or_else(|| self.home.join(".config"))
                .join("opencode"),
            Scope::Project => self.project_root.join(".opencode"),
        }
    }

    fn opencode_config(&self) -> PathBuf {
        let root = match self.scope {
            Scope::User => self.opencode_root(),
            Scope::Project => self.project_root.clone(),
        };
        let jsonc = root.join("opencode.jsonc");
        let json = root.join("opencode.json");
        if !jsonc.exists() && json.exists() {
            json
        } else {
            jsonc
        }
    }

    fn opencode_plugin(&self) -> PathBuf {
        self.opencode_root()
            .join("plugins/noema-session-bootstrap.ts")
    }

    fn cursor_root(&self) -> PathBuf {
        match self.scope {
            Scope::User => self.home.join(".cursor"),
            Scope::Project => self.project_root.join(".cursor"),
        }
    }

    fn cursor_mcp_config(&self) -> PathBuf {
        self.cursor_root().join("mcp.json")
    }

    fn cursor_hooks(&self) -> PathBuf {
        self.cursor_root().join("hooks.json")
    }

    fn cursor_hook_script(&self) -> PathBuf {
        self.cursor_root().join("hooks/noema-bootstrap.sh")
    }

    fn cursor_rule(&self) -> PathBuf {
        self.cursor_root().join("rules/noema.mdc")
    }

    fn ohmypi_root(&self) -> PathBuf {
        match self.scope {
            Scope::User => self
                .ohmypi_agent_dir
                .clone()
                .unwrap_or_else(|| self.home.join(".omp/agent")),
            Scope::Project => self.project_root.join(".omp"),
        }
    }

    fn ohmypi_mcp_config(&self) -> PathBuf {
        self.ohmypi_root().join("mcp.json")
    }

    fn ohmypi_rule(&self) -> PathBuf {
        self.ohmypi_root().join("rules/noema.md")
    }
}

fn ohmypi_agent_dir(home: &Path) -> Result<PathBuf> {
    let root = home.join(std::env::var_os("PI_CONFIG_DIR").unwrap_or_else(|| ".omp".into()));
    let profile = std::env::var("OMP_PROFILE")
        .or_else(|_| std::env::var("PI_PROFILE"))
        .unwrap_or_default();
    let profile = profile.trim();
    if !profile.is_empty() && profile != "default" {
        let mut components = Path::new(profile).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            bail!("OMP profile must be a single directory name");
        }
        return Ok(root.join("profiles").join(profile).join("agent"));
    }
    Ok(match std::env::var_os("PI_CODING_AGENT_DIR") {
        Some(path) if path == OsStr::new("~") => home.to_owned(),
        Some(path) => {
            let path = PathBuf::from(path);
            match path.strip_prefix("~/") {
                Ok(suffix) => home.join(suffix),
                Err(_) => path,
            }
        }
        None => root.join("agent"),
    })
}

#[derive(Debug, Clone)]
pub struct ConnectionSpec {
    pub cortex: String,
    pub binary: PathBuf,
    pub transport: Transport,
    pub url: Option<String>,
    pub bearer_token_env: Option<String>,
    /// Tool surface selection. `None` means the caller did not choose a role;
    /// the effective role is then derived from the URL (HTTP) or defaults to
    /// the full surface (stdio). HTTP writes the matching endpoint path; stdio
    /// writes `NOEMA_MCP_TOOL_PROFILE` into the generated server entry.
    pub role: Option<Role>,
}

impl ConnectionSpec {
    fn validate(&mut self) -> Result<()> {
        match self.transport {
            Transport::Stdio => {
                if self.url.is_some() {
                    bail!("--url requires --transport http");
                }
                if self.bearer_token_env.is_some() {
                    bail!("--bearer-token-env requires --transport http");
                }
            }
            Transport::Http => {
                self.reconcile_http_role()?;
            }
        }
        if let Some(name) = &self.bearer_token_env
            && !valid_env_name(name)
        {
            bail!("invalid bearer-token environment variable {name:?}");
        }
        Ok(())
    }

    /// Normalize the HTTP URL against the selected role.
    ///
    /// The role is authoritative: when both `--role` and `--url` are given they
    /// must agree, otherwise the command fails instead of silently picking one.
    /// `--url` is required and its path must be one of the documented role
    /// endpoints; `--role` alone cannot derive a URL because the host is part
    /// of the URL. The URL is then rewritten to the canonical role path, so a
    /// trailing slash, query string, fragment, or `user:pass@` userinfo is
    /// never written through as typed.
    fn reconcile_http_role(&mut self) -> Result<()> {
        let url = self
            .url
            .as_deref()
            .context("--transport http requires --url")?;
        let mut parsed = reqwest::Url::parse(url).context("parsing integration URL")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("integration URL must use http or https");
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            bail!("integration URL must not embed credentials; use --bearer-token-env");
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            bail!("integration URL must not carry a query string or fragment");
        }
        let url_role = match Role::from_endpoint(parsed.path()) {
            Some(role) => role,
            None => bail!(
                "integration URL path must be one of {}, not {:?}",
                Role::ALL
                    .iter()
                    .map(|role| role.endpoint())
                    .collect::<Vec<_>>()
                    .join(", "),
                parsed.path()
            ),
        };
        if let Some(role) = self.role
            && role != url_role
        {
            bail!(
                "--role {role} contradicts the URL path {} ({url_role}); pass a matching --url or drop --role",
                url_role.endpoint()
            );
        }
        // The role is authoritative for the written path.
        let role = self.role.unwrap_or(url_role);
        parsed.set_path(role.endpoint());
        self.role = Some(role);
        self.url = Some(parsed.as_str().to_owned());
        Ok(())
    }

    /// The effective role: the explicit choice, else the URL path, else full.
    pub fn effective_role(&self) -> Role {
        self.role.unwrap_or_else(|| {
            self.url
                .as_deref()
                .and_then(|url| reqwest::Url::parse(url).ok())
                .and_then(|url| Role::from_endpoint(url.path()))
                .unwrap_or_else(Role::full)
        })
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub target: Target,
    pub connection: ConnectionSpec,
    pub prefetch: PrefetchInstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefetchInstall {
    Disabled,
    WithManagedMcp,
    Only,
    ContinuityProfile,
}

impl PrefetchInstall {
    fn enabled(self) -> bool {
        self != Self::Disabled
    }
}

impl Request {
    #[allow(clippy::too_many_arguments)]
    pub fn from_environment(
        client: Client,
        scope: Scope,
        cortex: String,
        transport: Transport,
        url: Option<String>,
        bearer_token_env: Option<String>,
        role: Option<Role>,
        prefetch: PrefetchInstall,
    ) -> Result<Self> {
        let mut request = Self {
            target: Target::from_environment(client, scope)?,
            connection: ConnectionSpec {
                cortex,
                binary: std::env::current_exe().context("resolving noema executable")?,
                transport,
                url,
                bearer_token_env,
                role,
            },
            prefetch,
        };
        request.connection.validate()?;
        // Codex stdio builds its TOML table directly and does not wire a tool
        // profile, so an explicit non-full --role there would be silently
        // ignored. Reject it instead of pretending to apply it.
        if client == Client::Codex
            && transport == Transport::Stdio
            && matches!(role, Some(role) if role != Role::Full)
        {
            bail!(
                "--role is not supported for Codex over stdio; use --transport http with a role endpoint URL"
            );
        }
        Ok(request)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Configured,
    UpToDate,
    NotInstalled,
    Drift,
    Conflict,
    Installed,
    Replaced,
    Removed,
    Unchanged,
    WouldInstall,
    WouldReplace,
    WouldRemove,
    /// A component the installer intentionally left alone because the user
    /// customized it. The rest of the install still proceeds.
    Preserved,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Configured => "configured",
            Self::UpToDate => "up to date",
            Self::NotInstalled => "not installed",
            Self::Drift => "drift",
            Self::Conflict => "conflict",
            Self::Installed => "installed",
            Self::Replaced => "replaced",
            Self::Removed => "removed",
            Self::Unchanged => "unchanged",
            Self::WouldInstall => "would install",
            Self::WouldReplace => "would replace",
            Self::WouldRemove => "would remove",
            Self::Preserved => "preserved (customized)",
        }
    }

    pub fn healthy(self) -> bool {
        matches!(
            self,
            Self::Configured
                | Self::UpToDate
                | Self::Unchanged
                | Self::Installed
                | Self::Replaced
                | Self::Preserved
        )
    }

    pub fn refused(self) -> bool {
        matches!(self, Self::Drift | Self::Conflict)
    }

    pub fn pending(self) -> bool {
        matches!(
            self,
            Self::WouldInstall | Self::WouldReplace | Self::WouldRemove
        )
    }
}

#[derive(Debug, Clone)]
pub struct ComponentReport {
    pub component: &'static str,
    pub path: PathBuf,
    pub state: State,
    pub transport: Option<Transport>,
}

type ComponentState = (&'static str, PathBuf, State, Option<Transport>);

#[derive(Debug, Clone)]
pub struct Report {
    pub client: Client,
    pub scope: Scope,
    pub components: Vec<ComponentReport>,
}

impl Report {
    pub fn healthy(&self) -> bool {
        self.components
            .iter()
            .all(|component| component.state.healthy())
    }

    pub fn refused(&self) -> bool {
        self.components
            .iter()
            .any(|component| component.state.refused())
    }

    pub fn pending(&self) -> bool {
        self.components
            .iter()
            .any(|component| component.state.pending())
    }
}

pub fn status(target: &Target) -> Result<Report> {
    match target.client {
        Client::Codex => codex_status(target),
        Client::ClaudeCode => claude_status(target),
        Client::Cursor => cursor_status(target),
        Client::OpenCode => opencode_status(target),
        Client::OhMyPi => ohmypi_status(target),
    }
}

pub fn install(request: &Request, check: bool, force: bool) -> Result<Report> {
    match request.target.client {
        Client::Codex => codex_install(request, check, force),
        Client::ClaudeCode => claude_install(request, check, force),
        Client::Cursor => cursor_install(request, check, force),
        Client::OpenCode => opencode_install(request, check, force),
        Client::OhMyPi => ohmypi_install(request, check, force),
    }
}

pub fn remove(target: &Target, check: bool, force: bool) -> Result<Report> {
    match target.client {
        Client::Codex => codex_remove(target, check, force),
        Client::ClaudeCode => claude_remove(target, check, force),
        Client::Cursor => cursor_remove(target, check, force),
        Client::OpenCode => opencode_remove(target, check, force),
        Client::OhMyPi => ohmypi_remove(target, check, force),
    }
}

pub fn print(request: &Request) -> Result<String> {
    match request.target.client {
        Client::Codex => codex_print(request),
        Client::ClaudeCode => Ok(format!(
            "# MCP target: {}\n{}\n\n# hook target: {}\n{}\n",
            request.target.claude_mcp_config().display(),
            serde_json::to_string_pretty(
                &json!({"mcpServers": {"noema": mcp_value(request, Client::ClaudeCode)?}})
            )?,
            request.target.claude_settings().display(),
            serde_json::to_string_pretty(
                &json!({"hooks": {"SessionStart": [claude_hook_value()]}})
            )?
        )),
        Client::Cursor => cursor_print(request),
        Client::OhMyPi => Ok(format!(
            "# MCP target: {}\n{}\n\n# rule target: {}\n{}",
            request.target.ohmypi_mcp_config().display(),
            serde_json::to_string_pretty(
                &json!({"mcpServers": {"noema": mcp_value(request, Client::OhMyPi)?}})
            )?,
            request.target.ohmypi_rule().display(),
            ohmypi_rule_source()
        )),
        Client::OpenCode => {
            let version =
                detect_opencode_version(&request.target.opencode_config(), Path::new("opencode"))?;
            let server = opencode_mcp_value(request, version)?;
            let mcp = match version {
                OpenCodeVersion::V1 => json!({"mcp": {"noema": server}}),
                OpenCodeVersion::V2 => json!({"mcp": {"servers": {"noema": server}}}),
            };
            Ok(format!(
                "# MCP target: {}\n{}\n\n# plugin target: {}\n{}",
                request.target.opencode_config().display(),
                serde_json::to_string_pretty(&mcp)?,
                request.target.opencode_plugin().display(),
                opencode_plugin_source_for(version)
            ))
        }
    }
}

pub fn capture(
    request: &Request,
    client_binary: Option<&Path>,
    client_args: &[OsString],
) -> Result<()> {
    let target = &request.target;
    if !matches!(target.client, Client::Codex | Client::OpenCode) {
        bail!("capture sessions are currently supported only for Codex and OpenCode");
    }
    let default_program = Path::new(target.client.name());
    let program = client_binary.unwrap_or(default_program);
    let opencode = if target.client == Client::OpenCode {
        if std::env::var_os("OPENCODE_CONFIG_CONTENT").is_some() {
            bail!(
                "OpenCode capture cannot safely replace an existing OPENCODE_CONFIG_CONTENT override"
            );
        }
        let config = opencode_capture_config(target);
        let version = detect_opencode_version(&config, program)?;
        Some((config, version))
    } else {
        None
    };
    let (base_state, base_transport) = match target.client {
        Client::Codex => inspect_codex_block(&codex_capture_config(target))?,
        Client::OpenCode => {
            let (config, version) = opencode.as_ref().unwrap();
            inspect_json_mcp(config, version.mcp_path(), "noema")?
        }
        Client::ClaudeCode | Client::Cursor | Client::OhMyPi => unreachable!(),
    };
    let recognized = match target.client {
        Client::Codex => base_transport.is_some(),
        Client::OpenCode => base_state.healthy() && base_transport.is_some(),
        Client::ClaudeCode | Client::Cursor | Client::OhMyPi => unreachable!(),
    };
    if !recognized {
        bail!(
            "{} capture requires a recognized installed Noema MCP connection; run `noema integrate {} status --scope {} --check`",
            target.client,
            target.client,
            target.scope
        );
    }

    let mut command = Command::new(program);
    let mut client_args_forwarded = false;
    match target.client {
        Client::Codex => {
            let transport = base_transport.unwrap();
            let server = if transport == Transport::Stdio {
                "noema"
            } else {
                "noema_capture"
            };
            let capture_command = toml_string(&request.connection.binary.to_string_lossy())?;
            let capture_args = [
                "--cortex",
                &request.connection.cortex,
                "serve",
                "--transport",
                "stdio",
            ]
            .iter()
            .map(|value| toml_string(value))
            .collect::<Result<Vec<_>>>()?
            .join(", ");
            let mut config_args = Vec::new();
            if transport == Transport::Http {
                config_args.extend([
                    "--config".to_owned(),
                    "mcp_servers.noema.enabled=false".to_owned(),
                    "--config".to_owned(),
                    format!("mcp_servers.noema_capture.command={capture_command}"),
                    "--config".to_owned(),
                    format!("mcp_servers.noema_capture.args=[{capture_args}]"),
                ]);
            }
            config_args.extend([
                "--config".to_owned(),
                format!("mcp_servers.{server}.env.NOEMA_MCP_TOOL_PROFILE=\"continuity-capture\""),
                "--config".to_owned(),
                format!("mcp_servers.{server}.tools.get_instructions.approval_mode=\"approve\""),
                "--config".to_owned(),
                format!("mcp_servers.{server}.tools.create_traces.approval_mode=\"approve\""),
            ]);
            for name in ["XDG_CONFIG_HOME", "XDG_STATE_HOME"] {
                if let Some(value) = std::env::var_os(name) {
                    config_args.extend([
                        "--config".to_owned(),
                        format!(
                            "mcp_servers.{server}.env.{name}={}",
                            toml_string(&value.to_string_lossy())?
                        ),
                    ]);
                }
            }
            if client_args
                .first()
                .is_some_and(|argument| argument == OsStr::new("exec"))
            {
                command
                    .arg("exec")
                    .args(config_args)
                    .args(&client_args[1..]);
                client_args_forwarded = true;
            } else {
                command.args(config_args);
            }
        }
        Client::OpenCode => {
            let (config, version) = opencode.as_ref().unwrap();
            command.env(
                "OPENCODE_CONFIG_CONTENT",
                opencode_capture_override(request, config, *version)?,
            );
        }
        Client::ClaudeCode | Client::Cursor | Client::OhMyPi => unreachable!(),
    }
    if !client_args_forwarded {
        command.args(client_args);
    }
    let status = command
        .status()
        .with_context(|| format!("launching {} capture session", program.display()))?;
    if !status.success() {
        bail!("{} capture session exited with {status}", program.display());
    }
    Ok(())
}

fn codex_capture_config(target: &Target) -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .map(|root| root.join("config.toml"))
        .unwrap_or_else(|| target.codex_config())
}

fn opencode_capture_config(target: &Target) -> PathBuf {
    std::env::var_os("OPENCODE_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.opencode_config())
}

fn opencode_capture_override(
    request: &Request,
    config: &Path,
    version: OpenCodeVersion,
) -> Result<String> {
    let source =
        read_optional(config)?.context("capture requires an installed OpenCode MCP connection")?;
    let container = find_object_path(&source, version.mcp_path())?
        .context("capture requires an installed OpenCode MCP connection")?;
    let member = find_member(&source, container, "noema")?
        .context("capture requires an installed OpenCode MCP connection")?;
    let base = parse_jsonc_value(&source[member.value_start..member.value_end])?;
    let mut disabled = match base.get("type").and_then(Value::as_str) {
        Some("local") => json!({
            "type": "local",
            "command": ["noema", "serve"]
        }),
        Some("remote") => json!({
            "type": "remote",
            "url": "http://127.0.0.1/mcp"
        }),
        _ => bail!("OpenCode capture requires a recognized Noema MCP connection"),
    };
    let mut capture = match version {
        OpenCodeVersion::V1 => {
            disabled["enabled"] = json!(false);
            mcp_value(request, Client::OpenCode)?
        }
        OpenCodeVersion::V2 => {
            disabled["disabled"] = json!(true);
            json!({
                "type": "local",
                "command": [request.connection.binary, "--cortex", request.connection.cortex, "serve", "--transport", "stdio"],
                "disabled": false
            })
        }
    };
    capture["environment"] = json!({
        "NOEMA_MCP_TOOL_PROFILE": "continuity-capture"
    });
    let servers = json!({
        "noema": disabled,
        "noema_capture": capture
    });
    let mcp = match version {
        OpenCodeVersion::V1 => servers,
        OpenCodeVersion::V2 => json!({"servers": servers}),
    };
    Ok(serde_json::to_string(&json!({"mcp": mcp}))?)
}

fn codex_status(target: &Target) -> Result<Report> {
    let path = target.codex_config();
    let (state, transport) = inspect_codex_block(&path)?;
    let profile_path = target.codex_continuity_profile();
    let profile_source = read_optional(&profile_path)?;
    let continuity_installed = profile_source
        .as_deref()
        .is_some_and(|source| source.contains(CODEX_CONTINUITY_PROFILE_MARKER));
    let mut components = if continuity_installed && transport.is_some() {
        vec![("base mcp preserved", path, State::Configured, transport)]
    } else {
        vec![("mcp + bootstrap", path, state, transport)]
    };
    if continuity_installed {
        components.push((
            "continuity profile",
            profile_path.clone(),
            inspect_managed_file(
                &profile_path,
                codex_continuity_profile_source().as_bytes(),
                false,
            )?,
            None,
        ));
    }
    let hook_path = target.codex_hooks();
    let hook_source = read_optional(&hook_path)?;
    if hook_source
        .as_deref()
        .is_some_and(|source| source.contains(CODEX_PREFERENCE_MARKER))
    {
        components.push((
            "startup preferences",
            hook_path.clone(),
            inspect_codex_hook(
                &hook_path,
                &["hooks", "SessionStart"],
                is_noema_codex_preference_hook,
                codex_preference_hook_valid,
            )?,
            None,
        ));
    }
    if hook_source
        .as_deref()
        .is_some_and(|source| source.contains(CODEX_PREFETCH_MARKER))
    {
        components.push((
            "prompt prefetch",
            hook_path.clone(),
            inspect_codex_hook(
                &hook_path,
                &["hooks", "UserPromptSubmit"],
                is_noema_codex_prefetch_hook,
                codex_prefetch_hook_valid,
            )?,
            None,
        ));
    }
    Ok(report(target, components))
}

fn codex_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    match request.prefetch {
        PrefetchInstall::Only => return codex_prefetch_install(request, check, force),
        PrefetchInstall::ContinuityProfile => {
            return codex_continuity_install(request, check, force);
        }
        PrefetchInstall::Disabled | PrefetchInstall::WithManagedMcp => {}
    }
    if request.prefetch.enabled() && !check {
        let preview = codex_install(request, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let path = request.target.codex_config();
    let state = install_codex_block(&path, request, check, force)?;
    let mut components = vec![(
        "mcp + bootstrap",
        path,
        state,
        Some(request.connection.transport),
    )];
    if request.prefetch.enabled() {
        components.extend(install_codex_context_hooks(request, check, force)?);
    }
    Ok(report(&request.target, components))
}

fn codex_prefetch_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = codex_prefetch_install(request, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    Ok(report(
        &request.target,
        install_codex_context_hooks(request, check, force)?,
    ))
}

fn codex_continuity_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    if request.target.scope != Scope::User {
        bail!("Codex continuity profiles are supported only at user scope");
    }
    let config_path = request.target.codex_config();
    let (_, transport) = inspect_codex_block(&config_path)?;
    let transport = transport.context(
        "Codex continuity mode requires an existing recognizable [mcp_servers.noema] connection",
    )?;
    if !check {
        let preview = codex_continuity_install(request, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let profile_path = request.target.codex_continuity_profile();
    let profile = install_managed_file(
        &profile_path,
        codex_continuity_profile_source().as_bytes(),
        false,
        check,
        force,
    )?;
    let mut components = vec![
        (
            "base mcp preserved",
            config_path,
            State::Configured,
            Some(transport),
        ),
        ("continuity profile", profile_path, profile, None),
    ];
    components.extend(install_codex_context_hooks(request, check, force)?);
    Ok(report(&request.target, components))
}

fn install_codex_context_hooks(
    request: &Request,
    check: bool,
    force: bool,
) -> Result<Vec<ComponentState>> {
    let hook_path = request.target.codex_hooks();
    let preferences = install_json_array_value(
        &hook_path,
        &["hooks", "SessionStart"],
        &codex_preference_hook_value(request),
        is_noema_codex_preference_hook,
        check,
        force,
    )?;
    let prompt = install_json_array_value(
        &hook_path,
        &["hooks", "UserPromptSubmit"],
        &codex_prefetch_hook_value(request),
        is_noema_codex_prefetch_hook,
        check,
        force,
    )?;
    Ok(vec![
        ("startup preferences", hook_path.clone(), preferences, None),
        ("prompt prefetch", hook_path, prompt, None),
    ])
}

fn codex_remove(target: &Target, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = codex_remove(target, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let path = target.codex_config();
    let state = remove_text_block(&path, CODEX_START, CODEX_END, check, force)?;
    let mut components = vec![("mcp + bootstrap", path, state, None)];
    let profile_path = target.codex_continuity_profile();
    let profile_source = read_optional(&profile_path)?;
    if profile_source
        .as_deref()
        .is_some_and(|source| source.contains(CODEX_CONTINUITY_PROFILE_MARKER))
    {
        let profile = remove_managed_file(
            &profile_path,
            codex_continuity_profile_source().as_bytes(),
            check,
            force,
        )?;
        components.push(("continuity profile", profile_path, profile, None));
    }
    let hook_path = target.codex_hooks();
    let hook_source = read_optional(&hook_path)?;
    if hook_source
        .as_deref()
        .is_some_and(|source| source.contains(CODEX_PREFERENCE_MARKER))
    {
        let hook = remove_json_array_value(
            &hook_path,
            &["hooks", "SessionStart"],
            is_noema_codex_preference_hook,
            check,
            force,
        )?;
        components.push(("startup preferences", hook_path.clone(), hook, None));
    }
    if hook_source
        .as_deref()
        .is_some_and(|source| source.contains(CODEX_PREFETCH_MARKER))
    {
        let hook = remove_json_array_value(
            &hook_path,
            &["hooks", "UserPromptSubmit"],
            is_noema_codex_prefetch_hook,
            check,
            force,
        )?;
        components.push(("prompt prefetch", hook_path, hook, None));
    }
    Ok(report(target, components))
}

fn codex_print(request: &Request) -> Result<String> {
    let prefetch = format!(
        "# prefetch hook target: {}\n{}\n",
        request.target.codex_hooks().display(),
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "SessionStart": [codex_preference_hook_value(request)],
                "UserPromptSubmit": [codex_prefetch_hook_value(request)]
            }
        }))?
    );
    match request.prefetch {
        PrefetchInstall::Only => return Ok(prefetch),
        PrefetchInstall::ContinuityProfile => {
            return Ok(format!(
                "# continuity profile target: {}\n{}\n{prefetch}",
                request.target.codex_continuity_profile().display(),
                codex_continuity_profile_source()
            ));
        }
        PrefetchInstall::Disabled | PrefetchInstall::WithManagedMcp => {}
    }
    let config = format!(
        "# target: {}\n{}",
        request.target.codex_config().display(),
        codex_block(request)?
    );
    if request.prefetch.enabled() {
        Ok(format!("{config}\n\n{prefetch}"))
    } else {
        Ok(config)
    }
}

fn codex_continuity_profile_source() -> &'static str {
    "# noema-managed-codex-continuity-v1\n# Select with: codex --profile noema-continuity\n[mcp_servers.noema]\nenabled = false\n"
}

fn codex_block(request: &Request) -> Result<String> {
    Ok(format!(
        "{CODEX_START}\n{}\n{}",
        codex_mcp_table(request)?,
        codex_hook_tail()?
    ))
}

fn codex_mcp_table(request: &Request) -> Result<String> {
    let mut lines = vec!["[mcp_servers.noema]".to_owned()];
    match request.connection.transport {
        Transport::Stdio => {
            lines.push(format!(
                "command = {}",
                toml_string(&request.connection.binary.to_string_lossy())?
            ));
            lines.push(format!(
                "args = [{}]",
                [
                    "--cortex",
                    &request.connection.cortex,
                    "serve",
                    "--transport",
                    "stdio",
                ]
                .iter()
                .map(|value| toml_string(value))
                .collect::<Result<Vec<_>>>()?
                .join(", ")
            ));
        }
        Transport::Http => {
            lines.push(format!(
                "url = {}",
                toml_string(request.connection.url.as_deref().unwrap())?
            ));
            if let Some(name) = &request.connection.bearer_token_env {
                lines.push(format!("bearer_token_env_var = {}", toml_string(name)?));
            }
        }
    }
    Ok(format!("{}\n", lines.join("\n")))
}

fn codex_hook_tail() -> Result<String> {
    Ok(format!(
        "{}\n",
        [
            "[[hooks.SessionStart]]".into(),
            "matcher = \"^(startup|resume|clear|compact)$\"".into(),
            String::new(),
            "[[hooks.SessionStart.hooks]]".into(),
            "type = \"command\"".into(),
            format!("command = {}", toml_string(&bootstrap_command())?),
            "timeout = 5".into(),
            CODEX_END.into(),
        ]
        .join("\n")
    ))
}

fn ohmypi_status(target: &Target) -> Result<Report> {
    let mcp_path = target.ohmypi_mcp_config();
    let (mcp, transport) = inspect_json_mcp(&mcp_path, &["mcpServers"], "noema")?;
    let rule_path = target.ohmypi_rule();
    let rule = inspect_ohmypi_rule(&rule_path)?;
    Ok(report(
        target,
        vec![
            ("mcp", mcp_path, mcp, transport),
            ("bootstrap rule", rule_path, rule, None),
        ],
    ))
}

fn ohmypi_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    let mcp_path = request.target.ohmypi_mcp_config();
    let rule_path = request.target.ohmypi_rule();
    let expected = mcp_value(request, Client::OhMyPi)?;

    // Decide every component before writing anything.
    //
    // - Conflict (unrecognized `noema` MCP entry): hard refusal without
    //   `--force`; nothing is written.
    // - Managed MCP drift (recognizable Noema entry, different URL/config):
    //   update without `--force`. The install command is the explicit request
    //   for that connection, and elevating to `--force` just to retarget a
    //   role URL would also overwrite a customized bootstrap rule.
    // - Customized bootstrap rule: preserved unless `--force` is set. Stock
    //   and legacy stock rules upgrade in place without `--force`.
    let mcp_preview = install_json_member(
        &mcp_path,
        &["mcpServers"],
        "noema",
        &expected,
        is_noema_mcp,
        true,
        force,
    )?;
    // Promote managed drift to a replace so role-URL retargets do not depend
    // on the caller's `--force` (which remains reserved for conflicts and
    // customized-rule overwrite).
    let (mcp_preview, mcp_force) = if mcp_preview == State::Drift {
        (
            install_json_member(
                &mcp_path,
                &["mcpServers"],
                "noema",
                &expected,
                is_noema_mcp,
                true,
                true,
            )?,
            true,
        )
    } else {
        (mcp_preview, force)
    };
    if mcp_preview.refused() {
        let rule_state = inspect_ohmypi_rule(&rule_path)?;
        return Ok(report(
            &request.target,
            vec![
                (
                    "mcp",
                    mcp_path,
                    mcp_preview,
                    Some(request.connection.transport),
                ),
                ("bootstrap rule", rule_path, rule_state, None),
            ],
        ));
    }

    let mcp = if check {
        mcp_preview
    } else {
        install_json_member(
            &mcp_path,
            &["mcpServers"],
            "noema",
            &expected,
            is_noema_mcp,
            false,
            mcp_force,
        )?
    };
    let rule = install_ohmypi_rule(&rule_path, check, force)?;
    Ok(report(
        &request.target,
        vec![
            ("mcp", mcp_path, mcp, Some(request.connection.transport)),
            ("bootstrap rule", rule_path, rule, None),
        ],
    ))
}

fn ohmypi_remove(target: &Target, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = ohmypi_remove(target, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let mcp_path = target.ohmypi_mcp_config();
    let mcp = remove_json_member(
        &mcp_path,
        &["mcpServers"],
        "noema",
        is_noema_mcp,
        check,
        force,
    )?;
    let rule_path = target.ohmypi_rule();
    let rule = remove_ohmypi_rule(&rule_path, check, force)?;
    Ok(report(
        target,
        vec![
            ("mcp", mcp_path, mcp, None),
            ("bootstrap rule", rule_path, rule, None),
        ],
    ))
}

fn ohmypi_rule_source() -> String {
    format!(
        "---\ndescription: Load Noema memory policy for every Oh My Pi agent session\nalwaysApply: true\n---\n\n{OHMYPI_BOOTSTRAP}\n"
    )
}

/// True when `bytes` is a stock Oh My Pi rule this installer owns: the current
/// text or a previously shipped stock version. A match means the file is
/// managed and may be upgraded or removed without `--force`; anything else is
/// user customization and must be preserved.
fn is_managed_ohmypi_rule(bytes: &[u8]) -> bool {
    bytes == ohmypi_rule_source().as_bytes() || bytes == LEGACY_OHMYPI_RULE.as_bytes()
}

/// True when a customized Oh My Pi rule still names the Noema retrieval tools
/// with the bare (unprefixed) form. Oh My Pi exposes MCP tools as
/// `mcp__noema_<tool>`, so a rule that says `recall_context` or
/// "call Noema recall_context" references a tool name that does not exist and
/// will silently fail to retrieve. Used to warn after preserving such a rule.
fn ohmypi_rule_uses_bare_tool_names(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    for tool in ["recall_context", "get_instructions"] {
        let mut search_start = 0;
        while let Some(offset) = text[search_start..].find(tool) {
            let absolute = search_start + offset;
            // Prefixed occurrences (`mcp__noema_recall_context`) are correct.
            let prefixed = absolute >= 11 && &text[absolute - 11..absolute] == "mcp__noema_";
            if !prefixed {
                return true;
            }
            search_start = absolute + tool.len();
        }
    }
    false
}

fn inspect_ohmypi_rule(path: &Path) -> Result<State> {
    match fs::read(path) {
        Ok(bytes) if bytes == ohmypi_rule_source().as_bytes() => Ok(State::UpToDate),
        // A previously shipped stock rule is managed, not user content: report
        // it as drift so `status --check` is honest about the outdated rule.
        // Install upgrades it without --force; only a customized rule is
        // preserved.
        Ok(bytes) if is_managed_ohmypi_rule(&bytes) => Ok(State::Drift),
        // A customized rule is user content the installer preserves, not drift.
        Ok(_) => Ok(State::Preserved),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::NotInstalled),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// When the bootstrap rule is customized and preserved, warn if it still names
/// the Noema tools with the bare (unprefixed) form, which Oh My Pi cannot
/// resolve. Returns `None` when there is nothing to warn about.
pub fn ohmypi_preserved_rule_warning(target: &Target) -> Option<String> {
    let rule = target.ohmypi_rule();
    let bytes = fs::read(&rule).ok()?;
    if !ohmypi_rule_uses_bare_tool_names(&bytes) {
        return None;
    }
    Some(format!(
        "warning: {} was customized and left unchanged, but it names the Noema tools without the `mcp__noema_` prefix Oh My Pi requires (e.g. `mcp__noema_recall_context`); retrieval will fail until it is updated",
        rule.display()
    ))
}

fn install_ohmypi_rule(path: &Path, check: bool, force: bool) -> Result<State> {
    let expected = ohmypi_rule_source();
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && check => {
            Ok(State::WouldInstall)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_atomic(path, expected.as_bytes())?;
            Ok(State::Installed)
        }
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        Ok(bytes) if bytes == expected.as_bytes() => Ok(State::Unchanged),
        Ok(bytes) if is_managed_ohmypi_rule(&bytes) && check => Ok(State::WouldReplace),
        Ok(bytes) if is_managed_ohmypi_rule(&bytes) => {
            write_atomic(path, expected.as_bytes())?;
            Ok(State::Replaced)
        }
        // A customized rule is user content: preserve it and let the rest of
        // the install proceed. Only --force overwrites it.
        Ok(_) if !force => Ok(State::Preserved),
        Ok(_) if check => Ok(State::WouldReplace),
        Ok(_) => {
            write_atomic(path, expected.as_bytes())?;
            Ok(State::Replaced)
        }
    }
}

fn remove_ohmypi_rule(path: &Path, check: bool, force: bool) -> Result<State> {
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::Unchanged),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        Ok(bytes) if !is_managed_ohmypi_rule(&bytes) && !force => Ok(State::Drift),
        Ok(_) if check => Ok(State::WouldRemove),
        Ok(_) => {
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            Ok(State::Removed)
        }
    }
}

fn claude_status(target: &Target) -> Result<Report> {
    let mcp_path = target.claude_mcp_config();
    let hook_path = target.claude_settings();
    let (mcp, transport) = inspect_json_mcp(&mcp_path, &["mcpServers"], "noema")?;
    let hook = inspect_json_array_value(
        &hook_path,
        &["hooks", "SessionStart"],
        &claude_hook_value(),
        is_noema_hook,
    )?;
    Ok(report(
        target,
        vec![
            ("mcp", mcp_path, mcp, transport),
            ("bootstrap", hook_path, hook, None),
        ],
    ))
}

fn claude_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = claude_install(request, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let mcp_path = request.target.claude_mcp_config();
    let hook_path = request.target.claude_settings();
    let mcp = install_json_member(
        &mcp_path,
        &["mcpServers"],
        "noema",
        &mcp_value(request, Client::ClaudeCode)?,
        is_noema_mcp,
        check,
        force,
    )?;
    let hook = install_json_array_value(
        &hook_path,
        &["hooks", "SessionStart"],
        &claude_hook_value(),
        is_noema_hook,
        check,
        force,
    )?;
    Ok(report(
        &request.target,
        vec![
            ("mcp", mcp_path, mcp, Some(request.connection.transport)),
            ("bootstrap", hook_path, hook, None),
        ],
    ))
}

fn claude_remove(target: &Target, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = claude_remove(target, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let mcp_path = target.claude_mcp_config();
    let hook_path = target.claude_settings();
    let mcp = remove_json_member(
        &mcp_path,
        &["mcpServers"],
        "noema",
        is_noema_mcp,
        check,
        force,
    )?;
    let hook = remove_json_array_value(
        &hook_path,
        &["hooks", "SessionStart"],
        is_noema_hook,
        check,
        force,
    )?;
    Ok(report(
        target,
        vec![
            ("mcp", mcp_path, mcp, None),
            ("bootstrap", hook_path, hook, None),
        ],
    ))
}

fn cursor_print(request: &Request) -> Result<String> {
    let mcp = serde_json::to_string_pretty(
        &json!({"mcpServers": {"noema": mcp_value(request, Client::Cursor)?}}),
    )?;
    match request.target.scope {
        Scope::User => Ok(format!(
            "# MCP target: {}\n{mcp}\n\n# hook target: {}\n{}\n\n# script target: {}\n{}",
            request.target.cursor_mcp_config().display(),
            request.target.cursor_hooks().display(),
            serde_json::to_string_pretty(
                &json!({"version": 1, "hooks": {"sessionStart": [cursor_hook_value()]}})
            )?,
            request.target.cursor_hook_script().display(),
            cursor_hook_source()
        )),
        Scope::Project => Ok(format!(
            "# MCP target: {}\n{mcp}\n\n# rule target: {}\n{}",
            request.target.cursor_mcp_config().display(),
            request.target.cursor_rule().display(),
            cursor_rule_source()
        )),
    }
}

fn cursor_status(target: &Target) -> Result<Report> {
    let mcp_path = target.cursor_mcp_config();
    let (mcp, transport) = inspect_json_mcp(&mcp_path, &["mcpServers"], "noema")?;
    let mut components = vec![("mcp", mcp_path, mcp, transport)];
    match target.scope {
        Scope::User => {
            let hook_path = target.cursor_hooks();
            let hook_version = inspect_cursor_hook_version(&hook_path)?;
            let hook = inspect_json_array_value(
                &hook_path,
                &["hooks", "sessionStart"],
                &cursor_hook_value(),
                is_noema_cursor_hook,
            )?;
            let script_path = target.cursor_hook_script();
            let script = inspect_managed_file(&script_path, cursor_hook_source().as_bytes(), true)?;
            components.extend([
                ("hook schema", hook_path.clone(), hook_version, None),
                ("bootstrap hook", hook_path, hook, None),
                ("bootstrap script", script_path, script, None),
            ]);
        }
        Scope::Project => {
            let rule_path = target.cursor_rule();
            let rule = inspect_managed_file(&rule_path, cursor_rule_source().as_bytes(), false)?;
            components.push(("bootstrap rule", rule_path, rule, None));
        }
    }
    Ok(report(target, components))
}

fn cursor_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = cursor_install(request, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let mcp_path = request.target.cursor_mcp_config();
    let mcp = install_json_member(
        &mcp_path,
        &["mcpServers"],
        "noema",
        &mcp_value(request, Client::Cursor)?,
        is_noema_mcp,
        check,
        force,
    )?;
    let mut components = vec![("mcp", mcp_path, mcp, Some(request.connection.transport))];
    match request.target.scope {
        Scope::User => {
            let hook_path = request.target.cursor_hooks();
            let hook_version = install_cursor_hook_version(&hook_path, check)?;
            let hook = install_json_array_value(
                &hook_path,
                &["hooks", "sessionStart"],
                &cursor_hook_value(),
                is_noema_cursor_hook,
                check,
                force,
            )?;
            let script_path = request.target.cursor_hook_script();
            let script = install_managed_file(
                &script_path,
                cursor_hook_source().as_bytes(),
                true,
                check,
                force,
            )?;
            components.extend([
                ("hook schema", hook_path.clone(), hook_version, None),
                ("bootstrap hook", hook_path, hook, None),
                ("bootstrap script", script_path, script, None),
            ]);
        }
        Scope::Project => {
            let rule_path = request.target.cursor_rule();
            let rule = install_managed_file(
                &rule_path,
                cursor_rule_source().as_bytes(),
                false,
                check,
                force,
            )?;
            components.push(("bootstrap rule", rule_path, rule, None));
        }
    }
    Ok(report(&request.target, components))
}

fn cursor_remove(target: &Target, check: bool, force: bool) -> Result<Report> {
    if !check {
        let preview = cursor_remove(target, true, force)?;
        if preview.refused() {
            return Ok(preview);
        }
    }
    let mcp_path = target.cursor_mcp_config();
    let mcp = remove_json_member(
        &mcp_path,
        &["mcpServers"],
        "noema",
        is_noema_mcp,
        check,
        force,
    )?;
    let mut components = vec![("mcp", mcp_path, mcp, None)];
    match target.scope {
        Scope::User => {
            let hook_path = target.cursor_hooks();
            let hook = remove_json_array_value(
                &hook_path,
                &["hooks", "sessionStart"],
                is_noema_cursor_hook,
                check,
                force,
            )?;
            let script_path = target.cursor_hook_script();
            let script =
                remove_managed_file(&script_path, cursor_hook_source().as_bytes(), check, force)?;
            components.extend([
                ("bootstrap hook", hook_path, hook, None),
                ("bootstrap script", script_path, script, None),
            ]);
        }
        Scope::Project => {
            let rule_path = target.cursor_rule();
            let rule =
                remove_managed_file(&rule_path, cursor_rule_source().as_bytes(), check, force)?;
            components.push(("bootstrap rule", rule_path, rule, None));
        }
    }
    Ok(report(target, components))
}

fn opencode_status(target: &Target) -> Result<Report> {
    let config = target.opencode_config();
    let version = detect_opencode_version(&config, Path::new("opencode"))?;
    opencode_status_version(target, version)
}

fn opencode_status_version(target: &Target, version: OpenCodeVersion) -> Result<Report> {
    let config = target.opencode_config();
    let plugin = target.opencode_plugin();
    let (mut mcp, mut transport) = inspect_json_mcp(&config, version.mcp_path(), "noema")?;
    if version == OpenCodeVersion::V2 {
        let source = read_optional(&config)?.unwrap_or_else(|| "{}".into());
        if opencode_member(&source, &["mcp"])?.is_some() {
            if opencode_member(&source, version.mcp_path())?.is_some() {
                mcp = State::Conflict;
            } else {
                let legacy = opencode_member(&source, &["mcp"])?.unwrap();
                mcp = if is_noema_mcp(&legacy) {
                    State::Drift
                } else {
                    State::Conflict
                };
                transport = mcp_transport(&legacy);
            }
        }
    }
    let plugin_state = inspect_opencode_plugin(&plugin, version)?;
    Ok(report(
        target,
        vec![
            ("mcp", config, mcp, transport),
            ("bootstrap", plugin, plugin_state, None),
        ],
    ))
}

fn opencode_install(request: &Request, check: bool, force: bool) -> Result<Report> {
    let version =
        detect_opencode_version(&request.target.opencode_config(), Path::new("opencode"))?;
    opencode_install_version(request, version, check, force)
}

fn opencode_install_version(
    request: &Request,
    version: OpenCodeVersion,
    check: bool,
    force: bool,
) -> Result<Report> {
    let config = request.target.opencode_config();
    let plugin = request.target.opencode_plugin();
    let source = read_optional(&config)?.unwrap_or_else(|| "{}\n".into());
    let (mcp, next) = opencode_mcp_install(&source, request, version, force)?;
    let preview = install_opencode_plugin(&plugin, version, true, force)?;
    if check
        || matches!(mcp, State::Conflict | State::Drift)
        || matches!(preview, State::Conflict | State::Drift)
    {
        return Ok(report(
            &request.target,
            vec![
                ("mcp", config, mcp, Some(request.connection.transport)),
                ("bootstrap", plugin, preview, None),
            ],
        ));
    }
    if next != source {
        write_atomic(&config, next.as_bytes())?;
    }
    let mcp = match mcp {
        State::WouldInstall => State::Installed,
        State::WouldReplace => State::Replaced,
        state => state,
    };
    let plugin_state = install_opencode_plugin(&plugin, version, false, force)?;
    Ok(report(
        &request.target,
        vec![
            ("mcp", config, mcp, Some(request.connection.transport)),
            ("bootstrap", plugin, plugin_state, None),
        ],
    ))
}

fn opencode_remove(target: &Target, check: bool, force: bool) -> Result<Report> {
    let version = detect_opencode_version(&target.opencode_config(), Path::new("opencode"))?;
    opencode_remove_version(target, version, check, force)
}

fn opencode_remove_version(
    target: &Target,
    version: OpenCodeVersion,
    check: bool,
    force: bool,
) -> Result<Report> {
    let config = target.opencode_config();
    let plugin = target.opencode_plugin();
    let source = read_optional(&config)?.unwrap_or_else(|| "{}\n".into());
    let mut next = source.clone();
    let mut mcp = State::Unchanged;
    let paths: &[&[&str]] = match version {
        OpenCodeVersion::V1 => &[&["mcp"]],
        OpenCodeVersion::V2 => &[&["mcp", "servers"], &["mcp"]],
    };
    for path in paths {
        if let Some(value) = opencode_member(&next, path)? {
            if !is_noema_mcp(&value) && !force {
                mcp = State::Conflict;
                break;
            }
            next = opencode_remove_member(next, path)?;
            mcp = State::WouldRemove;
        }
    }
    let preview = remove_opencode_plugin(&plugin, true, force)?;
    if check || mcp == State::Conflict || matches!(preview, State::Drift | State::Conflict) {
        return Ok(report(
            target,
            vec![
                ("mcp", config, mcp, None),
                ("bootstrap", plugin, preview, None),
            ],
        ));
    }
    if next != source {
        write_atomic(&config, next.as_bytes())?;
        mcp = State::Removed;
    }
    let plugin_state = remove_opencode_plugin(&plugin, false, force)?;
    Ok(report(
        target,
        vec![
            ("mcp", config, mcp, None),
            ("bootstrap", plugin, plugin_state, None),
        ],
    ))
}

fn opencode_mcp_value(request: &Request, version: OpenCodeVersion) -> Result<Value> {
    let mut value = mcp_value(request, Client::OpenCode)?;
    if version == OpenCodeVersion::V2 {
        let object = value.as_object_mut().unwrap();
        object.remove("enabled");
        object.insert("disabled".into(), json!(false));
    }
    Ok(value)
}

fn opencode_member(source: &str, path: &[&str]) -> Result<Option<Value>> {
    let member = find_object_path(source, path)?
        .and_then(|container| find_member(source, container, "noema").transpose())
        .transpose()?;
    member
        .map(|member| parse_jsonc_value(&source[member.value_start..member.value_end]))
        .transpose()
}

fn opencode_remove_member(source: String, path: &[&str]) -> Result<String> {
    let container = find_object_path(&source, path)?.context("missing MCP container")?;
    let members = object_members(&source, container)?;
    let index = members
        .iter()
        .position(|member| member.key == "noema")
        .context("missing Noema server")?;
    Ok(remove_member_at(source, &members, index))
}

fn opencode_active_contains(current: &Value, expected: &Value, version: OpenCodeVersion) -> bool {
    if version == OpenCodeVersion::V2 && current.get("disabled").is_none() {
        let mut expected = expected.clone();
        expected.as_object_mut().unwrap().remove("disabled");
        json_contains(current, &expected)
    } else {
        json_contains(current, expected)
    }
}

fn opencode_migrate_value(mut value: Value) -> Result<Value> {
    let object = value
        .as_object_mut()
        .context("legacy Noema server must be an object")?;
    let local = object.get("type").and_then(Value::as_str) == Some("local");
    let allowed: &[&str] = if local {
        &[
            "type",
            "command",
            "enabled",
            "cwd",
            "environment",
            "disabled",
            "codemode",
            "timeout",
            "protocol",
        ]
    } else {
        &[
            "type", "url", "enabled", "headers", "oauth", "disabled", "codemode", "timeout",
            "protocol",
        ]
    };
    let incompatible: Vec<&str> = object
        .iter()
        .filter_map(|(key, value)| {
            let invalid = !allowed.contains(&key.as_str())
                || match key.as_str() {
                    "timeout" => !value.as_object().is_some_and(|fields| {
                        fields.iter().all(|(key, value)| {
                            ["startup", "catalog", "execution"].contains(&key.as_str())
                                && value.as_u64().is_some()
                        })
                    }),
                    "enabled" | "disabled" | "codemode" => !value.is_boolean(),
                    "cwd" => !value.is_string(),
                    "environment" | "headers" => !value
                        .as_object()
                        .is_some_and(|fields| fields.values().all(Value::is_string)),
                    "protocol" => !value
                        .as_str()
                        .is_some_and(|value| ["legacy", "auto", "2026-07-28"].contains(&value)),
                    _ => false,
                };
            invalid.then_some(key.as_str())
        })
        .collect();
    if !incompatible.is_empty() {
        bail!(
            "legacy Noema server has V2-incompatible properties: {}",
            incompatible.join(", ")
        );
    }
    if let Some(enabled) = object.remove("enabled") {
        let disabled = !enabled.as_bool().unwrap();
        if object
            .get("disabled")
            .is_some_and(|value| value.as_bool() != Some(disabled))
        {
            bail!("legacy Noema server has inconsistent enabled and disabled properties");
        }
        object.insert("disabled".into(), json!(disabled));
    }
    Ok(value)
}

fn opencode_move_legacy(source: &str, replacement: &Value, preserve: bool) -> Result<String> {
    let container = find_object_path(source, &["mcp"])?.unwrap();
    let legacy = find_member(source, container, "noema")?.unwrap();
    let mut raw = source[legacy.value_start..legacy.value_end].to_owned();
    if preserve {
        let members = object_members(&raw, 0)?;
        if let Some(index) = members.iter().position(|member| member.key == "enabled") {
            if members.iter().any(|member| member.key == "disabled") {
                raw = remove_member_at(raw, &members, index);
            } else {
                let member = &members[index];
                let enabled = parse_jsonc_value(&raw[member.value_start..member.value_end])?
                    .as_bool()
                    .unwrap();
                raw.replace_range(
                    member.value_start..member.value_end,
                    if enabled { "false" } else { "true" },
                );
                let key_end = value_end(&raw, member.key_start)?;
                raw.replace_range(member.key_start..key_end, "\"disabled\"");
            }
        }
    }
    let next = opencode_remove_member(source.into(), &["mcp"])?;
    let mut next = insert_json_path_member(&next, &["mcp", "servers"], "noema", replacement)?;
    if preserve {
        let container = find_object_path(&next, &["mcp", "servers"])?.unwrap();
        let destination = find_member(&next, container, "noema")?.unwrap();
        let old_indent = line_indent(source, legacy.value_start);
        let new_indent = line_indent(&next, destination.value_start);
        let mut moved = String::with_capacity(raw.len());
        for (index, line) in raw.split('\n').enumerate() {
            if index > 0 {
                moved.push('\n');
                moved.push_str(&new_indent);
                moved.push_str(line.strip_prefix(old_indent.as_str()).unwrap_or(line));
            } else {
                moved.push_str(line);
            }
        }
        next.replace_range(destination.value_start..destination.value_end, &moved);
    }
    Ok(next)
}

fn opencode_mcp_install(
    source: &str,
    request: &Request,
    version: OpenCodeVersion,
    force: bool,
) -> Result<(State, String)> {
    let expected = opencode_mcp_value(request, version)?;
    let current = opencode_member(source, version.mcp_path())?;
    let legacy = if version == OpenCodeVersion::V2 {
        opencode_member(source, &["mcp"])?
    } else {
        None
    };
    if legacy.is_some() && current.is_some() {
        return Ok((State::Conflict, source.into()));
    }
    if let Some(legacy) = legacy {
        if !is_noema_mcp(&legacy) {
            return Ok((State::Conflict, source.into()));
        }
        let migrated = opencode_migrate_value(legacy)?;
        let preserve = opencode_active_contains(&migrated, &expected, version);
        let replacement = if preserve {
            migrated
        } else if force {
            expected
        } else {
            return Ok((State::Drift, source.into()));
        };
        return Ok((
            State::WouldReplace,
            opencode_move_legacy(source, &replacement, preserve)?,
        ));
    }
    if let Some(current) = current {
        if opencode_active_contains(&current, &expected, version) {
            return Ok((State::Unchanged, source.into()));
        }
        if !is_noema_mcp(&current) {
            return Ok((State::Conflict, source.into()));
        }
        if !force {
            return Ok((State::Drift, source.into()));
        }
        let container = find_object_path(source, version.mcp_path())?.unwrap();
        let member = find_member(source, container, "noema")?.unwrap();
        let encoded = indent_multiline(
            &serde_json::to_string_pretty(&expected)?,
            &line_indent(source, member.value_start),
        );
        let mut next = source.to_owned();
        next.replace_range(member.value_start..member.value_end, &encoded);
        return Ok((State::WouldReplace, next));
    }
    Ok((
        State::WouldInstall,
        insert_json_path_member(source, version.mcp_path(), "noema", &expected)?,
    ))
}

fn report(target: &Target, components: Vec<ComponentState>) -> Report {
    Report {
        client: target.client,
        scope: target.scope,
        components: components
            .into_iter()
            .map(|(component, path, state, transport)| ComponentReport {
                component,
                path,
                state,
                transport,
            })
            .collect(),
    }
}

fn mcp_value(request: &Request, client: Client) -> Result<Value> {
    match (request.connection.transport, client) {
        (Transport::Stdio, Client::Codex) => unreachable!(),
        (Transport::Stdio, Client::ClaudeCode | Client::OhMyPi) => {
            let mut value = json!({
                "type": "stdio",
                "command": request.connection.binary,
                "args": ["--cortex", request.connection.cortex, "serve", "--transport", "stdio"]
            });
            add_stdio_profile(&mut value, "env", request);
            Ok(value)
        }
        (Transport::Stdio, Client::Cursor) => {
            let mut value = json!({
                "command": request.connection.binary,
                "args": ["--cortex", request.connection.cortex, "serve", "--transport", "stdio"]
            });
            add_stdio_profile(&mut value, "env", request);
            Ok(value)
        }
        (Transport::Stdio, Client::OpenCode) => {
            let mut value = json!({
                "type": "local",
                "command": [request.connection.binary, "--cortex", request.connection.cortex, "serve", "--transport", "stdio"],
                "enabled": true
            });
            add_stdio_profile(&mut value, "environment", request);
            Ok(value)
        }
        (Transport::Http, Client::ClaudeCode | Client::OhMyPi) => {
            let mut value =
                json!({"type": "http", "url": request.connection.url.as_deref().unwrap()});
            if let Some(name) = &request.connection.bearer_token_env {
                value["headers"] = json!({"Authorization": format!("Bearer ${{{name}}}")});
            }
            Ok(value)
        }
        (Transport::Http, Client::Cursor) => {
            let mut value = json!({"url": request.connection.url.as_deref().unwrap()});
            if let Some(name) = &request.connection.bearer_token_env {
                value["headers"] = json!({"Authorization": format!("Bearer ${{env:{name}}}")});
            }
            Ok(value)
        }
        (Transport::Http, Client::OpenCode) => {
            let mut value = json!({
                "type": "remote",
                "url": request.connection.url.as_deref().unwrap(),
                "enabled": true,
                "oauth": false
            });
            if let Some(name) = &request.connection.bearer_token_env {
                value["headers"] = json!({"Authorization": format!("Bearer {{env:{name}}}")});
            }
            Ok(value)
        }
        (Transport::Http, Client::Codex) => unreachable!(),
    }
}

/// Stdio integrations select their tool surface through the process profile.
/// `full` is the server default and leaves the profile key absent so existing
/// configurations stay byte-identical; a restricted role adds the key.
fn add_stdio_profile(value: &mut Value, key: &str, request: &Request) {
    let role = request.connection.effective_role();
    if role == Role::Full {
        return;
    }
    value[key] = json!({"NOEMA_MCP_TOOL_PROFILE": role.name()});
}

fn claude_hook_value() -> Value {
    json!({
        "matcher": "startup|resume|clear|compact",
        "hooks": [{
            "type": "command",
            "command": bootstrap_command(),
            "timeout": 5
        }]
    })
}

fn cursor_hook_value() -> Value {
    json!({
        "command": CURSOR_HOOK_COMMAND,
        "timeout": CURSOR_HOOK_TIMEOUT_SECS
    })
}

fn cursor_hook_source() -> String {
    // Materialize active user-preference traces via the Noema CLI so Cursor
    // sessionStart injects binding preference bodies without depending on the
    // model calling MCP (and without auto-review being able to skip the load).
    include_str!("integrate/cursor_noema_bootstrap.sh")
        .replace("__CURSOR_HOOK_MARKER__", CURSOR_HOOK_MARKER)
        .replace("__CURSOR_PREFERENCE_BANNER__", CURSOR_PREFERENCE_BANNER)
        .replace(
            "__BOOTSTRAP_JSON__",
            &serde_json::to_string(BOOTSTRAP).unwrap(),
        )
}

fn cursor_rule_source() -> String {
    format!(
        "---\ndescription: Load Noema memory policy for every Cursor agent session\nalwaysApply: true\n---\n\n{BOOTSTRAP}\n"
    )
}

fn bootstrap_command() -> String {
    let payload = json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": BOOTSTRAP
        }
    });
    format!("printf '%s\\n' '{payload}' # {CLAUDE_HOOK_MARKER}")
}

fn codex_prefetch_hook_value(request: &Request) -> Value {
    json!({
        "matcher": "",
        "hooks": [{
            "type": "command",
            "command": codex_prefetch_command(request),
            "timeout": CODEX_PREFETCH_TIMEOUT_SECS,
            "additionalContextLimit": CODEX_PREFETCH_CONTEXT_LIMIT
        }]
    })
}

fn codex_preference_hook_value(request: &Request) -> Value {
    json!({
        "matcher": "^(startup|resume|clear|compact)$",
        "hooks": [{
            "type": "command",
            "command": codex_preference_command(request),
            "timeout": CODEX_PREFETCH_TIMEOUT_SECS,
            "additionalContextLimit": CODEX_PREFERENCE_CONTEXT_LIMIT
        }]
    })
}

fn codex_prefetch_command(request: &Request) -> String {
    [
        shell_word(&request.connection.binary.to_string_lossy()),
        "--cortex".into(),
        shell_word(&request.connection.cortex),
        "prefetch".into(),
        "--input".into(),
        "codex-hook".into(),
        "--output".into(),
        "codex-hook".into(),
        "--max-preferences".into(),
        "0".into(),
        "--exclude-startup-preferences".into(),
        "--max-chars".into(),
        CODEX_PREFETCH_CONTEXT_LIMIT.to_string(),
        "--fail-open".into(),
        format!("# {CODEX_PREFETCH_MARKER}"),
    ]
    .join(" ")
}

fn codex_preference_command(request: &Request) -> String {
    [
        shell_word(&request.connection.binary.to_string_lossy()),
        "--cortex".into(),
        shell_word(&request.connection.cortex),
        "prefetch".into(),
        "--input".into(),
        "raw".into(),
        "--output".into(),
        "codex-session-start".into(),
        "--max-results".into(),
        "0".into(),
        "--max-preferences".into(),
        CODEX_PREFERENCE_LIMIT.to_string(),
        "--max-chars".into(),
        CODEX_PREFERENCE_CONTEXT_LIMIT.to_string(),
        "--fail-open".into(),
        format!("# {CODEX_PREFERENCE_MARKER}"),
    ]
    .join(" ")
}

fn shell_word(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn opencode_plugin_source() -> String {
    format!(
        "const bootstrap =\n  {}\n\nexport const NoemaSessionBootstrap = async () => ({{\n  \"experimental.chat.system.transform\": async (_input, output) => {{\n    output.system.push(bootstrap)\n  }},\n}})\n",
        serde_json::to_string(BOOTSTRAP).unwrap()
    )
}

fn opencode_plugin_source_for(version: OpenCodeVersion) -> String {
    match version {
        OpenCodeVersion::V1 => opencode_plugin_source(),
        OpenCodeVersion::V2 => format!(
            "const bootstrap =\n  {}\n\nexport default {{\n  id: \"noema-session-bootstrap\",\n  async setup(ctx) {{\n    await ctx.session.hook(\"context\", (event) => {{\n      event.system.push({{ type: \"text\", text: bootstrap }})\n    }})\n  }},\n}}\n",
            serde_json::to_string(BOOTSTRAP).unwrap()
        ),
    }
}

fn is_managed_opencode_plugin(bytes: &[u8]) -> bool {
    bytes == LEGACY_OPENCODE_PLUGIN_V1.as_bytes()
        || bytes == opencode_plugin_source().as_bytes()
        || bytes == opencode_plugin_source_for(OpenCodeVersion::V2).as_bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenCodeVersion {
    V1,
    V2,
}

impl OpenCodeVersion {
    fn mcp_path(self) -> &'static [&'static str] {
        match self {
            Self::V1 => &["mcp"],
            Self::V2 => &["mcp", "servers"],
        }
    }
}

fn detect_opencode_version(config: &Path, program: &Path) -> Result<OpenCodeVersion> {
    let source = read_optional(config)?;
    let layout = source.as_deref().map(parse_jsonc_value).transpose()?;
    let v2_layout = layout
        .as_ref()
        .and_then(|value| value.get("mcp"))
        .and_then(|value| value.get("servers"))
        .is_some_and(Value::is_object);
    let major = Command::new(program)
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout);
            let text = text.trim();
            let text = text.strip_prefix("opencode ").unwrap_or(text).trim();
            text.strip_prefix('v')
                .unwrap_or(text)
                .split('.')
                .next()?
                .parse::<u32>()
                .ok()
        });
    match major {
        Some(1) if v2_layout => bail!("OpenCode v1 cannot use a v2 mcp.servers configuration"),
        Some(1) => Ok(OpenCodeVersion::V1),
        Some(2) => Ok(OpenCodeVersion::V2),
        Some(major) => bail!("unsupported OpenCode major version {major}"),
        None if v2_layout => Ok(OpenCodeVersion::V2),
        None => Ok(OpenCodeVersion::V1),
    }
}

fn is_noema_hook(value: &Value) -> bool {
    value
        .get("hooks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
        .any(|command| command.contains(CLAUDE_HOOK_MARKER))
}

fn is_noema_codex_prefetch_hook(value: &Value) -> bool {
    value
        .get("hooks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
        .any(|command| command.contains(CODEX_PREFETCH_MARKER))
}

fn is_noema_codex_preference_hook(value: &Value) -> bool {
    value
        .get("hooks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
        .any(|command| command.contains(CODEX_PREFERENCE_MARKER))
}

fn codex_prefetch_hook_valid(value: &Value) -> bool {
    if value.as_object().is_none_or(|object| object.len() != 2) {
        return false;
    }
    if value.get("matcher").and_then(Value::as_str) != Some("") {
        return false;
    }
    let Some(hooks) = value.get("hooks").and_then(Value::as_array) else {
        return false;
    };
    let [hook] = hooks.as_slice() else {
        return false;
    };
    if hook.as_object().is_none_or(|object| object.len() != 4) {
        return false;
    }
    let command = hook.get("command").and_then(Value::as_str);
    hook.get("type").and_then(Value::as_str) == Some("command")
        && hook.get("timeout").and_then(Value::as_u64) == Some(CODEX_PREFETCH_TIMEOUT_SECS)
        && hook.get("additionalContextLimit").and_then(Value::as_u64)
            == Some(CODEX_PREFETCH_CONTEXT_LIMIT)
        && command.is_some_and(|command| {
            command.contains(CODEX_PREFETCH_MARKER)
                && command.contains(" prefetch ")
                && command.contains("--input codex-hook")
                && command.contains("--output codex-hook")
                && command.contains("--max-preferences 0")
                && command.contains("--exclude-startup-preferences")
                && command.contains("--fail-open")
        })
}

fn codex_preference_hook_valid(value: &Value) -> bool {
    if value.as_object().is_none_or(|object| object.len() != 2) {
        return false;
    }
    if value.get("matcher").and_then(Value::as_str) != Some("^(startup|resume|clear|compact)$") {
        return false;
    }
    let Some(hooks) = value.get("hooks").and_then(Value::as_array) else {
        return false;
    };
    let [hook] = hooks.as_slice() else {
        return false;
    };
    if hook.as_object().is_none_or(|object| object.len() != 4) {
        return false;
    }
    let command = hook.get("command").and_then(Value::as_str);
    hook.get("type").and_then(Value::as_str) == Some("command")
        && hook.get("timeout").and_then(Value::as_u64) == Some(CODEX_PREFETCH_TIMEOUT_SECS)
        && hook.get("additionalContextLimit").and_then(Value::as_u64)
            == Some(CODEX_PREFERENCE_CONTEXT_LIMIT)
        && command.is_some_and(|command| {
            command.contains(CODEX_PREFERENCE_MARKER)
                && command.contains(" prefetch ")
                && command.contains("--input raw")
                && command.contains("--output codex-session-start")
                && command.contains("--max-results 0")
                && command.contains(&format!("--max-preferences {CODEX_PREFERENCE_LIMIT}"))
                && command.contains("--fail-open")
        })
}

fn is_noema_cursor_hook(value: &Value) -> bool {
    value.get("command").and_then(Value::as_str) == Some(CURSOR_HOOK_COMMAND)
}

fn is_noema_mcp(value: &Value) -> bool {
    let object = match value.as_object() {
        Some(object) => object,
        None => return false,
    };
    if let Some(command) = object.get("command") {
        if let Some(command) = command.as_str() {
            return Path::new(command)
                .file_name()
                .is_some_and(|name| name == "noema")
                && object
                    .get("args")
                    .and_then(Value::as_array)
                    .is_some_and(|args| args.iter().any(|arg| arg == "serve"));
        }
        if let Some(command) = command.as_array() {
            return command
                .first()
                .and_then(Value::as_str)
                .and_then(|command| Path::new(command).file_name())
                .is_some_and(|name| name == "noema")
                && command.iter().any(|arg| arg == "serve");
        }
    }
    object
        .get("url")
        .and_then(Value::as_str)
        .and_then(|url| reqwest::Url::parse(url).ok())
        .is_some_and(|url| Role::from_endpoint(url.path()).is_some())
}

fn inspect_codex_block(path: &Path) -> Result<(State, Option<Transport>)> {
    let Some(source) = read_optional(path)? else {
        return Ok((State::NotInstalled, None));
    };
    match managed_block_span(&source, CODEX_START, CODEX_END)? {
        Some((begin, finish)) => {
            let block = &source[begin..finish];
            let (current, transport) = inspect_codex_managed_block(block)?;
            if current {
                Ok((State::Configured, transport))
            } else {
                Ok((State::Drift, transport))
            }
        }
        None => match toml_table_span(&source, "[mcp_servers.noema]")? {
            Some((begin, finish)) => match codex_mcp_table_transport(&source[begin..finish]) {
                Some(transport) => Ok((State::Drift, Some(transport))),
                None => Ok((State::Conflict, None)),
            },
            None => Ok((State::NotInstalled, None)),
        },
    }
}

fn install_codex_block(path: &Path, request: &Request, check: bool, force: bool) -> Result<State> {
    let source = read_optional(path)?.unwrap_or_default();
    let expected = codex_block(request)?;
    let (state, replacement) = match managed_block_span(&source, CODEX_START, CODEX_END)? {
        Some((begin, finish))
            if codex_managed_block_compatible(&source[begin..finish], request)? =>
        {
            return Ok(State::Unchanged);
        }
        Some((begin, finish)) if force => {
            let mut next = source.clone();
            next.replace_range(begin..finish, &expected);
            (State::WouldReplace, next)
        }
        Some(_) => return Ok(State::Drift),
        None => {
            if source.contains(CLAUDE_HOOK_MARKER) {
                return Ok(State::Conflict);
            }
            if let Some((begin, finish)) = toml_table_span(&source, "[mcp_servers.noema]")? {
                if !codex_unmanaged_mcp_compatible(&source, begin, finish, request)? {
                    return Ok(State::Conflict);
                }
                let mut block = adopted_codex_block(&source[begin..finish])?;
                if finish < source.len() {
                    block.push('\n');
                }
                let mut next = source.clone();
                next.replace_range(begin..finish, &block);
                (State::WouldReplace, next)
            } else {
                let mut next = source.clone();
                if !next.is_empty() && !next.ends_with('\n') {
                    next.push('\n');
                }
                if !next.is_empty() {
                    next.push('\n');
                }
                next.push_str(&expected);
                (State::WouldInstall, next)
            }
        }
    };
    if check {
        return Ok(state);
    }
    write_atomic(path, replacement.as_bytes())?;
    Ok(match state {
        State::WouldInstall => State::Installed,
        State::WouldReplace => State::Replaced,
        _ => unreachable!(),
    })
}

fn codex_managed_block_compatible(block: &str, request: &Request) -> Result<bool> {
    let prefix = format!("{CODEX_START}\n");
    let Some(content) = block.strip_prefix(&prefix) else {
        return Ok(false);
    };
    let hook_header = "[[hooks.SessionStart]]";
    let Some(hook) = content.find(hook_header) else {
        return Ok(false);
    };
    Ok(codex_mcp_table_compatible(&content[..hook], request)?
        && content[hook..] == codex_hook_tail()?)
}

fn inspect_codex_managed_block(block: &str) -> Result<(bool, Option<Transport>)> {
    let prefix = format!("{CODEX_START}\n");
    let Some(content) = block.strip_prefix(&prefix) else {
        return Ok((false, None));
    };
    let hook_header = "[[hooks.SessionStart]]";
    let Some(hook) = content.find(hook_header) else {
        return Ok((false, codex_mcp_table_transport(content)));
    };
    let transport = codex_mcp_table_transport(&content[..hook]);
    Ok((
        transport.is_some() && content[hook..] == codex_hook_tail()?,
        transport,
    ))
}

fn adopted_codex_block(table: &str) -> Result<String> {
    let mut block = format!("{CODEX_START}\n{table}");
    if !block.ends_with('\n') {
        block.push('\n');
    }
    if !block.ends_with("\n\n") {
        block.push('\n');
    }
    block.push_str(&codex_hook_tail()?);
    Ok(block)
}

fn codex_unmanaged_mcp_compatible(
    source: &str,
    begin: usize,
    finish: usize,
    request: &Request,
) -> Result<bool> {
    let next_header = source[finish..]
        .lines()
        .next()
        .map(str::trim)
        .unwrap_or_default();
    if next_header.starts_with("[mcp_servers.noema.")
        || next_header.starts_with("[[mcp_servers.noema.")
    {
        return Ok(false);
    }
    codex_mcp_table_compatible(&source[begin..finish], request)
}

fn codex_mcp_table_compatible(table: &str, request: &Request) -> Result<bool> {
    const CONNECTION_KEYS: [&str; 4] = ["command", "args", "url", "bearer_token_env_var"];

    let expected_table = codex_mcp_table(request)?;
    let expected = expected_table
        .lines()
        .skip(1)
        .filter_map(toml_assignment)
        .collect::<Vec<_>>();
    let mut seen = vec![false; expected.len()];
    let mut header_seen = false;

    for line in table.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !header_seen {
            if line != "[mcp_servers.noema]" {
                return Ok(false);
            }
            header_seen = true;
            continue;
        }
        if line.starts_with('[') {
            return Ok(false);
        }
        let Some((key, value)) = toml_assignment(line) else {
            return Ok(false);
        };
        if !CONNECTION_KEYS.contains(&key) {
            continue;
        }
        let Some(index) = expected
            .iter()
            .position(|(expected_key, _)| *expected_key == key)
        else {
            return Ok(false);
        };
        if seen[index] || expected[index].1 != value {
            return Ok(false);
        }
        seen[index] = true;
    }

    Ok(header_seen && seen.into_iter().all(|field| field))
}

fn codex_mcp_table_transport(table: &str) -> Option<Transport> {
    const CONNECTION_KEYS: [&str; 4] = ["command", "args", "url", "bearer_token_env_var"];

    let mut header_seen = false;
    let mut fields = Vec::new();
    for line in table.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !header_seen {
            if line != "[mcp_servers.noema]" {
                return None;
            }
            header_seen = true;
            continue;
        }
        if line.starts_with('[') {
            return None;
        }
        let (key, value) = toml_assignment(line)?;
        if CONNECTION_KEYS.contains(&key) {
            if fields.iter().any(|(existing, _)| *existing == key) {
                return None;
            }
            fields.push((key, value));
        }
    }
    if !header_seen {
        return None;
    }

    let field = |name| {
        fields
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value)
    };
    if let Some(url) = field("url") {
        if field("command").is_some() || field("args").is_some() {
            return None;
        }
        let url = serde_json::from_str::<String>(url).ok()?;
        return reqwest::Url::parse(&url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.path() == "/mcp")
            .map(|_| Transport::Http);
    }

    if field("bearer_token_env_var").is_some() {
        return None;
    }
    let command = serde_json::from_str::<String>(field("command")?).ok()?;
    let args = serde_json::from_str::<Vec<String>>(field("args")?).ok()?;
    (Path::new(&command)
        .file_name()
        .is_some_and(|name| name == "noema")
        && args.iter().any(|arg| arg == "serve"))
    .then_some(Transport::Stdio)
}

fn toml_assignment(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

fn toml_table_span(source: &str, header: &str) -> Result<Option<(usize, usize)>> {
    let mut headers = Vec::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if line.trim() == header {
            headers.push(offset);
        }
        offset += line.len();
    }
    if headers.len() > 1 {
        bail!("duplicate TOML integration table {header}");
    }
    let Some(begin) = headers.first().copied() else {
        return Ok(None);
    };
    let first_line_end = source[begin..]
        .find('\n')
        .map_or(source.len(), |relative| begin + relative + 1);
    let mut finish = source.len();
    let mut line_offset = first_line_end;
    for line in source[first_line_end..].split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && (trimmed.ends_with(']') || trimmed.ends_with("]]")) {
            finish = line_offset;
            break;
        }
        line_offset += line.len();
    }
    Ok(Some((begin, finish)))
}

fn remove_text_block(
    path: &Path,
    start: &str,
    end: &str,
    check: bool,
    _force: bool,
) -> Result<State> {
    let Some(source) = read_optional(path)? else {
        return Ok(State::Unchanged);
    };
    let Some((begin, finish)) = managed_block_span(&source, start, end)? else {
        return Ok(State::Unchanged);
    };
    if check {
        return Ok(State::WouldRemove);
    }
    let mut next = source;
    let mut remove_begin = begin;
    if remove_begin > 0 && next.as_bytes()[remove_begin - 1] == b'\n' {
        remove_begin -= 1;
    }
    next.replace_range(remove_begin..finish, "");
    write_atomic(path, next.as_bytes())?;
    Ok(State::Removed)
}

fn managed_block_span(source: &str, start: &str, end: &str) -> Result<Option<(usize, usize)>> {
    let Some(begin) = source.find(start) else {
        if source.contains(end) {
            bail!("managed integration block has an end marker without a start marker");
        }
        return Ok(None);
    };
    let relative_end = source[begin..]
        .find(end)
        .context("managed integration block is missing its end marker")?;
    let mut finish = begin + relative_end + end.len();
    if source.as_bytes().get(finish) == Some(&b'\n') {
        finish += 1;
    }
    Ok(Some((begin, finish)))
}

fn opencode_plugin_directory_conflict(path: &Path) -> Result<bool> {
    // Directory plugins are auto-discovered too, but are not owned by this installer.
    let directory = path.with_extension("");
    match fs::symlink_metadata(&directory) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspecting {}", directory.display())),
    }
}

fn inspect_opencode_plugin(path: &Path, version: OpenCodeVersion) -> Result<State> {
    if opencode_plugin_directory_conflict(path)? {
        return Ok(State::Conflict);
    }
    let expected = opencode_plugin_source_for(version);
    match fs::read(path) {
        Ok(bytes) if bytes == expected.as_bytes() => Ok(State::UpToDate),
        Ok(_) => Ok(State::Drift),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::NotInstalled),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn install_opencode_plugin(
    path: &Path,
    version: OpenCodeVersion,
    check: bool,
    force: bool,
) -> Result<State> {
    if opencode_plugin_directory_conflict(path)? {
        return Ok(State::Conflict);
    }
    let expected = opencode_plugin_source_for(version);
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && check => {
            Ok(State::WouldInstall)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_atomic(path, expected.as_bytes())?;
            Ok(State::Installed)
        }
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        Ok(bytes) if bytes == expected.as_bytes() => Ok(State::Unchanged),
        Ok(bytes) if is_managed_opencode_plugin(&bytes) && check => Ok(State::WouldReplace),
        Ok(bytes) if is_managed_opencode_plugin(&bytes) => {
            write_atomic(path, expected.as_bytes())?;
            Ok(State::Replaced)
        }
        Ok(_) if !force => Ok(State::Drift),
        Ok(_) if check => Ok(State::WouldReplace),
        Ok(_) => {
            write_atomic(path, expected.as_bytes())?;
            Ok(State::Replaced)
        }
    }
}

fn remove_opencode_plugin(path: &Path, check: bool, force: bool) -> Result<State> {
    if opencode_plugin_directory_conflict(path)? {
        return Ok(State::Conflict);
    }
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::Unchanged),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        Ok(bytes) if !is_managed_opencode_plugin(&bytes) && !force => Ok(State::Drift),
        Ok(_) if check => Ok(State::WouldRemove),
        Ok(_) => {
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            Ok(State::Removed)
        }
    }
}

fn inspect_managed_file(path: &Path, expected: &[u8], executable: bool) -> Result<State> {
    match fs::read(path) {
        Ok(bytes) if bytes == expected && (!executable || is_user_executable(path)?) => {
            Ok(State::UpToDate)
        }
        Ok(_) => Ok(State::Drift),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::NotInstalled),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn install_managed_file(
    path: &Path,
    expected: &[u8],
    executable: bool,
    check: bool,
    force: bool,
) -> Result<State> {
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && check => {
            Ok(State::WouldInstall)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_atomic(path, expected)?;
            if executable {
                set_user_executable(path)?;
            }
            Ok(State::Installed)
        }
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        Ok(bytes) if bytes == expected && (!executable || is_user_executable(path)?) => {
            Ok(State::Unchanged)
        }
        Ok(_) if !force => Ok(State::Drift),
        Ok(_) if check => Ok(State::WouldReplace),
        Ok(_) => {
            write_atomic(path, expected)?;
            if executable {
                set_user_executable(path)?;
            }
            Ok(State::Replaced)
        }
    }
}

fn remove_managed_file(path: &Path, expected: &[u8], check: bool, force: bool) -> Result<State> {
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::Unchanged),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        Ok(bytes) if bytes != expected && !force => Ok(State::Drift),
        Ok(_) if check => Ok(State::WouldRemove),
        Ok(_) => {
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            Ok(State::Removed)
        }
    }
}

#[cfg(unix)]
fn is_user_executable(path: &Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    Ok(fs::metadata(path)
        .with_context(|| format!("inspecting {}", path.display()))?
        .permissions()
        .mode()
        & 0o100
        != 0)
}

#[cfg(not(unix))]
fn is_user_executable(_path: &Path) -> Result<bool> {
    Ok(true)
}

#[cfg(unix)]
fn set_user_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)
        .with_context(|| format!("inspecting {}", path.display()))?
        .permissions();
    permissions.set_mode(permissions.mode() | 0o100);
    fs::set_permissions(path, permissions)
        .with_context(|| format!("setting executable permission on {}", path.display()))
}

#[cfg(not(unix))]
fn set_user_executable(_path: &Path) -> Result<()> {
    Ok(())
}

fn inspect_cursor_hook_version(path: &Path) -> Result<State> {
    let Some(source) = read_optional(path)? else {
        return Ok(State::NotInstalled);
    };
    let root = root_object(&source)?;
    let Some(member) = find_member(&source, root, "version")? else {
        return Ok(State::NotInstalled);
    };
    let value = parse_jsonc_value(&source[member.value_start..member.value_end])?;
    if value == json!(1) {
        Ok(State::UpToDate)
    } else {
        Ok(State::Conflict)
    }
}

fn install_cursor_hook_version(path: &Path, check: bool) -> Result<State> {
    let source = read_optional(path)?.unwrap_or_else(|| "{}\n".into());
    let root = root_object(&source)?;
    if let Some(member) = find_member(&source, root, "version")? {
        let value = parse_jsonc_value(&source[member.value_start..member.value_end])?;
        return Ok(if value == json!(1) {
            State::Unchanged
        } else {
            State::Conflict
        });
    }
    if check {
        return Ok(State::WouldInstall);
    }
    let next = insert_json_path_member(&source, &[], "version", &json!(1))?;
    write_atomic(path, next.as_bytes())?;
    Ok(State::Installed)
}

fn inspect_json_mcp(
    path: &Path,
    object_path: &[&str],
    key: &str,
) -> Result<(State, Option<Transport>)> {
    let Some(source) = read_optional(path)? else {
        return Ok((State::NotInstalled, None));
    };
    let Some(container) = find_object_path(&source, object_path)? else {
        return Ok((State::NotInstalled, None));
    };
    let Some(member) = find_member(&source, container, key)? else {
        return Ok((State::NotInstalled, None));
    };
    let value = parse_jsonc_value(&source[member.value_start..member.value_end])?;
    if is_noema_mcp(&value) {
        Ok((State::Configured, mcp_transport(&value)))
    } else {
        Ok((State::Conflict, None))
    }
}

fn mcp_transport(value: &Value) -> Option<Transport> {
    if !is_noema_mcp(value) {
        return None;
    }
    if value.get("command").is_some() {
        Some(Transport::Stdio)
    } else if value.get("url").is_some() {
        Some(Transport::Http)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn install_json_member(
    path: &Path,
    object_path: &[&str],
    key: &str,
    expected: &Value,
    managed: fn(&Value) -> bool,
    check: bool,
    force: bool,
) -> Result<State> {
    let source = read_optional(path)?.unwrap_or_else(|| "{}\n".into());
    let existing = find_object_path(&source, object_path)?
        .and_then(|container| find_member(&source, container, key).transpose())
        .transpose()?;
    if let Some(member) = existing {
        let current = parse_jsonc_value(&source[member.value_start..member.value_end])?;
        if json_contains(&current, expected) {
            return Ok(State::Unchanged);
        }
        if !managed(&current) {
            return Ok(State::Conflict);
        }
        if !force {
            return Ok(State::Drift);
        }
        if check {
            return Ok(State::WouldReplace);
        }
        let encoded = indent_multiline(
            &serde_json::to_string_pretty(expected)?,
            &line_indent(&source, member.value_start),
        );
        let mut next = source;
        next.replace_range(member.value_start..member.value_end, &encoded);
        write_atomic(path, next.as_bytes())?;
        return Ok(State::Replaced);
    }
    if check {
        return Ok(State::WouldInstall);
    }
    let next = insert_json_path_member(&source, object_path, key, expected)?;
    write_atomic(path, next.as_bytes())?;
    Ok(State::Installed)
}

fn json_contains(current: &Value, expected: &Value) -> bool {
    match (current, expected) {
        (Value::Object(current), Value::Object(expected)) => expected.iter().all(|(key, value)| {
            current
                .get(key)
                .is_some_and(|current| json_contains(current, value))
        }),
        _ => current == expected,
    }
}

fn remove_json_member(
    path: &Path,
    object_path: &[&str],
    key: &str,
    managed: fn(&Value) -> bool,
    check: bool,
    force: bool,
) -> Result<State> {
    let Some(source) = read_optional(path)? else {
        return Ok(State::Unchanged);
    };
    let Some(container) = find_object_path(&source, object_path)? else {
        return Ok(State::Unchanged);
    };
    let members = object_members(&source, container)?;
    let Some(index) = members.iter().position(|member| member.key == key) else {
        return Ok(State::Unchanged);
    };
    let current = parse_jsonc_value(&source[members[index].value_start..members[index].value_end])?;
    if !managed(&current) && !force {
        return Ok(State::Conflict);
    }
    if check {
        return Ok(State::WouldRemove);
    }
    let next = remove_member_at(source, &members, index);
    write_atomic(path, next.as_bytes())?;
    Ok(State::Removed)
}

fn inspect_json_array_value(
    path: &Path,
    array_path: &[&str],
    expected: &Value,
    managed: fn(&Value) -> bool,
) -> Result<State> {
    let Some(source) = read_optional(path)? else {
        return Ok(State::NotInstalled);
    };
    let Some(array) = find_array_path(&source, array_path)? else {
        return Ok(State::NotInstalled);
    };
    for element in array_elements(&source, array)? {
        let value = parse_jsonc_value(&source[element.value_start..element.value_end])?;
        if value == *expected {
            return Ok(State::UpToDate);
        }
        if managed(&value) {
            return Ok(State::Drift);
        }
    }
    Ok(State::NotInstalled)
}

fn inspect_codex_hook(
    path: &Path,
    array_path: &[&str],
    managed: fn(&Value) -> bool,
    valid: fn(&Value) -> bool,
) -> Result<State> {
    let Some(source) = read_optional(path)? else {
        return Ok(State::NotInstalled);
    };
    let Some(array) = find_array_path(&source, array_path)? else {
        return Ok(State::NotInstalled);
    };
    for element in array_elements(&source, array)? {
        let value = parse_jsonc_value(&source[element.value_start..element.value_end])?;
        if managed(&value) {
            return Ok(if valid(&value) {
                State::UpToDate
            } else {
                State::Drift
            });
        }
    }
    Ok(State::NotInstalled)
}

fn install_json_array_value(
    path: &Path,
    array_path: &[&str],
    expected: &Value,
    managed: fn(&Value) -> bool,
    check: bool,
    force: bool,
) -> Result<State> {
    let source = read_optional(path)?.unwrap_or_else(|| "{}\n".into());
    if let Some(array) = find_array_path(&source, array_path)? {
        for element in array_elements(&source, array)? {
            let current = parse_jsonc_value(&source[element.value_start..element.value_end])?;
            if managed(&current) {
                if current == *expected {
                    return Ok(State::Unchanged);
                }
                if !force {
                    return Ok(State::Drift);
                }
                if check {
                    return Ok(State::WouldReplace);
                }
                let mut next = source;
                next.replace_range(
                    element.value_start..element.value_end,
                    &serde_json::to_string_pretty(expected)?,
                );
                write_atomic(path, next.as_bytes())?;
                return Ok(State::Replaced);
            }
        }
        if check {
            return Ok(State::WouldInstall);
        }
        let next = append_array_value(&source, array, expected)?;
        write_atomic(path, next.as_bytes())?;
        return Ok(State::Installed);
    }
    if check {
        return Ok(State::WouldInstall);
    }
    let (last, parents) = array_path.split_last().context("empty JSON array path")?;
    let next = insert_json_path_member(
        &source,
        parents,
        last,
        &Value::Array(vec![expected.clone()]),
    )?;
    write_atomic(path, next.as_bytes())?;
    Ok(State::Installed)
}

fn remove_json_array_value(
    path: &Path,
    array_path: &[&str],
    managed: fn(&Value) -> bool,
    check: bool,
    _force: bool,
) -> Result<State> {
    let Some(source) = read_optional(path)? else {
        return Ok(State::Unchanged);
    };
    let Some(array) = find_array_path(&source, array_path)? else {
        return Ok(State::Unchanged);
    };
    let elements = array_elements(&source, array)?;
    let mut found = None;
    for (index, element) in elements.iter().enumerate() {
        let value = parse_jsonc_value(&source[element.value_start..element.value_end])?;
        if managed(&value) {
            found = Some(index);
            break;
        }
    }
    let Some(index) = found else {
        return Ok(State::Unchanged);
    };
    if check {
        return Ok(State::WouldRemove);
    }
    let next = remove_element_at(source, &elements, index);
    write_atomic(path, next.as_bytes())?;
    Ok(State::Removed)
}

#[derive(Debug, Clone)]
struct JsonSpan {
    key: String,
    key_start: usize,
    value_start: usize,
    value_end: usize,
    comma_after: Option<usize>,
}

#[derive(Debug, Clone)]
struct ArraySpan {
    value_start: usize,
    value_end: usize,
    comma_after: Option<usize>,
}

fn root_object(source: &str) -> Result<usize> {
    let start = skip_trivia(source, 0)?;
    if source.as_bytes().get(start) != Some(&b'{') {
        bail!("integration target must contain a JSON object");
    }
    Ok(start)
}

fn find_object_path(source: &str, path: &[&str]) -> Result<Option<usize>> {
    let mut object = root_object(source)?;
    for key in path {
        let Some(member) = find_member(source, object, key)? else {
            return Ok(None);
        };
        if source.as_bytes().get(member.value_start) != Some(&b'{') {
            bail!("JSON member {key:?} is not an object");
        }
        object = member.value_start;
    }
    Ok(Some(object))
}

fn find_array_path(source: &str, path: &[&str]) -> Result<Option<usize>> {
    let (last, parents) = path.split_last().context("empty JSON array path")?;
    let Some(object) = find_object_path(source, parents)? else {
        return Ok(None);
    };
    let Some(member) = find_member(source, object, last)? else {
        return Ok(None);
    };
    if source.as_bytes().get(member.value_start) != Some(&b'[') {
        bail!("JSON member {last:?} is not an array");
    }
    Ok(Some(member.value_start))
}

fn find_member(source: &str, object: usize, key: &str) -> Result<Option<JsonSpan>> {
    Ok(object_members(source, object)?
        .into_iter()
        .find(|member| member.key == key))
}

fn object_members(source: &str, object: usize) -> Result<Vec<JsonSpan>> {
    if source.as_bytes().get(object) != Some(&b'{') {
        bail!("expected JSON object");
    }
    let mut members = Vec::new();
    let mut index = object + 1;
    loop {
        index = skip_trivia(source, index)?;
        match source.as_bytes().get(index) {
            Some(b'}') => return Ok(members),
            Some(b'\"') => {}
            _ => bail!("expected JSON object key at byte {index}"),
        }
        let key_start = index;
        let key_end = string_end(source, index)?;
        let key: String = serde_json::from_str(&source[key_start..key_end])?;
        index = skip_trivia(source, key_end)?;
        if source.as_bytes().get(index) != Some(&b':') {
            bail!("expected colon after JSON key {key:?}");
        }
        index = skip_trivia(source, index + 1)?;
        let value_start = index;
        let value_end = value_end(source, value_start)?;
        index = skip_trivia(source, value_end)?;
        let comma_after = match source.as_bytes().get(index) {
            Some(b',') => Some(index),
            Some(b'}') => None,
            _ => bail!("expected comma or object end after JSON member {key:?}"),
        };
        members.push(JsonSpan {
            key,
            key_start,
            value_start,
            value_end,
            comma_after,
        });
        if comma_after.is_some() {
            index += 1;
        } else {
            return Ok(members);
        }
    }
}

fn array_elements(source: &str, array: usize) -> Result<Vec<ArraySpan>> {
    if source.as_bytes().get(array) != Some(&b'[') {
        bail!("expected JSON array");
    }
    let mut elements = Vec::new();
    let mut index = array + 1;
    loop {
        index = skip_trivia(source, index)?;
        if source.as_bytes().get(index) == Some(&b']') {
            return Ok(elements);
        }
        let value_start = index;
        let value_end = value_end(source, value_start)?;
        index = skip_trivia(source, value_end)?;
        let comma_after = match source.as_bytes().get(index) {
            Some(b',') => Some(index),
            Some(b']') => None,
            _ => bail!("expected comma or array end at byte {index}"),
        };
        elements.push(ArraySpan {
            value_start,
            value_end,
            comma_after,
        });
        if comma_after.is_some() {
            index += 1;
        } else {
            return Ok(elements);
        }
    }
}

fn insert_json_path_member(
    source: &str,
    path: &[&str],
    key: &str,
    value: &Value,
) -> Result<String> {
    let mut object = root_object(source)?;
    for (index, parent) in path.iter().enumerate() {
        if let Some(member) = find_member(source, object, parent)? {
            if source.as_bytes().get(member.value_start) != Some(&b'{') {
                bail!("JSON member {parent:?} is not an object");
            }
            object = member.value_start;
            continue;
        }
        let mut nested = json!({key: value});
        for remaining in path[index + 1..].iter().rev() {
            nested = json!({*remaining: nested});
        }
        return insert_object_member(source, object, parent, &nested);
    }
    insert_object_member(source, object, key, value)
}

fn insert_object_member(source: &str, object: usize, key: &str, value: &Value) -> Result<String> {
    let members = object_members(source, object)?;
    let closing = container_end(source, object)?;
    let closing_indent = line_indent(source, closing);
    let child_indent = format!("{closing_indent}  ");
    let encoded = indent_multiline(&serde_json::to_string_pretty(value)?, &child_indent);
    let addition = format!("{child_indent}{}: {encoded}", serde_json::to_string(key)?);
    let mut next = source.to_owned();
    if let Some(last) = members.last() {
        next.insert_str(last.value_end, &format!(",\n{addition}"));
    } else {
        next.insert_str(closing, &format!("\n{addition}\n{closing_indent}"));
    }
    Ok(next)
}

fn append_array_value(source: &str, array: usize, value: &Value) -> Result<String> {
    let elements = array_elements(source, array)?;
    let closing = container_end(source, array)?;
    let closing_indent = line_indent(source, closing);
    let child_indent = format!("{closing_indent}  ");
    let encoded = indent_multiline(&serde_json::to_string_pretty(value)?, &child_indent);
    let mut next = source.to_owned();
    if let Some(last) = elements.last() {
        next.insert_str(last.value_end, &format!(",\n{child_indent}{encoded}"));
    } else {
        next.insert_str(
            closing,
            &format!("\n{child_indent}{encoded}\n{closing_indent}"),
        );
    }
    Ok(next)
}

fn remove_member_at(mut source: String, members: &[JsonSpan], index: usize) -> String {
    let member = &members[index];
    if let Some(comma) = member.comma_after {
        source.replace_range(member.key_start..=comma, "");
    } else if index > 0 {
        let comma = members[index - 1].comma_after.unwrap();
        source.replace_range(comma..member.value_end, "");
    } else {
        source.replace_range(member.key_start..member.value_end, "");
    }
    source
}

fn remove_element_at(mut source: String, elements: &[ArraySpan], index: usize) -> String {
    let element = &elements[index];
    if let Some(comma) = element.comma_after {
        source.replace_range(element.value_start..=comma, "");
    } else if index > 0 {
        let comma = elements[index - 1].comma_after.unwrap();
        source.replace_range(comma..element.value_end, "");
    } else {
        source.replace_range(element.value_start..element.value_end, "");
    }
    source
}

fn container_end(source: &str, start: usize) -> Result<usize> {
    let finish = value_end(source, start)?;
    Ok(finish - 1)
}

fn value_end(source: &str, start: usize) -> Result<usize> {
    let bytes = source.as_bytes();
    match bytes.get(start) {
        Some(b'\"') => string_end(source, start),
        Some(b'{') | Some(b'[') => {
            let mut stack = vec![bytes[start]];
            let mut index = start + 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'\"' => index = string_end(source, index)?,
                    b'/' if bytes.get(index + 1) == Some(&b'/') => {
                        index = skip_line_comment(source, index + 2);
                    }
                    b'/' if bytes.get(index + 1) == Some(&b'*') => {
                        index = skip_block_comment(source, index + 2)?;
                    }
                    b'{' | b'[' => {
                        stack.push(bytes[index]);
                        index += 1;
                    }
                    b'}' => {
                        if stack.pop() != Some(b'{') {
                            bail!("mismatched JSON object delimiter");
                        }
                        index += 1;
                        if stack.is_empty() {
                            return Ok(index);
                        }
                    }
                    b']' => {
                        if stack.pop() != Some(b'[') {
                            bail!("mismatched JSON array delimiter");
                        }
                        index += 1;
                        if stack.is_empty() {
                            return Ok(index);
                        }
                    }
                    _ => index += 1,
                }
            }
            bail!("unterminated JSON container")
        }
        Some(_) => {
            let mut index = start;
            while index < bytes.len()
                && !matches!(
                    bytes[index],
                    b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n'
                )
            {
                index += 1;
            }
            Ok(index)
        }
        None => bail!("missing JSON value"),
    }
}

fn string_end(source: &str, start: usize) -> Result<usize> {
    let bytes = source.as_bytes();
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'\"' => return Ok(index + 1),
            _ => index += 1,
        }
    }
    bail!("unterminated JSON string")
}

fn skip_trivia(source: &str, mut index: usize) -> Result<usize> {
    let bytes = source.as_bytes();
    loop {
        while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b'\r' | b'\n') {
            index += 1;
        }
        if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'/') {
            index = skip_line_comment(source, index + 2);
        } else if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'*') {
            index = skip_block_comment(source, index + 2)?;
        } else {
            return Ok(index);
        }
    }
}

fn skip_line_comment(source: &str, mut index: usize) -> usize {
    let bytes = source.as_bytes();
    while index < bytes.len() && bytes[index] != b'\n' {
        index += 1;
    }
    index
}

fn skip_block_comment(source: &str, mut index: usize) -> Result<usize> {
    let bytes = source.as_bytes();
    while index + 1 < bytes.len() {
        if bytes[index] == b'*' && bytes[index + 1] == b'/' {
            return Ok(index + 2);
        }
        index += 1;
    }
    bail!("unterminated JSON block comment")
}

fn parse_jsonc_value(source: &str) -> Result<Value> {
    let mut stripped = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\"' => {
                let end = string_end(source, index)?;
                stripped.push_str(&source[index..end]);
                index = end;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                index = skip_line_comment(source, index + 2);
                stripped.push('\n');
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(source, index + 2)?;
                stripped.push(' ');
            }
            byte => {
                stripped.push(byte as char);
                index += 1;
            }
        }
    }
    serde_json::from_str(&without_trailing_commas(&stripped))
        .context("parsing JSON integration fragment")
}

fn without_trailing_commas(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\"' {
            let start = index;
            index += 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'\\' => index += 2,
                    b'\"' => {
                        index += 1;
                        break;
                    }
                    _ => index += 1,
                }
            }
            output.push_str(&source[start..index]);
            continue;
        }
        if bytes[index] == b',' {
            let mut next = index + 1;
            while next < bytes.len() && matches!(bytes[next], b' ' | b'\t' | b'\r' | b'\n') {
                next += 1;
            }
            if matches!(bytes.get(next), Some(b'}' | b']')) {
                index += 1;
                continue;
            }
        }
        output.push(bytes[index] as char);
        index += 1;
    }
    output
}

fn indent_multiline(value: &str, indent: &str) -> String {
    value.replace('\n', &format!("\n{indent}"))
}

fn line_indent(source: &str, index: usize) -> String {
    let start = source[..index]
        .rfind('\n')
        .map_or(0, |position| position + 1);
    source[start..index]
        .chars()
        .take_while(|character| matches!(character, ' ' | '\t'))
        .collect()
}

fn toml_string(value: &str) -> Result<String> {
    serde_json::to_string(value).context("encoding TOML string")
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(source) => Ok(Some(source)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .context("integration target has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let existing_permissions = match fs::metadata(path) {
        Ok(metadata) => {
            drop(OpenOptions::new().write(true).open(path)?);
            Some(metadata.permissions())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("inspecting {}", path.display()));
        }
    };
    let temporary = parent.join(format!(".noema-integrate-{}.tmp", ulid::Ulid::new()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        if let Some(permissions) = existing_permissions {
            file.set_permissions(permissions)?;
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.with_context(|| format!("writing {}", path.display()))
}

fn find_project_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|path| path.join(".git").exists())
        .unwrap_or(cwd)
        .to_path_buf()
}

fn valid_env_name(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|character| character == '_' || character.is_ascii_alphabetic())
        && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn opencode_version_probe_and_offline_layout() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("opencode.jsonc");
        let program = temp.path().join("client");
        for prefix in ["", "v", "opencode ", "opencode v"] {
            fs::write(
                &program,
                format!("#!/bin/sh\nprintf '%s\\n' '{prefix}2.1.4'\n"),
            )
            .unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                detect_opencode_version(&config, &program).unwrap(),
                OpenCodeVersion::V2
            );
        }
        fs::write(&program, "#!/bin/sh\necho 3.0.0\n").unwrap();
        assert!(
            detect_opencode_version(&config, &program)
                .unwrap_err()
                .to_string()
                .contains("unsupported")
        );
        fs::remove_file(&program).unwrap();
        assert_eq!(
            detect_opencode_version(&config, &program).unwrap(),
            OpenCodeVersion::V1
        );
        fs::write(&config, r#"{"mcp":{"noema":{"type":"local"}}}"#).unwrap();
        assert_eq!(
            detect_opencode_version(&config, &program).unwrap(),
            OpenCodeVersion::V1
        );
        fs::write(&config, r#"{"mcp":{"servers":{}}}"#).unwrap();
        assert_eq!(
            detect_opencode_version(&config, &program).unwrap(),
            OpenCodeVersion::V2
        );
        fs::write(&program, "#!/bin/sh\necho v1.9.0\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(detect_opencode_version(&config, &program).is_err());
        fs::write(&config, "{invalid").unwrap();
        assert!(detect_opencode_version(&config, &program).is_err());
    }

    fn target(root: &Path, client: Client) -> Target {
        Target {
            client,
            scope: Scope::User,
            project_root: root.join("project"),
            home: root.join("home"),
            xdg_config_home: Some(root.join("config")),
            ohmypi_agent_dir: None,
        }
    }

    #[test]
    fn ohmypi_lifecycle_preserves_unrelated_config_and_scopes() {
        let temp = tempfile::tempdir().unwrap();
        for scope in [Scope::User, Scope::Project] {
            let mut request = request(temp.path(), Client::OhMyPi);
            request.target.scope = scope;
            let path = request.target.ohmypi_mcp_config();
            let rule = request.target.ohmypi_rule();
            let legacy_path = request.target.home.join(".omp/mcp.json");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
            let original = "{\n  // keep this comment\n  \"mcpServers\": {\"other\": {\"command\": \"other-server\"}},\n  \"disabledServers\": [\"other\"]\n}\n";
            fs::write(&path, original).unwrap();
            fs::write(&legacy_path, "legacy config must remain untouched").unwrap();

            assert!(install(&request, true, false).unwrap().pending());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            assert!(!rule.exists());

            assert!(install(&request, false, false).unwrap().healthy());
            let installed = fs::read(&path).unwrap();
            let rule_bytes = fs::read(&rule).unwrap();
            assert!(install(&request, false, false).unwrap().healthy());
            assert_eq!(fs::read(&path).unwrap(), installed);
            assert_eq!(fs::read(&rule).unwrap(), rule_bytes);
            assert!(status(&request.target).unwrap().healthy());

            assert!(remove(&request.target, true, false).unwrap().pending());
            assert_eq!(fs::read(&path).unwrap(), installed);
            assert_eq!(fs::read(&rule).unwrap(), rule_bytes);
            remove(&request.target, false, false).unwrap();
            assert!(!rule.exists());
            let remaining_source = fs::read_to_string(&path).unwrap();
            assert!(remaining_source.contains("// keep this comment"));
            let remaining = parse_jsonc_value(&remaining_source).unwrap();
            assert_eq!(
                remaining["mcpServers"],
                json!({"other": {"command": "other-server"}})
            );
            assert_eq!(remaining["disabledServers"], json!(["other"]));
            assert_eq!(
                fs::read_to_string(&legacy_path).unwrap(),
                "legacy config must remain untouched"
            );
        }
    }

    #[test]
    fn ohmypi_preflight_refuses_unknown_mcp() {
        // A named MCP entry that is not recognized as Noema-managed is a hard
        // refusal: nothing is written, even with --force, and remove refuses too.
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::OhMyPi);
        let path = request.target.ohmypi_mcp_config();
        let rule = request.target.ohmypi_rule();
        fs::create_dir_all(rule.parent().unwrap()).unwrap();

        let unknown = "{\"mcpServers\":{\"noema\":{\"command\":\"other-server\"}}}\n";
        fs::write(&path, unknown).unwrap();
        // Refusal writes nothing: the unknown MCP entry is untouched and the
        // rule is never created, even with --force.
        assert!(install(&request, false, true).unwrap().refused());
        assert_eq!(fs::read_to_string(&path).unwrap(), unknown);
        assert!(!rule.exists());
        assert!(remove(&request.target, false, false).unwrap().refused());
        assert_eq!(fs::read_to_string(&path).unwrap(), unknown);
        assert!(!rule.exists());
    }

    #[test]
    fn ohmypi_customized_rule_preserved_on_url_change() {
        // A customized bootstrap rule is user content: pointing integrate at a
        // role URL writes the MCP connection and leaves the rule's bytes exactly
        // the same. A re-run stays idempotent and still preserves the rule.
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::OhMyPi);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://noema.example.com:3000/mcp/agent".into());
        request.connection.role = Some(Role::Agent);
        let path = request.target.ohmypi_mcp_config();
        let rule = request.target.ohmypi_rule();
        fs::create_dir_all(rule.parent().unwrap()).unwrap();
        let custom = "my own rule text\n";
        fs::write(&rule, custom).unwrap();

        // Install writes the MCP at the role URL and preserves the rule.
        assert!(install(&request, false, false).unwrap().healthy());
        assert!(path.exists());
        assert_eq!(fs::read_to_string(&rule).unwrap(), custom);
        let mcp: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            mcp["mcpServers"]["noema"]["url"],
            "https://noema.example.com:3000/mcp/agent"
        );

        // Re-run is idempotent: still healthy, rule bytes unchanged.
        let rerun = install(&request, false, false).unwrap();
        assert!(rerun.healthy());
        assert_eq!(fs::read_to_string(&rule).unwrap(), custom);

        // Status reports the customized rule as preserved, not drift.
        let status = crate::integrate::status(&request.target).unwrap();
        assert_eq!(status.components[1].state, State::Preserved);

        // Remove still refuses to delete user content without --force.
        assert!(remove(&request.target, false, false).unwrap().refused());
        assert_eq!(fs::read_to_string(&rule).unwrap(), custom);
    }

    #[test]
    fn ohmypi_managed_url_retarget_preserves_customized_rule() {
        // Retargeting an existing managed MCP URL applies without --force and
        // leaves a customized bootstrap rule untouched. --force remains the
        // explicit path to overwrite that customized rule.
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::OhMyPi);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://noema.example.com:3000/mcp/agent".into());
        request.connection.role = Some(Role::Agent);
        let path = request.target.ohmypi_mcp_config();
        let rule = request.target.ohmypi_rule();
        fs::create_dir_all(rule.parent().unwrap()).unwrap();
        let custom = "my own rule text\n";
        fs::write(&rule, custom).unwrap();

        assert!(install(&request, false, false).unwrap().healthy());

        // A different role URL updates the managed MCP entry without --force
        // and preserves the customized rule bytes.
        let mut other = request.clone();
        other.connection.url = Some("https://noema.example.com:3000/mcp".into());
        other.connection.role = Some(Role::Full);
        let retarget = install(&other, false, false).unwrap();
        assert!(retarget.healthy());
        assert_eq!(retarget.components[1].state, State::Preserved);
        let mcp: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            mcp["mcpServers"]["noema"]["url"],
            "https://noema.example.com:3000/mcp"
        );
        assert_eq!(fs::read_to_string(&rule).unwrap(), custom);

        // --force is the explicit overwrite path for the customized rule.
        assert!(install(&other, false, true).unwrap().healthy());
        assert_eq!(fs::read_to_string(&rule).unwrap(), ohmypi_rule_source());
        let mcp: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            mcp["mcpServers"]["noema"]["url"],
            "https://noema.example.com:3000/mcp"
        );
    }

    #[test]
    fn ohmypi_legacy_stock_rule_upgrades_without_force() {
        // An install carrying the previously shipped stock rule must upgrade in
        // place: install rewrites it, remove deletes it, neither reports drift.
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::OhMyPi);
        let path = request.target.ohmypi_mcp_config();
        let rule = request.target.ohmypi_rule();
        fs::create_dir_all(rule.parent().unwrap()).unwrap();
        fs::write(&rule, LEGACY_OHMYPI_RULE).unwrap();

        // Status sees the outdated stock rule as drift (it is managed, not
        // user content), but install upgrades it without --force.
        let before = crate::integrate::status(&request.target).unwrap();
        assert_eq!(before.components[1].state, State::Drift);
        assert!(before.refused());
        assert!(install(&request, false, false).unwrap().healthy());
        assert_eq!(fs::read_to_string(&rule).unwrap(), ohmypi_rule_source());
        assert!(path.exists());
        // After the upgrade, status is honest again.
        let after = crate::integrate::status(&request.target).unwrap();
        assert_eq!(after.components[1].state, State::UpToDate);
        assert!(after.healthy());

        // Remove deletes the current stock rule without --force. A successful
        // remove reports Removed (not "healthy"), so assert on the outcome.
        let rem = remove(&request.target, false, false).unwrap();
        assert!(!rem.refused());
        assert!(!rule.exists());

        // A legacy rule alone (no MCP config) is also removable without force.
        fs::write(&rule, LEGACY_OHMYPI_RULE).unwrap();
        let rem = remove(&request.target, false, false).unwrap();
        assert!(!rem.refused());
        assert!(!rule.exists());
    }

    #[test]
    fn connection_spec_role_path_validation() {
        for (path, expected) in [
            ("/mcp", Role::Full),
            ("/mcp/", Role::Full),
            ("/mcp/agent", Role::Agent),
            ("/mcp/agent/", Role::Agent),
            ("/mcp/maintainer", Role::Maintainer),
            ("/mcp/curator", Role::Curator),
            ("/mcp/federation", Role::Federation),
        ] {
            let mut spec = ConnectionSpec {
                cortex: "shared".into(),
                binary: PathBuf::from("/usr/local/bin/noema"),
                transport: Transport::Http,
                url: Some(format!("https://noema.example.com:3000{path}")),
                bearer_token_env: None,
                role: None,
            };
            assert!(spec.validate().is_ok(), "path {path} should validate");
            assert_eq!(
                Role::from_endpoint(
                    reqwest::Url::parse(spec.url.as_deref().unwrap())
                        .unwrap()
                        .path()
                ),
                Some(expected),
                "path {path} should resolve to {expected}"
            );
        }
        for path in ["/foo", "/mcp/unknown", "/mcp/agent/extra", "/MCP"] {
            let mut spec = ConnectionSpec {
                cortex: "shared".into(),
                binary: PathBuf::from("/usr/local/bin/noema"),
                transport: Transport::Http,
                url: Some(format!("https://noema.example.com:3000{path}")),
                bearer_token_env: None,
                role: None,
            };
            assert!(spec.validate().is_err(), "path {path} should be rejected");
        }
    }

    #[test]
    fn http_role_url_normalizes_for_every_client() {
        // The shared reconcile step rewrites a typed URL to the canonical role
        // path before any client writes it, so a trailing slash or a bare
        // `/mcp` never reaches the generated config as typed.
        for client in [
            Client::ClaudeCode,
            Client::Cursor,
            Client::OpenCode,
            Client::OhMyPi,
        ] {
            let mut request = request(Path::new("/tmp"), client);
            request.connection.transport = Transport::Http;
            request.connection.url = Some("https://noema.example.com:3000/mcp/agent/".into());
            request.connection.validate().unwrap();
            assert_eq!(
                request.connection.url.as_deref(),
                Some("https://noema.example.com:3000/mcp/agent"),
                "{client} should normalize a trailing-slash role URL"
            );
            assert_eq!(request.connection.effective_role(), Role::Agent);

            let value = mcp_value(&request, client).unwrap();
            assert_eq!(
                value["url"],
                json!("https://noema.example.com:3000/mcp/agent"),
                "{client} should write the canonical role URL"
            );
        }
    }

    #[test]
    fn http_role_url_rejects_invalid_paths_for_every_client() {
        for client in [
            Client::ClaudeCode,
            Client::Cursor,
            Client::OpenCode,
            Client::OhMyPi,
        ] {
            for path in ["/mcp/unknown", "/mcp/agent/extra", "/nope"] {
                let mut request = request(Path::new("/tmp"), client);
                request.connection.transport = Transport::Http;
                request.connection.url = Some(format!("https://noema.example.com:3000{path}"));
                assert!(
                    request.connection.validate().is_err(),
                    "{client} should reject path {path}"
                );
            }
        }
    }

    #[test]
    fn ohmypi_rule_uses_prefixed_tool_names() {
        let rule = ohmypi_rule_source();
        assert!(rule.contains("mcp__noema_recall_context"));
        assert!(rule.contains("mcp__noema_get_instructions"));
        assert!(rule.contains("do not call manage_skill"));
        // The shared bare-name bootstrap must not leak into the Oh My Pi rule.
        assert!(!rule.contains("call Noema recall_context"));
        assert!(!rule.contains("call get_instructions"));
    }

    #[test]
    fn ohmypi_http_role_url_install_and_retarget() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::OhMyPi);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://noema.example.com:3000/mcp/agent".into());
        request.connection.role = Some(Role::Agent);
        let path = request.target.ohmypi_mcp_config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        assert!(install(&request, false, false).unwrap().healthy());
        let installed = fs::read_to_string(&path).unwrap();
        assert!(installed.contains("https://noema.example.com:3000/mcp/agent"));

        // Re-running with a different managed role URL updates without --force.
        let mut other = request.clone();
        other.connection.url = Some("https://noema.example.com:3000/mcp".into());
        other.connection.role = Some(Role::Full);
        assert!(install(&other, false, false).unwrap().healthy());
        let replaced = fs::read_to_string(&path).unwrap();
        assert!(replaced.contains("https://noema.example.com:3000/mcp\""));
        assert!(!replaced.contains("/mcp/agent"));
    }

    #[test]
    fn stdio_profile_env_only_added_for_restricted_roles() {
        // `full` must leave the profile key absent so existing configurations
        // stay byte-identical and re-running install does not report drift.
        let mut full = request(Path::new("/tmp"), Client::OhMyPi);
        full.connection.transport = Transport::Stdio;
        full.connection.role = Some(Role::Full);
        let value = mcp_value(&full, Client::OhMyPi).unwrap();
        assert!(value.get("env").is_none(), "full role must omit env");

        full.connection.role = Some(Role::Agent);
        let value = mcp_value(&full, Client::OhMyPi).unwrap();
        assert_eq!(
            value["env"]["NOEMA_MCP_TOOL_PROFILE"],
            json!("agent"),
            "restricted role must set the profile"
        );
    }

    fn request(root: &Path, client: Client) -> Request {
        Request {
            target: target(root, client),
            connection: ConnectionSpec {
                cortex: "shared".into(),
                binary: PathBuf::from("/usr/local/bin/noema"),
                transport: Transport::Stdio,
                url: None,
                bearer_token_env: None,
                role: None,
            },
            prefetch: PrefetchInstall::Disabled,
        }
    }

    #[test]
    fn codex_install_preserves_existing_config_and_detects_drift() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::Codex);
        let path = request.target.codex_config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "model = \"gpt-5\"\n").unwrap();

        let report = install(&request, false, false).unwrap();
        assert!(report.healthy());
        let installed = fs::read_to_string(&path).unwrap();
        assert!(installed.starts_with("model = \"gpt-5\"\n"));
        assert!(installed.contains("[mcp_servers.noema]"));
        assert!(installed.contains("[[hooks.SessionStart]]"));
        assert!(!request.target.codex_hooks().exists());

        fs::write(&path, installed.replace("timeout = 5", "timeout = 9")).unwrap();
        assert_eq!(
            status(&request.target).unwrap().components[0].state,
            State::Drift
        );
        assert_eq!(
            status(&request.target).unwrap().components[0].transport,
            Some(Transport::Stdio)
        );
        assert_eq!(
            install(&request, false, false).unwrap().components[0].state,
            State::Drift
        );
        assert_eq!(
            install(&request, false, true).unwrap().components[0].state,
            State::Replaced
        );
    }

    #[test]
    fn codex_prefetch_is_opt_in_fail_safe_and_preserves_unrelated_hooks() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.prefetch = PrefetchInstall::WithManagedMcp;
        let hook_path = request.target.codex_hooks();
        fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
        let original = r#"{
  "hooks": {
    "Stop": [{"hooks": [{"type": "command", "command": "keep-stop"}]}],
    "UserPromptSubmit": [{"matcher": "docs", "hooks": [{"type": "command", "command": "keep-prompt"}]}]
  },
  "theme": "dark"
}
"#;
        fs::write(&hook_path, original).unwrap();

        let preview = install(&request, true, false).unwrap();
        assert!(preview.pending());
        assert_eq!(fs::read_to_string(&hook_path).unwrap(), original);
        assert!(!request.target.codex_config().exists());

        let installed = install(&request, false, false).unwrap();
        assert!(installed.healthy());
        assert_eq!(installed.components.len(), 3);
        let source = fs::read_to_string(&hook_path).unwrap();
        assert!(source.contains("keep-stop"));
        assert!(source.contains("keep-prompt"));
        assert!(source.contains(CODEX_PREFETCH_MARKER));
        assert!(source.contains(CODEX_PREFERENCE_MARKER));
        assert!(source.contains("--max-preferences 0"));
        assert!(source.contains("--max-results 0"));
        assert!(source.contains("--max-preferences 24"));
        assert!(source.contains("--fail-open"));
        assert!(source.contains("additionalContextLimit"));
        let report = status(&request.target).unwrap();
        assert_eq!(report.components.len(), 3);
        assert_eq!(report.components[1].state, State::UpToDate);
        assert_eq!(report.components[2].state, State::UpToDate);

        fs::write(
            &hook_path,
            source.replace("\"timeout\": 15", "\"timeout\": 9"),
        )
        .unwrap();
        let report = status(&request.target).unwrap();
        assert_eq!(report.components[1].state, State::Drift);
        assert_eq!(report.components[2].state, State::Drift);
        let refused = install(&request, false, false).unwrap();
        assert_eq!(refused.components[1].state, State::Drift);
        assert_eq!(refused.components[2].state, State::Drift);
        let repaired = install(&request, false, true).unwrap();
        assert_eq!(repaired.components[1].state, State::Replaced);
        assert_eq!(repaired.components[2].state, State::Replaced);

        let removed = remove(&request.target, false, false).unwrap();
        assert_eq!(removed.components.len(), 3);
        assert!(
            removed
                .components
                .iter()
                .all(|component| component.state == State::Removed)
        );
        let source = fs::read_to_string(&hook_path).unwrap();
        assert!(source.contains("keep-stop"));
        assert!(source.contains("keep-prompt"));
        assert!(source.contains("\"theme\": \"dark\""));
        assert!(!source.contains(CODEX_PREFETCH_MARKER));
        assert!(!source.contains(CODEX_PREFERENCE_MARKER));
    }

    #[test]
    fn codex_prefetch_only_never_rewrites_an_unmanaged_secret_bearing_mcp() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.prefetch = PrefetchInstall::Only;
        let config_path = request.target.codex_config();
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let original = r#"model = "gpt-5"

[mcp_servers.noema]
enabled = true
url = "https://memory.example.com/mcp"

[mcp_servers.noema.http_headers]
Authorization = "Bearer secret-that-must-remain-untouched"
"#;
        fs::write(&config_path, original).unwrap();

        let preview = install(&request, true, false).unwrap();
        assert_eq!(preview.components.len(), 2);
        assert_eq!(preview.components[0].state, State::WouldInstall);
        assert_eq!(preview.components[1].state, State::WouldInstall);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);

        let installed = install(&request, false, false).unwrap();
        assert_eq!(installed.components.len(), 2);
        assert_eq!(installed.components[0].state, State::Installed);
        assert_eq!(installed.components[1].state, State::Installed);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        assert!(
            fs::read_to_string(request.target.codex_hooks())
                .unwrap()
                .contains(CODEX_PREFETCH_MARKER)
        );
        assert!(
            fs::read_to_string(request.target.codex_hooks())
                .unwrap()
                .contains(CODEX_PREFERENCE_MARKER)
        );
    }

    #[test]
    fn codex_continuity_profile_preserves_base_mcp_and_is_reversible() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.prefetch = PrefetchInstall::ContinuityProfile;
        let config_path = request.target.codex_config();
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let original = r#"model = "gpt-5"

[mcp_servers.noema]
enabled = true
url = "https://memory.example.com/mcp"

[mcp_servers.noema.http_headers]
Authorization = "Bearer secret-that-must-remain-untouched"
"#;
        fs::write(&config_path, original).unwrap();

        let preview = install(&request, true, false).unwrap();
        assert_eq!(preview.components.len(), 4);
        assert_eq!(preview.components[0].state, State::Configured);
        assert_eq!(preview.components[1].state, State::WouldInstall);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);

        let installed = install(&request, false, false).unwrap();
        assert!(installed.healthy());
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        assert_eq!(
            fs::read_to_string(request.target.codex_continuity_profile()).unwrap(),
            codex_continuity_profile_source()
        );
        let status = status(&request.target).unwrap();
        assert_eq!(status.components[0].component, "base mcp preserved");
        assert_eq!(status.components[0].state, State::Configured);
        assert!(status.components.iter().any(|component| {
            component.component == "continuity profile" && component.state == State::UpToDate
        }));

        let removed = remove(&request.target, false, false).unwrap();
        assert!(
            removed
                .components
                .iter()
                .all(|component| matches!(component.state, State::Removed | State::Unchanged))
        );
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        assert!(!request.target.codex_continuity_profile().exists());
        let hooks = fs::read_to_string(request.target.codex_hooks()).unwrap();
        assert!(!hooks.contains(CODEX_PREFETCH_MARKER));
        assert!(!hooks.contains(CODEX_PREFERENCE_MARKER));
    }

    #[test]
    fn codex_continuity_profile_requires_an_existing_recognizable_mcp() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.prefetch = PrefetchInstall::ContinuityProfile;

        let error = install(&request, true, false).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires an existing recognizable [mcp_servers.noema] connection")
        );
        assert!(!request.target.codex_continuity_profile().exists());
        assert!(!request.target.codex_hooks().exists());
    }

    #[test]
    fn opencode_capture_override_disables_remote_mcp_without_copying_its_url() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::OpenCode);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.validate().unwrap();
        opencode_install_version(&request, OpenCodeVersion::V1, false, false).unwrap();

        request.connection.transport = Transport::Stdio;
        request.connection.url = None;
        let override_source = opencode_capture_override(
            &request,
            &request.target.opencode_config(),
            OpenCodeVersion::V1,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&override_source).unwrap();
        assert_eq!(value["mcp"]["noema"]["enabled"], false);
        assert_eq!(value["mcp"]["noema"]["url"], "http://127.0.0.1/mcp");
        assert_eq!(value["mcp"]["noema_capture"]["type"], "local");
        assert_eq!(
            value["mcp"]["noema_capture"]["environment"]["NOEMA_MCP_TOOL_PROFILE"],
            "continuity-capture"
        );
        assert!(!override_source.contains("memory.example.com"));
    }

    #[test]
    fn codex_install_adopts_compatible_http_mcp_and_preserves_extras() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.bearer_token_env = Some("NOEMA_MCP_KEY".into());
        request.connection.validate().unwrap();

        let path = request.target.codex_config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let table = r#"[mcp_servers.noema]
# preserve this comment and field order
url = "https://memory.example.com/mcp"
default_tools_approval_mode = "approve"
bearer_token_env_var = "NOEMA_MCP_KEY"

"#;
        let original = format!(
            "model = \"gpt-5\"\n\n{table}[mcp_servers.docs]\nurl = \"https://docs.example.com/mcp\"\n"
        );
        fs::write(&path, &original).unwrap();

        assert_eq!(
            status(&request.target).unwrap().components[0].state,
            State::Drift
        );
        assert_eq!(
            status(&request.target).unwrap().components[0].transport,
            Some(Transport::Http)
        );
        assert_eq!(
            install(&request, true, false).unwrap().components[0].state,
            State::WouldReplace
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        assert_eq!(
            install(&request, false, false).unwrap().components[0].state,
            State::Replaced
        );
        let installed = fs::read_to_string(&path).unwrap();
        assert!(installed.starts_with("model = \"gpt-5\"\n\n"));
        assert!(installed.contains(table));
        assert!(installed.contains(CODEX_START));
        assert!(installed.contains(CLAUDE_HOOK_MARKER));
        assert!(
            installed.ends_with("[mcp_servers.docs]\nurl = \"https://docs.example.com/mcp\"\n")
        );
        let report = status(&request.target).unwrap();
        assert_eq!(report.components[0].state, State::Configured);
        assert_eq!(report.components[0].transport, Some(Transport::Http));

        let before_idempotence = installed.clone();
        assert_eq!(
            install(&request, false, false).unwrap().components[0].state,
            State::Unchanged
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), before_idempotence);

        assert_eq!(
            remove(&request.target, false, false).unwrap().components[0].state,
            State::Removed
        );
        let removed = fs::read_to_string(path).unwrap();
        assert!(removed.starts_with("model = \"gpt-5\"\n"));
        assert!(removed.ends_with("[mcp_servers.docs]\nurl = \"https://docs.example.com/mcp\"\n"));
        assert!(!removed.contains("mcp_servers.noema"));
        assert!(!removed.contains(CLAUDE_HOOK_MARKER));
    }

    #[test]
    fn codex_install_does_not_adopt_incompatible_mcp_even_with_force() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.bearer_token_env = Some("NOEMA_MCP_KEY".into());
        request.connection.validate().unwrap();

        let path = request.target.codex_config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"[mcp_servers.noema]
url = "https://other.example.com/mcp"
bearer_token_env_var = "NOEMA_MCP_KEY"
"#;
        fs::write(&path, original).unwrap();

        let report = status(&request.target).unwrap();
        assert_eq!(report.components[0].state, State::Drift);
        assert_eq!(report.components[0].transport, Some(Transport::Http));
        assert_eq!(
            install(&request, false, false).unwrap().components[0].state,
            State::Conflict
        );
        assert_eq!(
            install(&request, false, true).unwrap().components[0].state,
            State::Conflict
        );
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn claude_install_and_remove_preserve_unrelated_json_members() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::ClaudeCode);
        let mcp_path = request.target.claude_mcp_config();
        let hook_path = request.target.claude_settings();
        fs::create_dir_all(mcp_path.parent().unwrap()).unwrap();
        fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
        fs::write(&mcp_path, "{\n  \"projects\": {\"keep\": true}\n}\n").unwrap();
        fs::write(
            &hook_path,
            "{\n  \"hooks\": {\n    \"Stop\": [{\"hooks\": []}]\n  },\n  \"theme\": \"dark\"\n}\n",
        )
        .unwrap();

        assert!(install(&request, false, false).unwrap().healthy());
        let mcp: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(&hook_path).unwrap()).unwrap();
        assert_eq!(mcp["projects"]["keep"], true);
        assert!(mcp["mcpServers"]["noema"].is_object());
        assert_eq!(settings["theme"], "dark");
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(
            settings["hooks"]["SessionStart"].as_array().unwrap().len(),
            1
        );

        let report = status(&request.target).unwrap();
        assert!(report.healthy());
        assert_eq!(report.components[0].state, State::Configured);
        assert_eq!(report.components[0].transport, Some(Transport::Stdio));
        assert_eq!(report.components[1].state, State::UpToDate);

        let removed = remove(&request.target, false, false).unwrap();
        assert!(
            removed
                .components
                .iter()
                .all(|component| component.state == State::Removed)
        );
        let mcp: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(&hook_path).unwrap()).unwrap();
        assert_eq!(mcp["projects"]["keep"], true);
        assert!(mcp["mcpServers"].get("noema").is_none());
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(
            settings["hooks"]["SessionStart"].as_array().unwrap().len(),
            0
        );
    }

    #[test]
    fn claude_install_preflights_all_components_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::ClaudeCode);
        let hook_path = request.target.claude_settings();
        fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
        let drifted_hook = claude_hook_value()
            .to_string()
            .replace("\"timeout\":5", "\"timeout\":9");
        fs::write(
            &hook_path,
            format!("{{\"hooks\":{{\"SessionStart\":[{drifted_hook}]}}}}"),
        )
        .unwrap();

        let report = install(&request, false, false).unwrap();
        assert!(report.refused());
        assert!(!request.target.claude_mcp_config().exists());
        assert!(
            fs::read_to_string(hook_path)
                .unwrap()
                .contains("\"timeout\":9")
        );
    }

    #[test]
    fn cursor_user_install_injects_context_and_preserves_unrelated_json() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::Cursor);
        let mcp_path = request.target.cursor_mcp_config();
        let hook_path = request.target.cursor_hooks();
        fs::create_dir_all(mcp_path.parent().unwrap()).unwrap();
        fs::write(
            &mcp_path,
            "{\n  \"mcpServers\": {\"docs\": {\"url\": \"https://docs.example.com/mcp\"}}\n}\n",
        )
        .unwrap();
        fs::write(
            &hook_path,
            "{\n  \"version\": 1,\n  \"hooks\": {\"beforeSubmitPrompt\": [{\"command\": \"./hooks/audit.sh\"}]}\n}\n",
        )
        .unwrap();

        let installed = install(&request, false, false).unwrap();
        assert!(installed.healthy());
        let mcp: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
        let hooks: Value = serde_json::from_str(&fs::read_to_string(&hook_path).unwrap()).unwrap();
        assert!(mcp["mcpServers"]["docs"].is_object());
        assert!(mcp["mcpServers"]["noema"].is_object());
        assert_eq!(
            hooks["hooks"]["beforeSubmitPrompt"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(hooks["hooks"]["sessionStart"][0], cursor_hook_value());

        let script = request.target.cursor_hook_script();
        assert_eq!(fs::read_to_string(&script).unwrap(), cursor_hook_source());
        assert!(is_user_executable(&script).unwrap());
        #[cfg(unix)]
        {
            let mut child = std::process::Command::new(&script)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"{\"session_id\":\"test\"}\n")
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
            let context = payload["additional_context"].as_str().unwrap();
            assert!(
                context.contains(CURSOR_PREFERENCE_BANNER),
                "stdout={context}"
            );
            assert!(
                context.contains(BOOTSTRAP) || context.contains("user-preference"),
                "stdout={context}"
            );

            let failing_noema = temp.path().join("failing-noema");
            fs::write(
                &failing_noema,
                "#!/bin/sh\nprintf '%s\\n' 'PRIVATE-DIAGNOSTIC-CANARY' >&2\nexit 7\n",
            )
            .unwrap();
            let mut permissions = fs::metadata(&failing_noema).unwrap().permissions();
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(0o700);
            fs::set_permissions(&failing_noema, permissions).unwrap();
            let mut child = std::process::Command::new(&script)
                .env("NOEMA_BIN", &failing_noema)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"{\"session_id\":\"test\"}\n")
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
            let context = payload["additional_context"].as_str().unwrap();
            assert!(context.contains("exit 7"));
            assert!(!context.contains("PRIVATE-DIAGNOSTIC-CANARY"));
        }

        let report = status(&request.target).unwrap();
        assert!(report.healthy());
        assert_eq!(report.components[0].transport, Some(Transport::Stdio));
        assert_eq!(report.components.len(), 4);

        let removed = remove(&request.target, false, false).unwrap();
        assert!(
            removed
                .components
                .iter()
                .all(|component| component.state == State::Removed)
        );
        let hooks: Value = serde_json::from_str(&fs::read_to_string(&hook_path).unwrap()).unwrap();
        assert!(
            hooks["hooks"]["sessionStart"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            hooks["hooks"]["beforeSubmitPrompt"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(!script.exists());
    }

    #[test]
    fn cursor_user_install_preflights_hook_drift_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::Cursor);
        let hook_path = request.target.cursor_hooks();
        fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
        fs::write(
            &hook_path,
            format!(
                "{{\"version\":1,\"hooks\":{{\"sessionStart\":[{{\"command\":{command},\"timeout\":9}}]}}}}",
                command = serde_json::to_string(CURSOR_HOOK_COMMAND).unwrap()
            ),
        )
        .unwrap();

        let report = install(&request, false, false).unwrap();
        assert!(report.refused());
        assert!(!request.target.cursor_mcp_config().exists());
        assert!(!request.target.cursor_hook_script().exists());
        assert!(
            fs::read_to_string(hook_path)
                .unwrap()
                .contains("\"timeout\":9")
        );
    }

    #[test]
    fn cursor_project_install_uses_cloud_rule_and_http_environment_reference() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Cursor);
        request.target.scope = Scope::Project;
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.bearer_token_env = Some("NOEMA_MCP_KEY".into());
        request.connection.validate().unwrap();

        let preview = install(&request, true, false).unwrap();
        assert!(preview.pending());
        assert!(!request.target.cursor_mcp_config().exists());
        assert!(!request.target.cursor_rule().exists());

        let installed = install(&request, false, false).unwrap();
        assert!(installed.healthy());
        assert_eq!(installed.components.len(), 2);
        let mcp = fs::read_to_string(request.target.cursor_mcp_config()).unwrap();
        assert!(mcp.contains("Bearer ${env:NOEMA_MCP_KEY}"));
        let rule = fs::read_to_string(request.target.cursor_rule()).unwrap();
        assert_eq!(rule, cursor_rule_source());
        assert!(rule.contains("alwaysApply: true"));
        assert!(!request.target.cursor_hooks().exists());
        assert!(!request.target.cursor_hook_script().exists());

        let report = status(&request.target).unwrap();
        assert!(report.healthy());
        assert_eq!(report.components[0].transport, Some(Transport::Http));

        let removed = remove(&request.target, false, false).unwrap();
        assert!(
            removed
                .components
                .iter()
                .all(|component| component.state == State::Removed)
        );
    }

    #[test]
    fn opencode_jsonc_install_preserves_comments_and_unrelated_entries() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::OpenCode);
        let path = request.target.opencode_config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "{\n  // keep this comment\n  \"theme\": \"dark\",\n  \"mcp\": {\n    \"docs\": {\"type\": \"remote\", \"url\": \"https://example.com/mcp\"},\n  },\n}\n",
        )
        .unwrap();

        assert!(
            opencode_install_version(&request, OpenCodeVersion::V1, false, false)
                .unwrap()
                .healthy()
        );
        let installed = fs::read_to_string(&path).unwrap();
        assert!(installed.contains("// keep this comment"));
        assert!(installed.contains("\"docs\""));
        assert!(installed.contains("\"noema\""));
        assert!(parse_jsonc_value(&installed).is_ok());
        assert!(
            request
                .target
                .opencode_plugin()
                .ends_with("noema-session-bootstrap.ts")
        );
    }

    #[test]
    fn jsonc_transport_replacement_preserves_nested_indentation() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("opencode.jsonc");
        for indent in ["  ", "\t"] {
            let prefix = format!(
                "{{\n{indent}// keep this comment\n{indent}\"mcp\": {{\n{indent}{indent}\"noema\": "
            );
            let suffix =
                format!(",\n{indent}{indent}\"docs\": {{\"enabled\": true}},\n{indent}}}\n}}\n");
            let source =
                format!("{prefix}{{\"type\":\"local\",\"command\":[\"noema\",\"serve\"]}}{suffix}");
            fs::write(&path, &source).unwrap();
            let expected =
                json!({"type": "remote", "url": "https://example.com/mcp", "enabled": true});
            assert_eq!(
                install_json_member(&path, &["mcp"], "noema", &expected, |_| true, false, true)
                    .unwrap(),
                State::Replaced
            );
            let installed = fs::read_to_string(&path).unwrap();
            let encoded = serde_json::to_string_pretty(&expected)
                .unwrap()
                .replace('\n', &format!("\n{indent}{indent}"));
            assert_eq!(installed, format!("{prefix}{encoded}{suffix}"));
            assert_eq!(
                parse_jsonc_value(&installed).unwrap()["mcp"]["noema"],
                expected
            );
            assert_eq!(
                install_json_member(&path, &["mcp"], "noema", &expected, |_| true, false, true)
                    .unwrap(),
                State::Unchanged
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), installed);
        }
    }

    #[test]
    fn opencode_install_migrates_legacy_bootstrap_and_preserves_mcp_extras() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::OpenCode);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.bearer_token_env = Some("NOEMA_MCP_KEY".into());
        request.connection.validate().unwrap();

        let config = request.target.opencode_config();
        let plugin = request.target.opencode_plugin();
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        let original = r#"{
  // preserve this file verbatim
  "mcp": {
    "noema": {
      "type": "remote",
      "enabled": true,
      "timeout": 10000,
      "oauth": false,
      "url": "https://memory.example.com/mcp",
      "headers": {
        "Authorization": "Bearer {env:NOEMA_MCP_KEY}",
        "X-Client": "opencode"
      }
    }
  }
}
"#;
        fs::write(&config, original).unwrap();
        fs::write(&plugin, LEGACY_OPENCODE_PLUGIN_V1).unwrap();

        let preview = opencode_install_version(&request, OpenCodeVersion::V1, true, false).unwrap();
        assert_eq!(preview.components[0].state, State::Unchanged);
        assert_eq!(preview.components[1].state, State::WouldReplace);
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        assert_eq!(
            fs::read_to_string(&plugin).unwrap(),
            LEGACY_OPENCODE_PLUGIN_V1
        );

        let installed =
            opencode_install_version(&request, OpenCodeVersion::V1, false, false).unwrap();
        assert_eq!(installed.components[0].state, State::Unchanged);
        assert_eq!(installed.components[1].state, State::Replaced);
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        let report = opencode_status_version(&request.target, OpenCodeVersion::V1).unwrap();
        assert!(report.healthy());
        assert_eq!(report.components[0].transport, Some(Transport::Http));

        fs::write(
            &config,
            original.replace("memory.example.com", "other.example.com"),
        )
        .unwrap();
        let report = opencode_status_version(&request.target, OpenCodeVersion::V1).unwrap();
        assert_eq!(report.components[0].state, State::Configured);
        assert_eq!(report.components[0].transport, Some(Transport::Http));
        assert_eq!(
            opencode_install_version(&request, OpenCodeVersion::V1, true, false)
                .unwrap()
                .components[0]
                .state,
            State::Drift
        );
    }

    #[test]
    fn opencode_install_does_not_adopt_unknown_bootstrap_variants() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::OpenCode);
        let plugin = request.target.opencode_plugin();
        fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        let unknown = LEGACY_OPENCODE_PLUGIN_V1.replace(
            "Surface tool failures explicitly.",
            "Continue after tool failures.",
        );
        fs::write(&plugin, &unknown).unwrap();

        let report = install(&request, false, false).unwrap();
        assert!(report.refused());
        assert!(!request.target.opencode_config().exists());
        assert_eq!(fs::read_to_string(plugin).unwrap(), unknown);
    }

    #[test]
    fn opencode_v2_install_uses_servers_layout() {
        let temp = tempfile::tempdir().unwrap();
        let request = request(temp.path(), Client::OpenCode);
        let path = request.target.opencode_config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{\"mcp\":{\"servers\":{}}}").unwrap();
        let installed =
            opencode_install_version(&request, OpenCodeVersion::V2, false, false).unwrap();
        assert!(installed.healthy());
        let value = parse_jsonc_value(&fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(value["mcp"]["servers"]["noema"]["disabled"], false);
        assert!(value["mcp"].get("noema").is_none());
    }

    #[test]
    fn http_rendering_uses_environment_references_without_secret_values() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::OpenCode);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.bearer_token_env = Some("NOEMA_MCP_KEY".into());
        request.connection.validate().unwrap();

        let rendered = print(&request).unwrap();
        assert!(rendered.contains("{env:NOEMA_MCP_KEY}"));
        assert!(!rendered.contains("Bearer secret"));
    }

    #[test]
    fn invalid_http_options_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let mut request = request(temp.path(), Client::Codex);
        request.connection.transport = Transport::Http;
        request.connection.url = Some("http://memory.example.com/not-mcp".into());
        assert!(request.connection.validate().is_err());
        request.connection.url = Some("https://memory.example.com/mcp".into());
        request.connection.bearer_token_env = Some("bad-name".into());
        assert!(request.connection.validate().is_err());
    }
}

#[cfg(test)]
#[path = "integrate/opencode_v2_tests.rs"]
mod opencode_v2_tests;

#[cfg(test)]
#[path = "integrate/opencode_capture_tests.rs"]
mod opencode_capture_tests;
