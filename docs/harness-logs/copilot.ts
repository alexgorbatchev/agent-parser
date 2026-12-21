// .copilot/session-state/<id>/workspace.yaml and events.jsonl
export interface ICopilotWorkspace {
  readonly cwd?: string | null;
  readonly branch?: string | null;
}

export interface ICopilotData {
  readonly context?: ICopilotWorkspace;
  readonly sessionId?: string;
  readonly selectedModel?: string;
  readonly model?: string;
  readonly messageId?: string;
  readonly content?: string;
  readonly transformedContent?: string;
  readonly toolRequests?: readonly unknown[];
  readonly toolName?: string;
  readonly toolCallId?: string;
  readonly arguments?: unknown;
  readonly success?: boolean;
  readonly result?: unknown;
  readonly error?: unknown;
  readonly message?: string;
}

export interface ICopilotEvent {
  readonly id?: string;
  readonly type: "session.start" | "user.message" | "assistant.message" | "tool.execution_start"
    | "tool.execution_complete" | "session.error" | string;
  readonly timestamp?: string;
  readonly data: ICopilotData;
}
