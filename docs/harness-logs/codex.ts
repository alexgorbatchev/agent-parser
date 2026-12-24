/**
 * @fileoverview OpenAI Codex CLI Harness Log Specifications & TypeScript Definitions.
 *
 * This file provides the canonical data structure descriptions and comprehensive TypeScript
 * type definitions for parsing, navigating, and validating session transcript logs generated
 * by the OpenAI Codex CLI.
 *
 * Grounded in:
 * - agenthud (Codex Session Schema Spec): https://github.com/neochoon/agenthud/blob/main/docs/schemas/codex-session.md#L1-L220
 * - agenthud (Codex Provider Implementation): https://github.com/neochoon/agenthud/blob/main/src/data/providers/codex.ts#L1-L280
 * - codex-transcripts (Python Transcript Parser): https://github.com/prateek/codex-transcripts/blob/main/codex_transcripts.py#L1-L260
 * - claude-code-session-viewer (Codex Parser): https://github.com/eric050828/claude-code-session-viewer/blob/main/lib/codex-parser.ts#L1-L180
 * - claude-code-session-viewer (Codex Paths): https://github.com/eric050828/claude-code-session-viewer/blob/main/lib/codex-paths.ts#L1-L90
 * - cc-session-core (Codex Parser): https://github.com/Magic-Man-us/cc-session-core/blob/main/src/cc_session_core/codex/
 * - sessions (Codex Provider): https://github.com/nicknisi/sessions/blob/main/src/codex.ts#L1-L160
 */

// ============================================================================
// 1. On-Disk Layout & Path Constants
// ============================================================================

/** Default relative directory under user home where Codex stores session rollouts. */
export const DEFAULT_CODEX_SESSION_ROOT = ".codex/sessions";

/**
 * Standard filesystem locations used by Codex CLI on macOS, Linux, and Windows:
 *
 * 1. Rollout Files (Date-Partitioned JSONL):
 *    `~/.codex/sessions/YYYY/MM/DD/rollout-<ISO8601>-<uuid>.jsonl`
 *    Codex zstd-compresses older rollouts in place as `rollout-<ISO8601>-<uuid>.jsonl.zst`, and moves
 *    archived sessions to `~/.codex/archived_sessions/rollout-<ISO8601>-<uuid>.jsonl[.zst]` (flat, not
 *    date-partitioned). `$CODEX_HOME` relocates `~/.codex`.
 *    Where `<ISO8601>` replaces colons (`:`) with hyphens (`-`), e.g. `2026-06-12T16-08-36`
 *    and `<uuid>` is a time-ordered UUIDv7 identifying the session.
 *    @see https://github.com/neochoon/agenthud/blob/main/docs/schemas/codex-session.md#L8-L25
 *
 * 2. SQLite Auxiliary Stores (App state / caches, not the primary conversation transcript):
 *    - `~/.codex/state_5.sqlite`: Session metadata and recent history index.
 *    - `~/.codex/memories_1.sqlite`: Long-term memory index.
 *    - `~/.codex/goals_1.sqlite`: Active goal and task tracker state.
 *
 * 3. Subagent Rollout Files:
 *    Subagents are stored as full, independent rollout files in the same `YYYY/MM/DD/` tree.
 *    Linked to the parent via `session_meta.parent_thread_id` and `thread_spawn`.
 *    @see https://github.com/neochoon/agenthud/blob/main/docs/schemas/codex-session.md#L125-L160
 */
export interface ICodexPaths {
  /** Directory path to the sessions root (default: `~/.codex/sessions`). */
  readonly sessionsDir: string;
  /** Optional override path from `CODEX_SESSIONS_DIR` or `CODEX_HOME`. */
  readonly homeDir?: string;
}

/**
 * Parsed components from a Codex rollout filename.
 */
export interface ICodexRolloutFilenameInfo {
  /** The full file path. */
  readonly filePath: string;
  /** Year string (e.g. "2026"). */
  readonly year: string;
  /** Month string (e.g. "06"). */
  readonly month: string;
  /** Day string (e.g. "12"). */
  readonly day: string;
  /** ISO8601 start timestamp string from filename. */
  readonly timestampString: string;
  /** Session UUID extracted from filename. */
  readonly sessionId: string;
}

/**
 * Parses a Codex rollout file path into its constituent parts.
 *
 * @param filePath - The full path to the rollout JSONL file.
 * @returns The parsed filename components or null if not matching the rollout pattern.
 */
export function parseCodexRolloutPath(filePath: string): ICodexRolloutFilenameInfo | null {
  const normalized = filePath.replace(/\\/g, "/");
  const match = normalized.match(
    /\/(?:sessions|archived_sessions)\/(\d{4})\/(\d{2})\/(\d{2})\/rollout-([^/]+)-([0-9a-fA-F-]+)\.jsonl(?:\.zst)?$/,
  );
  if (!match || !match[1] || !match[2] || !match[3] || !match[4] || !match[5]) {
    // Fallback for flat or non-standard paths
    const filenameMatch = normalized.match(/rollout-([^/]+)-([0-9a-fA-F-]+)\.jsonl(?:\.zst)?$/);
    if (filenameMatch && filenameMatch[1] && filenameMatch[2]) {
      return {
        filePath,
        year: "",
        month: "",
        day: "",
        timestampString: filenameMatch[1],
        sessionId: filenameMatch[2],
      };
    }
    return null;
  }
  return {
    filePath,
    year: match[1],
    month: match[2],
    day: match[3],
    timestampString: match[4],
    sessionId: match[5],
  };
}

