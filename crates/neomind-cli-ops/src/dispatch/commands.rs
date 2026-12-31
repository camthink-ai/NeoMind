//! Clap command definitions shared between the \`neomind\` binary and the
//! in-process dispatcher. Moved verbatim from the binary so that both the
//! real CLI and the agent-side dispatch parse the exact same argument surface.

use clap::{Parser, Subcommand};

/// NeoMind AI Agent - Run LLMs on edge devices.
#[derive(Parser, Debug)]
#[command(name = "neomind")]
#[command(author, version, about, long_about = None)]
pub struct Args {
    /// Action to perform.
    #[command(subcommand)]
    pub command: Command,

    /// Model path or identifier (prompt/chat/serve only).
    ///
    /// Formerly `global = true`, which polluted EVERY subcommand's help
    /// with `-m, --model` — confusing for `user reset-password`,
    /// `api-key list`, `dashboard get`, etc. where a model is meaningless.
    #[arg(short, long)]
    pub model: Option<String>,

    /// Verbose output.
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Output format: json or text.
    // Terminal stays human-readable unless NEOMIND_JSON is set (in-process agent
    // path always receives JSON). Accepted globally so `--format json` never fails.
    #[arg(long, global = true, value_parser = ["json", "text"])]
    pub format: Option<String>,

    /// Output JSON (alias for --format json).
    // Global so every subcommand accepts `--json` the same way `--format` does.
    #[arg(long, global = true, action = clap::ArgAction::SetTrue)]
    pub json: bool,
}

/// Available commands.
#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Start the web server (API on :9375, swagger at /api/docs).
    ///
    /// Example: `neomind serve --port 9375`
    Serve {
        /// Host to bind to.
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        /// Port to bind to.
        #[arg(short, long, default_value_t = 9375)]
        port: u16,
    },
    /// Run a single prompt and exit (non-interactive).
    ///
    /// Example: `neomind prompt "Summarize the latest sensor readings"`
    Prompt {
        /// The prompt to process.
        prompt: String,
        /// Maximum tokens to generate.
        #[arg(long, default_value_t = usize::MAX)]
        max_tokens: usize,
        /// Temperature.
        #[arg(short, long, default_value_t = 0.7)]
        temperature: f32,
    },
    /// Chat mode (interactive REPL with session persistence).
    ///
    /// Resume an existing session with --session <ID>.
    ///
    /// Example: `neomind chat`
    /// Example: `neomind chat --session sess-001`
    Chat {
        /// Session ID to resume (optional).
        #[arg(short, long)]
        session: Option<String>,
    },
    /// List available models from Ollama.
    ///
    /// Prefer `llm models` for the same result under a clearer namespace.
    ///
    /// Example: `neomind list-models --endpoint http://localhost:11434`
    ListModels {
        /// Ollama endpoint.
        #[arg(long, default_value = "http://localhost:11434")]
        endpoint: String,
    },
    /// Check system health and status.
    ///
    /// Example: `neomind health`
    Health,
    /// View system logs.
    ///
    /// Example: `neomind logs --tail 100 --follow`
    /// Example: `neomind logs --level ERROR --since 1h`
    Logs {
        /// Optional positional line count shorthand (e.g. `neomind logs 30`).
        count: Option<usize>,
        /// Number of lines to show (default: 50).
        #[arg(short = 'n', long, aliases = ["limit", "lines"], default_value_t = 50)]
        tail: usize,
        /// Follow log output (like tail -f).
        #[arg(long)]
        follow: bool,
        /// Filter by log level (ERROR, WARN, INFO, DEBUG).
        #[arg(long)]
        level: Option<String>,
        /// Show logs from the last duration (e.g., "1h", "30m").
        #[arg(long)]
        since: Option<String>,
    },
    /// Check for updates.
    ///
    /// Example: `neomind check-update`
    CheckUpdate,
    /// Self-upgrade the NeoMind server binary (and web frontend) to the latest
    /// release. Downloads the host-arch server tarball, verifies its version,
    /// backs up the current binary, swaps it in, and restarts the systemd
    /// service if one is running. Linux only.
    ///
    /// Examples: `neomind upgrade`, `neomind upgrade --version 0.9.11 --yes`
    Upgrade {
        /// Specific version to upgrade to (default: latest release).
        #[arg(long)]
        version: Option<String>,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
        /// Apply an already-staged upgrade instead of downloading one. Used
        /// internally by the `neomind-upgrade-apply.service` root helper that
        /// the web-triggered upgrade starts — not meant for interactive use.
        #[arg(long, hide = true)]
        apply_staged: bool,
    },
    /// Uninstall NeoMind: stop + disable the systemd service and remove the
    /// binary + service unit. `--purge` also deletes the data and web dirs.
    /// Linux only.
    ///
    /// Examples: `neomind uninstall`, `neomind uninstall --purge --yes`
    Uninstall {
        /// Also remove the data directory and web files.
        #[arg(long)]
        purge: bool,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
    },
    /// LLM backend management commands.
    Llm {
        #[command(subcommand)]
        llm_cmd: LlmCommand,
    },
    /// Extension management commands.
    Extension {
        #[command(subcommand)]
        extension_cmd: ExtensionCommand,
    },
    /// API key management commands.
    ApiKey {
        #[command(subcommand)]
        key_cmd: ApiKeyCommand,
    },
    /// Device management commands.
    Device {
        #[command(subcommand)]
        device_cmd: DeviceCommand,
    },
    /// Dashboard management commands.
    Dashboard {
        #[command(subcommand)]
        dashboard_cmd: DashboardCommand,
    },
    /// Rule management commands.
    Rule {
        #[command(subcommand)]
        rule_cmd: RuleCommand,
    },
    /// Transform management commands.
    Transform {
        #[command(subcommand)]
        transform_cmd: TransformCommand,
    },
    /// Agent management commands.
    Agent {
        #[command(subcommand)]
        agent_cmd: AgentCommand,
    },
    /// Message management commands.
    Message {
        #[command(subcommand)]
        message_cmd: MessageCommand,
    },
    /// Data push management commands.
    ///
    /// Forward device metrics and extension outputs to external systems.
    /// Target types: webhook, mqtt. Schedule types: event (real-time), interval.
    Push {
        #[command(subcommand)]
        push_cmd: PushCommand,
    },
    /// Widget management commands.
    Widget {
        #[command(subcommand)]
        widget_cmd: WidgetCommand,
    },
    /// System information and infrastructure.
    System {
        #[command(subcommand)]
        system_cmd: SystemCommand,
    },
    /// Hidden alias for `neomind system info`.
    #[command(name = "system-info", hide = true)]
    SystemInfo,
    /// Backup / restore the full system configuration.
    ///
    /// Example: `neomind config export > backup.json`
    /// Example: `neomind config import backup.json` (reads the file)
    Config {
        #[command(subcommand)]
        config_cmd: ConfigCommand,
    },
    /// Data source discovery.
    ///
    /// Example: `neomind data list`
    Data {
        #[command(subcommand)]
        data_cmd: DataCommand,
    },
    /// Data connector management (external MQTT brokers).
    Connector {
        #[command(subcommand)]
        connector_cmd: ConnectorCommand,
    },
    /// System settings (timezone, data retention).
    Settings {
        #[command(subcommand)]
        settings_cmd: SettingsCommand,
    },
    /// Inspect persisted write-operation ledger status.
    ///
    /// Check whether an in-progress or timed-out (`unknown`) operation reached
    /// a terminal outcome (`succeeded` / `failed`) without replaying it.
    ///
    /// Example: `neomind operation get <OP_ID>`
    /// Example: `neomind operation list --limit 20`
    Operation {
        #[command(subcommand)]
        operation_cmd: OperationCommand,
    },
    /// Log in by reading a key from the server's auth DB and saving it locally.
    ///
    /// After `neomind login`, the CLI works from any working directory without
    /// needing `NEOMIND_API_KEY`. Mirrors `gh auth login`.
    ///
    /// Example: `neomind login`
    /// Example: `neomind login --data-dir /var/lib/neomind --force`
    Login {
        /// Server data directory (auto-detected if omitted).
        #[arg(long)]
        data_dir: Option<String>,
        /// Re-fetch and overwrite the credential even if already logged in.
        #[arg(long)]
        force: bool,
    },
    /// Remove the locally saved API key credential.
    ///
    /// After logout the CLI falls back to NEOMIND_API_KEY env var or fails auth.
    ///
    /// Example: `neomind logout`
    Logout,
    /// Show the current API key and validate it against the server.
    ///
    /// Example: `neomind whoami`
    Whoami,
    /// User account management (local-only, offline).
    User {
        #[command(subcommand)]
        user_cmd: UserCommand,
    },
}

/// User account subcommands.
#[derive(Subcommand, Debug)]
pub enum UserCommand {
    /// List all user accounts (offline).
    ///
    /// Shows username, role, and active status from the server's auth DB.
    /// Example: `neomind user list --data-dir /var/lib/neomind`
    List {
        /// Server data directory (auto-detected if omitted).
        #[arg(long)]
        data_dir: Option<String>,
    },
    /// Reset a user's password (offline).
    ///
    /// Rewrites the stored bcrypt hash without verifying the old password.
    /// Requires shell/filesystem access to the server data directory.
    ///
    /// Example: `neomind user reset-password admin --data-dir /var/lib/neomind`
    ResetPassword {
        /// Username whose password to reset.
        username: String,
        /// Server data directory (auto-detected if omitted).
        #[arg(long)]
        data_dir: Option<String>,
    },
    /// Set a user's role (offline) — e.g. promote the first admin.
    ///
    /// Example: `neomind user set-role admin admin`
    SetRole {
        /// Username whose role to change.
        username: String,
        /// Role: admin | user | viewer.
        #[arg(required = true)]
        role: String,
        /// Server data directory (auto-detected if omitted).
        #[arg(long)]
        data_dir: Option<String>,
    },
}

/// API key subcommands.
#[derive(Subcommand, Debug)]
pub enum ApiKeyCommand {
    /// Create a new API key.
    ///
    /// Generates an API key for authenticating external requests.
    /// Example: `neomind api-key create --name my-app`
    Create {
        /// Name for the key.
        #[arg(short, long, default_value = "default")]
        name: String,
        /// Data directory path. Omit to auto-detect the install's store
        /// (env, desktop app dir, ./data) — a literal "data" default used
        /// to write the key into $CWD/data, which the running server never
        /// reads, while still reporting success.
        #[arg(long)]
        data_dir: Option<String>,
    },
    /// List all API keys.
    ///
    /// Shows all registered API key names (values are masked).
    /// Example: `neomind api-key list`
    List {
        /// Data directory path. Omit to auto-detect the install's store.
        #[arg(long)]
        data_dir: Option<String>,
    },
    /// Delete an API key by name or ID.
    ///
    /// Removes the key immediately; all requests using it will be rejected.
    /// Example: `neomind api-key delete my-app`
    Delete {
        /// Key name or ID to delete.
        #[arg(required_unless_present_any = ["id_opt", "name_opt"], default_value = "")]
        name: String,
        /// Key ID to delete (alternative to positional `<NAME>`).
        #[arg(long = "id", conflicts_with = "name")]
        id_opt: Option<String>,
        /// Key name to delete (alternative to positional `<NAME>`).
        #[arg(short = 'n', long = "name", conflicts_with_all = ["name", "id_opt"])]
        name_opt: Option<String>,
        /// Data directory path. Omit to auto-detect the install's store.
        #[arg(long)]
        data_dir: Option<String>,
    },
}

/// LLM backend subcommands.
#[derive(Subcommand, Debug)]
pub enum LlmCommand {
    /// List configured LLM backends.
    ///
    /// Shows all registered LLM backend instances with their ID, type, and model.
    /// Use the ID as --llm-backend value in agent create/update.
    ///
    /// Example: `neomind llm list`
    List {},
    /// Get LLM backend details.
    ///
    /// Shows full backend config including endpoint, model, and parameters.
    ///
    /// Example: `neomind llm get ollama-default`
    Get {
        /// Backend ID.
        #[arg(required = true)]
        id: String,
    },
    /// List available models from Ollama.
    ///
    /// Queries the Ollama server for models that can be pulled and used.
    /// Use model names when configuring LLM backends.
    ///
    /// Example: `neomind llm models`
    Models {
        /// Ollama endpoint.
        #[arg(long, default_value = "http://localhost:11434")]
        endpoint: String,
    },
    /// Create a new LLM backend.
    ///
    /// Registers a new LLM backend instance for use by agents.
    /// Backend types: ollama, llamacpp (local runners) and openai, anthropic
    /// (the two cloud protocols). Any cloud vendor (Qwen/DeepSeek/GLM/xAI...)
    /// or OpenAI-compatible server (vLLM, OpenRouter, LM Studio) rides
    /// --type openai with its own --endpoint. Legacy vendor type values
    /// (qwen/deepseek/glm/xai/google/minimax) still parse for back-compat.
    ///
    /// Workflow:
    ///   1. `llm list` — see existing backends
    ///   2. `llm models` — find available model names (Ollama)
    ///   3. `llm create --name local --type ollama --endpoint http://localhost:11434 --model qwen3.5:4b`
    ///   4. `llm test <ID>` — verify connection
    ///   5. `llm activate <ID>` — set as default
    ///
    /// Example: `neomind llm create --name my-llm --type openai --endpoint https://api.openai.com/v1 --model gpt-6-luna --api-key sk-xxx`
    Create {
        /// Backend display name.
        #[arg(short, long)]
        name: String,
        /// Backend type: ollama | llamacpp | openai | anthropic (legacy vendor
        /// values qwen/deepseek/glm/xai/google/minimax accepted for back-compat).
        #[arg(short, long)]
        r#type: String,
        /// API endpoint URL.
        ///   Ollama: http://localhost:11434
        ///   llama.cpp: http://127.0.0.1:8080 (no /v1 — the client appends its own path)
        ///   OpenAI: https://api.openai.com/v1 (with /v1)
        ///   Anthropic: https://api.anthropic.com (/v1 auto-appended when missing)
        #[arg(short, long)]
        endpoint: String,
        /// Model name.
        ///   Ollama: qwen3.5:4b, llama3:8b, etc.
        ///   OpenAI: gpt-6-luna, etc.
        #[arg(short, long)]
        model: String,
        /// API key (required for cloud providers, not for ollama/llamacpp).
        #[arg(short, long)]
        api_key: Option<String>,
        /// Temperature (0.0 - 2.0). Default: 0.7.
        #[arg(long)]
        temperature: Option<f64>,
    },
    /// Update LLM backend configuration.
    ///
    /// Modify endpoint, model, or other settings. Changes apply immediately.
    ///
    /// Example: `neomind llm update my-llm --model qwen3.5:8b`
    Update {
        /// Backend ID.
        #[arg(required = true)]
        id: String,
        /// New display name.
        #[arg(short, long)]
        name: Option<String>,
        /// New model name.
        #[arg(short, long)]
        model: Option<String>,
        /// New endpoint URL.
        #[arg(short, long)]
        endpoint: Option<String>,
        /// New API key.
        #[arg(short, long)]
        api_key: Option<String>,
        /// New temperature.
        #[arg(long)]
        temperature: Option<f64>,
    },
    /// Delete an LLM backend.
    ///
    /// Removes the backend. Agents using this backend will fail on next execution.
    /// Check agent usage first: `agent list` and look for llm_backend_id.
    ///
    /// Example: `neomind llm delete my-llm`
    Delete {
        /// Backend ID.
        #[arg(required = true)]
        id: String,
    },
    /// Activate an LLM backend (set as default).
    ///
    /// Sets the backend as the system default. New agents will use this backend
    /// unless overridden with --llm-backend.
    ///
    /// Example: `neomind llm activate my-llm`
    Activate {
        /// Backend ID.
        #[arg(required = true)]
        id: String,
    },
    /// Test LLM backend connection.
    ///
    /// Sends a test request to verify the backend is reachable and the model is available.
    /// Run after create or update to verify settings.
    ///
    /// Example: `neomind llm test my-llm`
    Test {
        /// Backend ID.
        #[arg(required = true)]
        id: String,
    },
    /// Check whether a System One (`/v1/systemone`) decision model is installed and ready.
    ///
    /// Always succeeds cleanly (`available: true | false`) even when no decision model
    /// is installed. Check this before running `neomind llm decide`.
    ///
    /// Example: `neomind llm decision-status`
    #[command(name = "decision-status")]
    DecisionStatus {},
    /// Run a fast System One (`/v1/systemone`) classification, yes/no, score, or batch decision.
    ///
    /// Requires an installed & enabled decision model (returns `SYSTEMONE_NOT_CONFIGURED`
    /// cleanly when absent).
    ///
    /// Examples:
    ///   `neomind llm decide --state "temp=-4.2C threshold=-12C" --noul "Is temperature over threshold?"`
    ///   `neomind llm decide --state "temp=-4.2C" --choice "Risk level" --options low,medium,high`
    ///   `neomind llm decide --state "sensor log" --questions '{"alert":{"type":"noul","instructions":"breach?"}}'`
    ///   `neomind llm decide --batch '[{"id":"a","state":"temp=90","questions":{"hot":{"type":"noul","instructions":"over 80?"}}}]'`
    Decide {
        /// Input state (plain text or JSON object/array; optional when --image or --batch is used).
        #[arg(long)]
        state: Option<String>,
        /// Shorthand yes/no (`noul`) question instruction.
        #[arg(long)]
        noul: Option<String>,
        /// Shorthand single-choice (`choice`) question instruction (pair with --options).
        #[arg(long)]
        choice: Option<String>,
        /// Comma-separated options for `--choice` (e.g. `low,medium,high`).
        #[arg(long)]
        options: Option<String>,
        /// Shorthand numeric score (`score`) question instruction (pair with --min/--max).
        #[arg(long)]
        score: Option<String>,
        /// Minimum integer for `--score` (default: 1).
        #[arg(long, default_value_t = 1)]
        min: i32,
        /// Maximum integer for `--score` (default: 5).
        #[arg(long, default_value_t = 5)]
        max: i32,
        /// Full `/v1/systemone` questions JSON map (or `@path/to/questions.json`).
        #[arg(long)]
        questions: Option<String>,
        /// Batch items JSON array (or `@path/to/batch.json`) forwarded to `POST /api/llm/decision/batch`.
        #[arg(long)]
        batch: Option<String>,
        /// Bounded batch concurrency (`1..=4`, bounded by gateway P2 slots).
        #[arg(long)]
        concurrency: Option<usize>,
        /// Optional image attachment(s): local file path or `data:image/...` URL (repeatable).
        #[arg(long = "image")]
        images: Vec<String>,
        /// Optional explicit decision backend instance ID.
        #[arg(long)]
        backend: Option<String>,
    },
}

