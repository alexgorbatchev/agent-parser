// .grok/sessions/<percent-encoded-cwd>/<id>/{summary.json,chat_history.jsonl,updates.jsonl}
export interface IGrokInfo {
  readonly id?: string;
  readonly cwd?: string;
}

export interface IGrokSummary {
  readonly info?: IGrokInfo;
  readonly session_kind?: string;
}

export interface IGrokCall {
  readonly id?: string;
  readonly name?: string;
  readonly arguments?: string | Record<string, unknown>;
}

export interface IGrokPart {
  readonly type: string;
  readonly text?: string;
  readonly data?: string;
  readonly mimeType?: string;
}

export interface IGrokHistoryRecord {
  readonly type: "user" | "assistant" | "tool_result" | "backend_tool_call" | string;
  readonly prompt_index?: number;
  readonly model_id?: string;
  readonly content?: string | readonly IGrokPart[];
  readonly tool_calls?: readonly IGrokCall[];
  readonly tool_call_id?: string;
  readonly kind?: unknown;
  readonly is_error?: boolean;
}

export interface IGrokUpdateMeta {
  readonly promptIndex?: number;
}

export interface IGrokUpdate {
  readonly sessionUpdate: string;
  readonly _meta?: IGrokUpdateMeta;
}

export interface IGrokUpdateParams {
  readonly update: IGrokUpdate;
}

export interface IGrokUpdateRecord {
  readonly timestamp: string | number;
  readonly params: IGrokUpdateParams;
}