// ============================================================================
// 2. Subagent Thread Spawning Models
// ============================================================================

/**
 * Metadata describing how a subagent was spawned by its parent session.
 */
export interface ICodexThreadSpawn {
  /** UUID of the parent thread / session. */
  readonly parent_thread_id: string;
  /** Nesting depth (1 for a direct child). */
  readonly depth: number;
  /** Optional agent path or profile definition. */
  readonly agent_path?: string | null;
  /** User-friendly nickname assigned to the subagent (e.g. "Hubble"). */
  readonly agent_nickname?: string | null;
  /** Specialized role assigned to the subagent (e.g. "explorer", "reviewer"). */
  readonly agent_role?: string | null;
  /** Older name for `agent_role`. */
  readonly agent_type?: string | null;
}

/**
 * `SessionSource`: a lowercase string for unit variants, or an object keyed by the variant.
 * Unrecognized values deserialize as `"unknown"`.
 */
export type CodexSessionSource =
  | "cli"
  | "vscode"
  | "exec"
  | "mcp"
  | "unknown"
  | { readonly custom: string }
  | { readonly internal: "memory_consolidation" | "guardian" }
  | { readonly subagent: CodexSubAgentSource };

/**
 * `SubAgentSource`. A string names the subagent's kind; `thread_spawn` describes a spawned
 * agent, whose `agent_role` older rollouts write as `agent_type`.
 */
export type CodexSubAgentSource =
  | "review"
  | "compact"
  | "memory_consolidation"
  | { readonly thread_spawn: ICodexThreadSpawn }
  | { readonly other: string };

// ============================================================================
// 3. Git Metadata
// ============================================================================

/**
 * Git repository state captured when the session was created.
 */
export interface ICodexGitMeta {
  /** Current Git commit hash. */
  readonly commit_hash: string;
  /** Active Git branch name. */
  readonly branch: string;
  /** Remote origin repository URL. */
  readonly repository_url: string;
}

// ============================================================================
// 4. Token Usage & Cost Metrics
// ============================================================================

/**
 * Detailed token metrics for an individual turn or cumulative session.
 */
export interface ICodexTokenBreakdown {
  /** All input tokens, including the cached and cache-write parts below. */
  readonly input_tokens: number;
  /** Input tokens read from the prompt cache (part of `input_tokens`). */
  readonly cached_input_tokens: number;
  /** Input tokens written to the prompt cache (part of `input_tokens`); absent in older rollouts. */
  readonly cache_write_input_tokens?: number;
  /** Generated output tokens, including reasoning tokens. */
  readonly output_tokens: number;
  /** Reasoning tokens (part of `output_tokens`). */
  readonly reasoning_output_tokens: number;
  /** Total tokens as reported by Codex. */
  readonly total_tokens: number;
}

/**
 * Native RateLimitSnapshot reported in token count events.
 * Source: https://github.com/openai/codex/blob/main/codex-rs/protocol/src/protocol.rs
 */
export interface ICodexRateLimits {
  readonly limit_id?: string | null;
  readonly limit_name?: string | null;
  readonly normal_model_slug?: string | null;
  readonly primary?: ICodexRateLimitWindow | null;
  readonly secondary?: ICodexRateLimitWindow | null;
  readonly credits?: ICodexCreditsSnapshot | null;
  readonly individual_limit?: ICodexSpendControlLimitSnapshot | null;
  readonly spend_control_reached?: boolean | null;
  readonly plan_type?: string | null;
  readonly rate_limit_reached_type?: CodexRateLimitReachedType | null;
}

export interface ICodexRateLimitWindow {
  /** Percentage consumed; values at or above 100 indicate exhaustion. */
  readonly used_percent: number;
  readonly window_minutes?: number | null;
  /** Unix seconds, converted to milliseconds in normalized reset metadata. */
  readonly resets_at?: number | null;
}

export interface ICodexCreditsSnapshot {
  readonly has_credits: boolean;
  readonly unlimited: boolean;
  readonly balance?: string | null;
}

export interface ICodexSpendControlLimitSnapshot {
  readonly limit: string;
  readonly used: string;
  readonly remaining_percent: number;
  readonly resets_at: number;
}

export type CodexRateLimitReachedType =
  | "rate_limit_reached"
  | "workspace_owner_credits_depleted"
  | "workspace_member_credits_depleted"
  | "workspace_owner_usage_limit_reached"
  | "workspace_member_usage_limit_reached";

/**
 * Token usage report emitted in `token_count` event messages. Codex sends one
 * after every model response and re-sends it unchanged when rate limits
 * refresh; it never marks the end of a turn.
 */
export interface ICodexTokenCountInfo {
  /** Cumulative token spend across the entire session. */
  readonly total_token_usage: ICodexTokenBreakdown;
  /**
   * Token spend of the most recent model response. When Codex fills usage up
   * to the context window or re-estimates the context, this holds only an
   * estimated `total_tokens` with no input or output tokens.
   */
  readonly last_token_usage: ICodexTokenBreakdown;
  /** Maximum context window size in tokens for the current model. */
  readonly model_context_window: number;
}

// ============================================================================
// 5. Tool Call & Function Execution Types
// ============================================================================

/**
 * Parameters for the primary `exec_command` shell execution tool.
 */
export interface ICodexExecCommandArgs {
  /** Shell command line to execute. */
  readonly cmd: string;
  /** Working directory relative to workspace or absolute. */
  readonly workdir?: string;
  /** Maximum execution yield time in milliseconds before backgrounding. */
  readonly yield_time_ms?: number;
  /** Maximum tokens of stdout/stderr to capture before truncation. */
  readonly max_output_tokens?: number;
}