/// Extension subcommands.
#[derive(Subcommand, Debug)]
pub enum ExtensionCommand {
    /// Validate a .nep extension package.
    ///
    /// Checks manifest, binary compatibility, and schema before installing.
    /// Always validate before `extension install` to catch issues early.
    /// Use -v for detailed output including all metrics and commands.
    /// Example: `neomind extension validate ./my-extension.nep -v`
    Validate {
        /// Path to the .nep file.
        #[arg(required = true)]
        path: std::path::PathBuf,
        /// Show detailed output.
        #[arg(short, long)]
        verbose: bool,
    },
    /// List installed extensions.
    ///
    /// Shows all installed extensions with their ID, version, and status.
    /// Use -v for detailed metrics and commands info.
    /// Example: `neomind extension list -v`
    List {
        /// Show detailed information.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Show extension information.
    ///
    /// Displays manifest details: version, description, metrics, commands.
    /// `info` is a visible alias for backward compatibility.
    /// Example: `neomind extension get weather-forecast`
    #[command(visible_alias = "info")]
    Get {
        /// Extension ID or .nep file path.
        #[arg(required = true)]
        id_or_path: String,
        /// Inspect local .nep packages on disk instead of querying the running server.
        #[arg(long)]
        offline: bool,
    },
    /// Install a .nep extension package.
    ///
    /// Uploads the .nep package to the running server and loads it immediately.
    /// Pass `--offline` to copy into the local `./data/extensions` directory
    /// without contacting a running server.
    /// Example: `neomind extension install ./weather-forecast.nep`
    Install {
        /// Path to the .nep file.
        #[arg(required = true)]
        package: String,
        /// Copy the .nep package into the local extensions directory without
        /// uploading to a running server (takes effect on next restart).
        #[arg(long)]
        offline: bool,
    },
    /// Uninstall an extension.
    ///
    /// Stops the extension process and removes all files via the running server.
    /// Pass `--offline` to delete local .nep files from disk without a server.
    /// Example: `neomind extension uninstall weather-forecast --yes`
    Uninstall {
        /// Extension ID.
        #[arg(required = true)]
        id: String,
        /// Skip the confirmation prompt (required for non-interactive use —
        /// the AI agent / scripts get a refusal instead of a hang without it).
        #[arg(long)]
        yes: bool,
        /// Remove local .nep package files from disk without contacting the
        /// running server.
        #[arg(long)]
        offline: bool,
    },
    /// Create a new extension scaffold.
    ///
    /// Generates a complete extension project with Cargo.toml, lib.rs, and manifest.
    /// Example: `neomind extension create my-extension --extension-type tool -o ./extensions`
    Create {
        /// Extension ID (lowercase, hyphens only).
        #[arg(required = true)]
        name: String,
        /// Extension type: tool | data-source | widget | hybrid.
        #[arg(short, long, default_value = "tool")]
        extension_type: String,
        /// Output directory.
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
    },
    /// Get extension health status.
    ///
    /// Shows process status, uptime, last error, and resource usage.
    /// Omit `<ID>` to list installed extensions with status (same as a compact
    /// `extension list`) — useful when the agent forgot to pass an id.
    /// Example: `neomind extension status weather-forecast`
    Status {
        /// Extension ID (optional — omit to list all with status).
        id: Option<String>,
    },
    /// Get extension logs.
    ///
    /// Retrieves recent log output from the extension's isolated process.
    /// Omit `<ID>` to list installed extensions and a tip to pick one.
    /// Example: `neomind extension logs weather-forecast --lines 50`
    Logs {
        /// Extension ID (optional — omit to list ids first).
        id: Option<String>,
        /// Number of log lines to show.
        #[arg(short, long)]
        lines: Option<usize>,
    },
    /// Build an extension from source.
    ///
    /// Compiles the extension in release mode and produces a .nep package.
    ///
    /// Workflow:
    ///   1. `extension create my-extension` — scaffold
    ///   2. Edit code in the generated project
    ///   3. `extension build ./my-extension` — compile
    ///   4. `extension validate ./my-extension.nep` — check
    ///   5. `extension install ./my-extension.nep` — deploy
    ///
    ///   Example: `neomind extension build ./extensions/weather-forecast`
    Build {
        /// Extension directory path.
        #[arg(required = true)]
        path: std::path::PathBuf,
    },
    /// Install from marketplace.
    ///
    /// Downloads and installs an extension from the marketplace registry.
    /// Example: `neomind extension market-install weather-forecast --version 2.0.0`
    MarketInstall {
        /// Extension ID in marketplace.
        #[arg(required = true)]
        extension_id: String,
        /// Version to install (optional, defaults to latest).
        #[arg(long)]
        version: Option<String>,
    },
    /// List marketplace extensions (compact by default).
    ///
    /// Prints id/name/version/one-line description only — the full registry
    /// dump is ~48 KB and drowned small models' context (2026-10-15: an
    /// 8-minute turn with the dump loaded twice). Give a search term to
    /// filter: `neomind extension market-list weather`. `-v` restores the
    /// full metadata dump.
    /// Example: `neomind extension market-list [search] [-v]`
    MarketList {
        /// Case-insensitive substring filter over id/name/description.
        filter: Option<String>,
        /// Flag alias for substring filter (conflicts with positional filter).
        #[arg(long, alias = "query", conflicts_with = "filter")]
        search: Option<String>,
        /// Full metadata dump instead of the compact table.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Reload an extension.
    ///
    /// Restarts the extension process from its installed files.
    /// Useful after config changes or when the extension is unresponsive.
    /// Example: `neomind extension reload weather-forecast`
    Reload {
        /// Extension ID.
        #[arg(required = true)]
        id: String,
    },
    /// Get or update extension configuration.
    ///
    /// Without --set: shows current config.
    /// With --set: updates config (JSON format).
    /// Example: `neomind extension config weather-forecast`
    /// Example: `neomind extension config weather-forecast --set '{"city":"Beijing"}'`
    Config {
        /// Extension ID.
        #[arg(required = true)]
        id: String,
        /// Set config value (JSON). Omit to view current config.
        #[arg(long)]
        set: Option<String>,
    },
    /// List or search machine-readable extension commands.
    ///
    /// Without `--search`: list the unified business command contract for one
    /// installed extension (`id`, description, input_schema, effect, …).
    /// With `--search "<task>"`: host-rank AI-visible commands from the current
    /// registry snapshot (≤3 / ~500 tokens; purpose + required params; zero
    /// hits allowed). Optional positional `<id>` scopes the search (e.g. @).
    /// Examples:
    ///   `neomind extension commands weather-forecast-v2`
    ///   `neomind extension commands --search "weather in Xiamen"`
    ///   `neomind extension commands --search "forecast" weather-forecast-v2`
    Commands {
        /// Task-oriented search across AI-visible installed commands (NM-252).
        #[arg(long)]
        search: Option<String>,
        /// Show the full JSON Schema for a single named command.
        #[arg(long, conflicts_with = "search")]
        command: Option<String>,
        /// Include author-hidden (`ai_exposed=false`) commands.
        #[arg(long, conflicts_with = "search")]
        all: bool,
        /// Extension ID. Required without `--search`; with `--search` scopes
        /// the search to that extension.
        #[arg(required_unless_present = "search")]
        id: Option<String>,
    },
    /// Invoke an extension command with JSON params.
    ///
    /// Prefer `--params` / `--params-file` over inventing CLI flags — small
    /// models handle one JSON object more reliably than quoted shell flags.
    /// Same semantics as `POST /api/extensions/:id/invoke` (shared schema
    /// validation + capability metadata).
    /// Example: `neomind extension invoke weather-forecast-v2 get_weather --params '{"city":"Xiamen"}'`
    Invoke {
        /// Extension ID.
        #[arg(required = true)]
        extension_id: String,
        /// Command name (from `extension commands`).
        #[arg(required = true)]
        command: String,
        /// JSON object of parameters.
        #[arg(long, conflicts_with = "params_file")]
        params: Option<String>,
        /// Path to a JSON file of parameters (avoids shell quoting).
        #[arg(long, conflicts_with = "params")]
        params_file: Option<std::path::PathBuf>,
        /// Chat write-gate bound PreparedInvoke token (server-issued).
        /// Injected by the agent shell after prepare→authorize; human CLI
        /// omits this and HTTP prepares in the same request.
        #[arg(long, hide = true)]
        prepared_operation_id: Option<String>,
    },
}

/// Device subcommands.
#[derive(Subcommand, Debug)]
pub enum DeviceCommand {
    /// List all devices, grouped by type.
    ///
    /// Returns devices grouped by device type with metric field names and
    /// an example device's current values per type. This is an inventory
    /// overview, not a per-device telemetry history check.
    /// Use --device-type or --status to filter results.
    ///
    /// Workflow: Use this for discovery — find device IDs, metric names,
    /// and current values in one command. Then use `device get <ID>` for
    /// deep inspection of a specific device. For missing/no-data diagnosis,
    /// also run `device history <ID>` to verify stored telemetry. Report the
    /// observed state and queried time range; the cause needs separate evidence.
    ///
    /// Example: `neomind device list --device-type temp_sensor --status online`
    List {
        /// Filter by device type.
        #[arg(short, long)]
        device_type: Option<String>,
        /// Filter by status.
        #[arg(short, long)]
        status: Option<String>,
        /// Counts only (total/online/offline/type_count) — compact output.
        #[arg(long)]
        summary: bool,
    },
    /// Get device details (metadata + commands + metrics).
    ///
    /// Returns full device info: metadata, available commands (with `params_example`
    /// and `shell_example`), and current metric values. Pass `--commands` to return
    /// ONLY metadata and available commands (omitting metrics) for fast command
    /// discovery. Pass `--metric` (repeatable or comma-separated) to return only
    /// those metric(s)' current values — avoids pulling all metrics (e.g.
    /// AI-camera inference fields) when you only need specific readings.
    ///
    /// Workflow: Use `device list` for overview, `device get <ID> --commands` before
    /// `device control`, or `device get <ID>` for full detail.
    ///
    /// Example: `neomind device get device-001`
    /// Example: `neomind device get device-001 --commands`
    /// Example: `neomind device get device-001 --metric values.battery`
    Get {
        /// Device ID.
        #[arg(required = true)]
        id: String,
        /// Return only these metric(s)' current values (repeatable or comma-separated, e.g. `--metric values.battery --metric values.image`).
        /// Omit to get all metrics.
        #[arg(long, value_delimiter = ',')]
        metric: Vec<String>,
        /// Optional alias: bare `--metrics` returns all metrics; `--metrics a,b` filters to those metrics.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        metrics: Option<String>,
        /// Return only device metadata and supported commands (omit metrics).
        #[arg(long)]
        commands: bool,
    },
    /// Create a new device.
    ///
    /// First run `neomind device types list` to see available device types,
    /// pass `--sample '<JSON>'` to infer a custom type automatically in one step,
    /// or name any existing custom type. Default adapter is "mqtt".
    ///
    /// Workflow:
    ///   1. Real hardware: `neomind device create --name "My Sensor" --device-type temp_sensor --adapter-type mqtt --id my-sensor-01`
    ///   2. Virtual / simulated device (one step): `neomind device create --name "WeatherSim" --id weather-01 --adapter-type webhook --sample '{"temperature":30,"humidity":60}'`
    ///   3. Push telemetry: `neomind device write-metric weather-01 --data '{"temperature":30,"humidity":60}'` (or POST to `webhook_url`)
    ///   4. Verify with `device get <ID>`
    Create {
        /// Device name.
        #[arg(short, long)]
        name: String,
        /// Device type name. Run `neomind device types list` to see built-in types,
        /// or omit when passing `--sample '<JSON>'` to auto-create a matching custom type.
        #[arg(short, long, required_unless_present = "sample")]
        device_type: Option<String>,
        /// Adapter type: mqtt (default) | webhook. Use `webhook` for HTTP/curl push devices.
        #[arg(short, long, default_value = "mqtt")]
        adapter_type: String,
        /// Optional explicit device ID. Auto-generated if omitted. Use this when
        /// the user provides a specific identifier (e.g. `cam-office`) — never
        /// silently swap it for an auto-generated one.
        #[arg(long = "id", alias = "device-id")]
        device_id: Option<String>,
        /// MQTT uplink telemetry topic shorthand (sets `connection_config.telemetry_topic`).
        #[arg(long)]
        topic: Option<String>,
        /// MQTT downlink command topic shorthand (sets `connection_config.command_topic`).
        #[arg(long)]
        command_topic: Option<String>,
        /// Optional external MQTT connector ID (from `neomind connector list`) to bind to.
        #[arg(long, alias = "adapter-id")]
        connector: Option<String>,
        /// Connection config JSON. For MQTT: '{"telemetry_topic":"sensor/data"}'.
        /// For webhook: omit (auto-generated URL).
        #[arg(short, long)]
        config: Option<String>,
        /// Optional raw uplink JSON sample (e.g. `'{"temperature":30,"humidity":60}'`).
        /// When `--device-type` does not exist yet (or is omitted), auto-creates a matching
        /// custom device type before registering the device and populates `curl_example`.
        #[arg(long)]
        sample: Option<String>,
    },
    /// Update device.
    ///
    /// Modify device name, MQTT topics, external connector, or connection config.
    ///
    /// Workflow: Find ID with `device list`, update fields as needed.
    /// To change MQTT topic: `device update <ID> --topic "new/topic"`.
    ///
    /// Example: `neomind device update device-001 --name "Kitchen Sensor"`
    Update {
        /// Device ID.
        #[arg(required = true)]
        id: String,
        /// New name.
        #[arg(short, long)]
        name: Option<String>,
        /// Updated MQTT uplink telemetry topic shorthand.
        #[arg(long)]
        topic: Option<String>,
        /// Updated MQTT downlink command topic shorthand.
        #[arg(long)]
        command_topic: Option<String>,
        /// External MQTT connector ID to bind this device to.
        #[arg(long, alias = "adapter-id")]
        connector: Option<String>,
        /// Connection config JSON.
        #[arg(short, long)]
        config: Option<String>,
    },
    /// Delete device.
    ///
    /// Removes the device and ALL associated telemetry data. This is irreversible.
    /// Consider exporting data first with `device history` if needed.
    ///
    /// Example: `neomind device delete device-001`
    Delete {
        /// Device ID.
        #[arg(required = true)]
        id: String,
    },
    /// (Deprecated alias) Get latest telemetry metrics for a device.
    ///
    /// Returns latest metrics only (without commands). Prefer `device get <ID>`
    /// for full device details. Kept for backward compatibility.
    #[command(hide = true)]
    Latest {
        /// One or more Device IDs (omit to fetch latest metrics for all devices, capped at 25).
        ids: Vec<String>,
        /// Optional metric name(s) to filter (repeatable or comma-separated).
        #[arg(long, alias = "metric", value_delimiter = ',')]
        metrics: Vec<String>,
    },
    /// Get telemetry history.
    ///
    /// Retrieves time-series metric data. Use --time-range to specify period
    /// (1h, 24h, 7d, 30d). Use --compress for AI-friendly compressed series
    /// that retains trends and allows up to 90 days of data.
    ///
    /// Workflow:
    ///   1. `device history <ID>` — all metrics, last 24h
    ///   2. `device history <ID> --metric temperature --time-range 7d` — specific metric
    ///   3. `device history <ID> --compress` — compact for AI consumption
    ///
    /// Example: `neomind device history device-001 --metric temperature --time-range 24h`
    History {
        /// Device ID.
        #[arg(required = true)]
        id: String,
        /// Metric name(s) to filter (repeatable or comma-separated; returns all metrics if omitted).
        #[arg(long, alias = "metrics", value_delimiter = ',')]
        metric: Vec<String>,
        /// Time range: "1h", "24h", "7d", "30d" (default: 24h).
        #[arg(short, long, aliases = ["range", "period"])]
        time_range: Option<String>,
        /// AI compression mode: lossless adaptive series (kept/fluctuated).
        /// Allows up to 90 days. Designed for AI consumption, not frontend charts.
        /// Accepts bare `--compress` (defaults to `true`) or `--compress=true|false`.
        #[arg(long, default_missing_value = "true", num_args = 0..=1, require_equals = true)]
        compress: Option<bool>,
        /// Max data points per metric (API range 1-5000, default 100). Caps
        /// payload size when you only need recent points.
        #[arg(long)]
        limit: Option<usize>,
        /// Start timestamp (RFC3339/ISO-8601 like `2026-12-14T00:00:00Z` or Unix seconds/ms).
        #[arg(long, alias = "from")]
        start: Option<String>,
        /// End timestamp (RFC3339/ISO-8601 like `2026-12-15T00:00:00Z` or Unix seconds/ms).
        #[arg(long, alias = "to")]
        end: Option<String>,
    },
    /// Send control command.
    ///
    /// Sends a command to a device (e.g., toggle switch, set speed, reboot).
    /// Check available commands and parameter specs first: `neomind device get <ID> --commands`
    /// returns the exact command names, allowed parameters, and `params_example`.
    ///
    /// Workflow:
    ///   1. `neomind device get <ID> --commands` — check available commands and params_example
    ///   2. `neomind device control <ID> <command> --param key=value` (repeatable)
    ///      or `neomind device control <ID> <command> --params '<json>'`
    ///
    /// Example: `neomind device control <ID> toggle --param state=true`
    #[command(alias = "command")]
    Control {
        /// Device ID.
        #[arg(required = true)]
        id: String,
        /// Command name (e.g., "toggle", "set_speed", "reboot").
        #[arg(required = true)]
        command: String,
        /// Command parameters JSON. Example: '{"state":true}'
        #[arg(short, long)]
        params: Option<String>,
        /// Command parameter as key=value. Repeatable; avoids JSON quoting.
        /// Merged over --params when both are given.
        #[arg(long, value_name = "KEY=VALUE")]
        param: Vec<String>,
    },
    /// Device type management.
    Types {
        #[command(subcommand)]
        type_cmd: DeviceTypeCommand,
    },
    /// Write or inject metric data into NeoMind's server-side device store: build virtual/AI-derived metrics
    /// (`--source ai|virtual`), simulate/backfill telemetry, or force-write metric values onto a device record.
    /// Does NOT transmit downlink commands or display content to physical hardware — use `device control <ID> <command>` for downlink actions.
    ///
    /// Use `--data '<JSON>'` to ingest a multi-field JSON telemetry payload in one call
    /// (brings virtual/simulated devices online immediately without needing curl), or
    /// `--metric <name> --value <v>` for a single metric or `--source ai|virtual` derived metric.
    ///
    /// Workflow:
    ///   1. Batch telemetry report: `neomind device write-metric <ID> --data '{"temperature":30,"humidity":60}'`
    ///   2. Multi-point historical backfill (1 call): `neomind device write-metric <ID> --data '[{"timestamp":"-2h","temperature":21.5,"humidity":52},{"timestamp":"-1h","temperature":22.5,"humidity":55}]'`
    ///   3. Single snapshot with past timestamp (`-6h`, ISO-8601, or Unix ms/s): `neomind device write-metric <ID> --data '{"temperature":24.5,"humidity":55}' --timestamp -1h`
    ///   4. Single metric: `neomind device write-metric <ID> --metric temp --value 23.5`
    ///   5. Derived AI metric: `neomind device write-metric <ID> --metric person_count --value 3 --source ai --unit 人`
    ///   6. Verify: `neomind device get <ID>` / `neomind device history <ID> --metric temperature --time-range 24h`
    ///
    /// Example: `neomind device write-metric <ID> --data '{"temperature":30,"humidity":60}'`
    WriteMetric {
        /// Device ID.
        #[arg(required_unless_present = "id_flag")]
        id: Option<String>,
        /// Device ID (flag form — backward compatible; accepts `--id` or `--device`).
        #[arg(
            long = "id",
            alias = "device",
            value_name = "ID",
            hide = true,
            conflicts_with = "id"
        )]
        id_flag: Option<String>,
        /// Metric name (single-metric mode; omit when using `--data '<JSON>'`).
        #[arg(long, required_unless_present = "data", conflicts_with = "data")]
        metric: Option<String>,
        /// Value (single-metric mode; supports negative numbers like -20).
        // `allow_negative_numbers`: frozen-chain HACCP writes use `--value -20`.
        #[arg(
            long,
            allow_negative_numbers = true,
            required_unless_present = "data",
            conflicts_with = "data"
        )]
        value: Option<String>,
        /// Batch JSON telemetry object (`'{"temperature":30,"humidity":60}'` / webhook
        /// `'{"data":{"temperature":30}}'`) or multi-point historical array
        /// (`'[{"timestamp":"-2h","temperature":21.5,"humidity":52},...]'`).
        #[arg(long, alias = "payload", conflicts_with_all = ["metric", "value"])]
        data: Option<String>,
        /// Timestamp: relative offset (`-6h`, `-30m`, `-2d`), ISO-8601, or Unix ms/s (defaults to now).
        #[arg(long, allow_hyphen_values = true)]
        timestamp: Option<String>,
        /// Optional origin tag (`ai` or `virtual`) for AI-computed / derived device metrics.
        #[arg(long)]
        source: Option<String>,
        /// Optional display unit for newly defined metrics.
        #[arg(long)]
        unit: Option<String>,
    },
    /// Get webhook URL for a device.
    ///
    /// Returns the full URL for pushing data to this device via HTTP POST.
    /// Only available for webhook adapter devices.
    /// Example: `neomind device webhook-url <ID>`
    WebhookUrl {
        /// Device ID.
        #[arg(required = true)]
        id: String,
    },
    /// Manage device auto-discovery drafts.
    ///
    /// When unknown devices send data via MQTT/Webhook, they appear as drafts
    /// awaiting approval. Use these commands to review, approve, or reject them.
    ///
    /// Workflow:
    ///   1. `device drafts list` — see pending devices
    ///   2. `device drafts get <ID>` — inspect sample data
    ///   3. `device drafts approve <ID> --name "My Device" --type temp_sensor` — register
    ///   4. Or `device drafts reject <ID>` — discard
    ///
    /// Example: `neomind device drafts list`
    Drafts {
        #[command(subcommand)]
        draft_cmd: DraftCommand,
    },
}

/// Device draft subcommands.
#[derive(Subcommand, Debug)]
pub enum DraftCommand {
    /// List pending device drafts.
    ///
    /// Shows all unapproved devices that have sent data but aren't registered yet.
    /// Example: `neomind device drafts list`
    List {},
    /// Get draft details including sample data.
    ///
    /// Shows the device's auto-detected metrics and recent data samples.
    /// Example: `neomind device drafts get <DEVICE_ID>`
    Get {
        /// Device ID of the draft.
        #[arg(required = true)]
        id: String,
    },
    /// Approve a device draft and register it.
    ///
    /// Converts the draft into a registered device. You can override the name and type.
    /// After approval, the device starts receiving data normally.
    /// Example: `neomind device drafts approve <ID> --name "Temperature Sensor" --type temp_sensor`
    Approve {
        /// Device ID of the draft.
        #[arg(required = true)]
        id: String,
        /// Device display name.
        #[arg(long)]
        name: Option<String>,
        /// Device type to assign.
        #[arg(long)]
        r#type: Option<String>,
    },
    /// Reject and discard a device draft.
    ///
    /// Removes the draft and its sample data. The device can re-send data
    /// to create a new draft if auto-discovery is still enabled.
    /// Example: `neomind device drafts reject <ID>`
    Reject {
        /// Device ID of the draft.
        #[arg(required = true)]
        id: String,
    },
    /// Analyze a pending draft's raw telemetry samples to infer metrics and schema.
    /// Example: `neomind device drafts analyze <DEVICE_ID>`
    Analyze {
        /// Device ID of the draft.
        #[arg(required = true)]
        id: String,
    },
    /// Suggest matching existing device types for a pending draft device.
    /// Example: `neomind device drafts suggest-types <DEVICE_ID>`
    SuggestTypes {
        /// Device ID of the draft.
        #[arg(required = true)]
        id: String,
    },
    /// View or configure auto-discovery settings.
    ///
    /// Without flags: shows current config.
    /// With flags: updates config values.
    ///
    /// Settings:
    ///   --enabled true/false     Enable/disable auto-discovery
    ///   --max-samples <N>        Max samples to keep per draft
    ///
    /// Example: `neomind device drafts config --enabled true --max-samples 5`
    Config {
        /// Enable or disable auto-discovery.
        #[arg(long)]
        enabled: Option<bool>,
        /// Maximum data samples to keep per draft.
        #[arg(long)]
        max_samples: Option<u32>,
    },
}

