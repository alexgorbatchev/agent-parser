// Provider settings, SQLite columns and decoded payload_json fields consumed by discovery and replay.
// See docs/session-readers.md for the source revisions and import precedence.
export interface IT3ProviderEnvironmentEntry {
  readonly name: string;
  readonly value?: string;
  readonly sensitive?: boolean;
  readonly valueRedacted?: boolean;
  readonly secret?: unknown; // Never resolved.
}

export interface IT3ProviderConfig {
  readonly enabled?: boolean;
  readonly setupMode?: "managed" | "existing"; // Managed Codex ignores inherited CODEX_HOME.
  readonly homePath?: string; // Shared Codex home or Claude configuration directory.
  readonly shadowHomePath?: string; // Codex authentication overlay, ignored for transcripts.
  readonly launchArgs?: string; // Pi --session-dir.
}

export interface IT3ProviderInstance {
  readonly driver: string;
  readonly enabled?: boolean;
  readonly usageAccess?: "allowed" | "denied";
  readonly environment?: readonly IT3ProviderEnvironmentEntry[];
  readonly config?: IT3ProviderConfig;
}

// userdata/settings.json or dev/settings.json under T3CODE_HOME.
export interface IT3ServerSettings {
  readonly providerInstances?: Readonly<Record<string, IT3ProviderInstance>>;
  readonly providers?: Readonly<Record<string, IT3ProviderConfig>>; // Legacy driver defaults.
}

export interface IT3ProjectRow {
  readonly project_id: string;
  readonly workspace_root: string;
}

export interface IT3ThreadRow {
  readonly thread_id: string;
  readonly project_id: string;
  readonly title: string;
  readonly created_at: string;
  readonly updated_at: string;
  readonly archived_at?: string | null;
  readonly deleted_at: string | null;
}

export interface IT3LegacyThreadRow extends IT3ThreadRow {
  readonly branch: string | null;
  readonly worktree_path: string | null;
}

export interface IT3ThreadRef {
  readonly threadId?: string;
}

export interface IT3Lineage {
  readonly relationshipToParent: "fork" | "subagent" | null;
  readonly parentThreadId: string | null;
}

export interface IT3ThreadPayload {
  readonly branch: string | null;
  readonly worktreePath: string | null;
  readonly lineage: IT3Lineage;
  readonly delegatedFrom?: IT3ThreadRef | null;
  readonly forkedFrom: IT3ThreadRef | null;
}

export interface IT3ThreadV2Row extends IT3ThreadRow {
  readonly payload_json: string; // IT3ThreadPayload
}

export interface IT3LegacyImportRow {
  readonly thread_id: string;
  readonly transcript_imported_at: string | null;
}

export interface IT3Attachment {
  readonly type: string;
  readonly id: string;
  readonly mimeType?: string;
  readonly name?: string;
}

export interface IT3MessageRow {
  readonly thread_id: string;
  readonly message_id: string;
  readonly role: string;
  readonly created_at: string;
}

export interface IT3LegacyMessageRow extends IT3MessageRow {
  readonly text: string;
  readonly attachments_json?: string | null; // IT3Attachment[]
}

export interface IT3MessagePayload {
  readonly text: string;
  readonly attachments?: readonly IT3Attachment[];
}

export interface IT3MessageV2Row extends IT3MessageRow {
  readonly payload_json: string; // IT3MessagePayload
}

export interface IT3RunRow {
  readonly thread_id: string;
  readonly run_id: string;
  readonly payload_json: string; // modelSelection.model
}

export interface IT3TurnItemRow {
  readonly turn_item_id: string;
  readonly thread_id: string;
  readonly run_id: string | null;
  readonly ordinal: number;
  readonly payload_json: string; // T3Item
}

export interface IT3NativeRef {
  readonly nativeId: string | null;
}

export interface IT3NativeThreadRef {
  readonly driver: string;
  readonly nativeId: string; // Pi stores its transcript path.
  readonly strength: "strong" | string;
}

export interface IT3ProviderThreadRow {
  readonly provider_thread_id: string;
  readonly thread_id: string;
  readonly payload_json: string; // IT3ProviderThread
}

export interface IT3ProviderThread {
  readonly nativeThreadRef: IT3NativeThreadRef | null;
}