/**
 * Parameters for writing characters to an interactive process stdin.
 */
export interface ICodexWriteStdinArgs {
  /** Characters or input string sent to stdin. */
  readonly chars: string;
  /** Process identifier or session reference. */
  readonly process_id?: string;
}

/**
 * Parameters for the `apply_patch` unified diff file editing tool.
 */
export interface ICodexApplyPatchArgs {
  /** Unified diff hunk or patch content. */
  readonly patch?: string;
  /** Raw patch input string. */
  readonly input?: string;
}

/**
 * Parameters for the `spawn_agent` subagent creation tool.
 */
export interface ICodexSpawnAgentArgs {
  /** Subagent type or role (e.g. "explorer", "reviewer", "writer"). */
  readonly agent_type: string;
  /** Initial task prompt for the subagent. */
  readonly message: string;
  /** Whether to fork the current session's memory/context. */
  readonly fork_context?: boolean;
}

/**
 * Structured output returned when a subagent is successfully spawned.
 */
export interface ICodexSpawnAgentResult {
  /** UUID of the newly created subagent rollout session. */
  readonly agent_id: string;
  /** Nickname assigned to the child agent. */
  readonly nickname: string;
}

/**
 * Parameters for waiting on subagents to finish.
 */
export interface ICodexWaitAgentArgs {
  /** Array of target agent UUIDs. */
  readonly targets: readonly string[];
  /** Timeout in milliseconds. */
  readonly timeout_ms?: number;
}

/**
 * Parameters for closing a completed subagent.
 */
export interface ICodexCloseAgentArgs {
  /** Target agent UUID to terminate. */
  readonly target: string;
}

// ============================================================================
// 6. Record Types (Discriminated by `type`)
// ============================================================================

/**
 * First record in every Codex rollout file: session identity, CWD, provider, and git.
 */
export interface ICodexSessionMetaPayload {
  /** Thread ID (UUIDv7) matching the filename. */
  readonly id: string;
  /**
   * ID of the root thread of this session: equal to `id` for a root session, and the
   * root's ID for a subagent.
   */
  readonly session_id?: string;
  /** ISO 8601 creation timestamp. */
  readonly timestamp: string;
  /** Absolute working directory of the project. */
  readonly cwd: string;
  /** Originator binary/client (e.g. "codex-tui", "codex-cli"). */
  readonly originator: string;
  /** Semantic version of Codex CLI (e.g. "0.121.0"). */
  readonly cli_version: string;
  /** Source classification ("cli" or subagent spawn metadata). */
  readonly source: CodexSessionSource;
  /** Model provider name (e.g. "openai"). Not a model: SessionMeta names no model. */
  readonly model_provider?: string | null;
  /** Base system prompt instructions. */
  readonly base_instructions: {
    readonly text: string;
  };
  /** Git repository metadata at time of session creation. */
  readonly git?: ICodexGitMeta;
  /** UUID of parent thread if this session is a subagent. */
  readonly parent_thread_id?: string;
  /** Subagent nickname if applicable (e.g. "Hubble"). */
  readonly agent_nickname?: string;
  /** Subagent role if applicable (e.g. "explorer"). */
  readonly agent_role?: string;
  /** Older name for `agent_role`. */
  readonly agent_type?: string;
  /** Multi-agent protocol version. */
  readonly multi_agent_version?: string;
  /**
   * First record ordinal of a forked subagent's own history. Earlier records
   * replay the parent's history as inherited model context and are not part of
   * the subagent's turns or items.
   */
  readonly subagent_history_start_ordinal?: number;
  /** Source thread of an explicit fork. */
  readonly forked_from_id?: string;
  /** Ordinals below this exclusive end belong to the inherited prefix. */
  readonly forked_from_ordinal_exclusive?: number;
  /**
   * Prefix of another paginated rollout this one continues: this file's records start at
   * `end_ordinal_exclusive`, and the prefix lives in the rollout `thread_id` names.
   */
  readonly history_base?: {
    readonly thread_id: string;
    readonly end_ordinal_exclusive: number;
    readonly end_byte_offset: number;
  };
  /**
   * `ThreadHistoryMode`; absent means "legacy". Paginated rollouts persist
   * completed turn items (`item_completed`) instead of the legacy event
   * projections such as `user_message` and `agent_message`.
   */
  readonly history_mode?: "legacy" | "paginated";
}

export interface ICodexSessionMetaRecord {
  readonly type: "session_meta";
  readonly timestamp: string;
  /** Position of the record in a paginated-history rollout; absent in legacy rollouts. */
  readonly ordinal?: number;
  readonly payload: ICodexSessionMetaPayload;
}

/** Per-turn execution context (`TurnContextItem`): model, sandbox permissions, approval policy. */
export interface ICodexTurnContextPayload {
  readonly turn_id?: string;
  readonly root_turn_id?: string;
  readonly cwd: string;
  readonly current_date?: string;
  readonly timezone?: string;
  /** Active model for this turn (e.g. "gpt-5.4"). */
  readonly model: string;
  /** A policy name, or per-category permissions. */
  readonly approval_policy: string | { readonly granular: Readonly<Record<string, boolean>> };
  readonly approvals_reviewer?: string;
  /** Absent in older histories, which record only `sandbox_policy`. */
  readonly permission_profile?: Readonly<Record<string, unknown>>;
  readonly sandbox_policy?: Readonly<Record<string, unknown>>;
  readonly collaboration_mode?: {
    readonly mode: string;
    readonly settings?: Readonly<Record<string, unknown>>;
  };
  readonly effort?: string | null;
  readonly summary?: string;
  readonly realtime_active?: boolean;
  readonly multi_agent_version?: string;
  readonly workspace_roots?: readonly string[];
  readonly disabled_plugin_ids?: readonly string[];
  readonly comp_hash?: string;
  readonly [setting: string]: unknown;
}