/// Device type subcommands.
#[derive(Subcommand, Debug)]
pub enum DeviceTypeCommand {
    /// List all device types (compact summary by default).
    ///
    /// Shows all registered device types including built-in and custom ones,
    /// with metric field names and command names. Use `device types get <ID>`
    /// or `--full` for full metric/command schema definitions.
    ///
    /// Example: `neomind device types list`
    List {
        /// Include full metric and command schema definitions for every type.
        #[arg(long)]
        full: bool,
    },
    /// Get device type details.
    ///
    /// Shows metrics, commands, and sample data for a device type.
    /// Use this to discover valid metric names for `device write-metric`
    /// or available commands for `device control`.
    ///
    /// Example: `neomind device types get temp_sensor`
    Get {
        /// Type ID.
        #[arg(required = true)]
        id: String,
    },
    /// Create a custom device type on the fly (from flags, raw JSON sample, or full JSON).
    ///
    /// Shorthand (fastest for ad-hoc devices):
    ///   neomind device types create --id smart_pump --name "Smart Pump" --metric temp_c:float:°C --metric running:bool --command stop --command set_speed:speed=float
    /// From a real uplink JSON sample (auto-infers fields, types, and units):
    ///   neomind device types create --id custom_env --name "Env Probe" --sample '{"temp_c":24.5,"humidity_pct":60}'
    /// Full JSON form:
    ///   neomind device types create --id temp_humidity --name "TempHumidity" --metrics '[{"name":"temp","display_name":"Temperature","data_type":"Float","unit":"°C"}]'
    Create {
        /// Optional positional type ID (shorthand for `--id <ID>`).
        #[arg(conflicts_with = "id")]
        id_pos: Option<String>,
        /// Unique type ID (auto-generated from name if omitted; safe fallback for non-ASCII names).
        #[arg(short, long, visible_alias = "device-type")]
        id: Option<String>,
        /// Type display name (defaults to `<ID>` if omitted).
        #[arg(short, long, required_unless_present_any = ["id", "id_pos"])]
        name: Option<String>,
        /// Repeatable metric shorthand: `name[:type[:unit]]` (e.g., `temp_c:float:°C`, `running:bool`).
        #[arg(long, value_name = "NAME[:TYPE[:UNIT]]")]
        metric: Vec<String>,
        /// Repeatable command shorthand: `name[:param1[=type],param2]` (e.g., `stop`, `set_speed:speed=float`).
        #[arg(long, value_name = "NAME[:PARAMS]")]
        command: Vec<String>,
        /// Raw uplink JSON sample to auto-infer metrics, data types, and units via backend MDL parser.
        #[arg(long)]
        sample: Option<String>,
        /// Optional downlink JSON sample paired with `--sample` to infer commands.
        #[arg(long)]
        downlink_sample: Option<String>,
        /// Metrics JSON array (optional if `--metric` or `--sample` is given).
        /// Each: {"name":"temp","display_name":"Temperature","data_type":"Float","unit":"°C"}
        #[arg(long)]
        metrics: Option<String>,
        /// Commands JSON array (optional). Each: {"name":"on","display_name":"Turn On","parameters":[]}
        #[arg(long)]
        commands: Option<String>,
    },
    /// Incrementally update an existing device type (add/remove metrics or commands without wiping others).
    ///
    /// Example:
    ///   neomind device types update smart_pump --add-metric current_a:float:A --add-command calibrate
    Update {
        /// Device type ID to update.
        #[arg(required = true)]
        id: String,
        /// Updated display name (optional).
        #[arg(short, long)]
        name: Option<String>,
        /// Metric shorthand to add or replace (`name[:type[:unit]]`). Repeatable.
        #[arg(long, value_name = "NAME[:TYPE[:UNIT]]")]
        add_metric: Vec<String>,
        /// Metric name to remove. Repeatable.
        #[arg(long, value_name = "METRIC_NAME")]
        remove_metric: Vec<String>,
        /// Command shorthand to add or replace (`name[:param1,param2]`). Repeatable.
        #[arg(long, value_name = "NAME[:PARAMS]")]
        add_command: Vec<String>,
        /// Full replacement metrics JSON array (optional).
        #[arg(long)]
        metrics: Option<String>,
        /// Full replacement commands JSON array (optional).
        #[arg(long)]
        commands: Option<String>,
    },
    /// Delete device type.
    ///
    /// Removes the type template. Devices already using this type will continue
    /// to work, but new devices cannot be created with this type.
    /// Check usage first: `neomind device list --device-type <type>`.
    ///
    /// Example: `neomind device types delete temp_sensor`
    Delete {
        /// Type ID.
        #[arg(required = true)]
        id: String,
    },
}

/// Dashboard subcommands.
#[derive(Subcommand, Debug)]
pub enum DashboardCommand {
    /// List all dashboards.
    ///
    /// Shows dashboard ID, name, description, and component count.
    /// Set `NEOMIND_JSON=1` for structured output.
    ///
    /// Workflow: Use this to find dashboard IDs for get/update/delete/share commands.
    ///
    /// Example: `neomind dashboard list`
    List {},
    /// Get dashboard details.
    ///
    /// Shows full dashboard config including layout and all widget components.
    /// Use `NEOMIND_JSON=1` to get the exact format needed for `dashboard update --components`.
    ///
    /// Example: `neomind dashboard get dash-001`
    Get {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
    },
    /// Create a new dashboard.
    ///
    /// Creates a dashboard (optionally with components in one shot via
    /// --components). To add widgets to an EXISTING dashboard, use
    /// `dashboard add-components` (append mode).
    ///
    /// Workflow:
    ///   1. Custom dashboards (DEFAULT): `neomind dashboard create --name "My Dashboard"`
    ///      then `neomind dashboard add-components <ID> --components '[...]'`
    ///   2. Default host/process monitor ONLY when explicitly requested:
    ///      `neomind dashboard create --name "System Monitor" --template system-health`
    ///      (built-in templates: `system-health`, `blank`; never combine `--template` with `--components`)
    ///   3. `neomind widget list` — see all built-in, extension, and installed custom/market widgets
    ///   4. `neomind widget get <type>` — get `config_schema` and a copy-ready `usage_example`
    Create {
        /// Dashboard name.
        #[arg(short, long)]
        name: String,
        /// Dashboard description.
        #[arg(short, long)]
        description: Option<String>,
        /// Optional built-in template ID (`system-health`, `blank`). Use `system-health` ONLY
        /// when the user explicitly wants a default host/system monitor; omit for custom dashboards
        /// and never combine with `--components`.
        #[arg(long)]
        template: Option<String>,
        /// Layout configuration JSON (optional, auto-generated if omitted).
        #[arg(short, long)]
        layout: Option<String>,
        /// Components JSON array (optional) — create the dashboard AND its
        /// widgets in one shot. Same component shape as `add-components`.
        #[arg(short, long)]
        components: Option<String>,
    },
    /// Update dashboard.
    ///
    /// Modify name, description, or layout. For changing ONE component's
    /// fields, prefer `dashboard update-component`.
    /// --components REPLACES ALL components and requires the explicit
    /// `--replace-all` confirmation flag (without it the command fails with
    /// guidance — most "update component" intents want `add-components` or
    /// `update-component` instead).
    /// Workflow: `dashboard get <ID>` → edit JSON → `dashboard update <ID> --replace-all --components '...'`
    Update {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
        /// New name.
        #[arg(short, long)]
        name: Option<String>,
        /// New description.
        #[arg(short, long)]
        description: Option<String>,
        /// New layout configuration JSON.
        #[arg(short, long)]
        layout: Option<String>,
        /// Dashboard components JSON array. WARNING: Replaces ALL existing components.
        /// Get current with `dashboard get <ID>`, modify the array, then pass back.
        /// Each component: {"type":"widget-type","data_source":{"..."},"display":{...},"config":{...}}
        #[arg(short, long)]
        components: Option<String>,
        /// REQUIRED together with --components: confirms you want to replace
        /// the entire component array (destructive).
        #[arg(long)]
        replace_all: bool,
    },
    /// Update ONE component of a dashboard (PREFERRED for tweaks).
    ///
    /// Deep-merges a partial JSON object into the existing component —
    /// objects merge recursively, scalars/arrays replace. Only the fields
    /// you pass change; id and type are immutable.
    /// NO need to re-send the full component or remove+re-add.
    ///
    /// Examples:
    ///   change a binding field:
    ///   `dashboard update-component <ID> --component-id c3 --set '{"data_source":{"timeWindow":{"type":"last_6hours"}}}'`
    ///   retitle + resize:
    ///   `dashboard update-component <ID> --component-id c3 --set '{"title":"温度","position":{"w":6}}'`
    ///   tweak config/thresholds:
    ///   `dashboard update-component <ID> --component-id c3 --set '{"title":"温度","config":{"warningThreshold":30,"dangerThreshold":35,"unit":"°C"}}'`
    ///   (Config keys vary by widget type — run `neomind widget get <type>` for exact `config_schema` and `usage_example`.)
    /// Chat/shell tool preferred: keep JSON out of the command string and pass
    /// the object via structured `params` (maps to `--set`).
    UpdateComponent {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
        /// Optional positional Component ID (alternative to `--component-id`).
        #[arg(value_name = "COMPONENT_ID", conflicts_with = "component_id")]
        component_id_pos: Option<String>,
        /// Component ID (from `dashboard get <ID>`).
        #[arg(short, long, required_unless_present = "component_id_pos")]
        component_id: Option<String>,
        /// Partial component JSON or `key=value` shorthand, deep-merged into the component.
        #[arg(short, long, aliases = ["params", "param"], required_unless_present = "title")]
        set: Option<String>,
        /// Convenience shorthand to update the component title (merged with `--set` if both are given).
        #[arg(long)]
        title: Option<String>,
    },
    /// Add components to dashboard (append mode).
    ///
    /// Appends new widgets without replacing existing ones.
    /// This is the RECOMMENDED way to add widgets.
    /// Position is optional — omitted or overlapping positions are auto-arranged
    /// on the 12-column grid (KPI tiles balanced on top, charts/media below).
    /// Data widgets should include `data_source` (the CLI warns if left unbound).
    /// For unfamiliar or complex widgets (e.g. `agent-monitor-widget`, `ai-analyst`,
    /// `led-indicator`, `map-display`, `custom-layer`, or extension/market widgets),
    /// run `neomind widget get <type>` first for `config_schema` and a copy-ready `usage_example`.
    ///
    /// Chat/shell (preferred):
    ///   `{ "command": "neomind dashboard add-components <ID>", "params": [ { "id":"c1", "type":"value-card", "title":"Temp", "data_source":{...} } ] }`
    /// Add only 1–2 components per call; append again for more.
    /// Do NOT invent CLI `--params` — the primary flag is `--components`.
    /// Human CLI fallback: `neomind dashboard add-components <ID> --components '[{...}]'`
    AddComponents {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
        /// JSON array of new components to append.
        #[arg(short, long, alias = "params")]
        components: String,
    },
    /// Remove components from dashboard by ID.
    ///
    /// Removes specific widgets by their component IDs.
    ///
    /// Chat/shell (preferred): `{ "command": "neomind dashboard remove-components <ID>", "params": ["c1","c2"] }`
    /// Human CLI fallback: `neomind dashboard remove-components <ID> --ids '["c1","c2"]'`
    RemoveComponents {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
        /// JSON array of component IDs to remove.
        #[arg(short, long)]
        ids: String,
    },
    /// Delete dashboard.
    ///
    /// Removes the dashboard and all its widget configurations. This is irreversible.
    /// Shared links will stop working immediately.
    ///
    /// Example: `neomind dashboard delete dash-001`
    Delete {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
    },
    /// Share dashboard.
    ///
    /// Generates a shareable link for the dashboard (`share_url`) AND a public
    /// live image URL (`snapshot_url`) suitable for E-ink screens or AI inspection.
    /// Both are returned as absolute, device-reachable URLs — hand them to the
    /// user verbatim (do not invent a host).
    /// Use --public=true for interactive access or --expires to set a time-limited link.
    /// Defaults to read-only (--public=false).
    /// Example: `neomind dashboard share dash-001 --public=false --expires 7d`
    Share {
        /// Dashboard ID.
        #[arg(required = true)]
        id: String,
        /// Make interactive (accepts bare `--public` or `--public=true|false`). Defaults to false.
        #[arg(short, long, default_missing_value = "true", num_args = 0..=1, require_equals = true)]
        public: Option<bool>,
        /// Expiration duration: hours (e.g. 24, 24h), days (7d), minutes (30m), or never.
        #[arg(short, long)]
        expires: Option<String>,
    },
    /// Capture a live dashboard snapshot image (PNG/JPEG) or get a shareable snapshot URL.
    ///
    /// Captures the real Web dashboard via host-installed Chrome/Edge/Chromium
    /// (100% CSS/widget fidelity, headerless by default, returns 503 if no browser
    /// is installed or set NEOMIND_CHROME_PATH).
    /// Defaults to a 1920x1080 landscape viewport crop (`--fit clip`, up to 4K `3840`);
    /// pass `--fit full` for a full-length tall image, or `--width`/`--height`/`--fit fit`
    /// + `--max-kb 700` for fixed embedded screens. Use `--share-url` to return a public live `snapshot_url`.
    ///
    /// Example: `neomind dashboard snapshot dash-001`
    ///
    /// Example: `neomind dashboard snapshot dash-001 --width 800 --height 480 --fit fit --image-format jpg --max-kb 700 --share-url`
    Snapshot {
        /// Dashboard ID or name.
        #[arg(required = true)]
        id: String,
        /// Width in pixels (200..=3840, default 1920).
        #[arg(short = 'w', long)]
        width: Option<u32>,
        /// Height in pixels (240..=3840; omit for 16:9 landscape height in clip mode or full height in full mode).
        #[arg(long)]
        height: Option<u32>,
        /// Layout fit mode: clip (default, landscape top viewport), fit (scale whole board), full (tall image), auto (alias for clip).
        #[arg(long, value_parser = ["auto", "full", "fit", "clip"])]
        fit: Option<String>,
        /// Output image format: png (default), jpg/jpeg, or ek410-frame (aliases: ek410, ek410-raw; 960,000-byte native 1600x1200 Spectra 6 4bpp frame for EK410 display_url/wakeUrl).
        #[arg(long = "image-format", value_parser = ["png", "jpg", "jpeg", "ek410-frame", "ek410", "ek410-raw"])]
        image_format: Option<String>,
        /// JPEG quality (30..=100, default 85).
        #[arg(long)]
        quality: Option<u8>,
        /// Maximum output size in KB (50..=4096, e.g. 700 for embedded/E-ink screens).
        #[arg(long = "max-kb")]
        max_kb: Option<u32>,
        /// Theme: light (default) or dark.
        #[arg(long, value_parser = ["light", "dark"])]
        theme: Option<String>,
        /// Clockwise rotation degrees: 0, 90, 180, 270.
        #[arg(long)]
        rotate: Option<u16>,
        /// Output file path (defaults to `<data_dir>/images/dashboard-<id>-<ts>.<ext>`).
        #[arg(short = 'o', long)]
        out: Option<String>,
        /// Also ensure a read-only share link and return a public live `snapshot_url` for devices.
        #[arg(long, default_value_t = false)]
        share_url: bool,
    },
}

/// Rule subcommands.
#[derive(Subcommand, Debug)]
pub enum RuleCommand {
    /// List all rules.
    ///
    /// Shows rule ID, name, status (enabled/disabled), and trigger count.
    /// Use this to find rule IDs for get/update/enable/disable commands.
    ///
    /// Example: `neomind rule list`
    List,
    /// Get rule details.
    ///
    /// Shows the full rule definition, condition, actions, and execution stats.
    /// Use this to inspect a rule before modifying or testing it.
    ///
    /// Example: `neomind rule get rule-001`
    Get {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
    },
    /// Create a new rule.
    ///
    /// Fast path for single-metric threshold rules (flags, no JSON):
    /// `neomind rule create --name "High Temp" --trigger-device sensor-1 --metric temperature --operator greater_than --threshold 30 --notify "Too hot: {value}"`
    ///
    /// Full JSON form for complex rules (range/logical/multi-action):
    /// `neomind rule create --body '{"name":"Alert","condition":{...},"actions":[...]}'`
    #[command(subcommand_help_heading = None)]
    Create {
        /// Rule definition as JSON string (full form).
        /// Required fields: name, condition (optional for schedule/manual), actions.
        /// Conditions: {"condition_type":"comparison","source":"device:sensor1:temp","operator":"greater_than","threshold":30}
        /// Actions: [{"type":"notify","message":"Too hot","severity":"critical"}]
        /// `--name` and fast-path flags may also accompany `--body`: missing JSON
        /// fields (`name`, `condition`, `actions`, `cooldown`) are merged non-destructively.
        #[arg(short, long)]
        body: Option<String>,
        /// Rule name.
        #[arg(short, long, required_unless_present = "body")]
        name: Option<String>,
        /// Optional rule description.
        #[arg(long)]
        description: Option<String>,
        /// Whether the created rule starts enabled (`true` / `false`; server default: true).
        #[arg(long)]
        enabled: Option<bool>,
        /// Device whose metric the rule watches. Builds source `device:<ID>:<metric>`.
        #[arg(long, requires = "metric")]
        trigger_device: Option<String>,
        /// Metric name on the trigger device (must match `device get` metric_fields,
        /// or a built-in connectivity virtual metric: `__online` / `__transport_connected`
        /// with `equal 1`/`0` for online/offline or transport edge notifications, or
        /// `__last_seen_age_secs` with `greater_than` seconds for offline duration alerts).
        #[arg(long, requires = "trigger_device")]
        metric: Option<String>,
        /// Full source form when the metric is not device-based:
        /// `extension:<ext_id>:<metric>` (including `extension:<ext_id>:__online`),
        /// `transform:<transform_id>:<field>`, `system:<scope>:<metric>`
        /// (`system:host` / `system:neomind`), or `ai:<agent_id>:<metric>`.
        #[arg(long)]
        source: Option<String>,
        /// Comparison operator: greater_than | less_than | greater_equal |
        /// less_equal | equal | not_equal.
        #[arg(long, required_unless_present = "body")]
        operator: Option<String>,
        /// Threshold value to compare the metric against (supports negative numbers, e.g. -18).
        // `allow_negative_numbers`: HACCP frozen rules use `--threshold -18`.
        // Prefer this over `allow_hyphen_values` so `--threshold --help` still
        // shows help instead of trying to parse `"--help"` as f64.
        #[arg(long, required_unless_present = "body", allow_negative_numbers = true)]
        threshold: Option<f64>,
        /// Notify action message (optional; defaults to "<name>: {value}"). Supports `{value}` and `{source_id}` placeholders.
        #[arg(long)]
        notify: Option<String>,
        /// Notify severity: info | warning | critical | emergency (default: warning).
        #[arg(long)]
        severity: Option<String>,
        /// Cooldown in ms between triggers (default: 300000 = 5 min, guards
        /// against alert storms).
        #[arg(long)]
        cooldown: Option<u64>,
        /// Duration in ms that the condition must hold continuously before firing.
        #[arg(long)]
        for_duration: Option<u64>,
    },
    /// Update rule.
    ///
    /// Note: to simply enable or disable a rule, prefer `neomind rule enable <ID>` or `neomind rule disable <ID>`.
    ///
    /// Fast path to re-target or re-threshold a rule (flags, no JSON — the
    /// existing rule is fetched, the condition is rebuilt, actions are
    /// preserved, and the full definition is PUT):
    /// `neomind rule update rule-001 --trigger-device sensor-2 --metric temperature --operator greater_than --threshold 30`
    /// `--name`, `--notify`, `--severity` and `--cooldown` patch their fields.
    ///
    /// Full JSON form for anything else (only included fields are updated):
    /// `neomind rule update rule-001 --body '{"name":"New Name"}'`
    /// Test first with `rule test <ID> --input '...'` to verify new conditions.
    ///
    /// The ID may also be passed as a flag: `--id rule-001` (models coming
    /// off a `rule create` response reach for this form).
    Update {
        /// Rule ID (positional).
        #[arg(required_unless_present_any = ["id_flag", "name"])]
        id: Option<String>,
        /// Rule ID (flag form — exactly one of this or the positional).
        #[arg(long = "id", value_name = "ID", conflicts_with = "id")]
        id_flag: Option<String>,
        /// Updated rule definition as JSON string (full or partial form).
        #[arg(
            short,
            long,
            conflicts_with_all = [
                "name", "description", "enabled", "enable", "disable", "trigger_device", "source", "metric",
                "operator", "threshold", "notify", "severity", "cooldown", "for_duration",
            ]
        )]
        body: Option<String>,
        /// New rule name.
        #[arg(short, long)]
        name: Option<String>,
        /// New rule description.
        #[arg(long)]
        description: Option<String>,
        /// Re-target: device whose metric the rule watches (with --metric, or inherits existing metric).
        #[arg(long, conflicts_with = "source")]
        trigger_device: Option<String>,
        /// Re-target: metric name on the trigger device (inherits existing source prefix when `--trigger-device` is omitted).
        #[arg(long, conflicts_with = "source")]
        metric: Option<String>,
        /// Re-target: full source form (`extension:<id>:<metric>`, `extension:<id>:__online`,
        /// `transform:<id>:<field>`, `system:<scope>:<metric>`, or `ai:<agent_id>:<metric>`).
        #[arg(long, conflicts_with = "trigger_device")]
        source: Option<String>,
        /// New comparison operator: greater_than | less_than | greater_equal |
        /// less_equal | equal | not_equal.
        #[arg(long)]
        operator: Option<String>,
        /// New threshold value.
        /// See `Create.threshold` — negative values need `allow_negative_numbers`.
        #[arg(long, allow_negative_numbers = true)]
        threshold: Option<f64>,
        /// New notify message: patches the rule's notify action (keeps its
        /// severity) or appends one when absent; a rule with MULTIPLE notify
        /// actions is rejected — use --body for those.
        #[arg(long)]
        notify: Option<String>,
        /// New notify severity: info | warning | critical | emergency.
        #[arg(long)]
        severity: Option<String>,
        /// New cooldown in ms between triggers.
        #[arg(long)]
        cooldown: Option<u64>,
        /// New sustained duration in ms that the condition must hold before firing.
        #[arg(long)]
        for_duration: Option<u64>,
        /// Enable or disable the rule (`true` / `false`). Prefer `neomind rule enable <ID>` / `disable <ID>`.
        #[arg(long)]
        enabled: Option<bool>,
        /// Convenience flag equivalent to `--enabled true` (or pass `--enable=false` / `--enable false` to disable).
        #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true, conflicts_with_all = ["enabled", "disable", "body"])]
        enable: Option<bool>,
        /// Convenience flag equivalent to `--enabled false`.
        #[arg(long, action = clap::ArgAction::SetTrue, conflicts_with_all = ["enabled", "enable", "body"])]
        disable: bool,
    },
    /// Delete rule.
    ///
    /// Removes the rule permanently. This is irreversible.
    /// Consider disabling first with `rule disable <ID>` if unsure.
    ///
    /// Example: `neomind rule delete rule-001`
    Delete {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
    },
    /// Enable rule.
    ///
    /// Activates a disabled rule so it starts evaluating conditions again.
    /// After enabling, verify with `rule list` to confirm status change.
    ///
    /// Example: `neomind rule enable rule-001`
    Enable {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
    },
    /// Disable rule.
    ///
    /// Pauses rule evaluation without deleting it. Can be re-enabled later.
    /// Prefer this over deleting if you want to temporarily stop a rule.
    ///
    /// Example: `neomind rule disable rule-001`
    Disable {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
    },
    /// Test rule.
    ///
    /// Evaluates a rule against sample input data without triggering actions.
    /// Input must be a JSON object with metric values matching device field names.
    /// Use before enabling a new rule to verify it behaves correctly.
    ///
    /// Workflow:
    ///   1. `rule test <ID> --input '{"temperature": 32}'` — should trigger
    ///   2. `rule test <ID> --input '{"temperature": 20}'` — should not trigger
    ///   3. `rule enable <ID>` — activate if tests pass
    ///
    /// Example: `neomind rule test rule-001 --input '{"temperature": 32}'`
    Test {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
        /// Input data JSON (omit to evaluate against current live telemetry).
        #[arg(short, long, aliases = ["data", "payload"])]
        input: Option<String>,
    },
    /// Get rule execution history.
    ///
    /// Shows recent rule evaluations with timestamps, input data, and results.
    /// Useful for debugging why a rule did or did not trigger.
    ///
    /// Example: `neomind rule history rule-001`
    History {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
    },
    /// Explain a rule's current state (read-only diagnosis).
    ///
    /// Shows, right now, without executing anything: each condition's source,
    /// current value, value age and result (unknown when no data was received),
    /// for_duration progress, cooldown remaining, trigger count and the last
    /// execution result. Use this to answer "why did/didn't my rule fire".
    ///
    /// Example: `neomind rule explain rule-001`
    Explain {
        /// Rule ID.
        #[arg(required = true)]
        id: String,
    },
}