export interface IT3SubagentRow {
  readonly thread_id: string; // Parent.
  readonly child_thread_id: string;
  readonly run_id: string | null; // The parent run that started it.
  readonly origin: "provider_native" | "app_owned";
}

export interface IT3ItemBase {
  readonly id: string;
  readonly providerThreadId?: string | null;
  readonly nativeItemRef: IT3NativeRef | null;
  readonly startedAt: string | null;
  readonly completedAt: string | null;
  readonly updatedAt: string;
  readonly status: "idle" | "pending" | "running" | "waiting" | "completed"
    | "failed" | "cancelled" | "interrupted";
}

export interface IT3Message extends IT3MessagePayload {
  readonly type: "user_message" | "assistant_message";
  readonly messageId: string;
  readonly phase?: string;
  readonly streaming?: boolean;
  readonly inputIntent?: "turn_start" | "queued_turn" | "steer" | "promoted_queued_to_steer";
  readonly senderThreadId?: string;
  readonly linkedSender?: IT3ThreadRef;
  readonly scheduledTaskId?: string;
}

export interface IT3Command {
  readonly type: "command_execution";
  readonly input: string;
  readonly output?: string;
  readonly outputIndicatesFailure?: boolean;
  readonly exitCode?: number;
}

export interface IT3DynamicTool {
  readonly type: "dynamic_tool";
  readonly toolName: string | null;
  readonly input: unknown;
  readonly output?: unknown;
}

export interface IT3Subagent {
  readonly type: "subagent";
  readonly subagentId: string;
  readonly childThreadId: string | null;
  readonly prompt: string;
  readonly result: string | null;
}

export interface IT3Question {
  readonly id: string;
  readonly header: string;
  readonly question: string;
  readonly options: readonly unknown[];
}

export interface IT3InputRequest {
  readonly type: "user_input_request";
  readonly requestId: string;
  readonly questions: readonly IT3Question[];
  readonly questionAnswer?: unknown;
}

export interface IT3Approval {
  readonly type: "approval_request";
  readonly requestId: string;
  readonly prompt?: string;
  readonly reason?: string;
  readonly options?: readonly unknown[];
}

export interface IT3FileChangeDetail {
  readonly path: string;
  readonly oldPath?: string;
  readonly operation: string;
}

export interface IT3FileChange {
  readonly type: "file_change";
  readonly fileName: string;
  readonly operation?: "create" | "edit" | "delete" | "move";
  readonly diffStr?: string;
  readonly oldStr?: string;
  readonly newStr?: string;
  readonly changes?: readonly IT3FileChangeDetail[];
}

export interface IT3Search {
  readonly type: "file_search" | "web_search";
  readonly pattern?: string;
  readonly patterns?: readonly string[];
  readonly results?: readonly unknown[];
}

export interface IT3Failure {
  readonly message: string;
}

export interface IT3TextItem {
  readonly type: "reasoning" | "proposed_plan" | "error" | "system_notice" | "compaction";
  readonly text?: string;
  readonly markdown?: string;
  readonly failure?: IT3Failure;
  readonly message?: string;
  readonly summary?: string;
}

export type T3Item = IT3ItemBase & (IT3Message | IT3Command | IT3DynamicTool
  | IT3Subagent | IT3InputRequest | IT3Approval | IT3FileChange | IT3Search | IT3TextItem);

export interface IT3ProviderTurnRow {
  readonly thread_id: string;
  readonly provider_turn_id: string;
  readonly ordinal: number;
  readonly payload_json: string; // IT3ProviderTurn
}

export interface IT3TurnUsage {
  readonly usageScope: "main_agent";
  readonly usageStatus: "complete" | "partial" | "unavailable";
  readonly inputTokens?: number;
  readonly outputTokens?: number;
  readonly cachedInputTokens?: number;
  readonly cacheCreationTokens?: number;
  readonly reasoningTokens?: number;
  readonly hasSubagents: boolean;
  readonly localCommand?: boolean;
}

export interface IT3ProviderTurn {
  readonly providerThreadId?: string;
  readonly model?: string;
  readonly startedAt: string | null;
  readonly completedAt: string | null;
  readonly turnTokenUsage?: IT3TurnUsage;
  readonly tokenUsage?: unknown; // Context snapshot, excluded from accounting.
}