export interface ICodexTurnContextRecord {
  readonly type: "turn_context";
  readonly timestamp: string;
  /** Position of the record in a paginated-history rollout; absent in legacy rollouts. */
  readonly ordinal?: number;
  readonly payload: ICodexTurnContextPayload;
}

// ----------------------------------------------------------------------------
// Event Message Payloads (`type: "event_msg"`)
// ----------------------------------------------------------------------------

export interface ICodexUserMessagePayload {
  readonly type: "user_message";
  /** The user prompt string. */
  readonly message: string;
  readonly images?: readonly unknown[];
  readonly local_images?: readonly unknown[];
  readonly text_elements?: readonly unknown[];
}

export interface ICodexAgentMessagePayload {
  readonly type: "agent_message";
  /** Natural language response generated by the agent. */
  readonly message: string;
}

/**
 * Legacy-history copy of a reasoning summary (`EventMsg::AgentReasoning`); the
 * `response_item` reasoning is the source parsers report.
 */
export interface ICodexReasoningPayload {
  readonly type: "agent_reasoning";
  readonly text: string;
}

export interface ICodexTokenCountPayload {
  readonly type: "token_count";
  readonly info: ICodexTokenCountInfo | null;
  readonly rate_limits?: ICodexRateLimits | null;
}

export interface ICodexTaskStartedPayload {
  readonly type: "task_started";
  readonly turn_id: string;
  /** Unix seconds in native rollouts; RFC3339 strings also occur. */
  readonly started_at?: number | string | null;
  readonly model_context_window?: number;
  readonly collaboration_mode_kind?: string;
}

export interface ICodexTaskCompletePayload {
  readonly type: "task_complete";
  readonly turn_id: string;
  readonly last_agent_message?: string | null;
  /** Present when the turn completed unsuccessfully. */
  readonly error?: ICodexTurnError;
  /** Unix seconds in native rollouts; RFC3339 strings also occur. */
  readonly started_at?: number | string | null;
  readonly completed_at?: number | string | null;
  readonly duration_ms: number;
}

/**
 * Codex's `CodexErrorInfo` (`codex-rs/protocol/src/protocol.rs`), serialized
 * as a snake_case string for unit variants and as an object keyed by the
 * variant for variants with fields. PascalCase and `{type, http_status_code}`
 * forms are also accepted by the parser. Only `rate_limit_exceeded`, or an
 * HTTP status of 429, is a rate limit.
 */
export type CodexErrorKind =
  | "context_window_exceeded"
  | "session_budget_exceeded"
  | "usage_limit_exceeded"
  | "rate_limit_exceeded"
  | "flex_unavailable"
  | "server_overloaded"
  | "model_not_found"
  | "policy_capacity_unavailable"
  | "cyber_policy"
  | "bio_policy"
  | "misalignment_policy_violation"
  | "too_many_denials"
  | "internal_server_error"
  | "unauthorized"
  | "bad_request"
  | "invalid_prompt"
  | "sandbox_error"
  | "thread_rollback_failed"
  | "other";

/** Variants that carry the HTTP status of the failed response. */
export type CodexHttpErrorKind =
  | "http_connection_failed"
  | "response_stream_connection_failed"
  | "response_stream_disconnected"
  | "response_too_many_failed_attempts";

export type CodexErrorInfo =
  | CodexErrorKind
  | "RateLimitExceeded"
  | "UsageLimitExceeded"
  | "ServerOverloaded"
  | {
      readonly [K in CodexHttpErrorKind]?: {
        readonly http_status_code?: number | null;
      };
    }
  | {
      readonly active_turn_not_steerable: {
        readonly turn_kind: string;
      };
    }
  | {
      readonly type: string;
      readonly http_status_code?: number;
    };

/** Codex's `ErrorEvent` as stored on a failed turn. */
export interface ICodexTurnError {
  readonly message: string;
  readonly codex_error_info?: CodexErrorInfo | null;
}

export interface ICodexErrorPayload {
  readonly type: "error";
  readonly message: string;
  readonly codex_error_info?: CodexErrorInfo | null;
}

/** Agent message completion observed in Codex 0.162.0, including async questions. */
export interface ICodexItemCompletedPayload {
  readonly type: "item_completed";
  readonly thread_id?: string;
  readonly turn_id?: string;
  readonly started_at_ms?: number;
  readonly completed_at_ms?: number;
  readonly item:
    | ICodexCompletedAgentMessage
    | ICodexCompletedCommandExecution
    | ICodexCompletedUserMessage
    | ICodexCompletedFileChange
    | ICodexCompletedMcpToolCall
    | ICodexCompletedWebSearch
    | ICodexCompletedExtension
    | ICodexCompletedImageView
    | ICodexCompletedDynamicToolCall
    | ICodexCompletedCollabAgentToolCall
    | Readonly<Record<string, unknown>>;
}

/**
 * Completed tool items. A tool call made from a code-mode script is recorded only as one of
 * these (ids like `exec-<uuid>`); a tool call recorded as a response item repeats as an item
 * whose `id` is its `call_id`. Paths and `cwd` are file URLs.
 */
export type CodexItemStatus = "in_progress" | "completed" | "failed" | "declined";