/// Transform subcommands.
#[derive(Subcommand, Debug)]
pub enum TransformCommand {
    /// List all transforms.
    ///
    /// Shows transform ID, name, scope, and enabled status.
    /// Use this to find transform IDs for get/update/delete commands.
    ///
    /// Example: `neomind transform list`
    List,
    /// Get transform details.
    ///
    /// Shows the full JavaScript code, input/output mapping, and execution stats.
    /// Use this to inspect code before modifying with `transform update`.
    ///
    /// Example: `neomind transform get transform-001`
    Get {
        /// Transform ID.
        #[arg(required = true)]
        id: String,
    },
    /// Read-only inspection of recent execution records of a transform.
    ///
    /// Does NOT execute or trigger the transform. Every past run (triggered
    /// automatically by incoming device data) is recorded with status/error/output
    /// summary — use this to debug a transform that produces no metrics or fails.
    /// Records are kept for 30 days.
    ///
    /// Example: `neomind transform executions transform-001 --limit 20`
    Executions {
        /// Transform ID.
        #[arg(required = true)]
        id: String,
        /// Max records to show (default 10).
        #[arg(short, long)]
        limit: Option<usize>,
    },
    /// Create a new passive transform.
    ///
    /// Passive formula triggered automatically only when matching devices report
    /// new telemetry — NOT for simulating/backfilling device data (use
    /// `neomind device write-metric <id> --data '<JSON>' [--timestamp <unix_ms>]`).
    /// Code receives `input`: single-key metric objects auto-unwrap to the scalar value
    /// (multi-key objects keep named fields; full object is always on `input_raw`).
    /// Example: --code 'return input * 1.8 + 32' (Celsius to Fahrenheit).
    Create {
        /// Full transform definition as a JSON object:
        /// `{"name":"...","scope":"device:<id>","output_prefix":"...","description":"...","code":"..."}`.
        /// Preferred from Chat/shell `params` for multi-line JS or `extensions.invoke(...)` rules.
        #[arg(long, alias = "params")]
        body: Option<String>,
        /// Transform name (required unless provided in --body).
        #[arg(short, long)]
        name: Option<String>,
        /// Scope: "global" (all devices) or "device_type:TypeName" or "device:DeviceId".
        /// Defaults to "global" when omitted from both flags and --body.
        #[arg(short, long)]
        scope: Option<String>,
        /// JavaScript transform code. Use `input` to access the value.
        /// Example: 'return input * 1.8 + 32'
        #[arg(short, long, alias = "js-code")]
        code: Option<String>,
        /// Read JavaScript transform code from a local file (UTF-8).
        #[arg(long)]
        code_file: Option<std::path::PathBuf>,
        /// Base64-encoded UTF-8 JavaScript transform code (shell-safe).
        #[arg(long)]
        code_base64: Option<String>,
        /// Read full transform JSON object from a local UTF-8 file
        /// (e.g. a JSON file staged by an extension command).
        #[arg(long, conflicts_with = "body")]
        body_file: Option<std::path::PathBuf>,
        /// Output prefix for virtual metrics.
        #[arg(short, long)]
        output_prefix: Option<String>,
        /// Description.
        #[arg(short, long)]
        description: Option<String>,
        /// Whether to enable immediately.
        #[arg(long)]
        enabled: Option<bool>,
        /// Creation origin (e.g. "user", "agent", "cli", "extension:vision-hub").
        #[arg(long)]
        origin: Option<String>,
    },
    /// Update transform.
    ///
    /// Modify transform code, scope, or enabled status. Changes take effect immediately.
    /// Test new code first with `transform test-code` before applying.
    ///
    /// Example: `neomind transform update transform-001 --code 'return input * 2' --enabled true`
    Update {
        /// Transform ID or unique name (optional when --name identifies an existing transform).
        id: Option<String>,
        /// Transform ID (flag form — conflicts with positional ID).
        #[arg(long = "id", value_name = "ID", conflicts_with = "id")]
        id_flag: Option<String>,
        /// Partial/full transform fields as a JSON object (`{name, scope, code, output_prefix, description, enabled}`).
        #[arg(long, alias = "params")]
        body: Option<String>,
        /// New name.
        #[arg(short, long)]
        name: Option<String>,
        /// New description.
        #[arg(short, long)]
        description: Option<String>,
        /// New JavaScript code.
        #[arg(short, long, alias = "js-code")]
        code: Option<String>,
        /// Read new JavaScript code from a local file (UTF-8).
        #[arg(long)]
        code_file: Option<std::path::PathBuf>,
        /// Base64-encoded UTF-8 JavaScript code (shell-safe).
        #[arg(long)]
        code_base64: Option<String>,
        /// Read partial/full transform JSON object from a local UTF-8 file
        /// (e.g. a JSON file staged by an extension command).
        #[arg(long, conflicts_with = "body")]
        body_file: Option<std::path::PathBuf>,
        /// New scope.
        #[arg(short, long)]
        scope: Option<String>,
        /// New output prefix.
        #[arg(short, long)]
        output_prefix: Option<String>,
        /// Enable/disable.
        #[arg(long)]
        enabled: Option<bool>,
        /// Updated creation origin (e.g. "extension:vision-hub").
        #[arg(long)]
        origin: Option<String>,
    },
    /// Enable a transform.
    ///
    /// Reactivates a paused transform. Virtual metrics resume immediately.
    /// Equivalent to `transform update <ID> --enabled true`.
    ///
    /// Example: `neomind transform enable transform-001`
    Enable {
        /// Transform ID.
        #[arg(required = true)]
        id: String,
    },
    /// Disable a transform.
    ///
    /// Pauses transformation without deleting it. Virtual metrics stop updating.
    /// Prefer this over deleting for temporary pauses.
    ///
    /// Example: `neomind transform disable transform-001`
    Disable {
        /// Transform ID.
        #[arg(required = true)]
        id: String,
    },
    /// Delete transform.
    ///
    /// Removes the transform and its virtual metrics permanently. This is irreversible.
    /// Dashboards using the virtual metrics will show errors.
    ///
    /// Example: `neomind transform delete transform-001`
    Delete {
        /// Transform ID.
        #[arg(required = true)]
        id: String,
    },
    /// List virtual metrics from transforms.
    ///
    /// Shows all metrics produced by transforms with their data source mappings.
    /// Use this to discover available data source IDs for dashboards or rules.
    ///
    /// Example: `neomind transform metrics`
    Metrics,
    /// Test transform code.
    ///
    /// Evaluates JavaScript code against sample input without creating a transform.
    /// Always test before creating: write code, test, then `transform create`.
    ///
    /// Workflow:
    ///   1. `transform test-code --code 'return input * 1.8 + 32' --input '{"value": 100}'`
    ///   2. Verify output is correct
    ///   3. `transform create --name "Celsius to Fahrenheit" --scope global --code 'return input * 1.8 + 32'`
    ///
    /// Example: `neomind transform test-code --code 'return input * 1.8 + 32' --input '{"value": 100}'`
    TestCode {
        /// Optional existing transform ID or name whose saved js_code will be tested when --code is omitted.
        id: Option<String>,
        /// Transform code (JavaScript).
        #[arg(short, long)]
        code: Option<String>,
        /// Input data JSON.
        #[arg(short, long)]
        input: String,
    },
    /// List transform data sources.
    ///
    /// Shows available data source IDs and their types (device, extension, etc.).
    /// Example: `neomind transform data-sources`
    DataSources,
}

/// Agent subcommands.
#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// List all agents.
    ///
    /// Shows agent ID, name, status, schedule type, and last execution time.
    /// Use this to find agent IDs for all other agent commands.
    ///
    /// Example: `neomind agent list`
    List,
    /// Get agent details.
    ///
    /// Shows full agent config: prompt, schedule, LLM backend, and resources.
    /// Use this to inspect an agent before updating or debugging.
    ///
    /// Example: `neomind agent get agent-001`
    Get {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
    },
    /// Create a new agent.
    ///
    /// Creates an agent **active** — it starts running on its schedule
    /// immediately. Check on it with `agent latest-execution <ID>`, run it
    /// early with `agent invoke <ID>`, stop it with `agent control <ID> paused`.
    ///
    /// Schedule is required. Use --schedule-type and --schedule-config together:
    ///   - interval: `--schedule-type interval --schedule-config "300"` (every 5 min)
    ///   - cron:     `--schedule-type cron --schedule-config "0 8 * * *"` (daily 8am)
    ///   - event:    `--schedule-type event` (triggered by device data)
    ///   - manual:   `--schedule-type manual` (manual/delegated only — never
    ///     auto-scheduled; run any number of times with
    ///     `agent invoke`, idles as Completed)
    ///
    /// Workflow:
    ///   1. `agent create --name "Monitor" --prompt "Check sensor health" --device-ids <device-id> --every 5m`
    ///   2. `agent invoke <ID>` — optional immediate run (already created active)
    ///   3. `agent latest-execution <ID>` — check results
    Create {
        /// Agent name (1-100 chars).
        #[arg(short, long)]
        name: String,
        /// Runtime task prompt executed on each trigger (natural language, 1-10000 chars).
        /// Describe what to analyze/judge from the bound inputs (e.g. "Inspect the camera image
        /// for fire or intruders"), NOT how to configure pipelines or run `device write-metric`
        /// / `message send` manually (use --output-schema write_targets and --notify instead).
        #[arg(short, long)]
        prompt: String,
        /// Description (0-500 chars).
        #[arg(short, long)]
        description: Option<String>,
        /// Schedule type: interval | cron | event | manual. Required.
        ///   - interval: runs every N seconds (--schedule-config "300" = every 5min)
        ///   - cron:     runs on schedule (--schedule-config "0 8 * * *" = daily 8am)
        ///   - event:    runs when device data arrives (--event-filter optional)
        ///   - manual:   never scheduled — runs only when you call
        ///     `agent invoke`. This is what the editor's
        ///     "on demand" strategy creates, so an agent built in the UI and
        ///     one built here can be the same shape.
        #[arg(long)]
        schedule_type: Option<String>,
        /// Schedule config: interval seconds or cron expression.
        /// Example: "300" (5min interval) or "0 8 * * *" (daily 8am).
        #[arg(long)]
        schedule_config: Option<String>,
        /// Shortcut: --every "5m" = interval/300, "1h" = interval/3600, "30s" = interval/30
        /// Overrides --schedule-type and --schedule-config.
        #[arg(long)]
        every: Option<String>,
        /// Event filter JSON for event schedule type. Format: '{"sources":[{"type":"device","id":"sensor-001"}]}'
        /// Use "all" as id to match any source of that type. Add "field" to match a specific metric.
        /// Without "field" the agent listens to the whole source: it runs once per uplink and
        /// receives every metric of that uplink, with images attached as images.
        #[arg(long)]
        event_filter: Option<String>,
        /// Timezone for cron schedule (e.g., "Asia/Shanghai", "UTC"). Default: system timezone.
        #[arg(long)]
        timezone: Option<String>,
        /// LLM backend ID. Run `neomind system info` to see available backends.
        #[arg(short, long)]
        llm_backend: Option<String>,
        /// System prompt for the LLM (overrides default agent system prompt).
        #[arg(short, long)]
        system_prompt: Option<String>,
        /// Execution mode: "focused" (single-pass, default, tools disabled —
        /// requires bindings via --device-ids/--resources/--metrics/--commands or concrete
        /// --event-filter sources), "structured" (one constrained JSON inference, tools disabled;
        /// auto-inferred when --output-schema is paired with bound inputs — preferred for device/
        /// camera analysis and write_targets), or "free" (multi-round tool calling — use ONLY for
        /// genuinely unbound cross-device or external-web tasks, never for single-device/camera jobs).
        #[arg(long)]
        execution_mode: Option<String>,
        /// Output contract (JSON array) — fields published as ai:{id}:{field}
        /// data sources. Required for structured mode; optional ride-along for
        /// free/focused (published in a post-run step).
        /// Supports typed fields (`"type":"boolean"`, `"type":"enum","values":["low","medium","high"]`,
        /// `"type":"score","values":["0 - ok","1 - warn","2 - crit"]`,
        /// `"type":"bounded_int","values":[0,15]`, `"type":"number"`, `"type":"text"`, or canonical
        /// `"field_type":{...}`). Pure L0 (`boolean`/`enum`/`score`/`bounded_int`) schemas
        /// automatically accelerate via System One when installed.
        /// To write an output field back onto a device as a virtual AI metric
        /// (`source: "ai"`), add `"write_targets"` on that field:
        /// Example: --output-schema '[{"name":"risk_level","type":"enum","values":["low","medium","high"],"description":"Thermal risk","write_targets":[{"target":{"kind":"device","device_id":"sensor-001"},"metric":"ai_risk_level"}]},{"name":"is_alert","type":"boolean","description":"True on breach"}]'
        #[arg(long)]
        output_schema: Option<String>,
        /// Memory axis: "tool" (judged fresh each run) | "assistant" (carries
        /// recent history). Omit to derive from the mode.
        #[arg(long)]
        memory_mode: Option<String>,
        /// Notification routing (JSON). v1 shorthand: {"channels":["name"],"on":"failure|always|alert|judgment"}.
        ///   failure (default): only when the run failed — silence is health
        ///   always: every run (daily briefs / summaries)
        ///   alert: ONLY when alert/anomaly criteria are met (conditional alerts & --commands)
        ///   judgment: send nothing on the agent's behalf; it decides in its own
        ///     prompt whether to speak (requires tools; conflicts with --no-tools)
        /// v2 (clean-slate, additive): {"channels":["name"],"on_complete":true,"on_alert":false,"on_failure":true}.
        /// Do not mix `on` with on_complete/on_alert/on_failure.
        /// Example: --notify '{"channels":["ops-hook"],"on":"alert"}' (use exact channel names from `neomind message channel-list`; never invent placeholders like "feishu:main" or "telegram:main")
        #[arg(long)]
        notify: Option<String>,
        /// Disable all tools (text-only single-pass). Conflicts with --allowed-tools
        /// and with --notify on=judgment (judgment needs shell to send messages).
        #[arg(long, default_value_t = false)]
        no_tools: bool,
        /// Comma-separated tool allowlist (e.g. "shell"). Use "all" to re-enable
        /// every tool after --no-tools. Conflicts with --no-tools.
        #[arg(long)]
        allowed_tools: Option<String>,
        /// Clean-slate tool policy (additive; v1 still uses --no-tools/--allowed-tools).
        /// Shorthand: `disabled` | `unrestricted`, or scoped JSON
        /// `{"scoped":{"allowed_tools":["shell"],"allowed_commands":[]}}`.
        #[arg(long)]
        tool_policy: Option<String>,
        /// Clean-slate input contract JSON: `{"requirements":[...]}` (or a bare
        /// requirements array). Additive alongside --resources/--metrics.
        #[arg(long = "input-requirements")]
        input_requirements: Option<String>,
        /// Device IDs to bind (comma-separated). Used in focused mode.
        /// Example: --device-ids "device-001,device-002"
        #[arg(long)]
        device_ids: Option<String>,
        /// Resources JSON array (unified format). Each: {"resource_id":"...","resource_type":"device|extension","name":"..."}
        /// Prefer this over --device-ids for new agents.
        /// Example: --resources '[{"resource_id":"device-001","resource_type":"device","name":"Temp Sensor"}]'
        #[arg(long)]
        resources: Option<String>,
        /// Metrics to bind (JSON array, repeatable). Each: {"device_id":"...","metric_name":"...","display_name":"..."}
        /// Example: --metrics '[{"device_id":"sensor-001","metric_name":"temperature","display_name":"Temperature"}]'
        #[arg(long)]
        metrics: Vec<String>,
        /// Commands to bind (JSON array). Each: {"device_id":"...","command_name":"...","display_name":"...","parameters":{}}
        /// Example: --commands '[{"device_id":"switch-001","command_name":"toggle","display_name":"Toggle","parameters":{}}]'
        #[arg(long)]
        commands: Option<String>,
        /// Maximum tool chain depth (1-30): how many tool rounds a Focused agent may
        /// take in one run. Default: 10.
        #[arg(long)]
        max_chain_depth: Option<usize>,
        /// Agent priority (0-255, higher = more important). Default: 128.
        #[arg(long)]
        priority: Option<u8>,
        /// Context window size (number of conversation turns to keep). Default: 10.
        #[arg(long)]
        context_window_size: Option<usize>,
    },
    /// Update agent.
    ///
    /// Modify agent configuration. Changes apply to the next scheduled execution.
    /// Check current config first with `agent get <ID>`.
    ///
    /// Example: `neomind agent update agent-001 --prompt "Monitor temperature and alert if above 30"`
    Update {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
        /// New name.
        #[arg(short, long)]
        name: Option<String>,
        /// New user prompt.
        #[arg(short, long)]
        prompt: Option<String>,
        /// New description.
        #[arg(short, long)]
        description: Option<String>,
        /// LLM backend ID.
        #[arg(short, long)]
        llm_backend: Option<String>,
        /// System prompt.
        #[arg(short, long)]
        system_prompt: Option<String>,
        /// New schedule type: interval | cron | event | manual (see `create`).
        #[arg(long)]
        schedule_type: Option<String>,
        /// New schedule config (seconds for interval, cron expression for cron).
        #[arg(long)]
        schedule_config: Option<String>,
        /// Shortcut: --every "15m" = interval/900 (overrides --schedule-type and --schedule-config).
        #[arg(long)]
        every: Option<String>,
        /// New execution mode: "focused" | "free" | "structured".
        #[arg(long)]
        execution_mode: Option<String>,
        /// New output contract (JSON array); replaces the existing one.
        /// Fields support `write_targets` (same format as `agent create --output-schema`).
        #[arg(long)]
        output_schema: Option<String>,
        /// New memory axis: "tool" | "assistant".
        #[arg(long)]
        memory_mode: Option<String>,
        /// New notification routing (JSON): v1 {"channels":[...],"on":"alert|failure|always|judgment"}
        /// or v2 {"channels":[...],"on_complete":bool,"on_alert":bool,"on_failure":bool}.
        /// `judgment` routes nothing and lets the task decide whether to speak.
        #[arg(long)]
        notify: Option<String>,
        /// Disable all tools (text-only). Conflicts with --allowed-tools and with
        /// --notify on=judgment.
        #[arg(long, default_value_t = false)]
        no_tools: bool,
        /// Comma-separated tool allowlist (e.g. "shell"). Use "all" to re-enable
        /// every tool after --no-tools. Conflicts with --no-tools.
        #[arg(long)]
        allowed_tools: Option<String>,
        /// Clean-slate tool policy (additive). See `agent create --tool-policy`.
        #[arg(long)]
        tool_policy: Option<String>,
        /// Clean-slate input contract JSON (additive). See `agent create --input-requirements`.
        #[arg(long = "input-requirements")]
        input_requirements: Option<String>,
        /// Event filter JSON (event schedule). Merged into the existing schedule
        /// when --schedule-type is omitted.
        #[arg(long)]
        event_filter: Option<String>,
        /// Timezone for cron schedule (e.g. "Asia/Shanghai"). Merged into the
        /// existing schedule when --schedule-type is omitted.
        #[arg(long)]
        timezone: Option<String>,
        /// New device IDs (comma-separated). Replaces existing bindings.
        #[arg(long)]
        device_ids: Option<String>,
        /// New resources JSON array. Replaces existing resources.
        #[arg(long)]
        resources: Option<String>,
        /// Metrics to bind (JSON array, repeatable). Each: {"device_id":"...","metric_name":"...","display_name":"..."}
        /// Example: --metrics '[{"device_id":"sensor-001","metric_name":"temperature","display_name":"Temperature"}]'
        #[arg(long)]
        metrics: Vec<String>,
        /// Commands to bind (JSON array). Each: {"device_id":"...","command_name":"...","display_name":"...","parameters":{}}
        /// Example: --commands '[{"device_id":"switch-001","command_name":"toggle","display_name":"Toggle","parameters":{}}]'
        #[arg(long)]
        commands: Option<String>,
        /// Max tool chain depth.
        #[arg(long)]
        max_chain_depth: Option<usize>,
        /// Agent priority (0-255).
        #[arg(long)]
        priority: Option<u8>,
        /// Context window size.
        #[arg(long)]
        context_window_size: Option<usize>,
    },
    /// Delete agent.
    ///
    /// Removes the agent and ALL execution history. This is irreversible.
    /// Consider pausing first with `agent control <ID> paused` if unsure.
    ///
    /// Example: `neomind agent delete agent-001`
    Delete {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
    },
    /// Control agent status.
    ///
    /// Status values: "active" (start running) or "paused" (stop).
    /// Stop (`paused`) or restart (`active`) a scheduled agent. New agents are
    /// already active, so this is only needed after pausing one.
    ///
    /// Workflow:
    ///   - Start: `agent control <ID> active`
    ///   - Stop:  `agent control <ID> paused`
    ///   - Verify: `agent list` or `agent get <ID>`
    Control {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
        /// Status (active or paused).
        #[arg(required = true)]
        status: String,
    },
    /// Invoke agent with input.
    ///
    /// Runs a one-time agent execution, bypassing the schedule. Without input
    /// the agent runs on its own prompt (it already knows what it watches).
    /// The server waits up to 60s; a longer run continues in the background —
    /// the response says `Executing`, and the result lands with
    /// `agent latest-execution <ID>`.
    ///
    /// Use `--dry-run` for an authorized read-only trial (no formal history /
    /// notify). Chat workflow: `plan-preview` → `create` → `test`/`invoke --dry-run`
    /// → `invoke`.
    ///
    /// Workflow: `agent invoke <ID> ["your question"]` → immediate response,
    /// or `Executing` → `agent latest-execution <ID>`.
    ///
    /// Example: `neomind agent invoke agent-001 "Check all sensor readings"`
    /// or `neomind agent invoke agent-001 --input "Check anomalies" --data '{"zone":"A"}'`
    Invoke {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
        /// Optional extra input text for this run only (positional form).
        input: Option<String>,
        /// Optional extra input text for this run only (named flag form).
        #[arg(long = "input", conflicts_with = "input")]
        input_flag: Option<String>,
        /// Optional structured JSON payload for this run only (passed as `data`).
        #[arg(long)]
        data: Option<String>,
        /// Authorized dry-run: reads + analysis only; no formal history or notify.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
    /// Static EffectivePlan preview from a draft (zero external reads).
    ///
    /// Does not create or run an agent. Pass an AgentSpecDraft JSON via `--draft`.
    /// Chat workflow step 1: preview → create → test/dry-run → invoke.
    ///
    /// Example: `neomind agent plan-preview --draft '{"name":"daily-brief",...}'`
    #[command(name = "plan-preview")]
    PlanPreview {
        /// AgentSpecDraft JSON (name, user_prompt, trigger, input, tool_policy, notify, …).
        #[arg(long)]
        draft: String,
    },
    /// Dry-run / test a saved agent (authorized reads; no formal history).
    ///
    /// Structured (L0) agents use the existing `/agents/{id}/test` path.
    /// Prefer `agent invoke` with the dry-run flag for the clean-slate envelope.
    ///
    /// Example: `neomind agent test agent-001`
    Test {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
    },
    /// Get agent memory.
    ///
    /// Shows the execution journal (recent outcomes) and knowledge files index.
    /// The journal tracks recent execution results; knowledge files store
    /// persistent notes the agent has created about its environment.
    ///
    /// Example: `neomind agent memory agent-001`
    Memory {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
    },
    /// Clear agent memory.
    ///
    /// Resets the execution journal and removes all knowledge files.
    /// Use this when the agent has accumulated stale or incorrect knowledge.
    ///
    /// Example: `neomind agent clear-memory agent-001`
    ClearMemory {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
    },
    /// Get agent execution history.
    ///
    /// Shows past execution records with timestamps, status, and duration.
    /// Use --limit and --offset for pagination.
    /// For just the latest result, use `agent latest-execution` instead.
    ///
    /// Example: `neomind agent executions agent-001 --limit 10`
    Executions {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
        /// Limit number of results.
        #[arg(short, long)]
        limit: Option<usize>,
        /// Offset for pagination.
        #[arg(short, long)]
        offset: Option<usize>,
    },
    /// Get latest agent execution.
    ///
    /// Shows the most recent execution result including tool calls and response.
    /// Quick way to check if the agent is working correctly.
    ///
    /// Example: `neomind agent latest-execution agent-001`
    LatestExecution {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
    },
    /// Get agent conversation (messages).
    ///
    /// Shows the full conversation thread between the agent and LLM.
    /// Use --limit to control the number of messages returned.
    /// Useful for debugging: see exactly what the agent sent and received.
    ///
    /// Example: `neomind agent conversation agent-001 --limit 20`
    Conversation {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
        /// Limit number of messages.
        #[arg(short, long)]
        limit: Option<usize>,
    },
    /// Send message to agent.
    ///
    /// Sends an inline message to an active agent. The agent processes it
    /// in its next execution cycle. Use --message-type to categorize
    /// (instruction, correction, etc.).
    ///
    /// Workflow:
    ///   - Correction: `agent send-message <ID> "The threshold should be 35 not 30" --message-type correction`
    ///   - Instruction: `agent send-message <ID> "Focus on temperature sensors only" --message-type instruction`
    ///
    /// Example: `neomind agent send-message agent-001 "Increase alert threshold to 35"`
    SendMessage {
        /// Agent ID.
        #[arg(required = true)]
        id: String,
        /// Message content.
        #[arg(required = true)]
        message: String,
        /// Message type (e.g., instruction, correction).
        #[arg(long)]
        message_type: Option<String>,
    },
}

