use std::path::{Component, Path, PathBuf};

pub struct SkillEntry {
    pub name: &'static str,
    pub description: &'static str,
    /// One of: "skill", "agent", "extension".
    /// - skill: SKILL.md plus optional supplementary files under a skills/ dir
    /// - agent: single-file markdown installed under an agents/ or skills/ dir
    /// - extension: multi-file bundle for an AI coding agent platform (e.g. pi)
    pub entry_type: &'static str,
    /// SKILL.md / agent.md body, or empty for entry_type == "extension".
    pub content: &'static str,
    /// Platform slug for entry_type == "extension". One of: "pi".
    /// Empty for skills and agents.
    pub platform: &'static str,
    /// Supplementary files for skills, or all files for extensions.
    /// Each tuple is `(safe_relative_path_within_entry_dir, file_contents)`.
    /// Empty for single-file skills and agents.
    pub files: &'static [(&'static str, &'static str)],
}

/// Supplementary files bundled with the `dd-idp` skill.
static DD_IDP_FILES: &[(&str, &str)] = &[
    (
        "references/ueg-dsl.md",
        include_str!("../skills/dd-idp/references/ueg-dsl.md"),
    ),
    (
        "references/footguns.md",
        include_str!("../skills/dd-idp/references/footguns.md"),
    ),
    (
        "references/recipes.md",
        include_str!("../skills/dd-idp/references/recipes.md"),
    ),
];

static DD_UNBLOCK_PR_FILES: &[(&str, &str)] = &[(
    "references/failure-classification.md",
    include_str!("../skills/dd-unblock-pr/references/failure-classification.md"),
)];

static DD_TRIAGE_FLAKY_TEST_FILES: &[(&str, &str)] = &[(
    "references/fix-patterns.md",
    include_str!("../skills/dd-triage-flaky-test/references/fix-patterns.md"),
)];

/// Files for the `dd-pup-pi` extension bundle (pi coding agent).
static DD_PUP_PI_FILES: &[(&str, &str)] = &[
    (
        "index.ts",
        include_str!("../skills/extensions/dd-pup-pi/index.ts"),
    ),
    (
        "package.json",
        include_str!("../skills/extensions/dd-pup-pi/package.json"),
    ),
    (
        "README.md",
        include_str!("../skills/extensions/dd-pup-pi/README.md"),
    ),
];