export interface ICodexCompletedMcpToolCall {
  readonly type: "McpToolCall";
  readonly id: string;
  readonly server: string;
  readonly tool: string;
  readonly arguments?: Readonly<Record<string, unknown>>;
  readonly status: CodexItemStatus;
  /** MCP `CallToolResult`; `isError` marks a failed call. */
  readonly result?: { readonly content?: readonly unknown[]; readonly isError?: boolean } | null;
  readonly error?: unknown;
  readonly duration?: unknown;
}

export interface ICodexCompletedWebSearch {
  readonly type: "WebSearch";
  readonly id: string;
  readonly query: string;
  readonly action?: Readonly<Record<string, unknown>>;
}

/**
 * Extension tool named by `kind`, such as `web.search`, `clock.sleep` or
 * `image_gen.generation`. Fields other than the outcome (`status`, `result`, `results`,
 * `failure`) describe the call; an image generation `result` is the image as base64.
 */
export interface ICodexCompletedExtension {
  readonly type: "Extension";
  readonly id: string;
  readonly kind: string;
  readonly status?: CodexItemStatus | null;
  readonly query?: string;
  readonly action?: Readonly<Record<string, unknown>>;
  readonly results?: readonly unknown[];
  readonly result?: unknown;
  readonly failure?: unknown;
  readonly [field: string]: unknown;
}

export interface ICodexCompletedImageView {
  readonly type: "ImageView";
  readonly id: string;
  readonly path: string;
}

/**
 * Collaboration tool call (`CollabAgentToolCallItem`). Its `id` is the collaboration tool
 * call's `call_id`; parsers read only its `status` as that call's outcome
 * (`interrupted` leaves it unknown).
 */
export interface ICodexCompletedCollabAgentToolCall {
  readonly type: "CollabAgentToolCall";
  readonly id: string;
  readonly tool:
    | "spawn_agent"
    | "send_input"
    | "resume_agent"
    | "wait"
    | "close_agent"
    | "send_message"
    | "followup_task"
    | "interrupt_agent"
    | (string & {});
  readonly status: "in_progress" | "completed" | "failed" | "interrupted";
  readonly sender_thread_id: string;
  readonly receiver_thread_ids: readonly string[];
  readonly receiver_agents: readonly unknown[];
  readonly prompt?: string | null;
  readonly model?: string | null;
  readonly reasoning_effort?: string | null;
  readonly agents_states: Readonly<Record<string, unknown>>;
}

export interface ICodexCompletedDynamicToolCall {
  readonly type: "DynamicToolCall";
  readonly id: string;
  readonly tool: string;
  readonly arguments?: Readonly<Record<string, unknown>>;
  readonly status?: CodexItemStatus;
  readonly content_items?: readonly unknown[];
  readonly success?: boolean | null;
  readonly duration?: unknown;
}

/**
 * Executed shell command observed in Codex 0.166.0, whether the model ran it directly or
 * from code mode. Codex has no skill tool: the model loads a skill by reading its SKILL.md,
 * so parsers derive model-loaded skills from successful read commands here.
 */
export interface ICodexCompletedCommandExecution {
  readonly type: "CommandExecution";
  readonly id?: string;
  /** Full argv, typically ["/bin/zsh", "-lc", "<script>"]. */
  readonly command: readonly string[];
  readonly cwd?: string;
  readonly exit_code?: number | null;
  readonly status?: string;
  readonly aggregated_output?: string;
  readonly duration?: unknown;
  readonly process_id?: string | null;
  /** "agent", "user_shell" (a `!` command the user ran; not a model load), "unified_exec_startup", or "unified_exec_interaction". */
  readonly source?: string;
  readonly parsed_cmd?: readonly ICodexParsedCommand[];
}

export interface ICodexParsedCommand {
  /** For example "read", "list_files", "search", or "unknown". */
  readonly type: string;
  readonly cmd: string;
  readonly name?: string;
  readonly path?: string;
}

/**
 * Completed user message (`TurnItem::UserMessage`), persisted only in paginated history.
 * Codex builds it only for real user input, never for the context it injects as
 * user-role messages, and writes it right after the user `response_item`, so parsers
 * take the prompt text from it. Its `local_image` items carry only a path, so image data
 * comes from that adjacent `response_item`.
 *
 * A `$name` skill mention adds a `skill` content item, which parsers report as a user
 * skill invocation. Codex also injects the skill as a user `response_item` message
 * starting with `<skill>`, but forked child rollouts replay that message while omitting
 * `item_completed` records, so only the content item is counted.
 */
export interface ICodexCompletedUserMessage {
  readonly type: "UserMessage";
  readonly id?: string;
  readonly client_id?: string;
  readonly content: readonly ICodexUserInput[];
}

/** Codex's `UserInput` (`codex-rs/protocol/src/user_input.rs`). */
export type ICodexUserInput =
  | ICodexUserMessageTextItem
  | ICodexUserMessageImageItem
  | ICodexUserMessageLocalImageItem
  | ICodexUserMessageSkillItem
  | { readonly type: "audio" | "local_audio" | "mention"; readonly [key: string]: unknown };

/** An image as an inline `image_url` or an uploaded `file_id` (`ImageReference`). */
export type ICodexUserMessageImageItem = {
  readonly type: "image";
  readonly detail?: string;
} & ({ readonly image_url: string } | { readonly file_id: string });

export interface ICodexUserMessageLocalImageItem {
  readonly type: "local_image";
  readonly path: string;
  readonly detail?: string;
}