/// Message subcommands.
#[derive(Subcommand, Debug)]
pub enum MessageCommand {
    /// List messages.
    ///
    /// Shows system notifications, alerts, and user messages.
    /// Use --severity or --status to filter. Default limit is 20.
    ///
    /// Workflow: `message list` → `message get <ID>` → `message read <ID>` (acknowledge).
    ///
    /// Example: `neomind message list --severity critical --limit 50`
    List {
        /// Limit number of results.
        #[arg(short, long)]
        limit: Option<usize>,
        /// Offset for pagination.
        #[arg(short, long)]
        offset: Option<usize>,
        /// Filter by severity.
        #[arg(long)]
        severity: Option<String>,
        /// Filter by status.
        #[arg(long)]
        status: Option<String>,
    },
    /// Get message details.
    ///
    /// Shows full message content, metadata, and acknowledgment status.
    /// Use this to read the full body of truncated messages from `message list`.
    ///
    /// Example: `neomind message get msg-001`
    Get {
        /// Message ID.
        #[arg(required = true)]
        id: String,
    },
    /// Send a new message.
    ///
    /// Creates a system message with severity level. Supports markdown content.
    /// Severity levels: info, warning, critical, emergency.
    ///
    /// Workflow: `message send --title "Alert" --body "Check sensor #3" --severity warning`
    /// Messages appear in the UI notification center and can trigger rules.
    ///
    /// Example: `neomind message send --title "Deploy Notice" --body "Version 2.0 deployed" --severity info`
    Send {
        /// Message title.
        #[arg(short, long)]
        title: String,
        /// Message content (supports markdown).
        #[arg(short, long)]
        body: String,
        /// Severity level: info | warning | critical | emergency.
        #[arg(short, long, default_value = "info")]
        severity: String,
        /// Source.
        #[arg(long)]
        source: Option<String>,
    },
    /// Acknowledge/read a message.
    ///
    /// Marks a message as read. Used to clear unread notifications.
    /// Batch acknowledge: list IDs from `message list`, then read each one.
    ///
    /// Example: `neomind message read msg-001`
    #[command(visible_alias = "ack")]
    Read {
        /// Message ID.
        #[arg(required = true)]
        id: String,
    },
    /// Delete a message by ID.
    ///
    /// Example: `neomind message delete msg-001`
    Delete {
        /// Message ID.
        #[arg(required = true)]
        id: String,
    },
    /// List message channels.
    ///
    /// Shows all notification channels (webhook, email, etc.) and their status.
    /// Example: `neomind message channel-list`
    ChannelList,
    /// Get channel details.
    ///
    /// Shows channel type, config, and delivery status.
    /// Example: `neomind message channel-get slack-alerts`
    ChannelGet {
        /// Channel name.
        #[arg(required = true)]
        name: String,
    },
    /// List available channel types.
    ///
    /// Shows channel types that can be created (webhook, email, telegram, wecom, dingtalk, slack, feishu).
    /// Example: `neomind message channel-types`
    ChannelTypes,
    /// Get config schema and examples for a channel type.
    ///
    /// Shows required/optional fields and full config JSON examples.
    /// Run before `channel-create` to know what --config needs.
    /// Example: `neomind message channel-type-schema telegram`
    ChannelTypeSchema {
        /// Channel type (webhook, email, telegram, wecom, dingtalk, slack, feishu).
        #[arg(required = true)]
        channel_type: String,
    },
    /// Create a message channel.
    ///
    /// Workflow:
    ///   1. `message channel-types` — see available types
    ///   2. `message channel-type-schema <TYPE>` — get config fields & examples
    ///   3. `message channel-create --name <N> --type <TYPE> --config '<JSON>'`
    ///   4. `message channel-test <NAME>` — verify it works
    ///
    /// Config examples by type:
    ///   webhook:  '{"url":"https://example.com/webhook","headers":{"Authorization":"Bearer TOKEN"},"timeout_secs":30}'
    ///   email:    '{"smtp_server":"smtp.example.com","smtp_port":587,"username":"user","password":"pass","from_address":"noreply@example.com","use_tls":true}'
    ///   telegram: '{"token":"123456:ABCdefGHIjklMNO","chat_id":"-1001234567890"}'
    ///   wecom:    '{"key":"xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"}'
    ///   dingtalk: '{"access_token":"xxxx","secret":"SECxxxx"}'
    ///   slack:    '{"webhook_url":"https://hooks.slack.com/services/T00/B00/xxx"}'
    ///   feishu:   '{"hook_id":"xxxxxxxx","secret":"optional_sign_secret"}'
    ///
    /// Example: `neomind message channel-create --name "alerts" --type webhook --param url=https://hooks.slack.com/...`
    /// Chat/shell tool preferred: pass the config object via structured `params`
    /// (maps to `--config`), e.g. `params={"url":"https://example.com/webhook"}`.
    /// (or `--config '{"url":"https://..."}'` for the full JSON form)
    ChannelCreate {
        /// Channel name (unique identifier).
        #[arg(long)]
        name: String,
        /// Channel type (defaults to `webhook` when a webhook `url` is provided). Run `channel-types` to see available types.
        #[arg(
            long,
            visible_alias = "type",
            required_unless_present_any = ["url", "config", "param"]
        )]
        channel_type: Option<String>,
        /// Webhook URL shorthand (auto-selects `--type webhook` if omitted and sets `config.url`).
        #[arg(long)]
        url: Option<String>,
        /// Channel config as JSON. Run `channel-type-schema <TYPE>` for field details.
        #[arg(long, alias = "params", required_unless_present_any = ["param", "url"])]
        config: Option<String>,
        /// Channel config field as key=value. Repeatable; avoids JSON quoting.
        /// Merged over --config when both are given.
        /// Example: --param url=https://example.com/hook --param timeout_secs=30
        #[arg(long, value_name = "KEY=VALUE")]
        param: Vec<String>,
        /// Enable the channel on creation (default: enabled).
        #[arg(long, default_value_t = true)]
        enabled: bool,
    },
    /// Update channel configuration or enabled state.
    ///
    /// Accepts positional `<NAME>` or `--name <NAME>`, and `--param key=value` or `--config '<JSON>'`.
    /// Example: `neomind message channel-update alerts --param url=https://new-url.com`
    ChannelUpdate {
        /// Channel name (positional).
        #[arg(required_unless_present = "name_flag")]
        name: Option<String>,
        /// Channel name (flag form — backward compatible).
        #[arg(long = "name", value_name = "NAME", conflicts_with = "name")]
        name_flag: Option<String>,
        /// New config (JSON string).
        #[arg(long)]
        config: Option<String>,
        /// Config field as key=value (repeatable; avoids JSON quoting).
        #[arg(long, value_name = "KEY=VALUE")]
        param: Vec<String>,
        /// Optionally enable or disable the channel (`--enabled=true` / `--enabled=false`).
        #[arg(long)]
        enabled: Option<bool>,
    },
    /// Enable a notification channel.
    /// Example: `neomind message channel-enable slack-alerts`
    ChannelEnable {
        /// Channel name.
        #[arg(required = true)]
        name: String,
    },
    /// Disable a notification channel without deleting it.
    /// Example: `neomind message channel-disable slack-alerts`
    ChannelDisable {
        /// Channel name.
        #[arg(required = true)]
        name: String,
    },
    /// View or update a channel's delivery filter (severity / categories / source types).
    ///
    /// Without filter flags: prints the current filter.
    /// With flags: updates the channel filter (e.g. only deliver critical alerts).
    /// Example: `neomind message channel-filter slack-alerts --min-severity critical`
    ChannelFilter {
        /// Channel name.
        #[arg(required = true)]
        name: String,
        /// Minimum severity to deliver: info | warning | error | critical | none.
        #[arg(long)]
        min_severity: Option<String>,
        /// Comma-separated message categories to allow (empty = all).
        #[arg(long)]
        categories: Option<String>,
        /// Comma-separated source types to allow (e.g. `rule,agent,device`; empty = all).
        #[arg(long)]
        source_types: Option<String>,
        /// Clear all filters (accept all messages).
        #[arg(long)]
        clear: bool,
    },
    /// List, add, or remove recipients on an email notification channel.
    ///
    /// Example: `neomind message channel-recipients ops-email --add oncall@example.com`
    ChannelRecipients {
        /// Channel name.
        #[arg(required = true)]
        name: String,
        /// Email address to add (repeatable).
        #[arg(long, value_name = "EMAIL")]
        add: Vec<String>,
        /// Email address to remove (repeatable).
        #[arg(long, value_name = "EMAIL")]
        remove: Vec<String>,
    },
    /// Delete a message channel.
    ///
    /// Removes the channel. Pending messages will not be delivered.
    /// Example: `neomind message channel-delete slack-alerts`
    ChannelDelete {
        /// Channel name.
        #[arg(required = true)]
        name: String,
    },
    /// Test a message channel.
    ///
    /// Sends a test message through the channel to verify configuration.
    /// Example: `neomind message channel-test slack-alerts`
    ChannelTest {
        /// Channel name.
        #[arg(required = true)]
        name: String,
    },
}