pub static SKILLS: &[SkillEntry] = &[
    // --- Skills (from agent-skills + claude-plugin) ---
    SkillEntry {
        name: "dd-pup",
        description: "Datadog CLI (pup). OAuth2 auth with token refresh.",
        entry_type: "skill",
        content: include_str!("../skills/dd-pup/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-monitors",
        description: "Monitor management - create, update, mute, and alerting best practices.",
        entry_type: "skill",
        content: include_str!("../skills/dd-monitors/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-logs",
        description: "Log management - search, pipelines, archives, and cost control.",
        entry_type: "skill",
        content: include_str!("../skills/dd-logs/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-apm",
        description: "APM - traces, services, dependencies, performance analysis.",
        entry_type: "skill",
        content: include_str!("../skills/dd-apm/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-debugger",
        description: "Live Debugger - create, delete, and watch log probes and events.",
        entry_type: "skill",
        content: include_str!("../skills/dd-debugger/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-docs",
        description: "Datadog docs lookup using docs.datadoghq.com/llms.txt.",
        entry_type: "skill",
        content: include_str!("../skills/dd-docs/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-code-generation",
        description: "Use pup CLI or generate code (TypeScript, Python, Java, Go, Rust).",
        entry_type: "skill",
        content: include_str!("../skills/dd-code-generation/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-file-issue",
        description: "File GitHub issues to the right repository (pup CLI or plugin).",
        entry_type: "skill",
        content: include_str!("../skills/dd-file-issue/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-symdb",
        description: "Symbol Database - search service symbols, find probe-able methods.",
        entry_type: "skill",
        content: include_str!("../skills/dd-symdb/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-inference-benchmarks",
        description: "Inference benchmarks (GPU Monitoring) - load-test a model endpoint, wait for runs, compare results, and replay uploaded traces.",
        entry_type: "skill",
        content: include_str!("../skills/dd-inference-benchmarks/SKILL.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dd-unblock-pr",
        description: "Investigate a failing PR CI pipeline — attribute failures as flaky, infra, or regression and propose a targeted action.",
        entry_type: "skill",
        content: include_str!("../skills/dd-unblock-pr/SKILL.md"),
        platform: "",
        files: DD_UNBLOCK_PR_FILES,
    },
    SkillEntry {
        name: "dd-triage-flaky-test",
        description: "Investigate a specific flaky test — get history, category, and recommend fix or quarantine.",
        entry_type: "skill",
        content: include_str!("../skills/dd-triage-flaky-test/SKILL.md"),
        platform: "",
        files: DD_TRIAGE_FLAKY_TEST_FILES,
    },
    SkillEntry {
        name: "dd-idp",
        description: "Explore software, ownership, engineering work and delivery, infrastructure, operations, and security through Datadog's entity graph, connected integrations, and custom entities.",
        entry_type: "skill",
        content: include_str!("../skills/dd-idp/SKILL.md"),
        platform: "",
        files: DD_IDP_FILES,
    },
    // --- Domain Agents (from datadog-api-claude-plugin) ---
    SkillEntry {
        name: "agentless-scanning",
        description: "Manage Datadog Agentless Scanning for AWS and Azure resources.",
        entry_type: "agent",
        content: include_str!("../agents/agentless-scanning.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "api-management",
        description: "Manage API keys and Application keys for authentication.",
        entry_type: "agent",
        content: include_str!("../agents/api-management.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "apm-configuration",
        description: "Manage APM retention filters and span-based metrics.",
        entry_type: "agent",
        content: include_str!("../agents/apm-configuration.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "app-builder",
        description: "Manage App Builder applications (low-code internal tools).",
        entry_type: "agent",
        content: include_str!("../agents/app-builder.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "application-security",
        description: "Manage ASM including WAF rules, threat detection, API protection.",
        entry_type: "agent",
        content: include_str!("../agents/application-security.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "audience-management",
        description: "Query and segment RUM users and accounts.",
        entry_type: "agent",
        content: include_str!("../agents/audience-management.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "audit-logs",
        description: "Query and manage Audit Trail events for compliance.",
        entry_type: "agent",
        content: include_str!("../agents/audit-logs.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "aws-integration",
        description: "Configure AWS integration for monitoring and log collection.",
        entry_type: "agent",
        content: include_str!("../agents/aws-integration.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "azure-integration",
        description: "Configure Azure integration for monitoring and resources.",
        entry_type: "agent",
        content: include_str!("../agents/azure-integration.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "cicd",
        description: "Manage CI/CD Visibility including tests, pipelines, DORA metrics.",
        entry_type: "agent",
        content: include_str!("../agents/cicd.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "cloud-cost",
        description: "Manage Cloud Cost Management including multi-cloud config.",
        entry_type: "agent",
        content: include_str!("../agents/cloud-cost.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "cloud-workload-security",
        description: "Manage CSM Threats and Workload Protection agent rules.",
        entry_type: "agent",
        content: include_str!("../agents/cloud-workload-security.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "container-monitoring",
        description: "Monitor Kubernetes and containerized environments.",
        entry_type: "agent",
        content: include_str!("../agents/container-monitoring.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "dashboards",
        description: "Manage dashboards including CRUD and widgets.",
        entry_type: "agent",
        content: include_str!("../agents/dashboards.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "data-deletion",
        description: "GDPR/data privacy compliance through targeted deletion.",
        entry_type: "agent",
        content: include_str!("../agents/data-deletion.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "data-governance",
        description: "Access control, data enrichment, data protection.",
        entry_type: "agent",
        content: include_str!("../agents/data-governance.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "database-monitoring",
        description: "Query and manage DBM data and monitors.",
        entry_type: "agent",
        content: include_str!("../agents/database-monitoring.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "error-tracking",
        description: "Manage error tracking issues, triage, and assignment.",
        entry_type: "agent",
        content: include_str!("../agents/error-tracking.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "events",
        description: "Manage events including submission, search, filtering.",
        entry_type: "agent",
        content: include_str!("../agents/events.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "fleet-automation",
        description: "Manage Agent fleet, deployments, upgrades, schedules.",
        entry_type: "agent",
        content: include_str!("../agents/fleet-automation.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "gcp-integration",
        description: "Configure GCP integration for monitoring and resources.",
        entry_type: "agent",
        content: include_str!("../agents/gcp-integration.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "governance",
        description: "Governance Console insights, controls, detections, mitigations, limits.",
        entry_type: "agent",
        content: include_str!("../agents/governance.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "incident-response",
        description: "Manage incident lifecycle, teams, and response.",
        entry_type: "agent",
        content: include_str!("../agents/incident-response.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "infrastructure",
        description: "Query infrastructure hosts, counts, and metadata.",
        entry_type: "agent",
        content: include_str!("../agents/infrastructure.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "log-configuration",
        description: "Manage log archives, pipelines, indexes, custom destinations.",
        entry_type: "agent",
        content: include_str!("../agents/log-configuration.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "logs",
        description: "Search and analyze log data with flexible queries.",
        entry_type: "agent",
        content: include_str!("../agents/logs.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "metrics",
        description: "Query, list, and manage metrics.",
        entry_type: "agent",
        content: include_str!("../agents/metrics.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "monitoring-alerting",
        description: "Full monitor management, downtimes, and templates.",
        entry_type: "agent",
        content: include_str!("../agents/monitoring-alerting.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "network-performance",
        description: "Network Performance Monitoring and DNS monitoring.",
        entry_type: "agent",
        content: include_str!("../agents/network-performance.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "notebooks",
        description: "Work with notebook Markdown, sections, tasks, and widgets.",
        entry_type: "agent",
        content: include_str!("../agents/notebooks.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "notebooks-widgets",
        description: "Build and validate notebook visualization definitions and queries.",
        entry_type: "agent",
        content: include_str!("../agents/notebooks-widgets.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "observability-pipelines",
        description: "Manage Observability Pipelines for data routing.",
        entry_type: "agent",
        content: include_str!("../agents/observability-pipelines.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "organization-management",
        description: "Manage organization settings, teams, and users.",
        entry_type: "agent",
        content: include_str!("../agents/organization-management.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "powerpacks",
        description: "Manage reusable dashboard widget groups.",
        entry_type: "agent",
        content: include_str!("../agents/powerpacks.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "rum-metrics-retention",
        description: "Manage RUM metrics and retention filters.",
        entry_type: "agent",
        content: include_str!("../agents/rum-metrics-retention.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "rum",
        description: "Query Real User Monitoring data.",
        entry_type: "agent",
        content: include_str!("../agents/rum.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "saml-configuration",
        description: "Manage SAML SSO configuration.",
        entry_type: "agent",
        content: include_str!("../agents/saml-configuration.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "scorecards",
        description: "Manage service quality scorecards.",
        entry_type: "agent",
        content: include_str!("../agents/scorecards.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "security-posture-management",
        description: "Manage CSPM findings and compliance.",
        entry_type: "agent",
        content: include_str!("../agents/security-posture-management.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "security",
        description: "Security monitoring signals and rules.",
        entry_type: "agent",
        content: include_str!("../agents/security.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "service-catalog",
        description: "Manage service registry and metadata.",
        entry_type: "agent",
        content: include_str!("../agents/service-catalog.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "slos",
        description: "Manage Service Level Objectives.",
        entry_type: "agent",
        content: include_str!("../agents/slos.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "spark-pod-autosizing",
        description: "Manage Spark pod autosizing for Kubernetes.",
        entry_type: "agent",
        content: include_str!("../agents/spark-pod-autosizing.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "static-analysis",
        description: "Manage static code analysis.",
        entry_type: "agent",
        content: include_str!("../agents/static-analysis.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "synthetics",
        description: "Manage synthetic monitoring tests.",
        entry_type: "agent",
        content: include_str!("../agents/synthetics.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "third-party-integrations",
        description: "Manage third-party integrations (PagerDuty, Slack, etc.).",
        entry_type: "agent",
        content: include_str!("../agents/third-party-integrations.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "traces",
        description: "Query APM traces and spans.",
        entry_type: "agent",
        content: include_str!("../agents/traces.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "usage-metering",
        description: "Track Datadog usage and billing.",
        entry_type: "agent",
        content: include_str!("../agents/usage-metering.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "user-access-management",
        description: "Manage users, roles, teams, and permissions.",
        entry_type: "agent",
        content: include_str!("../agents/user-access-management.md"),
        platform: "",
        files: &[],
    },
    SkillEntry {
        name: "workflows",
        description: "Manage workflow automations.",
        entry_type: "agent",
        content: include_str!("../agents/workflows.md"),
        platform: "",
        files: &[],
    },
    // --- Extensions (multi-file bundles for AI coding agent platforms) ---
    SkillEntry {
        name: "dd-pup-pi",
        description: "pi coding agent extension: exposes pup as LLM tools (logs, metrics, traces, monitors, ...).",
        entry_type: "extension",
        content: "",
        platform: "pi",
        files: DD_PUP_PI_FILES,
    },
];

/// Static description of one supported AI-coding-assistant platform.
///
/// Each platform tells us where skills, agents, and extension bundles live for
/// both project-local and user-global scopes. Empty path strings mean "not
/// supported" — e.g. a hypothetical future platform with no skills/agents dirs,
/// and most platforms have no extensions dir.
pub struct PlatformSpec {
    /// Canonical platform name as users type it on the CLI.
    pub name: &'static str,
    /// Additional accepted names (e.g. `claude` for `claude-code`).
    pub aliases: &'static [&'static str],
    /// Project-local skills dir, relative to project root.
    pub project_skills: &'static str,
    /// User-global skills dir, relative to $HOME.
    pub user_skills: &'static str,
    /// Project-local agents dir; if empty, agents share the skills dir.
    pub project_agents: &'static str,
    /// User-global agents dir; if empty, agents share the user skills dir.
    pub user_agents: &'static str,
    /// Project-local extensions dir, relative to project root.
    pub project_extensions: &'static str,
    /// User-global extensions dir, relative to $HOME.
    pub user_extensions: &'static str,
    /// True iff agents install as Claude-Code-style `<name>.md` subagents
    /// rather than `SKILL.md` files.
    pub uses_agent_md: bool,
    /// Environment variable the harness itself honours to relocate its whole
    /// user-scope config directory (e.g. `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
    /// `HERMES_HOME`). When set, pup resolves user-scope installs under it so
    /// skills land where the harness actually looks. Empty when the harness
    /// has no such convention. See [`config_dir_from_env`].
    pub user_config_dir_env: &'static str,
}

impl PlatformSpec {
    /// Returns true when this platform supports only extensions (no skills or
    /// agents directory in any scope).
    ///
    /// An empty agents path means agents share the skills dir; if skills is
    /// also empty the platform has no text-content support and can only receive
    /// extension bundles.
    pub fn is_extension_only(&self) -> bool {
        self.user_skills.is_empty()
            && self.project_skills.is_empty()
            && self.user_agents.is_empty()
            && self.project_agents.is_empty()
    }
}

/// Registry of supported platforms.
pub static PLATFORMS: &[PlatformSpec] = &[
    PlatformSpec {
        name: "claude-code",
        aliases: &["claude"],
        project_skills: ".claude/skills",
        user_skills: ".claude/skills",
        project_agents: ".claude/agents",
        user_agents: ".claude/agents",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: true,
        user_config_dir_env: "CLAUDE_CONFIG_DIR",
    },
    PlatformSpec {
        name: "cursor",
        aliases: &[],
        project_skills: ".cursor/skills",
        user_skills: ".cursor/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "",
    },
    PlatformSpec {
        name: "codex",
        aliases: &[],
        project_skills: ".codex/skills",
        user_skills: ".codex/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "CODEX_HOME",
    },
    PlatformSpec {
        name: "opencode",
        aliases: &[],
        project_skills: ".opencode/skills",
        user_skills: ".config/opencode/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "",
    },
    PlatformSpec {
        name: "windsurf",
        aliases: &[],
        project_skills: ".windsurf/skills",
        user_skills: ".windsurf/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "",
    },
    PlatformSpec {
        name: "gemini-code",
        aliases: &["gemini"],
        project_skills: ".gemini/skills",
        user_skills: ".gemini/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "",
    },
    PlatformSpec {
        name: "pi",
        aliases: &["pi-dev"],
        project_skills: ".pi/skills",
        user_skills: ".pi/agent/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: ".pi/extensions",
        user_extensions: ".pi/agent/extensions",
        uses_agent_md: false,
        user_config_dir_env: "",
    },
    PlatformSpec {
        name: "devin",
        aliases: &[],
        project_skills: ".agents/skills",
        user_skills: ".agents/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "",
    },
    PlatformSpec {
        name: "hermes",
        aliases: &[],
        project_skills: ".hermes/skills",
        user_skills: ".hermes/skills",
        project_agents: "",
        user_agents: "",
        project_extensions: "",
        user_extensions: "",
        uses_agent_md: false,
        user_config_dir_env: "HERMES_HOME",
    },
];

/// CLI-typed selector for `pup skills install <platform>` and `pup skills
/// path <platform>`. Each canonical variant maps onto an entry in
/// [`PLATFORMS`] via [`SkillsPlatform::as_canonical`]; aliases (`claude`,
/// `gemini`, `pi-dev`) are accepted for ergonomics. The `All` variant
/// expands to every supported platform — see [`resolve_platform_list`].
///
/// Keep this in sync with [`PLATFORMS`]: the `platform_enum_matches_table`
/// test enforces the mapping.
#[cfg(feature = "native")]
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
#[clap(rename_all = "kebab-case")]
pub enum SkillsPlatform {
    #[clap(alias = "claude")]
    ClaudeCode,
    Cursor,
    Codex,
    Opencode,
    Windsurf,
    #[clap(alias = "gemini")]
    GeminiCode,
    #[clap(alias = "pi-dev")]
    Pi,
    Devin,
    Hermes,
    All,
}

#[cfg(feature = "native")]
impl SkillsPlatform {
    /// Canonical platform name as used by [`lookup_platform`]. `All` returns
    /// `"all"`, which [`resolve_platform_list`] expands into every supported
    /// platform.
    pub fn as_canonical(self) -> &'static str {
        match self {
            SkillsPlatform::ClaudeCode => "claude-code",
            SkillsPlatform::Cursor => "cursor",
            SkillsPlatform::Codex => "codex",
            SkillsPlatform::Opencode => "opencode",
            SkillsPlatform::Windsurf => "windsurf",
            SkillsPlatform::GeminiCode => "gemini-code",
            SkillsPlatform::Pi => "pi",
            SkillsPlatform::Devin => "devin",
            SkillsPlatform::Hermes => "hermes",
            SkillsPlatform::All => "all",
        }
    }
}

/// Look up a platform by canonical name or alias. Returns `None` for unknown.
pub fn lookup_platform(name: &str) -> Option<&'static PlatformSpec> {
    PLATFORMS
        .iter()
        .find(|p| p.name == name || p.aliases.contains(&name))
}

/// Resolve the canonical platform name from a CLI input.
///
/// `None` or empty input falls back to environment detection. Aliases are
/// normalized to the canonical name. Unknown names return the input unchanged
/// so the caller can produce a useful error.
pub fn resolve_platform_name(input: Option<&str>) -> String {
    let raw = input.unwrap_or("").trim();
    if raw.is_empty() {
        let detected = crate::useragent::detect_agent_info().name;
        return lookup_platform(&detected)
            .map(|p| p.name.to_string())
            .unwrap_or(detected);
    }
    lookup_platform(raw)
        .map(|p| p.name.to_string())
        .unwrap_or_else(|| raw.to_string())
}

/// Expand a CLI platform input into the list of platforms to operate on.
///
/// - `Some("all")` → every platform in [`PLATFORMS`].
/// - `Some(name)` → that single platform (canonicalized via aliases).
/// - `None` or empty → auto-detected platform from the environment.
pub fn resolve_platform_list(input: Option<&str>) -> Vec<String> {
    let raw = input.unwrap_or("").trim();
    if raw.eq_ignore_ascii_case("all") {
        return PLATFORMS.iter().map(|p| p.name.to_string()).collect();
    }
    vec![resolve_platform_name(input)]
}

/// Read the platform's config-directory override from the environment.
///
/// Some harnesses let users relocate their entire config directory with one
/// environment variable, and read skills from under it:
///
/// - Claude Code: `CLAUDE_CONFIG_DIR` replaces `~/.claude` (e.g.
///   `CLAUDE_CONFIG_DIR=~/.claude-work claude` for side-by-side accounts).
/// - Codex: `CODEX_HOME` replaces `~/.codex`; Codex documents it as the root
///   for all its state including skills, and loads `$CODEX_HOME/skills` first.
/// - Hermes Agent: `HERMES_HOME` replaces `~/.hermes` (profiles, containers);
///   its skills tool reads `$HERMES_HOME/skills`.
///
/// Pup honours the variable named by [`PlatformSpec::user_config_dir_env`]
/// when resolving **user-scope** install paths, so skills and agents land
/// where the harness actually looks instead of a `~/.<tool>` it will never
/// read. Returns `None` for platforms with no such convention, or when the
/// variable is unset or empty. Project-scope installs are never affected —
/// they always resolve relative to the project root.
pub fn config_dir_from_env(platform: &str) -> Option<PathBuf> {
    let spec = lookup_platform(platform)?;
    if spec.user_config_dir_env.is_empty() {
        return None;
    }
    std::env::var_os(spec.user_config_dir_env)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Determine the extensions install directory for a platform.
pub fn extensions_dir(platform: &str, project_root: &Path, user_scope: bool) -> Option<PathBuf> {
    extensions_dir_with_home(
        platform,
        dirs::home_dir().as_deref(),
        project_root,
        user_scope,
        config_dir_from_env(platform).as_deref(),
    )
}

/// Same as [`extensions_dir`] but takes an explicit `home` directory, so tests
/// don't have to mutate the process-global `HOME` env var. The `config_dir`
/// parameter mirrors [`config_dir_from_env`] for the same testability reason.
pub fn extensions_dir_with_home(
    platform: &str,
    home: Option<&Path>,
    project_root: &Path,
    user_scope: bool,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    let spec = lookup_platform(platform)?;
    let sub = if user_scope {
        spec.user_extensions
    } else {
        spec.project_extensions
    };
    resolve_relative(spec, sub, home, project_root, user_scope, config_dir)
}

/// Determine the skills install directory for a platform.
pub fn skills_dir(platform: &str, project_root: &Path, user_scope: bool) -> Option<PathBuf> {
    skills_dir_with_home(
        platform,
        dirs::home_dir().as_deref(),
        project_root,
        user_scope,
        config_dir_from_env(platform).as_deref(),
    )
}

/// Same as [`skills_dir`] but takes an explicit `home` directory. The
/// `config_dir` parameter mirrors [`config_dir_from_env`] for testability.
pub fn skills_dir_with_home(
    platform: &str,
    home: Option<&Path>,
    project_root: &Path,
    user_scope: bool,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    let spec = lookup_platform(platform)?;
    let sub = if user_scope {
        spec.user_skills
    } else {
        spec.project_skills
    };
    resolve_relative(spec, sub, home, project_root, user_scope, config_dir)
}

/// Determine the agents (subagents) install directory for a platform.
///
/// If the platform has no dedicated agents dir, agents share the skills dir.
pub fn agents_dir(platform: &str, project_root: &Path, user_scope: bool) -> Option<PathBuf> {
    agents_dir_with_home(
        platform,
        dirs::home_dir().as_deref(),
        project_root,
        user_scope,
        config_dir_from_env(platform).as_deref(),
    )
}

/// Same as [`agents_dir`] but takes an explicit `home` directory. The
/// `config_dir` parameter mirrors [`config_dir_from_env`] for testability.
pub fn agents_dir_with_home(
    platform: &str,
    home: Option<&Path>,
    project_root: &Path,
    user_scope: bool,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    let spec = lookup_platform(platform)?;
    let sub = if user_scope {
        spec.user_agents
    } else {
        spec.project_agents
    };
    if sub.is_empty() {
        // Empty sentinel means "share the skills dir for this scope."
        return skills_dir_with_home(platform, home, project_root, user_scope, config_dir);
    }
    resolve_relative(spec, sub, home, project_root, user_scope, config_dir)
}

/// Resolve a forward-slash-separated relative subpath against either the home
/// directory (user scope) or the project root (project scope). Returns `None`
/// when the subpath is empty (the sentinel for "not applicable") or when user
/// scope is requested but `home` is unavailable.
///
/// When `config_dir` is `Some` and the platform declares a
/// [`PlatformSpec::user_config_dir_env`], the subpath's leading `.<tool>`
/// component is replaced by the config dir: `.codex/skills` becomes
/// `$CODEX_HOME/skills`, `.claude/agents` becomes `$CLAUDE_CONFIG_DIR/agents`.
/// Platforms without the convention ignore `config_dir`. Project scope is
/// never affected.
fn resolve_relative(
    spec: &PlatformSpec,
    sub: &str,
    home: Option<&Path>,
    project_root: &Path,
    user_scope: bool,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    if sub.is_empty() {
        return None;
    }

    // Honour the harness's config-dir override for user-scope paths.
    if user_scope && !spec.user_config_dir_env.is_empty() {
        if let Some(cfg) = config_dir {
            if let Some((_, rest)) = sub.split_once('/') {
                let mut base = cfg.to_path_buf();
                for part in rest.split('/') {
                    base.push(part);
                }
                return Some(base);
            }
        }
    }

    let mut base = if user_scope {
        home?.to_path_buf()
    } else {
        project_root.to_path_buf()
    };
    for part in sub.split('/') {
        base.push(part);
    }
    Some(base)
}

/// Determine the install path for a single-file skill or agent entry.
///
/// Skills install to `<skills_dir>/<name>/SKILL.md`. Agents install to
/// `<agents_dir>/<name>.md` for platforms with [`PlatformSpec::uses_agent_md`]
/// (Claude Code subagent format), and `<skills_dir>/<name>/SKILL.md` elsewhere.
///
/// Returns `None` when the platform has no skills/agents dir.
/// Panics if called for an `extension` entry; use [`install_paths`] for those.
pub fn install_path(
    entry: &SkillEntry,
    platform: &str,
    project_root: &Path,
    dir_override: Option<&str>,
    user_scope: bool,
) -> Option<(PathBuf, InstallFormat)> {
    debug_assert_ne!(
        entry.entry_type, "extension",
        "install_path() does not handle extensions; use install_paths()"
    );

    // Extension-only platforms have no skills or agents directory;
    // skills and agents cannot install there even when --dir overrides the path.
    let spec = lookup_platform(platform)?;
    if spec.is_extension_only() {
        return None;
    }

    if let Some(d) = dir_override {
        // Explicit --dir: everything as SKILL.md
        return Some((
            PathBuf::from(d).join(entry.name).join("SKILL.md"),
            InstallFormat::SkillMd,
        ));
    }
    if entry.entry_type == "agent" && spec.uses_agent_md {
        let dir = agents_dir(platform, project_root, user_scope)?;
        Some((
            dir.join(format!("{}.md", entry.name)),
            InstallFormat::AgentMd,
        ))
    } else {
        let dir = skills_dir(platform, project_root, user_scope)?;
        Some((
            dir.join(entry.name).join("SKILL.md"),
            InstallFormat::SkillMd,
        ))
    }
}

fn bundled_file_path(entry: &SkillEntry, base: &Path, relative: &str) -> anyhow::Result<PathBuf> {
    let path = Path::new(relative);
    let is_safe = !relative.is_empty()
        && !relative.contains('\\')
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !is_safe {
        anyhow::bail!(
            "unsafe bundled path '{relative}' for '{}': expected a non-empty relative path without unsafe components or backslashes",
            entry.name
        );
    }
    Ok(base.join(path))
}

fn bundled_files(entry: &SkillEntry, base: &Path) -> anyhow::Result<Vec<(PathBuf, String)>> {
    entry
        .files
        .iter()
        .map(|(relative, content)| {
            Ok((
                bundled_file_path(entry, base, relative)?,
                (*content).to_string(),
            ))
        })
        .collect()
}

/// Resolve install destinations for any entry, including multi-file skills and extensions.
///
/// Returns a list of `(absolute_path, contents)` tuples. Skills always include
/// their primary `SKILL.md` and may add supplementary files beneath that skill
/// directory. Agents remain single-file entries. Extensions expand to one
/// entry per bundled file.
///
/// Returns `Ok(vec![])` (no-op) when the entry isn't applicable to the
/// platform (e.g. asking for a `pi` extension on `claude-code`).
/// The caller can treat an empty result as "skip".
pub fn install_paths(
    entry: &SkillEntry,
    platform: &str,
    project_root: &Path,
    dir_override: Option<&str>,
    user_scope: bool,
) -> anyhow::Result<Vec<(PathBuf, String)>> {
    if entry.entry_type == "extension" {
        // Extensions are tied to a specific platform; only install when the
        // platform matches, even when --dir overrides the destination path.
        // Without this guard a `--dir all` install would produce files for a
        // pi-only extension on every platform in the loop, inflating the
        // reported platform count with platforms that received no real content.
        if entry.platform != platform {
            return Ok(vec![]);
        }
        let base = if let Some(d) = dir_override {
            PathBuf::from(d).join(entry.name)
        } else {
            let Some(root) = extensions_dir(platform, project_root, user_scope) else {
                return Ok(vec![]);
            };
            root.join(entry.name)
        };
        return bundled_files(entry, &base);
    }

    let Some((path, fmt)) = install_path(entry, platform, project_root, dir_override, user_scope)
    else {
        return Ok(vec![]);
    };
    let mut targets = vec![(path.clone(), format_content(entry, &fmt))];
    if entry.files.is_empty() {
        return Ok(targets);
    }
    if entry.entry_type != "skill" {
        anyhow::bail!(
            "supplementary files are only supported for skill entries, not '{}'",
            entry.entry_type
        );
    }
    let base = path
        .parent()
        .expect("skill install path always has a parent directory");
    let supplementary = bundled_files(entry, base)?;
    if supplementary
        .iter()
        .any(|(candidate, _)| candidate == &path)
    {
        anyhow::bail!(
            "supplementary files for '{}' must not replace its primary SKILL.md",
            entry.name
        );
    }
    targets.extend(supplementary);
    Ok(targets)
}

#[derive(Debug, PartialEq)]
pub enum InstallFormat {
    SkillMd,
    AgentMd,
}

/// Format content for SKILL.md install (adds name: to frontmatter if missing).
pub fn format_as_skill_md(entry: &SkillEntry) -> String {
    if entry.content.starts_with("---") {
        let end = entry.content[3..].find("---");
        if let Some(pos) = end {
            let frontmatter = &entry.content[3..3 + pos];
            if frontmatter.contains("name:") {
                return entry.content.to_string();
            }
            return format!(
                "---\nname: {}\n{}---{}",
                entry.name,
                frontmatter,
                &entry.content[3 + pos + 3..]
            );
        }
    }
    format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}",
        entry.name, entry.description, entry.content
    )
}

/// Format content for Claude Code agent .md install (adds name: to frontmatter).
/// Currently identical to [`format_as_skill_md`]; the two will diverge when
/// agent `.md` files require Claude-Code-specific frontmatter fields.
pub fn format_as_agent_md(entry: &SkillEntry) -> String {
    format_as_skill_md(entry)
}

/// Format content for the given install format.
pub fn format_content(entry: &SkillEntry, format: &InstallFormat) -> String {
    match format {
        InstallFormat::SkillMd => format_as_skill_md(entry),
        InstallFormat::AgentMd => format_as_agent_md(entry),
    }
}

/// Find the project root (nearest ancestor containing `.git`) and fall back to
/// the current working directory if none is found. Returns `(root, found)`
/// where `found` is true iff a project root was actually located — callers can
/// use that to decide between project-local and user-global defaults without
/// re-walking the tree.
pub fn project_root_or_cwd() -> (PathBuf, bool) {
    match find_project_root() {
        Some(p) => (p, true),
        None => (std::env::current_dir().unwrap_or_default(), false),
    }
}

/// Find the project root by walking up from cwd looking for .git.
pub fn find_project_root() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if dir.join(".git").exists() {
            return Some(dir);
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn governance_agent_has_templates_and_safe_write_protocol() {
        let entry = SKILLS
            .iter()
            .find(|entry| entry.name == "governance")
            .unwrap();
        assert_eq!(entry.entry_type, "agent");
        for fragment in [
            include_str!("../agents/_templates/pup-context.md"),
            include_str!("../agents/_templates/permission-model-mixed.md"),
        ] {
            assert!(entry.content.contains(fragment));
        }
        for rule in [
            "--dry-run",
            "explicit approval",
            "previous",
            "Outcome unknown",
            "surfacing",
            "Never change blocking rules",
            "customer-controlled",
            "--extra-scopes",
            "user_access_manage",
        ] {
            assert!(entry.content.contains(rule), "missing {rule}");
        }
        assert!(!entry.content.contains("| MCP tool |"));
    }

    #[test]
    fn test_all_entries_have_valid_names() {
        for entry in SKILLS {
            assert!(!entry.name.is_empty(), "empty name found");
            assert!(entry.name.len() <= 64, "name too long: {}", entry.name);
            assert!(
                entry
                    .name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "invalid chars in name: {}",
                entry.name
            );
        }
    }

    #[test]
    fn test_all_entries_have_descriptions() {
        for entry in SKILLS {
            assert!(
                !entry.description.is_empty(),
                "empty description for {}",
                entry.name
            );
        }
    }

    #[test]
    fn test_all_entries_have_valid_type() {
        for entry in SKILLS {
            assert!(
                matches!(entry.entry_type, "skill" | "agent" | "extension"),
                "invalid type '{}' for {}",
                entry.entry_type,
                entry.name
            );
        }
    }

    #[test]
    fn test_all_entries_have_content_or_files() {
        for entry in SKILLS {
            if entry.entry_type == "extension" {
                assert!(
                    !entry.files.is_empty(),
                    "extension {} has no files",
                    entry.name
                );
                assert!(
                    !entry.platform.is_empty(),
                    "extension {} has empty platform",
                    entry.name
                );
                assert!(
                    entry.content.is_empty(),
                    "extension {} must not have content (content is for skills/agents only)",
                    entry.name
                );
            } else {
                assert!(
                    !entry.content.is_empty(),
                    "empty content for {}",
                    entry.name
                );
                if entry.entry_type == "agent" {
                    assert!(
                        entry.files.is_empty(),
                        "agent {} must not have supplementary files",
                        entry.name
                    );
                }
            }
            for (rel, body) in entry.files {
                assert!(
                    bundled_file_path(entry, Path::new("/safe"), rel).is_ok(),
                    "unsafe file path in {}: {}",
                    entry.name,
                    rel
                );
                assert!(
                    !body.is_empty(),
                    "empty file body for {}:{}",
                    entry.name,
                    rel
                );
            }
        }
    }

    #[test]
    fn test_skill_count() {
        let skills: Vec<_> = SKILLS.iter().filter(|e| e.entry_type == "skill").collect();
        assert_eq!(skills.len(), 13, "expected 13 skills");
    }

    #[test]
    fn test_agent_count() {
        let agents: Vec<_> = SKILLS.iter().filter(|e| e.entry_type == "agent").collect();
        assert!(
            agents.len() >= 46,
            "expected at least 46 agents, got {}",
            agents.len()
        );
    }

    #[test]
    fn test_no_duplicate_names() {
        let mut names: Vec<&str> = SKILLS.iter().map(|e| e.name).collect();
        names.sort();
        for w in names.windows(2) {
            assert_ne!(w[0], w[1], "duplicate name: {}", w[0]);
        }
    }

    fn cli_command_path_error(invocation: &str, require_leaf: bool) -> Option<String> {
        let command_text = invocation.split_once("pup ")?.1;
        if command_text.trim_start().starts_with('<') {
            return None;
        }
        let command_text = command_text.split('#').next().unwrap_or_default();
        let mut tokens = command_text.split_whitespace().peekable();
        let mut command = crate::cli_command();
        let mut path = vec!["pup".to_string()];

        while let Some(raw_token) = tokens.next() {
            let token = raw_token.trim_matches(|character: char| {
                !character.is_ascii_alphanumeric() && character != '-' && character != '_'
            });
            if token.is_empty() {
                continue;
            }
            if token.starts_with('-') {
                if matches!(token, "--output" | "-o" | "--org" | "--jq") {
                    tokens.next();
                }
                continue;
            }

            let child = command
                .get_subcommands()
                .find(|subcommand| subcommand.get_name() == token);
            let Some(child) = child else {
                if path.len() == 1 {
                    return Some(format!("unknown pup command `{token}`"));
                }
                return Some(format!(
                    "unknown subcommand `{token}` below `{}`",
                    path.join(" ")
                ));
            };
            path.push(token.to_string());
            command = child.clone();
            if command.get_subcommands().next().is_none() {
                break;
            }
        }

        if require_leaf && path.len() > 1 && command.get_subcommands().next().is_some() {
            return Some(format!("incomplete command path `{}`", path.join(" ")));
        }

        None
    }

    fn cli_invocation_args_error(invocation: &str) -> Option<String> {
        let (prefix, command_text) = invocation.split_once("pup ")?;
        let command_text = command_text
            .split_once(" #")
            .map_or(command_text, |(cmd, _)| cmd);
        let in_subshell = prefix.trim_end().ends_with("$(");
        let mut args = shell_words::split(command_text).ok()?;
        if let Some(operator) = args
            .iter()
            .position(|arg| matches!(arg.as_str(), "|" | "||" | "&&" | ";" | ">" | ">>"))
        {
            args.truncate(operator);
        }
        while args.last().is_some_and(|arg| arg == "\\") {
            args.pop();
        }
        if in_subshell {
            if let Some(last) = args.last_mut() {
                if last.ends_with(')') {
                    last.pop();
                }
            }
        }
        for arg in &mut args {
            if arg.starts_with('<') && arg.ends_with('>') && arg.len() > 2 {
                *arg = "1".to_string();
            }
        }
        let mut argv = vec!["pup".to_string()];
        argv.extend(args);
        crate::cli_command()
            .try_get_matches_from(argv)
            .err()
            .map(|error| error.to_string())
    }

    fn documented_commands(content: &str) -> Vec<(String, bool)> {
        let mut commands = Vec::new();
        let mut in_code_block = false;
        let lines: Vec<&str> = content.lines().collect();
        let mut line_index = 0;
        while line_index < lines.len() {
            let line = lines[line_index];
            if line.trim_start().starts_with("```") {
                in_code_block = !in_code_block;
                line_index += 1;
                continue;
            }

            let mut segments = Vec::new();
            if in_code_block {
                if !line.trim_start().starts_with('#') {
                    let mut segment = line.trim_end().trim_end_matches('\\').to_string();
                    let mut continuation = line_index;
                    let mut has_continuation = line.trim_end().ends_with('\\');
                    while has_continuation && continuation + 1 < lines.len() {
                        continuation += 1;
                        let next_line = lines[continuation].trim();
                        has_continuation = next_line.ends_with('\\');
                        segment.push(' ');
                        segment.push_str(next_line.trim_end_matches('\\'));
                    }
                    segments.push((segment, true));
                    line_index = continuation;
                }
            } else {
                let mut remaining = line;
                while let Some((_, after_open)) = remaining.split_once('`') {
                    let Some((segment, after_close)) = after_open.split_once('`') else {
                        break;
                    };
                    segments.push((segment.to_string(), false));
                    remaining = after_close;
                }
            }

            for (segment, is_code_line) in segments {
                if let Some((prefix, _)) = segment.split_once("pup ") {
                    let prefix = prefix.trim_end();
                    if prefix.is_empty() || prefix.ends_with('|') || prefix.ends_with("$(") {
                        commands.push((segment, is_code_line));
                    }
                }
            }
            line_index += 1;
        }
        commands
    }

    /// Top-level command of a documented invocation, after any global flags.
    fn invocation_domain(invocation: &str) -> Option<&str> {
        let command_text = invocation.split_once("pup ")?.1;
        let mut tokens = command_text.split_whitespace();
        while let Some(token) = tokens.next() {
            if matches!(token, "--output" | "-o" | "--org" | "--jq") {
                tokens.next();
            } else if !token.starts_with('-') {
                return Some(token);
            }
        }
        None
    }

    #[test]
    fn test_all_skill_source_commands_match_cli_tree() {
        // Every code-line command under these domains must parse with all its arguments.
        let args_validation_domains = ["idp"];
        let mut errors = Vec::new();
        for entry in SKILLS
            .iter()
            .filter(|entry| entry.entry_type != "extension")
        {
            let mut contents = vec![entry.content];
            contents.extend(entry.files.iter().map(|(_, content)| *content));
            for content in contents {
                for (invocation, is_code_line) in documented_commands(content) {
                    if let Some(error) = cli_command_path_error(&invocation, is_code_line) {
                        errors.push(format!("{}: `{invocation}`: {error}", entry.name));
                    }
                    let args_validation_prefixes = [
                        "pup obs-pipelines update",
                        "pup logs-restriction update",
                        "pup csm-threats agent-rules update",
                        "pup csm-threats agent-policies update",
                    ];
                    let validates_args = args_validation_prefixes
                        .iter()
                        .any(|prefix| invocation.trim_start().starts_with(prefix))
                        || invocation_domain(&invocation)
                            .is_some_and(|domain| args_validation_domains.contains(&domain));
                    if is_code_line && validates_args {
                        if let Some(error) = cli_invocation_args_error(&invocation) {
                            errors.push(format!("{}: `{invocation}`: {error}", entry.name));
                        }
                    }
                }
            }
        }
        assert!(
            errors.is_empty(),
            "invalid documented pup commands:\n{}",
            errors.join("\n")
        );
    }

    #[test]
    fn test_cli_command_path_validation_accepts_and_rejects_paths() {
        assert!(cli_command_path_error("pup cloud aws list", true).is_none());
        assert!(cli_command_path_error("pup workflows run workflow-id", true).is_none());
        assert!(cli_command_path_error("pup not-a-command list", true).is_some());
        assert!(cli_command_path_error("pup workflows list", true).is_some());
        assert!(cli_command_path_error("pup infrastructure hosts", true).is_some());
        assert!(cli_command_path_error("pup infrastructure hosts", false).is_none());
    }

    #[test]
    fn test_cli_invocation_args_reject_missing_positionals_and_unknown_flags() {
        assert!(
            cli_invocation_args_error("pup obs-pipelines update --file=pipeline.json").is_some()
        );
        assert!(cli_invocation_args_error(
            "pup obs-pipelines update pipeline-id --file=pipeline.json --unknown-flag"
        )
        .is_some());
        assert!(cli_invocation_args_error(
            "pup obs-pipelines update pipeline-id --file=pipeline.json"
        )
        .is_none());
    }

    #[test]
    fn test_idp_invocations_are_validated_after_global_flags() {
        assert_eq!(
            invocation_domain("pup --read-only idp kinds list"),
            Some("idp")
        );
        assert_eq!(
            invocation_domain(
                "cursor=$(pup --output json --org prod idp entities query 'kind:service')"
            ),
            Some("idp")
        );
        assert_eq!(invocation_domain("pup --read-only"), None);
        assert_eq!(invocation_domain("echo pup"), None);

        let valid =
            "pup --read-only idp entities query 'kind:service AND owner:\"<team-handle>\"' \
            --field name,owner --order-by name:asc --limit 100 --max-results 500";
        assert!(cli_invocation_args_error(valid).is_none());
        for drifted in [
            "pup --read-only idp entities query 'kind:service' --feild name",
            "pup --read-only idp entities query 'kind:service' --free-text-match exact",
            "pup --read-only idp entities facets 'kind:service'",
            "pup --read-only idp entities list --field name",
        ] {
            assert!(cli_invocation_args_error(drifted).is_some(), "{drifted}");
        }
    }

    #[test]
    fn test_skills_dir_claude_code_project() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("claude-code", None, &root, false, None),
            Some(root.join(".claude/skills"))
        );
    }

    #[test]
    fn test_skills_dir_cursor_project() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("cursor", None, &root, false, None),
            Some(root.join(".cursor/skills"))
        );
    }

    #[test]
    fn test_skills_dir_codex_project() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("codex", None, &root, false, None),
            Some(root.join(".codex/skills"))
        );
    }

    #[test]
    fn test_skills_dir_opencode_project() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("opencode", None, &root, false, None),
            Some(root.join(".opencode/skills"))
        );
    }

    #[test]
    fn test_skills_dir_opencode_user() {
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            skills_dir_with_home(
                "opencode",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                None
            ),
            Some(home.join(".config/opencode/skills"))
        );
    }

    #[test]
    fn test_skills_dir_claude_user() {
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            skills_dir_with_home(
                "claude-code",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                None
            ),
            Some(home.join(".claude/skills"))
        );
    }

    #[test]
    fn test_skills_dir_pi_project_scope() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("pi", None, &root, false, None),
            Some(root.join(".pi/skills"))
        );
    }

    #[test]
    fn test_skills_dir_pi_user_scope() {
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            skills_dir_with_home("pi", Some(&home), &PathBuf::from("/unused"), true, None),
            Some(home.join(".pi/agent/skills"))
        );
    }

    #[test]
    fn test_skills_dir_devin_project_scope() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("devin", None, &root, false, None),
            Some(root.join(".agents/skills"))
        );
    }

    #[test]
    fn test_skills_dir_devin_user_scope() {
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            skills_dir_with_home("devin", Some(&home), &PathBuf::from("/unused"), true, None),
            Some(home.join(".agents/skills"))
        );
    }

    #[test]
    fn test_skills_dir_hermes_project_scope() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            skills_dir_with_home("hermes", None, &root, false, None),
            Some(root.join(".hermes/skills"))
        );
    }

    #[test]
    fn test_skills_dir_hermes_user_scope() {
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            skills_dir_with_home("hermes", Some(&home), &PathBuf::from("/unused"), true, None),
            Some(home.join(".hermes/skills"))
        );
    }

    #[test]
    fn test_skills_dir_unknown_returns_none() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(skills_dir_with_home("nope", None, &root, false, None), None);
    }

    #[test]
    fn test_agents_dir_claude_code_project() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            agents_dir_with_home("claude-code", None, &root, false, None),
            Some(root.join(".claude/agents"))
        );
    }

    #[test]
    fn test_agents_dir_claude_code_user() {
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            agents_dir_with_home(
                "claude-code",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                None
            ),
            Some(home.join(".claude/agents"))
        );
    }

    #[test]
    fn test_agents_dir_cursor_falls_back_to_skills() {
        let root = PathBuf::from("/tmp/test-project");
        assert_eq!(
            agents_dir_with_home("cursor", None, &root, false, None),
            Some(root.join(".cursor/skills"))
        );
    }

    // ---- CLAUDE_CONFIG_DIR support ------------------------------------------

    #[test]
    fn test_skills_dir_claude_user_with_config_dir() {
        let home = PathBuf::from("/tmp/fake-home");
        let cfg = PathBuf::from("/tmp/claude-config");
        assert_eq!(
            skills_dir_with_home(
                "claude-code",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                Some(&cfg),
            ),
            Some(cfg.join("skills"))
        );
    }

    #[test]
    fn test_agents_dir_claude_user_with_config_dir() {
        let home = PathBuf::from("/tmp/fake-home");
        let cfg = PathBuf::from("/tmp/claude-config");
        assert_eq!(
            agents_dir_with_home(
                "claude-code",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                Some(&cfg),
            ),
            Some(cfg.join("agents"))
        );
    }

    #[test]
    fn test_skills_dir_claude_user_config_dir_overrides_home() {
        // When CLAUDE_CONFIG_DIR is set, home is irrelevant for claude-code
        // user-scope paths — the config dir wins.
        let cfg = PathBuf::from("/custom/claude");
        assert_eq!(
            skills_dir_with_home(
                "claude-code",
                None,
                &PathBuf::from("/unused"),
                true,
                Some(&cfg),
            ),
            Some(cfg.join("skills"))
        );
    }

    #[test]
    fn test_skills_dir_claude_project_scope_ignores_config_dir() {
        // Project scope must never be affected by CLAUDE_CONFIG_DIR.
        let root = PathBuf::from("/tmp/test-project");
        let cfg = PathBuf::from("/custom/claude");
        assert_eq!(
            skills_dir_with_home("claude-code", None, &root, false, Some(&cfg)),
            Some(root.join(".claude/skills"))
        );
    }

    #[test]
    fn test_agents_dir_claude_project_scope_ignores_config_dir() {
        let root = PathBuf::from("/tmp/test-project");
        let cfg = PathBuf::from("/custom/claude");
        assert_eq!(
            agents_dir_with_home("claude-code", None, &root, false, Some(&cfg)),
            Some(root.join(".claude/agents"))
        );
    }

    #[test]
    fn test_skills_dir_other_platform_ignores_config_dir() {
        // CLAUDE_CONFIG_DIR only applies to claude-code, not other platforms.
        let home = PathBuf::from("/tmp/fake-home");
        let cfg = PathBuf::from("/custom/claude");
        assert_eq!(
            skills_dir_with_home(
                "cursor",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                Some(&cfg),
            ),
            Some(home.join(".cursor/skills"))
        );
    }

    // ---- CODEX_HOME / HERMES_HOME support (same mechanism) -------------------

    #[test]
    fn test_skills_dir_codex_user_with_config_dir() {
        // Codex loads `$CODEX_HOME/skills` first; CODEX_HOME replaces ~/.codex.
        let home = PathBuf::from("/tmp/fake-home");
        let cfg = PathBuf::from("/data/.codex-home");
        assert_eq!(
            skills_dir_with_home(
                "codex",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                Some(&cfg),
            ),
            Some(cfg.join("skills"))
        );
    }

    #[test]
    fn test_agents_dir_codex_user_with_config_dir() {
        // Codex has no agents dir, so agents share $CODEX_HOME/skills.
        let cfg = PathBuf::from("/data/.codex-home");
        assert_eq!(
            agents_dir_with_home("codex", None, &PathBuf::from("/unused"), true, Some(&cfg)),
            Some(cfg.join("skills"))
        );
    }

    #[test]
    fn test_skills_dir_hermes_user_with_config_dir() {
        // Hermes reads `$HERMES_HOME/skills`; HERMES_HOME replaces ~/.hermes.
        let home = PathBuf::from("/tmp/fake-home");
        let cfg = PathBuf::from("/data/.hermes-home");
        assert_eq!(
            skills_dir_with_home(
                "hermes",
                Some(&home),
                &PathBuf::from("/unused"),
                true,
                Some(&cfg),
            ),
            Some(cfg.join("skills"))
        );
    }

    #[test]
    fn test_skills_dir_codex_project_scope_ignores_config_dir() {
        let root = PathBuf::from("/tmp/test-project");
        let cfg = PathBuf::from("/data/.codex-home");
        assert_eq!(
            skills_dir_with_home("codex", None, &root, false, Some(&cfg)),
            Some(root.join(".codex/skills"))
        );
    }

    #[test]
    fn test_skills_dir_hermes_project_scope_ignores_config_dir() {
        let root = PathBuf::from("/tmp/test-project");
        let cfg = PathBuf::from("/data/.hermes-home");
        assert_eq!(
            skills_dir_with_home("hermes", None, &root, false, Some(&cfg)),
            Some(root.join(".hermes/skills"))
        );
    }

    #[test]
    fn test_install_path_skill_codex_user_scope_with_config_dir() {
        // End to end: a skill lands at $CODEX_HOME/skills/<name>/SKILL.md.
        let _guard = crate::test_utils::ENV_LOCK.blocking_lock();
        std::env::set_var("CODEX_HOME", "/data/.codex-home");
        let e = entry("logs", "skill", "");
        let (path, fmt) = install_path(&e, "codex", Path::new("/unused"), None, true).unwrap();
        std::env::remove_var("CODEX_HOME");
        assert_eq!(
            path,
            PathBuf::from("/data/.codex-home/skills/logs/SKILL.md")
        );
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_config_dir_from_env_reads_platform_variable() {
        let _guard = crate::test_utils::ENV_LOCK.blocking_lock();
        std::env::set_var("CODEX_HOME", "/data/.codex-home");
        std::env::set_var("HERMES_HOME", "/data/.hermes-home");
        std::env::set_var("CLAUDE_CONFIG_DIR", "/data/.claude-home");
        assert_eq!(
            config_dir_from_env("codex"),
            Some(PathBuf::from("/data/.codex-home"))
        );
        assert_eq!(
            config_dir_from_env("hermes"),
            Some(PathBuf::from("/data/.hermes-home"))
        );
        assert_eq!(
            config_dir_from_env("claude-code"),
            Some(PathBuf::from("/data/.claude-home"))
        );
        // Aliases resolve to the same spec.
        assert_eq!(
            config_dir_from_env("claude"),
            Some(PathBuf::from("/data/.claude-home"))
        );
        std::env::remove_var("CODEX_HOME");
        std::env::remove_var("HERMES_HOME");
        std::env::remove_var("CLAUDE_CONFIG_DIR");
    }

    #[test]
    fn test_config_dir_from_env_unset_or_empty_is_none() {
        let _guard = crate::test_utils::ENV_LOCK.blocking_lock();
        std::env::remove_var("CODEX_HOME");
        assert_eq!(config_dir_from_env("codex"), None);
        std::env::set_var("HERMES_HOME", "");
        assert_eq!(config_dir_from_env("hermes"), None);
        std::env::remove_var("HERMES_HOME");
    }

    #[test]
    fn test_config_dir_from_env_ignored_for_platforms_without_convention() {
        // Cursor has no documented config-dir variable, so nothing in the
        // environment can relocate its user-scope installs; unknown platforms
        // resolve to None rather than guessing.
        let _guard = crate::test_utils::ENV_LOCK.blocking_lock();
        std::env::set_var("CODEX_HOME", "/data/.codex-home");
        assert_eq!(config_dir_from_env("cursor"), None);
        assert_eq!(config_dir_from_env("not-a-platform"), None);
        std::env::remove_var("CODEX_HOME");
    }

    #[test]
    fn test_config_dir_platforms_share_one_user_dot_dir() {
        // The override replaces the leading `.<tool>` component of every
        // user-scope path, so a platform that declares an env var must keep
        // all its user-scope paths under one such directory.
        for spec in PLATFORMS {
            if spec.user_config_dir_env.is_empty() {
                continue;
            }
            let head = |p: &str| p.split_once('/').map(|(h, _)| h.to_string());
            let skills_head = head(spec.user_skills);
            assert!(
                skills_head.is_some(),
                "{}: user_skills must be nested under a .<tool> dir",
                spec.name
            );
            for other in [spec.user_agents, spec.user_extensions] {
                if !other.is_empty() {
                    assert_eq!(head(other), skills_head, "{}: {other}", spec.name);
                }
            }
        }
    }

    fn entry(name: &'static str, entry_type: &'static str, content: &'static str) -> SkillEntry {
        SkillEntry {
            name,
            description: "test",
            entry_type,
            content,
            platform: "",
            files: &[],
        }
    }

    #[test]
    fn test_install_path_skill_claude_code() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("dd-pup", "skill", "");
        let (path, fmt) = install_path(&e, "claude-code", &root, None, false).unwrap();
        assert_eq!(path, root.join(".claude/skills/dd-pup/SKILL.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_agent_claude_code() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("logs", "agent", "");
        let (path, fmt) = install_path(&e, "claude-code", &root, None, false).unwrap();
        assert_eq!(path, root.join(".claude/agents/logs.md"));
        assert_eq!(fmt, InstallFormat::AgentMd);
    }

    #[test]
    fn test_install_path_agent_cursor_as_skill() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("logs", "agent", "");
        let (path, fmt) = install_path(&e, "cursor", &root, None, false).unwrap();
        assert_eq!(path, root.join(".cursor/skills/logs/SKILL.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_agent_codex_as_skill() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("logs", "agent", "");
        let (path, fmt) = install_path(&e, "codex", &root, None, false).unwrap();
        assert_eq!(path, root.join(".codex/skills/logs/SKILL.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_agent_devin_as_skill() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("logs", "agent", "");
        let (path, fmt) = install_path(&e, "devin", &root, None, false).unwrap();
        assert_eq!(path, root.join(".agents/skills/logs/SKILL.md"));
        assert_ne!(path, root.join(".agents/skills/logs.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_agent_hermes_as_skill() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("logs", "agent", "");
        let (path, fmt) = install_path(&e, "hermes", &root, None, false).unwrap();
        assert_eq!(path, root.join(".hermes/skills/logs/SKILL.md"));
        assert_ne!(path, root.join(".hermes/skills/logs.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_dir_override() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("logs", "agent", "");
        let (path, fmt) = install_path(&e, "claude-code", &root, Some("/tmp/out"), false).unwrap();
        assert_eq!(path, PathBuf::from("/tmp/out/logs/SKILL.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_skill_on_pi() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("dd-pup", "skill", "");
        let (path, fmt) = install_path(&e, "pi", &root, None, false).unwrap();
        assert_eq!(path, root.join(".pi/skills/dd-pup/SKILL.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_install_path_skill_on_pi_with_dir_override() {
        let root = PathBuf::from("/tmp/test-project");
        let e = entry("dd-pup", "skill", "");
        let (path, fmt) = install_path(&e, "pi", &root, Some("/tmp/out"), false).unwrap();
        assert_eq!(path, PathBuf::from("/tmp/out/dd-pup/SKILL.md"));
        assert_eq!(fmt, InstallFormat::SkillMd);
    }

    #[test]
    fn test_format_as_skill_md_adds_name() {
        let e = SkillEntry {
            description: "Test agent",
            content: "---\ndescription: Test agent\n---\n\n# Test\n",
            ..entry("test-agent", "agent", "")
        };
        let result = format_as_skill_md(&e);
        assert!(result.contains("name: test-agent"));
        assert!(result.contains("description: Test agent"));
    }

    #[test]
    fn test_format_preserves_existing_name() {
        let e = SkillEntry {
            description: "Test skill",
            content: "---\nname: test-skill\ndescription: Test skill\n---\n\n# Test\n",
            ..entry("test-skill", "skill", "")
        };
        assert_eq!(format_as_skill_md(&e), e.content);
    }

    #[test]
    fn test_format_no_frontmatter() {
        let e = SkillEntry {
            description: "Bare content",
            content: "# No Frontmatter\n\nJust content.\n",
            ..entry("bare", "agent", "")
        };
        let result = format_as_skill_md(&e);
        assert!(result.starts_with("---\nname: bare\n"));
        assert!(result.contains("# No Frontmatter"));
    }

    // ---- platform resolution -------------------------------------------------

    #[test]
    fn test_lookup_platform_canonical() {
        assert_eq!(
            lookup_platform("claude-code").map(|p| p.name),
            Some("claude-code")
        );
        assert_eq!(lookup_platform("codex").map(|p| p.name), Some("codex"));
        assert_eq!(
            lookup_platform("opencode").map(|p| p.name),
            Some("opencode")
        );
        assert_eq!(lookup_platform("pi").map(|p| p.name), Some("pi"));
    }

    #[test]
    fn test_lookup_platform_devin() {
        let spec = lookup_platform("devin").expect("devin must be a known platform");
        assert_eq!(spec.name, "devin");
        assert!(spec.aliases.is_empty());
        assert!(!spec.uses_agent_md);
        assert!(!spec.is_extension_only());
    }

    #[test]
    fn test_lookup_platform_hermes() {
        let spec = lookup_platform("hermes").expect("hermes must be a known platform");
        assert_eq!(spec.name, "hermes");
        assert!(spec.aliases.is_empty());
        assert!(!spec.uses_agent_md);
        assert!(!spec.is_extension_only());
    }

    #[test]
    fn test_lookup_platform_aliases() {
        assert_eq!(
            lookup_platform("claude").map(|p| p.name),
            Some("claude-code")
        );
        assert_eq!(lookup_platform("pi-dev").map(|p| p.name), Some("pi"));
        assert_eq!(
            lookup_platform("gemini").map(|p| p.name),
            Some("gemini-code")
        );
    }

    #[test]
    fn test_lookup_platform_unknown() {
        assert!(lookup_platform("nope").is_none());
        assert!(lookup_platform("").is_none());
    }

    #[test]
    fn test_resolve_platform_name_canonical_passthrough() {
        assert_eq!(resolve_platform_name(Some("cursor")), "cursor");
    }

    #[test]
    fn test_resolve_platform_name_alias_normalizes() {
        assert_eq!(resolve_platform_name(Some("claude")), "claude-code");
        assert_eq!(resolve_platform_name(Some("pi-dev")), "pi");
    }

    #[test]
    fn test_resolve_platform_name_unknown_passthrough() {
        assert_eq!(resolve_platform_name(Some("nope")), "nope");
    }

    #[test]
    fn test_resolve_platform_list_all_expands() {
        let list = resolve_platform_list(Some("all"));
        let expected: Vec<String> = PLATFORMS.iter().map(|p| p.name.to_string()).collect();
        assert_eq!(list, expected);
    }

    #[test]
    fn test_resolve_platform_list_all_case_insensitive() {
        assert_eq!(resolve_platform_list(Some("ALL")).len(), PLATFORMS.len());
    }

    #[test]
    fn platform_enum_matches_table() {
        // Every non-`All` SkillsPlatform variant must canonicalize to a real
        // entry in PLATFORMS, and every PLATFORMS entry must be reachable
        // from the enum. Failing this means the CLI accepts a value the
        // runtime can't service, or the runtime supports a platform users
        // can't select.
        use clap::ValueEnum;
        let table: std::collections::BTreeSet<&str> = PLATFORMS.iter().map(|p| p.name).collect();
        let mut from_enum = std::collections::BTreeSet::new();
        for variant in SkillsPlatform::value_variants() {
            let canonical = variant.as_canonical();
            if canonical == "all" {
                continue;
            }
            assert!(
                lookup_platform(canonical).is_some(),
                "SkillsPlatform::{variant:?} -> '{canonical}' not in PLATFORMS",
            );
            from_enum.insert(canonical);
        }
        assert_eq!(table, from_enum, "PLATFORMS and SkillsPlatform diverge");
    }

    #[test]
    fn platform_enum_aliases_match_table_aliases() {
        // Aliases live in two places: `#[clap(alias = ...)]` on each variant
        // (parsed by clap from the CLI) and `PlatformSpec.aliases` (used by
        // `lookup_platform` at runtime). They must agree, or the CLI will
        // accept a name the runtime can't resolve.
        use clap::ValueEnum;
        for variant in SkillsPlatform::value_variants() {
            let canonical = variant.as_canonical();
            if canonical == "all" {
                continue;
            }
            let spec = lookup_platform(canonical).expect("variant maps to a known platform");
            let pv = variant
                .to_possible_value()
                .expect("non-hidden value enum variant");
            let clap_aliases: std::collections::BTreeSet<&str> = pv
                .get_name_and_aliases()
                .filter(|a| *a != canonical)
                .collect();
            let table_aliases: std::collections::BTreeSet<&str> =
                spec.aliases.iter().copied().collect();
            assert_eq!(
                clap_aliases, table_aliases,
                "alias drift for SkillsPlatform::{variant:?}",
            );
        }
    }

    #[test]
    fn platform_enum_all_does_not_resolve_to_a_spec() {
        // `All` is a CLI quantifier, not a platform — it must not have a
        // PLATFORMS row, and `as_canonical()` returns the sentinel "all"
        // that `resolve_platform_list` expands.
        assert_eq!(SkillsPlatform::All.as_canonical(), "all");
        assert!(lookup_platform("all").is_none());
    }

    #[test]
    fn test_resolve_platform_list_single() {
        assert_eq!(
            resolve_platform_list(Some("cursor")),
            vec!["cursor".to_string()]
        );
        assert_eq!(
            resolve_platform_list(Some("claude")),
            vec!["claude-code".to_string()]
        );
    }

    // ---- extension helpers ---------------------------------------------------

    #[test]
    fn test_extensions_dir_pi_project_scope() {
        let root = PathBuf::from("/tmp/proj");
        assert_eq!(
            extensions_dir("pi", &root, false),
            Some(root.join(".pi/extensions"))
        );
    }

    #[test]
    fn test_extensions_dir_pi_user_scope_with_home() {
        // Use the injectable helper so we don't mutate the process-global HOME
        // env var (set_var is `unsafe` and races with parallel test threads).
        let home = PathBuf::from("/tmp/fake-home");
        assert_eq!(
            extensions_dir_with_home("pi", Some(&home), &PathBuf::from("/unused"), true, None),
            Some(PathBuf::from("/tmp/fake-home/.pi/agent/extensions"))
        );
    }

    #[test]
    fn test_extensions_dir_pi_user_scope_without_home_returns_none() {
        assert_eq!(
            extensions_dir_with_home("pi", None, &PathBuf::from("/unused"), true, None),
            None,
        );
    }

    #[test]
    fn test_extensions_dir_unknown_platform_returns_none() {
        let root = PathBuf::from("/tmp/proj");
        assert_eq!(extensions_dir("unknown", &root, false), None);
        assert_eq!(extensions_dir("", &root, false), None);
    }

    #[test]
    fn test_extensions_dir_claude_returns_none() {
        // Claude has no extensions concept.
        let root = PathBuf::from("/tmp/proj");
        assert_eq!(extensions_dir("claude-code", &root, false), None);
    }

    #[test]
    fn test_install_paths_skill_single_file() {
        let root = PathBuf::from("/tmp/proj");
        let e = entry("dd-pup", "skill", "body");
        let paths = install_paths(&e, "claude-code", &root, None, false).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].0, root.join(".claude/skills/dd-pup/SKILL.md"));
    }

    #[test]
    fn test_install_paths_skill_expands_supplementary_files() {
        static FILES: &[(&str, &str)] = &[
            ("references/query.md", "# Query"),
            ("references/recipes.md", "# Recipes"),
        ];
        let e = SkillEntry {
            files: FILES,
            ..entry("dd-idp", "skill", "body")
        };
        let root = PathBuf::from("/tmp/proj");
        let paths = install_paths(&e, "codex", &root, None, false).unwrap();
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[0].0, root.join(".codex/skills/dd-idp/SKILL.md"));
        assert_eq!(
            paths[1].0,
            root.join(".codex/skills/dd-idp/references/query.md")
        );
        assert_eq!(
            paths[2].0,
            root.join(".codex/skills/dd-idp/references/recipes.md")
        );
    }

    #[test]
    fn test_install_paths_skill_bundle_user_scope() {
        static FILES: &[(&str, &str)] = &[("references/query.md", "# Query")];
        let e = SkillEntry {
            files: FILES,
            ..entry("dd-idp", "skill", "body")
        };
        let home = dirs::home_dir().expect("test environment must have a home directory");
        let paths = install_paths(&e, "codex", Path::new("/unused"), None, true).unwrap();
        assert_eq!(paths[0].0, home.join(".codex/skills/dd-idp/SKILL.md"));
        assert_eq!(
            paths[1].0,
            home.join(".codex/skills/dd-idp/references/query.md")
        );
    }

    #[test]
    fn test_install_paths_skill_bundle_dir_override() {
        static FILES: &[(&str, &str)] = &[("references/query.md", "# Query")];
        let e = SkillEntry {
            files: FILES,
            ..entry("dd-idp", "skill", "body")
        };
        let paths = install_paths(
            &e,
            "claude-code",
            Path::new("/unused"),
            Some("/tmp/out"),
            false,
        )
        .unwrap();
        assert_eq!(paths[0].0, PathBuf::from("/tmp/out/dd-idp/SKILL.md"));
        assert_eq!(
            paths[1].0,
            PathBuf::from("/tmp/out/dd-idp/references/query.md")
        );
    }

    #[test]
    fn test_install_paths_rejects_unsafe_bundle_paths() {
        let unsafe_bundles: &[&'static [(&'static str, &'static str)]] = &[
            &[("", "body")],
            &[("../escape", "body")],
            &[("/absolute", "body")],
            &[("./same", "body")],
            &[("references\\escape", "body")],
        ];
        for files in unsafe_bundles {
            let e = SkillEntry {
                files,
                ..entry("dd-idp", "skill", "body")
            };
            let err = install_paths(&e, "codex", Path::new("/tmp/proj"), None, false)
                .unwrap_err()
                .to_string();
            assert!(err.contains("unsafe bundled path"), "got: {err}");
        }
    }

    #[test]
    fn test_install_paths_rejects_supplementary_skill_md() {
        static FILES: &[(&str, &str)] = &[("SKILL.md", "replacement")];
        let e = SkillEntry {
            files: FILES,
            ..entry("dd-idp", "skill", "body")
        };
        let err = install_paths(&e, "codex", Path::new("/tmp/proj"), None, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("must not replace"), "got: {err}");
    }

    #[test]
    fn test_install_paths_skill_on_pi() {
        let root = PathBuf::from("/tmp/proj");
        let e = entry("dd-pup", "skill", "body");
        let paths = install_paths(&e, "pi", &root, None, false).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].0, root.join(".pi/skills/dd-pup/SKILL.md"));
    }

    #[test]
    fn test_install_paths_extension_expands_files() {
        static FILES: &[(&str, &str)] = &[("index.ts", "// js"), ("package.json", "{}")];
        let e = SkillEntry {
            platform: "pi",
            files: FILES,
            ..entry("dd-pup-pi", "extension", "")
        };
        let root = PathBuf::from("/tmp/proj");
        let paths = install_paths(&e, "pi", &root, None, false).unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].0, root.join(".pi/extensions/dd-pup-pi/index.ts"));
        assert_eq!(paths[0].1, "// js");
        assert_eq!(
            paths[1].0,
            root.join(".pi/extensions/dd-pup-pi/package.json")
        );
    }

    #[test]
    fn test_install_paths_extension_skipped_for_wrong_platform() {
        static FILES: &[(&str, &str)] = &[("index.ts", "// js")];
        let e = SkillEntry {
            platform: "pi",
            files: FILES,
            ..entry("dd-pup-pi", "extension", "")
        };
        let root = PathBuf::from("/tmp/proj");
        let paths = install_paths(&e, "claude-code", &root, None, false).unwrap();
        assert!(paths.is_empty(), "pi extension must not install on claude");
    }

    #[test]
    fn test_install_paths_extension_dir_override() {
        static FILES: &[(&str, &str)] = &[("index.ts", "// js")];
        let e = SkillEntry {
            platform: "pi",
            files: FILES,
            ..entry("dd-pup-pi", "extension", "")
        };
        let paths =
            install_paths(&e, "pi", &PathBuf::from("/unused"), Some("/tmp/out"), false).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].0, PathBuf::from("/tmp/out/dd-pup-pi/index.ts"));
    }

    #[test]
    fn test_dd_pup_pi_entry_registered() {
        let e = SKILLS
            .iter()
            .find(|e| e.name == "dd-pup-pi")
            .expect("dd-pup-pi must be registered");
        assert_eq!(e.entry_type, "extension");
        assert_eq!(e.platform, "pi");
        let names: Vec<&str> = e.files.iter().map(|(p, _)| *p).collect();
        assert!(names.contains(&"index.ts"));
        assert!(names.contains(&"package.json"));
        assert!(names.contains(&"README.md"));
    }

    #[test]
    fn test_dd_idp_entry_registered_with_complete_bundle() {
        let entry = SKILLS
            .iter()
            .find(|entry| entry.name == "dd-idp")
            .expect("dd-idp must be registered");
        assert_eq!(entry.entry_type, "skill");
        assert!(entry.content.contains("name: dd-idp"));
        let paths: Vec<&str> = entry.files.iter().map(|(path, _)| *path).collect();
        assert_eq!(
            paths,
            vec![
                "references/ueg-dsl.md",
                "references/footguns.md",
                "references/recipes.md",
            ]
        );
    }

    #[test]
    fn test_dd_idp_recipes_preserve_live_query_contracts() {
        let recipes = DD_IDP_FILES
            .iter()
            .find_map(|(path, content)| (*path == "references/recipes.md").then_some(*content))
            .expect("dd-idp recipes must be bundled");

        assert!(recipes.contains("status:\"Alert\""));
        assert!(!recipes.contains("status:alert"));
        assert!(recipes.contains("state:breached"));
        assert!(!recipes.contains("state:breaching"));
        assert!(recipes.contains("upstream_services,downstream_services"));
        assert!(recipes.contains(
            "repository.full_name:\"<org>/<repository>\" AND reviewer_users.login:\"<login>\""
        ));
    }

    #[test]
    fn test_dd_idp_bundle_installs_on_every_skill_platform() {
        let entry = SKILLS
            .iter()
            .find(|entry| entry.name == "dd-idp")
            .expect("dd-idp must be registered");
        let project_root = Path::new("/tmp/project");

        for platform in PLATFORMS
            .iter()
            .filter(|platform| !platform.is_extension_only())
        {
            let root = skills_dir(platform.name, project_root, false)
                .expect("skill-capable platform must have a project skills directory")
                .join("dd-idp");
            let paths = install_paths(entry, platform.name, project_root, None, false).unwrap();
            assert_eq!(
                paths.into_iter().map(|(path, _)| path).collect::<Vec<_>>(),
                vec![
                    root.join("SKILL.md"),
                    root.join("references/ueg-dsl.md"),
                    root.join("references/footguns.md"),
                    root.join("references/recipes.md"),
                ],
                "incomplete dd-idp bundle for {}",
                platform.name
            );
        }
    }

    #[test]
    fn test_platform_extension_only_structural_invariant() {
        // Every platform must be consistently classified: extension-only
        // platforms must have at least one extensions dir, and non-extension-only
        // platforms must have at least one skills dir.
        for spec in PLATFORMS {
            if spec.is_extension_only() {
                assert!(
                    !spec.user_extensions.is_empty() || !spec.project_extensions.is_empty(),
                    "extension-only platform '{}' must have at least one extensions directory",
                    spec.name
                );
            } else {
                assert!(
                    !spec.user_skills.is_empty() || !spec.project_skills.is_empty(),
                    "non-extension-only platform '{}' must have at least one skills directory",
                    spec.name
                );
            }
        }
    }

    #[test]
    fn test_pi_is_not_extension_only() {
        assert!(!lookup_platform("pi").unwrap().is_extension_only());
    }

    #[test]
    fn test_is_extension_only_false_for_skill_platforms() {
        for name in &[
            "claude-code",
            "cursor",
            "codex",
            "opencode",
            "windsurf",
            "gemini-code",
        ] {
            assert!(
                !lookup_platform(name).unwrap().is_extension_only(),
                "{name} should not be extension-only"
            );
        }
    }

    #[test]
    fn extension_platform_fields_are_recognized() {
        for e in SKILLS {
            if e.entry_type == "extension" {
                assert!(
                    lookup_platform(e.platform).is_some(),
                    "extension '{}' has unrecognized platform slug '{}'",
                    e.name,
                    e.platform
                );
            }
        }
    }
}