export interface ICodexUserMessageTextItem {
  readonly type: "text";
  readonly text: string;
  readonly text_elements?: readonly unknown[];
}

export interface ICodexUserMessageSkillItem {
  readonly type: "skill";
  readonly name: string;
  readonly path: string;
}

/** Codex's `FileChange` for one path (`codex-rs/protocol/src/protocol.rs`). */
export type CodexFileChange =
  | { readonly type: "add"; readonly content: string }
  | { readonly type: "delete"; readonly content: string }
  | { readonly type: "update"; readonly unified_diff: string; readonly move_path: string | null };

export type CodexPatchApplyStatus = "completed" | "failed" | "declined";

/**
 * Applied patch (`FileChangeItem`) in paginated history. Its `id` is the patch tool
 * call's `call_id`, or a generated id for a patch applied from code mode. Parsers emit
 * one `file_modification` per path when `status` is `completed`.
 */
export interface ICodexCompletedFileChange {
  readonly type: "FileChange";
  readonly id: string;
  readonly changes: Readonly<Record<string, CodexFileChange>>;
  readonly status?: CodexPatchApplyStatus;
  readonly auto_approved?: boolean;
  readonly stdout?: string;
  readonly stderr?: string;
}

/** Applied patch in legacy history (`PatchApplyEndEvent`). */
export interface ICodexPatchApplyEndPayload {
  readonly type: "patch_apply_end";
  readonly call_id: string;
  readonly turn_id?: string;
  readonly stdout: string;
  readonly stderr: string;
  readonly success: boolean;
  readonly changes: Readonly<Record<string, CodexFileChange>>;
  readonly status?: CodexPatchApplyStatus;
}

/**
 * Completed assistant message (`TurnItem::AgentMessage`), persisted only in paginated
 * history. Each one has an assistant `response_item` with the same id or text, written
 * after it; parsers report the message once, from this item. An item with `questions`
 * projects a `request_user_input_async` call: its `id` is that call's `call_id` and its
 * text is the question, which the function_call already reports.
 */
export interface ICodexCompletedAgentMessage {
  readonly type: "AgentMessage";
  readonly id?: string;
  readonly content: readonly ICodexAgentMessageText[];
  readonly phase?: string;
  readonly delivery?: string;
  readonly questions?: readonly ICodexAgentQuestion[];
}

export interface ICodexAgentMessageText {
  readonly type: "Text";
  readonly text: string;
}

export interface ICodexAgentQuestion {
  readonly title: string;
  readonly options?: readonly string[] | null;
}

/**
 * Thread settings snapshot (`ThreadSettingsAppliedEvent`). Its `thread_settings.model`
 * and each `turn_context.model` are the session's model.
 */
export interface ICodexThreadSettingsAppliedPayload {
  readonly type: "thread_settings_applied";
  readonly thread_id?: string;
  readonly thread_settings: {
    readonly model: string;
    readonly model_provider_id: string;
    readonly cwd: string;
    readonly reasoning_effort?: string;
    readonly [setting: string]: unknown;
  };
}

export type CodexEventMsgPayload =
  | ICodexItemCompletedPayload
  | ICodexUserMessagePayload
  | ICodexAgentMessagePayload
  | ICodexReasoningPayload
  | ICodexTokenCountPayload
  | ICodexTaskStartedPayload
  | ICodexTaskCompletePayload
  | ICodexTurnAbortedPayload
  | ICodexThreadSettingsAppliedPayload
  | ICodexPatchApplyEndPayload
  | ICodexErrorPayload;

/** A turn that stopped before completing (`TurnAbortedEvent`). */
export interface ICodexTurnAbortedPayload {
  readonly type: "turn_aborted";
  readonly turn_id?: string | null;
  readonly reason: "interrupted" | "replaced" | "review_ended" | "budget_limited";
  readonly error?: ICodexTurnError;
  /** Unix seconds. */
  readonly started_at?: number | null;
  readonly completed_at?: number | null;
  readonly duration_ms?: number | null;
}

export interface ICodexEventMsgRecord {
  readonly type: "event_msg";
  readonly timestamp: string;
  /** Position of the record in a paginated-history rollout; absent in legacy rollouts. */
  readonly ordinal?: number;
  readonly payload: CodexEventMsgPayload;
}

// ----------------------------------------------------------------------------
// Raw Response Item Payloads (`type: "response_item"`)
// ----------------------------------------------------------------------------

export interface ICodexRawMessageTextItem {
  readonly type: "input_text" | "output_text" | "text";
  readonly text: string;
}

export interface ICodexRawMessagePayload {
  readonly type: "message";
  readonly role: "user" | "assistant" | "developer" | "system";
  /** User messages carry attached images as `input_image` items after their text. */
  readonly content: readonly (ICodexRawMessageTextItem | CodexToolOutputImageItem)[];
}

export interface ICodexFunctionCallPayload {
  readonly type: "function_call";
  readonly id?: string;
  /** Name of the tool (e.g. "exec_command", "spawn_agent"). */
  readonly name: string;
  /** Tool namespace, such as "collaboration" or "clock". */
  readonly namespace?: string;
  /** Unique invocation ID. */
  readonly call_id: string;
  readonly status?: string;
  /** JSON-encoded argument string. */
  readonly arguments: string;
}

/** Tool output body serialized directly as a string or an ordered content array.
 * @see https://github.com/openai/codex/blob/main/codex-rs/protocol/src/models.rs
 */
export interface ICodexToolOutputTextItem {
  readonly type: "input_text";
  readonly text: string;
}