/// Push subcommands.
#[derive(Subcommand, Debug)]
pub enum PushCommand {
    /// List push targets.
    ///
    /// Shows all data push targets and their status.
    /// Example: `neomind push list`
    List,
    /// Get push target details.
    ///
    /// Shows target config, schedule, delivery stats.
    /// Example: `neomind push get <ID>`
    Get {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Create an OUTBOUND push target.
    ///
    /// OUTBOUND only (NeoMind -> external system): forwards device metrics /
    /// extension outputs out of NeoMind. NOT for inbound device onboarding or
    /// simulating device telemetry (use `neomind device create --adapter-type webhook`
    /// or `neomind device write-metric`).
    ///
    /// Target types & config:
    ///   webhook: '{"url":"https://example.com/api","headers":{"Authorization":"Bearer TOKEN"}}'
    ///   mqtt:    '{"broker":"tcp://broker:1883","topic":"neomind/data","username":"user","password":"pass"}'
    ///
    /// Example: `neomind push create --name my-webhook --type webhook --config '{"url":"https://httpbin.org/post"}'`
    /// Shorthand: `neomind push create --name my-webhook --url https://httpbin.org/post`
    Create {
        /// Target name (unique identifier).
        #[arg(long)]
        name: String,
        /// Target type (webhook, mqtt).
        #[arg(long, visible_alias = "target-type")]
        #[arg(short = 't', long = "type", hide = true)]
        target_type: Option<String>,
        /// Webhook destination URL shorthand (sets `config.url` for webhook targets).
        #[arg(long)]
        url: Option<String>,
        /// Target config as JSON (`{"url":"..."}` for webhook; `{"broker":"...","topic":"..."}` for mqtt).
        #[arg(long)]
        config: Option<String>,
        /// Schedule type: event (real-time) or interval (every 60s). Default: event.
        #[arg(long)]
        schedule: Option<String>,
        /// Comma-separated source patterns to filter (e.g., "device:sensor-001:temperature",
        /// "device:cam01:__online", "system:host:cpu_usage", or "ai:agent-1:risk_score").
        #[arg(long)]
        sources: Option<String>,
        /// Comma-separated real-time event types for `event` schedule
        /// (device_metric, extension_output, device_online, device_offline,
        /// device_transport_online, device_transport_offline, alert_created).
        #[arg(long)]
        event_types: Option<String>,
    },
    /// Update a push target.
    ///
    /// Updates target name, config, or enabled status.
    /// Example: `neomind push update <ID> --config '{"url":"https://new-url.com"}'`
    Update {
        /// Target ID.
        #[arg(required = true)]
        id: String,
        /// New name.
        #[arg(long)]
        name: Option<String>,
        /// New target config as JSON (target-specific: webhook url/headers,
        /// mqtt broker/topic). NOTE: data_filter/schedule/template are NOT
        /// config — use --sources / --schedule / --template instead.
        #[arg(long)]
        config: Option<String>,
        /// Enable or disable.
        #[arg(long)]
        enabled: Option<bool>,
        /// Comma-separated source patterns (TOP-LEVEL filter, e.g.
        /// "device:sensor-001:"). Only matching DataSourceIds are pushed.
        #[arg(long)]
        sources: Option<String>,
        /// Schedule: "event" (real-time) or "interval" (every 60s).
        #[arg(long)]
        schedule: Option<String>,
        /// Handlebars template as a JSON string (transforms each payload).
        #[arg(long)]
        template: Option<String>,
        /// Only push when the value changes. Requires --sources (the whole
        /// data_filter is replaced, so patterns must be supplied with it).
        #[arg(long)]
        only_changes: Option<bool>,
        /// Comma-separated real-time event types for `event` schedule
        /// (device_metric, extension_output, device_online, device_offline,
        /// device_transport_online, device_transport_offline, alert_created).
        #[arg(long)]
        event_types: Option<String>,
    },
    /// Delete a push target.
    ///
    /// Removes the target and its delivery history.
    /// Example: `neomind push delete <ID>`
    Delete {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Start a push target (hidden alias for `push enable`).
    ///
    /// Enables real-time or scheduled data forwarding.
    /// Prefer `push enable <ID>` for consistency with other domains.
    /// Kept for backward compatibility.
    #[command(hide = true)]
    Start {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Stop a push target (hidden alias for `push disable`).
    ///
    /// Pauses data forwarding without deleting the target.
    /// Prefer `push disable <ID>` for consistency with other domains.
    /// Kept for backward compatibility.
    #[command(hide = true)]
    Stop {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Enable a push target (alias for `push start`).
    ///
    /// Unified form across all domains. Same effect as `push start <ID>`.
    ///
    /// Example: `neomind push enable <ID>`
    Enable {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Disable a push target (alias for `push stop`).
    ///
    /// Unified form across all domains. Same effect as `push stop <ID>`.
    ///
    /// Example: `neomind push disable <ID>`
    Disable {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Test a push target.
    ///
    /// Sends a test payload to verify the target works.
    /// Example: `neomind push test <ID>`
    Test {
        /// Target ID.
        #[arg(required = true)]
        id: String,
    },
    /// Show delivery logs for a target.
    ///
    /// Example: `neomind push logs <ID> --limit 20`
    Logs {
        /// Target ID.
        #[arg(required = true)]
        id: String,
        /// Max log entries to return.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show push statistics.
    ///
    /// Displays aggregated delivery stats across all targets.
    /// Example: `neomind push stats`
    Stats,
}

/// Widget subcommands.
#[derive(Subcommand, Debug)]
pub enum WidgetCommand {
    /// List installed widgets, extension widgets, and built-in widget types.
    ///
    /// Aggregates all ready-to-use dashboard widgets across every source:
    ///   - `builtin_types`: built-in frontend widgets (charts, indicators, spatial, AI)
    ///   - `widgets`: installed custom & marketplace widgets
    ///   - `extension_widgets`: dashboard components bundled by installed extensions
    ///
    /// Use `neomind widget market-list` to browse installable marketplace widgets,
    /// and `neomind widget get <id>` for `config_schema` + copy-ready `usage_example`.
    /// Example: `neomind widget list`
    List {},
    /// Get widget details, config_schema, and a copy-ready usage_example.
    ///
    /// Works for ANY widget source: built-in types, installed custom/marketplace
    /// widgets, and extension-provided dashboard components.
    /// Returns manifest, `config_schema`, `default_config`, `size_constraints`,
    /// and `usage_example` (exact `neomind dashboard add-components` command + params).
    /// Example: `neomind widget get agent-monitor-widget`
    Get {
        /// Widget ID.
        #[arg(required = true)]
        id: String,
    },
    /// Get widget bundle.
    ///
    /// Returns the compiled JavaScript bundle for a widget.
    /// Example: `neomind widget bundle line-chart`
    Bundle {
        /// Widget ID.
        #[arg(required = true)]
        id: String,
    },
    /// Scaffold a new widget component (generates manifest.json + bundle.js).
    ///
    /// Creates a widget project with all required files.
    /// Widget types: chart, gauge, stat, table, image, custom.
    /// Example: `neomind widget create "My Chart" --widget-type chart -o ./my-widgets`
    Create {
        /// Widget display name.
        #[arg(required = true)]
        name: String,
        /// Widget type: chart, gauge, stat, table, image, custom.
        #[arg(long, default_value = "custom")]
        widget_type: String,
        /// Output directory (defaults to widget ID).
        /// Short `-o` matches the help example and `extension create -o`
        /// (Day9 overnight `widget-full-lifecycle` rejected bare `-o` 4×).
        #[arg(short, long)]
        output: Option<String>,
        /// Scaffold AND install in one step — register the widget immediately
        /// after scaffolding, no separate `widget install` needed.
        #[arg(long)]
        install: bool,
    },
    /// Install widget from a scaffolded directory or .zip package.
    ///
    /// Accepts a directory containing manifest.json + bundle.js (as `widget
    /// create` produces) OR a .zip package. Or use `widget create --install`
    /// to scaffold+install in one step.
    /// Example: `neomind widget install ./my-chart/`
    Install {
        /// Path to widget directory or .zip file.
        #[arg(required = true)]
        file: String,
    },
    /// Uninstall widget.
    ///
    /// Removes the widget. Dashboards using this widget will show an error.
    /// Example: `neomind widget uninstall my-chart`
    Uninstall {
        /// Widget ID.
        #[arg(required = true)]
        id: String,
    },
    /// Validate a local widget directory or `.zip` package before installing.
    /// Example: `neomind widget validate ./my-chart/`
    Validate {
        /// Path to widget directory, widget ID, or `.zip` package.
        #[arg(required = true)]
        path: String,
    },
    /// List marketplace widgets (compact, with optional keyword filter).
    ///
    /// Give a search term to filter by id/name/description:
    /// Example: `neomind widget market-list chart`
    MarketList {
        /// Optional case-insensitive substring filter over id/name/description.
        filter: Option<String>,
    },
    /// Install widget from marketplace.
    ///
    /// Downloads and installs a widget from the marketplace registry.
    /// Example: `neomind widget market-install line-chart --version 1.2.0`
    MarketInstall {
        /// Widget ID.
        #[arg(required = true)]
        id: String,
        /// Version (optional).
        #[arg(long)]
        version: Option<String>,
    },
}

/// System information subcommands.
#[derive(Subcommand, Debug)]
pub enum SystemCommand {
    /// Show system infrastructure info (MQTT broker, webhook URL, network).
    ///
    /// Returns MQTT broker address, webhook base URL, local IP, and API endpoint.
    /// Use this to discover connection endpoints for devices and connectors.
    ///
    /// Example: `neomind system info`
    #[command(alias = "status")]
    Info {},
    /// Subsystem readiness (`/health/ready`) as structured JSON.
    ///
    /// Example: `neomind system health`
    Health {},
    /// Host / platform stats (`/stats/system`) as structured JSON.
    ///
    /// Example: `neomind system stats`
    Stats {},
}

/// Data source discovery commands.
#[derive(Subcommand, Debug)]
pub enum DataCommand {
    /// List all data sources (devices, extensions, transforms) usable as rule /
    /// dashboard / push bindings. This is the authoritative discovery entry
    /// before binding anything — don't guess DataSourceId strings.
    ///
    /// Example: `neomind data list --source-type device`
    List {
        /// Filter by source type: device | extension | transform | ai | system.
        #[arg(long)]
        source_type: Option<String>,
    },
    /// Query historical telemetry or aggregated statistics for any data source.
    ///
    /// Supports device (`device:<id>`), extension (`extension:<id>`),
    /// transform (`transform:<id>`), AI (`ai:<id>`), and persistent system
    /// telemetry (`system:host` and `system:neomind`).
    ///
    /// System metrics (`system:host`): cpu_usage, memory_percent, used_memory_gb,
    /// available_memory_gb, free_memory_gb, disk_usage_percent, disk_used_gb,
    /// disk_free_gb, net_rx_kbps, net_tx_kbps, cpu_temp_c, gpu_usage,
    /// gpu_memory_percent.
    /// System metrics (`system:neomind`): process_cpu_percent, process_memory_mb,
    /// data_dir_mb, uptime_secs, devices_total, devices_online,
    /// devices_offline, active_alerts, rules_triggered_today.
    ///
    /// Examples:
    ///   `neomind data query --source system:host --metric cpu_usage --hours 24 --bucketed`
    ///   `neomind data query --source system:host --metric memory_percent --hours 168 --aggregate avg`
    Query {
        /// Data source identifier (e.g. `system:host`, `system:neomind`, `device:sensor1`, `extension:weather`).
        #[arg(long, required = true)]
        source: String,
        /// Metric field name (e.g. `cpu_usage`, `memory_percent`, `devices_online`, `temperature`).
        #[arg(long, required = true)]
        metric: String,
        /// Lookback window in hours when `--start` is omitted (e.g. 1, 24, 168, 336).
        #[arg(long)]
        hours: Option<i64>,
        /// Start Unix epoch timestamp in seconds.
        #[arg(long)]
        start: Option<i64>,
        /// End Unix epoch timestamp in seconds (defaults to now).
        #[arg(long)]
        end: Option<i64>,
        /// Maximum number of points to return (default 100, max 5000).
        #[arg(long)]
        limit: Option<usize>,
        /// Use server-side time-bucket downsampling.
        #[arg(long, default_value_t = false)]
        bucketed: bool,
        /// Aggregate over window instead of raw points: avg | min | max | sum | count.
        #[arg(long)]
        aggregate: Option<String>,
    },
}

/// Config subcommands (backup / restore).
#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Export the full system configuration as JSON.
    ///
    /// Pipe to a file for backup: `neomind config export > backup.json`
    /// Or write directly with: `neomind config export --output backup.json`
    Export {
        /// Write exported JSON directly to a file instead of printing the full payload.
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Import a configuration from a JSON file (overwrites matching domains).
    ///
    /// Example: `neomind config import backup.json`
    Import {
        /// Path to a JSON file produced by `config export`.
        #[arg(required = true)]
        file: String,
    },
    /// Validate a configuration JSON without applying it.
    Validate {
        /// Path to a JSON file to check.
        #[arg(required = true)]
        file: String,
    },
}

/// System settings subcommands (timezone, data retention).
#[derive(Subcommand, Debug)]
pub enum SettingsCommand {
    /// List current system settings (timezone and data retention).
    #[command(hide = true, alias = "get")]
    List {},
    /// Get the current global timezone.
    ///
    /// Returns the IANA timezone used for cron schedule evaluation and timestamp display.
    ///
    /// Example: `neomind settings timezone`
    Timezone {},
    /// Set the global timezone (IANA format, e.g. Asia/Shanghai).
    ///
    /// Affects cron schedule evaluation and displayed timestamps. Run `settings timezones`
    /// to see valid values.
    ///
    /// Example: `neomind settings set-timezone Asia/Shanghai`
    SetTimezone {
        /// Timezone in IANA format (e.g. "Asia/Shanghai", "UTC").
        #[arg(required = true)]
        timezone: String,
    },
    /// List available timezones.
    ///
    /// Shows all IANA timezone identifiers accepted by `settings set-timezone`.
    ///
    /// Example: `neomind settings timezones`
    Timezones {},
    /// Get data retention configuration.
    ///
    /// Returns whether automatic cleanup is enabled, the cleanup interval, and
    /// retention limits for telemetry and image data. Change with `settings set-retention`.
    ///
    /// Example: `neomind settings retention`
    Retention {},
    /// Update data retention configuration.
    ///
    /// Controls automatic cleanup of telemetry data in `data/telemetry.redb`.
    /// Example: `neomind settings set-retention --enabled --interval-hours 1 --default-retention 168`
    SetRetention {
        /// Enable or disable automatic retention cleanup.
        /// Accepts bare `--enabled` (true) and `--enabled=true|false` /
        /// `--enabled true|false`. Omit to preserve the current setting.
        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = "true",
            action = clap::ArgAction::Set,
            value_parser = clap::builder::BoolishValueParser::new()
        )]
        enabled: Option<bool>,
        /// Cleanup interval in hours (must be greater than 0; omit to preserve existing).
        #[arg(long)]
        interval_hours: Option<u64>,
        /// Default retention limit in hours for telemetry points.
        #[arg(long)]
        default_retention: Option<u64>,
        /// Retention limit in hours for image data.
        #[arg(long)]
        image_retention: Option<u64>,
        /// Retention limit in hours for system metrics (`system:*`; 0 = disable persistence, e.g. 168=7d, 336=14d, 720=30d).
        #[arg(long)]
        system_metrics_retention: Option<u64>,
        /// Maximum images directory footprint in MiB (`0` clears the cap).
        #[arg(long)]
        max_images_mb: Option<u64>,
        /// Maximum telemetry storage footprint in MiB (`0` clears the cap).
        #[arg(long)]
        max_telemetry_mb: Option<u64>,
        /// Minimum free disk percentage watermark (1..=50; `0` disables watermark eviction).
        #[arg(long)]
        min_free_disk_percent: Option<u8>,
    },
    /// Trigger a manual data cleanup now.
    ///
    /// Immediately applies retention rules to delete expired telemetry/image data,
    /// without waiting for the next scheduled cleanup. Review limits with
    /// `settings retention` first.
    ///
    /// Example: `neomind settings cleanup`
    Cleanup {},
}

/// Operation ledger inspection subcommands (read-only).
#[derive(Subcommand, Debug)]
pub enum OperationCommand {
    /// Get persisted status of one operation by operation ID.
    ///
    /// Returns domain/action, target, status (`in_progress`, `succeeded`,
    /// `failed`, `unknown`, `rejected`, `cancelled`), result/error summary,
    /// and timestamps.
    ///
    /// Example: `neomind operation get op-123`
    Get {
        /// Operation ID.
        #[arg(required = true)]
        id: String,
    },
    /// List persisted operations (newest first).
    ///
    /// Filter optionally by `--session-id`, `--status`, or `--limit`.
    ///
    /// Example: `neomind operation list --limit 20`
    List {
        /// Filter by session ID.
        #[arg(long)]
        session_id: Option<String>,
        /// Filter by status (`in_progress`, `succeeded`, `failed`, `unknown`, `rejected`, `cancelled`).
        #[arg(long)]
        status: Option<String>,
        /// Maximum number of operations to return (default: 50).
        #[arg(short, long)]
        limit: Option<usize>,
    },
}

/// Data connector subcommands (external MQTT brokers only).
#[derive(Subcommand, Debug)]
pub enum ConnectorCommand {
    /// List all data connectors.
    ///
    /// Shows connector ID, name, host, port, type, and connection status.
    /// Example: `neomind connector list`
    List {},
    /// Get connector details and connection status.
    ///
    /// Shows connection state, subscriptions, and message statistics.
    /// Example: `neomind connector get connector-001`
    Get {
        /// Connector ID.
        #[arg(required = true)]
        id: String,
    },
    /// Create a new data connector.
    ///
    /// Registers an external data source for data ingestion.
    /// Currently supports MQTT connectors; more types coming soon.
    ///
    /// Workflow:
    ///   1. `connector create --name "Factory MQTT" --host 192.168.1.100 --port 1883`
    ///   2. `connector test <ID>` — verify connectivity
    ///   3. Devices sending to the connector's topics will auto-appear in NeoMind
    ///
    ///   Example: `neomind connector create --type mqtt --name "Factory MQTT" --host 192.168.1.100 --port 1883 --topics "sensor/#,device/#"`
    Create {
        /// Connector type (mqtt only). Default: mqtt. Outbound data targets use push; notification channels use message.
        #[arg(long, default_value = "mqtt")]
        connector_type: String,
        /// Connector display name.
        #[arg(long)]
        name: String,
        /// Connector hostname or IP.
        #[arg(long)]
        host: String,
        /// Connector port (default: 1883).
        #[arg(long, default_value_t = 1883)]
        port: u16,
        /// Enable/disable TLS (accepts bare `--tls` or `--tls=true|false`). Defaults to false.
        #[arg(long, default_missing_value = "true", num_args = 0..=1, require_equals = true)]
        tls: Option<bool>,
        /// Username for authentication.
        #[arg(long)]
        username: Option<String>,
        /// Password for authentication.
        #[arg(long)]
        password: Option<String>,
        /// Comma-separated topic subscriptions (default: # for all).
        #[arg(long)]
        topics: Option<String>,
    },
    /// Update connector configuration.
    ///
    /// Modify connector settings. Use --disable to stop, omit to keep current values.
    /// Example: `neomind connector update connector-001 --topics "sensor/+/data" --password "newpass"`
    Update {
        /// Connector ID.
        #[arg(required = true)]
        id: String,
        /// Connector display name.
        #[arg(long)]
        name: Option<String>,
        /// Connector hostname or IP.
        #[arg(long)]
        host: Option<String>,
        /// Connector port.
        #[arg(long)]
        port: Option<u16>,
        /// Enable/disable TLS (accepts bare `--tls` or `--tls=true|false`).
        #[arg(long, default_missing_value = "true", num_args = 0..=1, require_equals = true)]
        tls: Option<bool>,
        /// Username for authentication.
        #[arg(long)]
        username: Option<String>,
        /// Password for authentication.
        #[arg(long)]
        password: Option<String>,
        /// Comma-separated topic subscriptions.
        #[arg(long)]
        topics: Option<String>,
        /// Disable the connector (use --disable=true or --disable=false). Prefer `connector enable/disable` subcommands.
        #[arg(long)]
        disable: Option<bool>,
    },
    /// Delete a connector.
    ///
    /// Removes the connector and disconnects. All subscriptions are lost.
    /// Example: `neomind connector delete connector-001`
    Delete {
        /// Connector ID.
        #[arg(required = true)]
        id: String,
    },
    /// Enable a connector.
    ///
    /// Reactivates a disabled connector. Subscriptions resume.
    /// Prefer this over `connector update <ID>` (without `--disable`) for clarity.
    ///
    /// Example: `neomind connector enable connector-001`
    Enable {
        /// Connector ID.
        #[arg(required = true)]
        id: String,
    },
    /// Disable a connector.
    ///
    /// Stops the connection without deleting the connector.
    /// Prefer this over `connector update <ID> --disable`.
    ///
    /// Example: `neomind connector disable connector-001`
    Disable {
        /// Connector ID.
        #[arg(required = true)]
        id: String,
    },
    /// Test connector connectivity with real MQTT handshake.
    ///
    /// Attempts to connect, subscribe, and publish a test message.
    /// Run this after creating or updating a connector to verify settings.
    /// If it fails, check host, port, credentials, and firewall rules.
    /// Example: `neomind connector test connector-001`
    Test {
        /// Connector ID.
        #[arg(required = true)]
        id: String,
    },
    /// List all MQTT topic subscriptions.
    ///
    /// Shows all active topic subscriptions across all connectors.
    /// Example: `neomind connector subscriptions`
    Subscriptions {},
    /// Subscribe to a custom MQTT topic.
    ///
    /// Adds a new topic subscription to the embedded broker.
    /// Supports MQTT wildcards: + (single level) and # (multi level).
    /// Example: `neomind connector subscribe --topic "factory/+/temperature" --qos 1`
    Subscribe {
        /// Topic pattern to subscribe to.
        #[arg(long)]
        topic: String,
        /// QoS level (0, 1, or 2). Default: 1.
        #[arg(long, default_value_t = 1)]
        qos: u8,
    },
    /// Unsubscribe from an MQTT topic.
    ///
    /// Removes a topic subscription from the embedded broker.
    /// Example: `neomind connector unsubscribe --topic "factory/+/temperature"`
    Unsubscribe {
        /// Topic to unsubscribe from.
        #[arg(long)]
        topic: String,
    },
}

/// Parse human duration like "30s", "5m", "1h", "2d" to seconds
pub fn parse_duration(s: &str) -> u64 {
    let s = s.trim();
    if let Some(num) = s.strip_suffix('s') {
        num.parse::<u64>().unwrap_or(30)
    } else if let Some(num) = s.strip_suffix('m') {
        num.parse::<u64>().unwrap_or(1) * 60
    } else if let Some(num) = s.strip_suffix('h') {
        num.parse::<u64>().unwrap_or(1) * 3600
    } else if let Some(num) = s.strip_suffix('d') {
        num.parse::<u64>().unwrap_or(1) * 86400
    } else {
        s.parse::<u64>().unwrap_or(300)
    }
}

#[cfg(test)]
mod rule_threshold_hyphen_tests {
    //! Day9: `--threshold -18` must parse (frozen HACCP). Clap's default
    //! treats leading `-` as a new flag → `unexpected argument '-1'`.

    use super::{Args, Command, RuleCommand};
    use clap::Parser;

    #[test]
    fn create_accepts_negative_threshold_as_separate_argv() {
        let args = Args::try_parse_from([
            "neomind",
            "rule",
            "create",
            "--name",
            "Frozen Temp Alert",
            "--trigger-device",
            "frozen-fridge-1",
            "--metric",
            "temp_c",
            "--operator",
            "less_than",
            "--threshold",
            "-18",
            "--notify",
            "Frozen fridge below -18C: {value}",
        ])
        .expect("negative --threshold must parse");
        match args.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Create {
                        threshold: Some(t), ..
                    },
            } => assert!((t - (-18.0)).abs() < f64::EPSILON, "got {t}"),
            other => panic!("expected Rule::Create, got {other:?}"),
        }
    }

    #[test]
    fn create_accepts_name_together_with_body() {
        let args = Args::try_parse_from([
            "neomind",
            "rule",
            "create",
            "--name",
            "High Temp",
            "--body",
            r#"{"condition":{"condition_type":"comparison","source":"device:s1:temp","operator":"greater_than","threshold":30},"actions":[{"type":"notify","message":"hot"}]}"#,
        ])
        .expect("--name + --body must not be mutually exclusive");
        match args.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Create {
                        name: Some(n),
                        body: Some(b),
                        ..
                    },
            } => {
                assert_eq!(n, "High Temp");
                assert!(b.contains("condition"));
            }
            other => panic!("expected Rule::Create with name+body, got {other:?}"),
        }
    }

    #[test]
    fn update_accepts_negative_threshold_as_separate_argv() {
        let args = Args::try_parse_from([
            "neomind",
            "rule",
            "update",
            "rule-001",
            "--threshold",
            "-18",
        ])
        .expect("negative --threshold on update must parse");
        match args.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Update {
                        threshold: Some(t), ..
                    },
            } => assert!((t - (-18.0)).abs() < f64::EPSILON, "got {t}"),
            other => panic!("expected Rule::Update, got {other:?}"),
        }

        let metric_only = Args::try_parse_from([
            "neomind",
            "rule",
            "update",
            "r1",
            "--metric",
            "temp_cal",
            "--operator",
            "greater_than",
            "--threshold",
            "-15.0",
        ])
        .expect("rule update --metric without --trigger-device must parse");
        match metric_only.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Update {
                        trigger_device: None,
                        metric: Some(m),
                        ..
                    },
            } => assert_eq!(m, "temp_cal"),
            other => panic!("expected Rule::Update, got {other:?}"),
        }
    }

    #[test]
    fn write_metric_accepts_negative_value() {
        use super::DeviceCommand;
        let args = Args::try_parse_from([
            "neomind",
            "device",
            "write-metric",
            "fridge-1",
            "--metric",
            "temp_c",
            "--value",
            "-20",
        ])
        .expect("negative --value must parse");
        match args.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::WriteMetric {
                        id: Some(id),
                        id_flag: None,
                        metric,
                        value,
                        data: None,
                        ..
                    },
            } => {
                assert_eq!(id, "fridge-1");
                assert_eq!(metric.as_deref(), Some("temp_c"));
                assert_eq!(value.as_deref(), Some("-20"));
            }
            other => panic!("expected Device::WriteMetric, got {other:?}"),
        }
    }

    #[test]
    fn device_create_sample_and_batch_write_metric_parse() {
        use super::DeviceCommand;
        let create = Args::try_parse_from([
            "neomind",
            "device",
            "create",
            "--name",
            "XiamenWeather",
            "--id",
            "xiamen-weather-01",
            "--adapter-type",
            "webhook",
            "--sample",
            r#"{"temperature":30,"humidity":60}"#,
        ])
        .expect("device create --sample without --device-type must parse");
        match create.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::Create {
                        name,
                        device_type,
                        adapter_type,
                        device_id,
                        sample,
                        ..
                    },
            } => {
                assert_eq!(name, "XiamenWeather");
                assert_eq!(device_type, None);
                assert_eq!(adapter_type, "webhook");
                assert_eq!(device_id.as_deref(), Some("xiamen-weather-01"));
                assert!(sample.unwrap().contains("temperature"));
            }
            other => panic!("expected Device::Create, got {other:?}"),
        }

        let batch = Args::try_parse_from([
            "neomind",
            "device",
            "write-metric",
            "xiamen-weather-01",
            "--data",
            r#"{"temperature":30,"humidity":60}"#,
        ])
        .expect("write-metric --data must parse");
        match batch.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::WriteMetric {
                        id,
                        metric,
                        value,
                        data,
                        ..
                    },
            } => {
                assert_eq!(id.as_deref(), Some("xiamen-weather-01"));
                assert_eq!(metric, None);
                assert_eq!(value, None);
                assert_eq!(data.as_deref(), Some(r#"{"temperature":30,"humidity":60}"#));
            }
            other => panic!("expected Device::WriteMetric --data, got {other:?}"),
        }

        let payload_alias = Args::try_parse_from([
            "neomind",
            "device",
            "write-metric",
            "xiamen-weather-01",
            "--payload",
            r#"{"data":{"temp":25}}"#,
        ])
        .expect("write-metric --payload alias must parse");
        assert!(matches!(
            payload_alias.command,
            Command::Device {
                device_cmd: DeviceCommand::WriteMetric { data: Some(_), .. }
            }
        ));

        assert!(
            Args::try_parse_from(["neomind", "device", "write-metric", "xiamen-weather-01"])
                .is_err(),
            "missing both --metric/--value and --data must fail"
        );
    }

    #[test]
    fn threshold_help_flag_is_display_help_not_float_parse_error() {
        let err =
            Args::try_parse_from(["neomind", "rule", "update", "r1", "--threshold", "--help"])
                .expect_err("--threshold --help must not parse --help as f64");
        let rendered = err.to_string();
        assert!(
            rendered.to_lowercase().contains("help")
                || matches!(
                    err.kind(),
                    clap::error::ErrorKind::DisplayHelp
                        | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
                ),
            "expected DisplayHelp-style error, got kind={:?} msg={rendered}",
            err.kind()
        );
    }

    #[test]
    fn harness_cli_aliases_and_non_conflicting_rule_create_parse() {
        use super::{DashboardCommand, DeviceCommand, MessageCommand};
        // 1. dashboard update-component --params alias
        let upd = Args::try_parse_from([
            "neomind",
            "dashboard",
            "update-component",
            "d1",
            "--component-id",
            "c1",
            "--params",
            r#"{"title":"Updated"}"#,
        ])
        .expect("update-component --params alias must parse");
        match upd.command {
            Command::Dashboard {
                dashboard_cmd: DashboardCommand::UpdateComponent { set: Some(set), .. },
            } => assert!(set.contains("Updated")),
            other => panic!("expected UpdateComponent, got {other:?}"),
        }

        // 2. device write-metric --id flag form
        let wm = Args::try_parse_from([
            "neomind",
            "device",
            "write-metric",
            "--id",
            "sensor-001",
            "--metric",
            "temp",
            "--value",
            "25.5",
        ])
        .expect("write-metric --id flag must parse");
        match wm.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::WriteMetric {
                        id: None,
                        id_flag: Some(id_flag),
                        ..
                    },
            } => assert_eq!(id_flag, "sensor-001"),
            other => panic!("expected WriteMetric, got {other:?}"),
        }

        let wm_dev = Args::try_parse_from([
            "neomind",
            "device",
            "write-metric",
            "--device",
            "ne101-sensing-01",
            "--metric",
            "values.battery",
            "--value",
            "85",
        ])
        .expect("write-metric --device alias must parse");
        match wm_dev.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::WriteMetric {
                        id: None,
                        id_flag: Some(id_flag),
                        ..
                    },
            } => assert_eq!(id_flag, "ne101-sensing-01"),
            other => panic!("expected WriteMetric with --device alias, got {other:?}"),
        }

        let wm_ts = Args::try_parse_from([
            "neomind",
            "device",
            "write-metric",
            "vth_living",
            "--data",
            r#"[{"timestamp":"-2h","temperature":21.5},{"timestamp":"-1h","temperature":22.5}]"#,
            "--timestamp",
            "-6h",
        ])
        .expect("write-metric array --data and relative --timestamp must parse");
        assert!(matches!(
            wm_ts.command,
            Command::Device {
                device_cmd: DeviceCommand::WriteMetric {
                    timestamp: Some(_),
                    data: Some(_),
                    ..
                }
            }
        ));

        // 3. message channel-create --params alias
        let cc = Args::try_parse_from([
            "neomind",
            "message",
            "channel-create",
            "--name",
            "alerts",
            "--type",
            "webhook",
            "--params",
            r#"{"url":"https://example.com/hook"}"#,
        ])
        .expect("channel-create --params alias must parse");
        match cc.command {
            Command::Message {
                message_cmd:
                    MessageCommand::ChannelCreate {
                        config: Some(c), ..
                    },
            } => assert!(c.contains("example.com")),
            other => panic!("expected ChannelCreate, got {other:?}"),
        }

        // 4. rule create --body combined with fast-path flags
        let rc = Args::try_parse_from([
            "neomind",
            "rule",
            "create",
            "--name",
            "r1",
            "--trigger-device",
            "s1",
            "--metric",
            "temp",
            "--operator",
            "greater_than",
            "--threshold",
            "30",
            "--body",
            r#"{"actions":[{"type":"notify","message":"Hot"}]}"#,
        ])
        .expect("rule create --body with fast-path flags must parse");
        match rc.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Create {
                        body: Some(_),
                        trigger_device: Some(d),
                        metric: Some(m),
                        ..
                    },
            } => {
                assert_eq!(d, "s1");
                assert_eq!(m, "temp");
            }
            other => panic!("expected Rule::Create, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod day9_rejected_args_contract_tests {
    //! Day9 D3: clear CLI contract gaps behind overnight `rejected_args`
    //! (not pure model noise).

    use super::{Args, Command, SettingsCommand, WidgetCommand};
    use clap::Parser;

    #[test]
    fn widget_create_accepts_short_output_flag() {
        let args = Args::try_parse_from([
            "neomind",
            "widget",
            "create",
            "Eval Widget",
            "--widget-type",
            "custom",
            "-o",
            "/tmp/eval-widget-src",
        ])
        .expect("widget create -o must parse (help example + extension create parity)");
        match args.command {
            Command::Widget {
                widget_cmd:
                    WidgetCommand::Create {
                        output: Some(path), ..
                    },
            } => assert_eq!(path, "/tmp/eval-widget-src"),
            other => panic!("expected Widget::Create, got {other:?}"),
        }
    }

    #[test]
    fn settings_set_retention_accepts_enabled_equals_true() {
        for argv in [
            &[
                "neomind",
                "settings",
                "set-retention",
                "--enabled=true",
                "--interval-hours",
                "1",
                "--default-retention",
                "168",
            ][..],
            &[
                "neomind",
                "settings",
                "set-retention",
                "--enabled",
                "true",
                "--interval-hours",
                "1",
            ][..],
            &[
                "neomind",
                "settings",
                "set-retention",
                "--enabled",
                "--interval-hours",
                "1",
            ][..],
            &[
                "neomind",
                "settings",
                "set-retention",
                "--enabled=false",
                "--interval-hours",
                "1",
            ][..],
        ] {
            let args = Args::try_parse_from(argv.iter().copied()).unwrap_or_else(|e| {
                panic!("expected set-retention enabled forms to parse for {argv:?}: {e}")
            });
            match args.command {
                Command::Settings {
                    settings_cmd:
                        SettingsCommand::SetRetention {
                            enabled,
                            interval_hours,
                            ..
                        },
                } => {
                    assert_eq!(interval_hours, Some(1), "argv={argv:?}");
                    let expect_enabled = Some(!argv.contains(&"--enabled=false"));
                    assert_eq!(enabled, expect_enabled, "argv={argv:?}");
                }
                other => panic!("expected Settings::SetRetention, got {other:?}"),
            }
        }

        let partial = Args::try_parse_from([
            "neomind",
            "settings",
            "set-retention",
            "--default-retention",
            "720",
        ])
        .expect("partial set-retention without --enabled/--interval-hours must parse");
        match partial.command {
            Command::Settings {
                settings_cmd:
                    SettingsCommand::SetRetention {
                        enabled,
                        interval_hours,
                        default_retention,
                        ..
                    },
            } => {
                assert_eq!(enabled, None);
                assert_eq!(interval_hours, None);
                assert_eq!(default_retention, Some(720));
            }
            other => panic!("expected Settings::SetRetention, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod global_json_flag_tests {
    //! Day9 overnight: bare `--json` was rejected while `--format json` was
    //! already global — `haccp-compliance-deploy` timed out after 12×
    //! `device|rule|transform list --json` failures on one en trial.

    use super::Args;
    use clap::Parser;

    #[test]
    fn bare_json_flag_parses_on_list_commands() {
        for argv in [
            &["neomind", "device", "list", "--json"][..],
            &["neomind", "rule", "list", "--json"][..],
            &["neomind", "transform", "list", "--json"][..],
            &[
                "neomind", "device", "history", "fridge-1", "--metric", "temp_c", "--json",
            ][..],
        ] {
            let args = Args::try_parse_from(argv.iter().copied())
                .unwrap_or_else(|e| panic!("expected --json to parse for {argv:?}: {e}"));
            assert!(args.json, "argv={argv:?}");
            assert!(args.format.is_none());
        }
    }

    #[test]
    fn format_json_still_parses() {
        let args = Args::try_parse_from(["neomind", "device", "list", "--format", "json"]).unwrap();
        assert!(!args.json);
        assert_eq!(args.format.as_deref(), Some("json"));
    }

    #[test]
    fn bare_json_and_format_text_both_visible_to_dispatch() {
        // clap accepts both; dispatch prefers --json → Json when format is text
        // only if json is set — this just asserts parse succeeds.
        let args =
            Args::try_parse_from(["neomind", "device", "list", "--json", "--format", "text"])
                .unwrap();
        assert!(args.json);
        assert_eq!(args.format.as_deref(), Some("text"));
    }
}

#[cfg(test)]
mod rule_update_id_flag_tests {
    //! `rule update` accepts the ID positionally or as `--id` — models coming
    //! off a `rule create` response habitually write `--id <uuid>` (seen in
    //! eval traces 2026-09-01); exactly one form must be given.

    use super::{Args, Command, RuleCommand};
    use clap::Parser;

    fn parse(argv: &[&str]) -> Result<Option<String>, String> {
        Args::try_parse_from(["neomind"].into_iter().chain(argv.iter().copied()))
            .map(|a| match a.command {
                Command::Rule {
                    rule_cmd: RuleCommand::Update { id, id_flag, .. },
                } => id.or(id_flag),
                _ => None,
            })
            .map_err(|e| e.to_string())
    }

    #[test]
    fn positional_form_still_works() {
        assert_eq!(
            parse(&["rule", "update", "rule-001", "--body", "{}"]).unwrap(),
            Some("rule-001".to_string())
        );
    }

    #[test]
    fn id_flag_form_parses() {
        assert_eq!(
            parse(&["rule", "update", "--id", "d4b69717-3b90", "--body", "{}"]).unwrap(),
            Some("d4b69717-3b90".to_string())
        );
    }

    #[test]
    fn both_forms_conflict_and_neither_fails() {
        assert!(
            parse(&[
                "rule", "update", "rule-001", "--id", "other", "--body", "{}"
            ])
            .is_err()
        );
        assert!(parse(&["rule", "update", "--body", "{}"]).is_err());
    }
}

#[cfg(test)]
mod extension_status_logs_optional_id_tests {
    //! Stage-3 closeout: bare `extension status` / `extension logs` must parse
    //! (list-all / tip path) instead of clap missing_required.

    use super::{Args, Command, ExtensionCommand};
    use clap::Parser;

    fn parse(argv: &str) -> Command {
        Args::try_parse_from(["neomind"].into_iter().chain(argv.split_whitespace()))
            .unwrap_or_else(|e| panic!("parse `{argv}`: {e}"))
            .command
    }

    #[test]
    fn extension_status_parses_without_id() {
        let Command::Extension { extension_cmd } = parse("extension status") else {
            panic!("expected Extension");
        };
        match extension_cmd {
            ExtensionCommand::Status { id: None } => {}
            other => panic!("expected Status {{ id: None }}, got {other:?}"),
        }
    }

    #[test]
    fn extension_status_parses_with_id() {
        let Command::Extension { extension_cmd } = parse("extension status weather-forecast")
        else {
            panic!("expected Extension");
        };
        match extension_cmd {
            ExtensionCommand::Status { id: Some(id) } => assert_eq!(id, "weather-forecast"),
            other => panic!("expected Status with id, got {other:?}"),
        }
    }

    #[test]
    fn extension_logs_parses_without_id() {
        let Command::Extension { extension_cmd } = parse("extension logs") else {
            panic!("expected Extension");
        };
        match extension_cmd {
            ExtensionCommand::Logs {
                id: None,
                lines: None,
            } => {}
            other => panic!("expected Logs {{ id: None }}, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod unify_enable_disable_tests {
    //! Smoke tests for the unified `<domain> enable|disable <id>` subcommand pattern.
    //! Each domain (transform/push/connector) should parse identically.

    use super::{Args, Command};
    use clap::Parser;

    fn parse(argv: &str) -> Command {
        // try_parse_from treats the first item as the program name (bin_name)
        Args::try_parse_from(["neomind"].into_iter().chain(argv.split_whitespace()))
            .unwrap()
            .command
    }

    #[test]
    fn transform_enable_disable_parse() {
        let cmd = parse("transform enable transform-001");
        let Command::Transform { transform_cmd } = cmd else {
            panic!("expected Transform, got {cmd:?}");
        };
        match transform_cmd {
            super::TransformCommand::Enable { id } => assert_eq!(id, "transform-001"),
            other => panic!("expected Transform::Enable, got {other:?}"),
        }
        let cmd = parse("transform disable transform-001");
        let Command::Transform { transform_cmd } = cmd else {
            panic!("expected Transform, got {cmd:?}");
        };
        match transform_cmd {
            super::TransformCommand::Disable { id } => assert_eq!(id, "transform-001"),
            other => panic!("expected Transform::Disable, got {other:?}"),
        }
    }

    #[test]
    fn push_enable_disable_parse() {
        let cmd = parse("push enable push-001");
        let Command::Push { push_cmd } = cmd else {
            panic!("expected Push, got {cmd:?}");
        };
        match push_cmd {
            super::PushCommand::Enable { id } => assert_eq!(id, "push-001"),
            other => panic!("expected Push::Enable, got {other:?}"),
        }
        let cmd = parse("push disable push-001");
        let Command::Push { push_cmd } = cmd else {
            panic!("expected Push, got {cmd:?}");
        };
        match push_cmd {
            super::PushCommand::Disable { id } => assert_eq!(id, "push-001"),
            other => panic!("expected Push::Disable, got {other:?}"),
        }
    }

    #[test]
    fn connector_enable_disable_parse() {
        let cmd = parse("connector enable conn-001");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Enable { id } => assert_eq!(id, "conn-001"),
            other => panic!("expected Connector::Enable, got {other:?}"),
        }
        let cmd = parse("connector disable conn-001");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Disable { id } => assert_eq!(id, "conn-001"),
            other => panic!("expected Connector::Disable, got {other:?}"),
        }
    }

    /// P1.1: connector update --tls=false and --disable=true must work
    /// (previously plain `bool` rejected value form, only accepted flag presence).
    #[test]
    fn connector_update_bool_flags_accept_false_value() {
        let cmd = parse("connector update conn-001 --tls=false");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Update { tls, id, .. } => {
                assert_eq!(id, "conn-001");
                assert_eq!(tls, Some(false));
            }
            other => panic!("expected Connector::Update, got {other:?}"),
        }
        let cmd = parse("connector update conn-001 --disable=true");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Update { disable, id, .. } => {
                assert_eq!(id, "conn-001");
                assert_eq!(disable, Some(true));
            }
            other => panic!("expected Connector::Update, got {other:?}"),
        }
    }

    /// Batch 1 C1: connector create --tls=false must work (was plain `bool`).
    /// Symmetric with the update path fix from P1.1.
    #[test]
    fn connector_create_tls_accepts_explicit_value() {
        // Explicit false
        let cmd = parse("connector create --name x --host h --tls=false");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Create { tls, .. } => {
                assert_eq!(tls, Some(false));
            }
            other => panic!("expected Connector::Create, got {other:?}"),
        }

        // Explicit true
        let cmd = parse("connector create --name x --host h --tls=true");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Create { tls, .. } => {
                assert_eq!(tls, Some(true));
            }
            other => panic!("expected Connector::Create, got {other:?}"),
        }

        // Omitted → None (handler defaults to false)
        let cmd = parse("connector create --name x --host h");
        let Command::Connector { connector_cmd } = cmd else {
            panic!("expected Connector, got {cmd:?}");
        };
        match connector_cmd {
            super::ConnectorCommand::Create { tls, .. } => {
                assert_eq!(tls, None);
            }
            other => panic!("expected Connector::Create, got {other:?}"),
        }
    }

    /// Batch 1 Concern 1: dashboard share --public=false and device history
    /// --compress=false must work (Option<bool> sweep).
    #[test]
    fn option_bool_sweep_accepts_false_value() {
        // dashboard share --public=false
        let cmd = parse("dashboard share dash-001 --public=false");
        let Command::Dashboard { dashboard_cmd } = cmd else {
            panic!("expected Dashboard, got {cmd:?}");
        };
        match dashboard_cmd {
            super::DashboardCommand::Share { public, id, .. } => {
                assert_eq!(id, "dash-001");
                assert_eq!(public, Some(false));
            }
            other => panic!("expected Dashboard::Share, got {other:?}"),
        }

        // device history --compress=false
        let cmd = parse("device history dev-001 --compress=false");
        let Command::Device { device_cmd } = cmd else {
            panic!("expected Device, got {cmd:?}");
        };
        match device_cmd {
            super::DeviceCommand::History { compress, id, .. } => {
                assert_eq!(id, "dev-001");
                assert_eq!(compress, Some(false));
            }
            other => panic!("expected Device::History, got {other:?}"),
        }

        // bare device history --compress defaults to Some(true)
        let cmd = parse("device history dev-001 --compress");
        let Command::Device { device_cmd } = cmd else {
            panic!("expected Device, got {cmd:?}");
        };
        match device_cmd {
            super::DeviceCommand::History { compress, id, .. } => {
                assert_eq!(id, "dev-001");
                assert_eq!(compress, Some(true));
            }
            other => panic!("expected Device::History, got {other:?}"),
        }

        // require_equals = true keeps positional <ID> after bare --compress intact
        let cmd = parse("device history --compress dev-001");
        let Command::Device { device_cmd } = cmd else {
            panic!("expected Device, got {cmd:?}");
        };
        match device_cmd {
            super::DeviceCommand::History { compress, id, .. } => {
                assert_eq!(id, "dev-001");
                assert_eq!(compress, Some(true));
            }
            other => panic!("expected Device::History, got {other:?}"),
        }

        let cmd = parse("device history --compress=false dev-001");
        let Command::Device { device_cmd } = cmd else {
            panic!("expected Device, got {cmd:?}");
        };
        match device_cmd {
            super::DeviceCommand::History { compress, id, .. } => {
                assert_eq!(id, "dev-001");
                assert_eq!(compress, Some(false));
            }
            other => panic!("expected Device::History, got {other:?}"),
        }

        // bare dashboard share --public <ID> works without swallowing positional ID
        let cmd = parse("dashboard share --public dash-001");
        let Command::Dashboard { dashboard_cmd } = cmd else {
            panic!("expected Dashboard, got {cmd:?}");
        };
        match dashboard_cmd {
            super::DashboardCommand::Share { public, id, .. } => {
                assert_eq!(id, "dash-001");
                assert_eq!(public, Some(true));
            }
            other => panic!("expected Dashboard::Share, got {other:?}"),
        }
    }

    #[test]
    fn device_history_metric_accepts_repeated_comma_and_alias() {
        let none = parse("device history pump-B");
        match none {
            Command::Device {
                device_cmd: super::DeviceCommand::History { metric, .. },
            } => assert!(metric.is_empty()),
            other => panic!("expected Device::History, got {other:?}"),
        }

        let single = parse("device history pump-B --metric temp_c");
        match single {
            Command::Device {
                device_cmd: super::DeviceCommand::History { metric, .. },
            } => assert_eq!(metric, vec!["temp_c"]),
            other => panic!("expected Device::History, got {other:?}"),
        }

        let repeated = parse("device history pump-B --metric vibration_mm_s --metric temp_c");
        match repeated {
            Command::Device {
                device_cmd: super::DeviceCommand::History { metric, .. },
            } => assert_eq!(metric, vec!["vibration_mm_s", "temp_c"]),
            other => panic!("expected Device::History, got {other:?}"),
        }

        let comma = parse("device history pump-B --metric vibration_mm_s,temp_c");
        match comma {
            Command::Device {
                device_cmd: super::DeviceCommand::History { metric, .. },
            } => assert_eq!(metric, vec!["vibration_mm_s", "temp_c"]),
            other => panic!("expected Device::History, got {other:?}"),
        }

        let alias = parse("device history pump-B --metrics vibration_mm_s,temp_c");
        match alias {
            Command::Device {
                device_cmd: super::DeviceCommand::History { metric, .. },
            } => assert_eq!(metric, vec!["vibration_mm_s", "temp_c"]),
            other => panic!("expected Device::History, got {other:?}"),
        }
    }

    #[test]
    fn dashboard_snapshot_parses_all_flags() {
        let parsed = Args::try_parse_from([
            "neomind",
            "dashboard",
            "snapshot",
            "dash-001",
            "--format",
            "json",
            "--width",
            "800",
            "--height",
            "480",
            "--fit",
            "fit",
            "--image-format",
            "jpg",
            "--quality",
            "80",
            "--max-kb",
            "700",
            "--theme",
            "dark",
            "--rotate",
            "90",
            "--share-url",
            "--out",
            "/tmp/d.jpg",
        ])
        .unwrap();
        assert_eq!(parsed.format.as_deref(), Some("json"));
        let Command::Dashboard { dashboard_cmd } = parsed.command else {
            panic!("expected Dashboard, got {:?}", parsed.command);
        };
        match dashboard_cmd {
            super::DashboardCommand::Snapshot {
                id,
                width,
                height,
                fit,
                image_format,
                quality,
                max_kb,
                theme,
                rotate,
                out,
                share_url,
            } => {
                assert_eq!(id, "dash-001");
                assert_eq!(width, Some(800));
                assert_eq!(height, Some(480));
                assert_eq!(fit.as_deref(), Some("fit"));
                assert_eq!(image_format.as_deref(), Some("jpg"));
                assert_eq!(quality, Some(80));
                assert_eq!(max_kb, Some(700));
                assert_eq!(theme.as_deref(), Some("dark"));
                assert_eq!(rotate, Some(90));
                assert_eq!(out.as_deref(), Some("/tmp/d.jpg"));
                assert!(share_url);
            }
            other => panic!("expected Dashboard::Snapshot, got {other:?}"),
        }
    }

    /// NM-252: `commands --search` and scoped `commands --search <id>`.
    #[test]
    fn extension_commands_search_parses() {
        let cmd = parse("extension commands --search weather");
        let Command::Extension { extension_cmd } = cmd else {
            panic!("expected Extension, got {cmd:?}");
        };
        match extension_cmd {
            super::ExtensionCommand::Commands { search, id, .. } => {
                assert_eq!(search.as_deref(), Some("weather"));
                assert!(id.is_none());
            }
            other => panic!("expected Commands, got {other:?}"),
        }

        let cmd = parse("extension commands --search forecast weather-forecast-v2");
        let Command::Extension { extension_cmd } = cmd else {
            panic!("expected Extension, got {cmd:?}");
        };
        match extension_cmd {
            super::ExtensionCommand::Commands { search, id, .. } => {
                assert_eq!(search.as_deref(), Some("forecast"));
                assert_eq!(id.as_deref(), Some("weather-forecast-v2"));
            }
            other => panic!("expected Commands, got {other:?}"),
        }

        let cmd = parse("extension commands weather-forecast-v2");
        let Command::Extension { extension_cmd } = cmd else {
            panic!("expected Extension, got {cmd:?}");
        };
        match extension_cmd {
            super::ExtensionCommand::Commands { search, id, .. } => {
                assert!(search.is_none());
                assert_eq!(id.as_deref(), Some("weather-forecast-v2"));
            }
            other => panic!("expected Commands, got {other:?}"),
        }
    }

    /// Batch 1 Concern 3: extension get is primary; info is visible alias.
    #[test]
    fn extension_get_is_primary_info_is_alias() {
        // Both `get` and `info` must parse to the same variant.
        let cmd_get = parse("extension get weather-forecast");
        let cmd_info = parse("extension info weather-forecast");
        match (cmd_get, cmd_info) {
            (
                Command::Extension {
                    extension_cmd:
                        super::ExtensionCommand::Get {
                            id_or_path: id1, ..
                        },
                },
                Command::Extension {
                    extension_cmd:
                        super::ExtensionCommand::Get {
                            id_or_path: id2, ..
                        },
                },
            ) => {
                assert_eq!(id1, "weather-forecast");
                assert_eq!(id2, "weather-forecast");
            }
            other => panic!("expected Extension::Get for both, got {other:?}"),
        }
    }

    /// Batch 1 Concern 8: message ack is a visible alias for read.
    #[test]
    fn message_ack_is_alias_for_read() {
        let cmd = parse("message ack msg-001");
        let Command::Message { message_cmd } = cmd else {
            panic!("expected Message, got {cmd:?}");
        };
        match message_cmd {
            super::MessageCommand::Read { id } => {
                assert_eq!(id, "msg-001");
            }
            other => panic!("expected Message::Read, got {other:?}"),
        }
    }
}