export interface ICodexToolOutputImageMetadata {
  readonly type: "input_image";
  readonly detail?: "auto" | "low" | "high" | "original";
}

export interface ICodexInlineImageReference {
  readonly image_url: string;
}

export interface ICodexFileImageReference {
  readonly file_id: string;
}

export type CodexToolOutputImageItem = ICodexToolOutputImageMetadata &
  (ICodexInlineImageReference | ICodexFileImageReference);

export interface ICodexToolOutputAudioItem {
  readonly type: "input_audio";
  readonly audio_url: string;
}

export interface ICodexToolOutputEncryptedItem {
  readonly type: "encrypted_content";
  readonly encrypted_content: string;
}

export type CodexToolOutputContentItem =
  | ICodexToolOutputTextItem
  | CodexToolOutputImageItem
  | ICodexToolOutputAudioItem
  | ICodexToolOutputEncryptedItem;

/**
 * Tool output as text or a content array.
 *
 * Codex does not persist a success flag (`FunctionCallOutputPayload` serializes
 * only its body). The outcome is the status header at the start of the text, or
 * of the array's first `input_text` item:
 *
 * - Code-mode `exec`/`wait` (`core/src/tools/code_mode/mod.rs`,
 *   `format_script_status`): first line `Script completed`, `Script failed`,
 *   `Script terminated`, or `Script running with cell ID <id>`, followed by a
 *   `Wall time …` line and `Output:`. A failed script also gets a
 *   `Script error:\n<message>` item.
 * - Unified `exec_command`/`write_stdin` (`core/src/tools/context.rs`,
 *   `response_header`): header lines `Chunk ID: <id>` (optional),
 *   `Wall time: <s> seconds`, then `Process exited with code <n>` or
 *   `Process running with session ID <id>`, optional `Original token count: <n>`,
 *   and `Output:` before the output text.
 * - `shell`, `shell_command` and `apply_patch` (`core/src/tools/mod.rs`,
 *   `format_exec_output_for_model`): first line `Exit code: <n>`.
 * - Older rollouts: the text is JSON shaped as {@link ICodexLegacyExecOutput}.
 * - Aborted calls (`core/src/tools/parallel.rs`, `abort_message`):
 *   `aborted before dispatch`, `aborted by user after <s>s`, or
 *   `Wall time: <s> seconds\naborted by user`.
 * - Handler errors, MCP results and other tools carry no outcome marker.
 */
export type CodexToolOutputBody = string | readonly CodexToolOutputContentItem[];

/** JSON text body of exec and apply_patch outputs in older rollouts. */
export interface ICodexLegacyExecOutput {
  readonly output: string;
  readonly metadata: {
    readonly exit_code: number;
    readonly duration_seconds?: number;
  };
}

export interface ICodexFunctionCallOutputPayload {
  readonly type: "function_call_output";
  /** Correlating call ID. */
  readonly call_id: string;
  /** Text output or structured content; normalized toolOutput preserves arrays as JSON. */
  readonly output: CodexToolOutputBody;
}

export interface ICodexCustomToolCallPayload {
  readonly type: "custom_tool_call";
  readonly id?: string;
  /** Name of the custom tool (e.g. "apply_patch", "exec"). */
  readonly name: string;
  readonly namespace?: string;
  /** Unique invocation ID. */
  readonly call_id: string;
  readonly status?: string;
  /** Free-form tool input, such as an apply_patch patch or a code-mode script. */
  readonly input: string;
}

export interface ICodexCustomToolCallOutputPayload {
  readonly type: "custom_tool_call_output";
  /** Correlating call ID. */
  readonly call_id: string;
  /** Text output or structured content; normalized toolOutput preserves arrays as JSON. */
  readonly output: CodexToolOutputBody;
}

export interface ICodexResponseReasoningPayload {
  readonly type: "reasoning";
  readonly summary?: readonly {
    readonly type: string;
    readonly text: string;
  }[];
  readonly encrypted_content?: string;
}

/** Tool search request (`ResponseItem::ToolSearchCall`); `arguments` is a JSON object. */
export interface ICodexToolSearchCallPayload {
  readonly type: "tool_search_call";
  readonly id?: string;
  readonly call_id: string | null;
  readonly status?: string;
  /** "client" or "server". */
  readonly execution: string;
  /** Search arguments, for example `{ query, limit }` (`serde_json::Value`). */
  readonly arguments: unknown;
}

/**
 * Tool search result (`ResponseItem::ToolSearchOutput`). Codex writes `status: "completed"`
 * with an empty `tools` list even when the search failed, so it records no outcome.
 */
export interface ICodexToolSearchOutputPayload {
  readonly type: "tool_search_output";
  readonly id?: string;
  readonly call_id: string | null;
  readonly status: string;
  readonly execution: string;
  readonly tools: readonly unknown[];
}

/** Web search the model ran (`ResponseItem::WebSearchCall`). */
export interface ICodexWebSearchCallPayload {
  readonly type: "web_search_call";
  readonly id?: string;
  readonly status?: string;
  readonly action?: { readonly type: string; readonly [field: string]: unknown };
}

/** Local shell call (`ResponseItem::LocalShellCall`); its output is a function call output. */
export interface ICodexLocalShellCallPayload {
  readonly type: "local_shell_call";
  readonly id?: string;
  readonly call_id: string | null;
  readonly status: "completed" | "in_progress" | "incomplete";
  readonly action: {
    readonly type: "exec";
    readonly command: readonly string[];
    readonly timeout_ms?: number | null;
    readonly working_directory?: string | null;
    readonly env?: Readonly<Record<string, string>> | null;
    readonly user?: string | null;
  };
}

/** Image the model generated (`ResponseItem::ImageGenerationCall`); `result` is base64. */
export interface ICodexImageGenerationCallPayload {
  readonly type: "image_generation_call";
  readonly id?: string;
  readonly status: string;
  readonly revised_prompt?: string | null;
  readonly result: string;
}

/**
 * Message another agent sent to this rollout's agent (`ResponseItem::AgentMessage`): a
 * new task, a message, or a subagent's final answer.
 */
export interface ICodexInterAgentMessagePayload {
  readonly type: "agent_message";
  readonly id?: string;
  readonly author: string;
  readonly recipient: string;
  readonly content: readonly { readonly type: "input_text"; readonly text: string }[];
}

export type CodexResponseItemPayload =
  | ICodexRawMessagePayload
  | ICodexFunctionCallPayload
  | ICodexFunctionCallOutputPayload
  | ICodexCustomToolCallPayload
  | ICodexCustomToolCallOutputPayload
  | ICodexResponseReasoningPayload
  | ICodexToolSearchCallPayload
  | ICodexToolSearchOutputPayload
  | ICodexWebSearchCallPayload
  | ICodexLocalShellCallPayload
  | ICodexImageGenerationCallPayload
  | ICodexInterAgentMessagePayload;

/**
 * History compaction (`RolloutItem::Compacted`): Codex replaced the conversation with
 * `replacement_history`, summarized by `message` (often empty).
 */
export interface ICodexCompactedRecord {
  readonly type: "compacted";
  readonly timestamp: string;
  readonly ordinal?: number;
  readonly payload: {
    readonly message: string;
    readonly replacement_history?: readonly unknown[];
    readonly [field: string]: unknown;
  };
}

export interface ICodexResponseItemRecord {
  readonly type: "response_item";
  readonly timestamp: string;
  /** Position of the record in a paginated-history rollout; absent in legacy rollouts. */
  readonly ordinal?: number;
  /** Response item metadata, such as `{ client_authored, mcp_attribution }`. */
  readonly metadata?: Readonly<Record<string, unknown>>;
  readonly payload: CodexResponseItemPayload;
}

// ============================================================================
// 7. Full Discriminated Union of All Codex Records
// ============================================================================

/**
 * Union of all line-delimited records that appear in a Codex rollout JSONL file.
 */
export type CodexRecord =
  | ICodexSessionMetaRecord
  | ICodexTurnContextRecord
  | ICodexEventMsgRecord
  | ICodexResponseItemRecord
  | ICodexCompactedRecord;

// ============================================================================
// 8. Type Guards & Helper Functions
// ============================================================================

/**
 * Checks if a record is the first-line `session_meta` record.
 */
export function isCodexSessionMeta(record: CodexRecord): record is ICodexSessionMetaRecord {
  return record.type === "session_meta";
}

/**
 * Checks if a record is a per-turn context update.
 */
export function isCodexTurnContext(record: CodexRecord): record is ICodexTurnContextRecord {
  return record.type === "turn_context";
}

/**
 * Checks if a record is a UI-facing event message.
 */
export function isCodexEventMsg(record: CodexRecord): record is ICodexEventMsgRecord {
  return record.type === "event_msg";
}

/**
 * Checks if a record is a raw LLM response / function call item.
 */
export function isCodexResponseItem(record: CodexRecord): record is ICodexResponseItemRecord {
  return record.type === "response_item";
}

/**
 * Determines whether a session represents a subagent based on its metadata.
 */
export function isCodexSubagentSession(meta: ICodexSessionMetaPayload): boolean {
  if (meta.parent_thread_id && meta.parent_thread_id.length > 0) {
    return true;
  }
  if (typeof meta.source === "object" && meta.source !== null && "subagent" in meta.source) {
    return true;
  }
  return false;
}

/**
 * Extracts a session title from the first non-synthetic human prompt.
 * Skips internal `<environment_context>` blocks injected automatically by Codex.
 *
 * @param promptText - The prompt string from a user message.
 * @returns Cleaned title string or null if prompt is synthetic environment context.
 */
export function extractCodexTitleFromPrompt(promptText: string): string | null {
  const trimmed = promptText.trim();
  if (trimmed.startsWith("<environment_context>") || trimmed.startsWith("<session_context>")) {
    return null;
  }
  const firstLine = trimmed.split("\n")[0] ?? trimmed;
  return firstLine.slice(0, 100);
}

/** Live `codex exec --json` protocol, distinct from persisted rollout records. */
export interface ICodexExecUsage {
  input_tokens: number;
  cached_input_tokens?: number;
  output_tokens: number;
}
export interface ICodexExecItem {
  id: string;
  type: string;
  text?: string;
  delta?: string;
  exit_code?: number | null;
  aggregated_output?: string;
  [key: string]: unknown;
}
export interface ICodexExecRecord {
  type: "thread.started" | "turn.started" | "turn.completed" | "turn.failed" |
    "item.started" | "item.updated" | "item.completed" | "error";
  thread_id?: string;
  item?: ICodexExecItem;
  usage?: ICodexExecUsage;
  error?: string | ICodexExecError;
  message?: string;
}
export interface ICodexExecError { message: string; }


// Older exported rollouts can omit a response payload discriminator.
export interface ICodexLegacyStart {
  readonly type: "session.start";
  readonly payload: Partial<ICodexSessionMetaPayload>;
}

export interface ICodexLegacyMessage {
  readonly ah_cloud_text?: boolean;
  readonly role: "user" | "assistant";
  readonly content: readonly unknown[];
}