/// `agent invoke` input is optional: the agent already knows what it watches,
/// and the server-side invocation carries the agent's own prompt. The old
/// required positional made a no-input run a parse error — which the model
/// read as business failure (2026-11-17 eval forensics).
#[cfg(test)]
mod agent_invoke_input_tests {
    use super::{AgentCommand, Args, Command};
    use clap::Parser;

    fn parse(argv: &[&str]) -> Result<Option<String>, String> {
        Args::try_parse_from(["neomind"].into_iter().chain(argv.iter().copied()))
            .map(|a| match a.command {
                Command::Agent {
                    agent_cmd: AgentCommand::Invoke { input, .. },
                } => input,
                _ => None,
            })
            .map_err(|e| e.to_string())
    }

    #[test]
    fn invoke_without_input_parses() {
        assert_eq!(parse(&["agent", "invoke", "agent-001"]).unwrap(), None);
    }

    #[test]
    fn invoke_with_input_parses() {
        assert_eq!(
            parse(&["agent", "invoke", "agent-001", "check sensors"]).unwrap(),
            Some("check sensors".to_string())
        );
    }

    #[test]
    fn invoke_requires_id() {
        assert!(parse(&["agent", "invoke"]).is_err());
    }

    #[test]
    fn invoke_dry_run_flag_parses() {
        let args =
            Args::try_parse_from(["neomind", "agent", "invoke", "agent-001", "--dry-run"]).unwrap();
        match args.command {
            Command::Agent {
                agent_cmd: AgentCommand::Invoke { dry_run, input, .. },
            } => {
                assert!(dry_run);
                assert!(input.is_none());
            }
            other => panic!("expected Invoke, got {other:?}"),
        }
    }

    #[test]
    fn invoke_named_input_and_data_flags_parse() {
        let args = Args::try_parse_from([
            "neomind",
            "agent",
            "invoke",
            "agent-001",
            "--input",
            "focus on zone A",
            "--data",
            r#"{"zone":"A","limit":5}"#,
            "--dry-run",
        ])
        .unwrap();
        match args.command {
            Command::Agent {
                agent_cmd:
                    AgentCommand::Invoke {
                        id,
                        input,
                        input_flag,
                        data,
                        dry_run,
                    },
            } => {
                assert_eq!(id, "agent-001");
                assert!(input.is_none());
                assert_eq!(input_flag.as_deref(), Some("focus on zone A"));
                assert_eq!(data.as_deref(), Some(r#"{"zone":"A","limit":5}"#));
                assert!(dry_run);
            }
            other => panic!("expected Invoke, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod agent_plan_preview_tests {
    use super::{AgentCommand, Args, Command};
    use clap::Parser;

    #[test]
    fn plan_preview_requires_draft() {
        assert!(Args::try_parse_from(["neomind", "agent", "plan-preview"]).is_err());
    }

    #[test]
    fn plan_preview_parses_draft_json() {
        let draft = r#"{"name":"daily-brief","user_prompt":"x","trigger":{"kind":"manual"},"input":{"requirements":[]},"tool_policy":"disabled"}"#;
        let args =
            Args::try_parse_from(["neomind", "agent", "plan-preview", "--draft", draft]).unwrap();
        match args.command {
            Command::Agent {
                agent_cmd: AgentCommand::PlanPreview { draft: d },
            } => assert!(d.contains("daily-brief")),
            other => panic!("expected PlanPreview, got {other:?}"),
        }
    }

    #[test]
    fn agent_test_parses_id() {
        let args = Args::try_parse_from(["neomind", "agent", "test", "agent-001"]).unwrap();
        match args.command {
            Command::Agent {
                agent_cmd: AgentCommand::Test { id },
            } => assert_eq!(id, "agent-001"),
            other => panic!("expected Test, got {other:?}"),
        }
    }

    #[test]
    fn p1_aliases_and_flexible_transform_dashboard_flags_parse() {
        let sys_info = Args::try_parse_from(["neomind", "system-info"]).unwrap();
        assert!(matches!(sys_info.command, Command::SystemInfo));

        for sub in ["list", "get"] {
            let settings_list = Args::try_parse_from(["neomind", "settings", sub]).unwrap();
            assert!(matches!(
                settings_list.command,
                Command::Settings {
                    settings_cmd: super::SettingsCommand::List {}
                }
            ));
        }

        let tr_update = Args::try_parse_from([
            "neomind",
            "transform",
            "update",
            "--code",
            "return input",
            "--name",
            "c2f",
        ])
        .unwrap();
        match tr_update.command {
            Command::Transform {
                transform_cmd: super::TransformCommand::Update { id, name, code, .. },
            } => {
                assert!(id.is_none());
                assert_eq!(name.as_deref(), Some("c2f"));
                assert_eq!(code.as_deref(), Some("return input"));
            }
            other => panic!("expected Transform::Update, got {other:?}"),
        }

        let tr_test =
            Args::try_parse_from(["neomind", "transform", "test-code", "c2f", "--input", "25"])
                .unwrap();
        match tr_test.command {
            Command::Transform {
                transform_cmd: super::TransformCommand::TestCode { id, code, input },
            } => {
                assert_eq!(id.as_deref(), Some("c2f"));
                assert!(code.is_none());
                assert_eq!(input, "25");
            }
            other => panic!("expected Transform::TestCode, got {other:?}"),
        }

        let dash_add = Args::try_parse_from([
            "neomind",
            "dashboard",
            "add-components",
            "dash-1",
            "--params",
            "[{\"type\":\"text\"}]",
        ])
        .unwrap();
        match dash_add.command {
            Command::Dashboard {
                dashboard_cmd: super::DashboardCommand::AddComponents { id, components },
            } => {
                assert_eq!(id, "dash-1");
                assert_eq!(components, "[{\"type\":\"text\"}]");
            }
            other => panic!("expected Dashboard::AddComponents, got {other:?}"),
        }
    }

    #[test]
    fn batch2_cli_schema_friction_fixes_parse() {
        use super::{DashboardCommand, RuleCommand, TransformCommand};

        // transform create without --scope defaults to None at parse time (handler defaults to "global")
        let tr_create = Args::try_parse_from([
            "neomind",
            "transform",
            "create",
            "--name",
            "c2f",
            "--code",
            "return input * 1.8 + 32",
        ])
        .expect("transform create without --scope must parse cleanly");
        match tr_create.command {
            Command::Transform {
                transform_cmd: TransformCommand::Create { scope, .. },
            } => assert_eq!(scope.as_deref(), None),
            other => panic!("expected Transform::Create, got {other:?}"),
        }

        // transform create --body accepts structured JSON
        let tr_create_body = Args::try_parse_from([
            "neomind",
            "transform",
            "create",
            "--body",
            r#"{"name":"c2f","scope":"device:9999","code":"return input * 1.8 + 32","output_prefix":"temp_f"}"#,
        ])
        .expect("transform create --body must parse");
        match tr_create_body.command {
            Command::Transform {
                transform_cmd: TransformCommand::Create { body, .. },
            } => assert!(body.is_some()),
            other => panic!("expected Transform::Create with body, got {other:?}"),
        }

        // transform update --id flag form
        let tr_upd_id = Args::try_parse_from([
            "neomind",
            "transform",
            "update",
            "--id",
            "62f099b5-810d-46f5-89bd-1f1a7e087944",
            "--code",
            "return input + 1",
        ])
        .expect("transform update --id must parse");
        match tr_upd_id.command {
            Command::Transform {
                transform_cmd:
                    TransformCommand::Update {
                        id, id_flag, code, ..
                    },
            } => {
                assert!(id.is_none());
                assert_eq!(
                    id_flag.as_deref(),
                    Some("62f099b5-810d-46f5-89bd-1f1a7e087944")
                );
                assert_eq!(code.as_deref(), Some("return input + 1"));
            }
            other => panic!("expected Transform::Update, got {other:?}"),
        }

        // transform update --name + --id both allowed
        assert!(
            Args::try_parse_from([
                "neomind",
                "transform",
                "update",
                "--name",
                "c2f",
                "--id",
                "62f099b5-810d-46f5-89bd-1f1a7e087944",
                "--code",
                "return input + 1",
            ])
            .is_ok()
        );

        // transform update positional + --id rejected
        assert!(
            Args::try_parse_from([
                "neomind",
                "transform",
                "update",
                "pos-id",
                "--id",
                "flag-id",
                "--code",
                "return input + 1",
            ])
            .is_err()
        );

        // rule update --name without positional ID
        let rule_name = Args::try_parse_from([
            "neomind",
            "rule",
            "update",
            "--name",
            "prod-cooler-a02-hi",
            "--threshold",
            "5.0",
        ])
        .expect("rule update --name without ID must parse");
        match rule_name.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Update {
                        id,
                        id_flag,
                        name,
                        threshold,
                        ..
                    },
            } => {
                assert!(id.is_none());
                assert!(id_flag.is_none());
                assert_eq!(name.as_deref(), Some("prod-cooler-a02-hi"));
                assert_eq!(threshold, Some(5.0));
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }

        // rule update --disable / --enable and conflict checks
        let rule_dis = Args::try_parse_from(["neomind", "rule", "update", "rule-001", "--disable"])
            .expect("rule update --disable must parse");
        match rule_dis.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Update {
                        disable, enable, ..
                    },
            } => {
                assert!(disable);
                assert!(enable.is_none());
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }
        let rule_en = Args::try_parse_from(["neomind", "rule", "update", "rule-001", "--enable"])
            .expect("rule update --enable must parse");
        match rule_en.command {
            Command::Rule {
                rule_cmd:
                    RuleCommand::Update {
                        enable, disable, ..
                    },
            } => {
                assert_eq!(enable, Some(true));
                assert!(!disable);
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }
        assert!(
            Args::try_parse_from([
                "neomind",
                "rule",
                "update",
                "rule-001",
                "--enable",
                "--disable",
            ])
            .is_err()
        );
        assert!(
            Args::try_parse_from([
                "neomind",
                "rule",
                "update",
                "rule-001",
                "--disable",
                "--enabled",
                "true",
            ])
            .is_err()
        );

        // dashboard update-component --param, positional COMPONENT_ID, --title
        let dash_param = Args::try_parse_from([
            "neomind",
            "dashboard",
            "update-component",
            "d1",
            "value-card-1",
            "--param",
            "title=Updated Metric 01",
        ])
        .expect("dashboard update-component positional + --param must parse");
        match dash_param.command {
            Command::Dashboard {
                dashboard_cmd:
                    DashboardCommand::UpdateComponent {
                        id,
                        component_id_pos,
                        component_id,
                        set,
                        title,
                    },
            } => {
                assert_eq!(id, "d1");
                assert_eq!(component_id_pos.as_deref(), Some("value-card-1"));
                assert!(component_id.is_none());
                assert_eq!(set.as_deref(), Some("title=Updated Metric 01"));
                assert!(title.is_none());
            }
            other => panic!("expected Dashboard::UpdateComponent, got {other:?}"),
        }

        let dash_title = Args::try_parse_from([
            "neomind",
            "dashboard",
            "update-component",
            "d1",
            "--component-id",
            "c1",
            "--title",
            "Battery Level",
        ])
        .expect("dashboard update-component --title without --set must parse");
        match dash_title.command {
            Command::Dashboard {
                dashboard_cmd:
                    DashboardCommand::UpdateComponent {
                        component_id,
                        set,
                        title,
                        ..
                    },
            } => {
                assert_eq!(component_id.as_deref(), Some("c1"));
                assert!(set.is_none());
                assert_eq!(title.as_deref(), Some("Battery Level"));
            }
            other => panic!("expected Dashboard::UpdateComponent, got {other:?}"),
        }
    }

    #[test]
    fn batch4_cli_ergonomics_fixes_parse() {
        use super::{ConfigCommand, DeviceCommand, ExtensionCommand, RuleCommand};

        let lat_multi = Args::try_parse_from([
            "neomind",
            "device",
            "latest",
            "p1",
            "p2",
            "--metrics",
            "vibration_mm_s",
        ])
        .expect("device latest multi-id + --metrics must parse");
        match lat_multi.command {
            Command::Device {
                device_cmd: DeviceCommand::Latest { ids, metrics },
            } => {
                assert_eq!(ids, vec!["p1", "p2"]);
                assert_eq!(metrics, vec!["vibration_mm_s"]);
            }
            other => panic!("expected Device::Latest, got {other:?}"),
        }

        let lat_bare = Args::try_parse_from(["neomind", "device", "latest"])
            .expect("bare device latest must parse");
        match lat_bare.command {
            Command::Device {
                device_cmd: DeviceCommand::Latest { ids, metrics },
            } => {
                assert!(ids.is_empty());
                assert!(metrics.is_empty());
            }
            other => panic!("expected Device::Latest, got {other:?}"),
        }

        let hist = Args::try_parse_from([
            "neomind",
            "device",
            "history",
            "d1",
            "--start",
            "2026-12-14T00:00:00Z",
            "--end",
            "2026-12-15T00:00:00Z",
        ])
        .expect("device history --start/--end must parse");
        match hist.command {
            Command::Device {
                device_cmd: DeviceCommand::History { start, end, .. },
            } => {
                assert_eq!(start.as_deref(), Some("2026-12-14T00:00:00Z"));
                assert_eq!(end.as_deref(), Some("2026-12-15T00:00:00Z"));
            }
            other => panic!("expected Device::History, got {other:?}"),
        }

        let logs_lim = Args::try_parse_from(["neomind", "logs", "--limit", "30"])
            .expect("logs --limit 30 must parse");
        match logs_lim.command {
            Command::Logs { count, tail, .. } => {
                assert!(count.is_none());
                assert_eq!(tail, 30);
            }
            other => panic!("expected Logs, got {other:?}"),
        }

        let logs_pos = Args::try_parse_from(["neomind", "logs", "30"]).expect("logs 30 must parse");
        match logs_pos.command {
            Command::Logs { count, .. } => assert_eq!(count, Some(30)),
            other => panic!("expected Logs, got {other:?}"),
        }

        let mkt = Args::try_parse_from(["neomind", "extension", "market-list", "--search", "OCR"])
            .expect("extension market-list --search must parse");
        match mkt.command {
            Command::Extension {
                extension_cmd: ExtensionCommand::MarketList { filter, search, .. },
            } => {
                assert!(filter.is_none());
                assert_eq!(search.as_deref(), Some("OCR"));
            }
            other => panic!("expected Extension::MarketList, got {other:?}"),
        }

        let exp = Args::try_parse_from(["neomind", "config", "export", "--output", "/tmp/b.json"])
            .expect("config export --output must parse");
        match exp.command {
            Command::Config {
                config_cmd: ConfigCommand::Export { output },
            } => assert_eq!(output.as_deref(), Some("/tmp/b.json")),
            other => panic!("expected Config::Export, got {other:?}"),
        }

        let rt = Args::try_parse_from(["neomind", "rule", "test", "r1"])
            .expect("bare rule test r1 must parse");
        match rt.command {
            Command::Rule {
                rule_cmd: RuleCommand::Test { id, input },
            } => {
                assert_eq!(id, "r1");
                assert!(input.is_none());
            }
            other => panic!("expected Rule::Test, got {other:?}"),
        }
    }

    #[test]
    fn round1_cli_ergonomics_flags_parse() {
        use super::{AgentCommand, DeviceCommand, RuleCommand};
        let ru_false_eq =
            Args::try_parse_from(["neomind", "rule", "update", "rule-1", "--enable=false"])
                .expect("rule update --enable=false must parse");
        match ru_false_eq.command {
            Command::Rule {
                rule_cmd: RuleCommand::Update { id, enable, .. },
            } => {
                assert_eq!(id.as_deref(), Some("rule-1"));
                assert_eq!(enable, Some(false));
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }

        let norm = crate::dispatch::normalize_argv(&[
            "neomind".into(),
            "rule".into(),
            "update".into(),
            "rule-1".into(),
            "--enable".into(),
            "false".into(),
        ]);
        let ru_false =
            Args::try_parse_from(&norm).expect("normalized rule update --enable false must parse");
        match ru_false.command {
            Command::Rule {
                rule_cmd: RuleCommand::Update { id, enable, .. },
            } => {
                assert_eq!(id.as_deref(), Some("rule-1"));
                assert_eq!(enable, Some(false));
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }

        let ru_bare = Args::try_parse_from(["neomind", "rule", "update", "rule-1", "--enable"])
            .expect("rule update --enable must parse");
        match ru_bare.command {
            Command::Rule {
                rule_cmd: RuleCommand::Update { id, enable, .. },
            } => {
                assert_eq!(id.as_deref(), Some("rule-1"));
                assert_eq!(enable, Some(true));
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }

        let ru_before = Args::try_parse_from(["neomind", "rule", "update", "--enable", "rule-1"])
            .expect("rule update --enable rule-1 must parse");
        match ru_before.command {
            Command::Rule {
                rule_cmd: RuleCommand::Update { id, enable, .. },
            } => {
                assert_eq!(id.as_deref(), Some("rule-1"));
                assert_eq!(enable, Some(true));
            }
            other => panic!("expected Rule::Update, got {other:?}"),
        }

        let rt_data = Args::try_parse_from([
            "neomind",
            "rule",
            "test",
            "rule-1",
            "--data",
            r#"{"temp_cal":6.2}"#,
        ])
        .expect("rule test --data must parse");
        match rt_data.command {
            Command::Rule {
                rule_cmd: RuleCommand::Test { id, input },
            } => {
                assert_eq!(id, "rule-1");
                assert_eq!(input.as_deref(), Some(r#"{"temp_cal":6.2}"#));
            }
            other => panic!("expected Rule::Test, got {other:?}"),
        }

        let dh = Args::try_parse_from([
            "neomind",
            "device",
            "history",
            "coldroom-01",
            "--range",
            "24h",
            "--metric",
            "temp_cal",
        ])
        .expect("device history --range must parse");
        match dh.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::History {
                        id,
                        time_range,
                        metric,
                        ..
                    },
            } => {
                assert_eq!(id, "coldroom-01");
                assert_eq!(time_range.as_deref(), Some("24h"));
                assert_eq!(metric, vec!["temp_cal"]);
            }
            other => panic!("expected Device::History, got {other:?}"),
        }

        let dg_bare = Args::try_parse_from(["neomind", "device", "get", "chiller-02", "--metrics"])
            .expect("device get --metrics bare must parse");
        match dg_bare.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::Get {
                        id,
                        metric,
                        metrics,
                        ..
                    },
            } => {
                assert_eq!(id, "chiller-02");
                assert!(metric.is_empty());
                assert_eq!(metrics.as_deref(), Some(""));
            }
            other => panic!("expected Device::Get, got {other:?}"),
        }

        let dg_vals = Args::try_parse_from([
            "neomind",
            "device",
            "get",
            "chiller-02",
            "--metrics",
            "coolant_temp_c,pressure_bar",
        ])
        .expect("device get --metrics vals must parse");
        match dg_vals.command {
            Command::Device {
                device_cmd: DeviceCommand::Get { id, metrics, .. },
            } => {
                assert_eq!(id, "chiller-02");
                assert_eq!(metrics.as_deref(), Some("coolant_temp_c,pressure_bar"));
            }
            other => panic!("expected Device::Get, got {other:?}"),
        }

        let dg_singular = Args::try_parse_from([
            "neomind",
            "device",
            "get",
            "chiller-02",
            "--metric",
            "coolant_temp_c",
        ])
        .expect("device get --metric must parse");
        match dg_singular.command {
            Command::Device {
                device_cmd:
                    DeviceCommand::Get {
                        id,
                        metric,
                        metrics,
                        ..
                    },
            } => {
                assert_eq!(id, "chiller-02");
                assert_eq!(metric, vec!["coolant_temp_c"]);
                assert!(metrics.is_none());
            }
            other => panic!("expected Device::Get, got {other:?}"),
        }

        let ac = Args::try_parse_from([
            "neomind",
            "agent",
            "create",
            "--name",
            "m",
            "--prompt",
            "p",
            "--metrics",
            r#"[{"device_id":"coldroom-01","metric_name":"temp_cal"}]"#,
            "--metrics",
            "coldroom-02:temp_cal",
        ])
        .expect("agent create repeatable --metrics must parse");
        match ac.command {
            Command::Agent {
                agent_cmd: AgentCommand::Create { metrics, .. },
            } => assert_eq!(metrics.len(), 2),
            other => panic!("expected Agent::Create, got {other:?}"),
        }
    }
}
