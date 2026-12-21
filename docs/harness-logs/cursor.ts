// .cursor/projects/<project>/agent-transcripts/{<id>,<id>/<id>,<id>/subagents/<child>}.jsonl
export interface ICursorBlock {
  readonly type: string;
  readonly text?: string;
  readonly thinking?: string;
  readonly id?: string;
  readonly name?: string;
  readonly input?: Record<string, unknown>;
  readonly tool_use_id?: string;
  readonly content?: unknown;
  readonly is_error?: boolean;
  readonly source?: Record<string, string>;
  readonly data?: string;
  readonly mimeType?: string;
}

export interface ICursorMessage {
  readonly id?: string;
  readonly model?: string;
  readonly content: string | readonly ICursorBlock[];
}

export interface ICursorRecord {
  readonly role: string;
  readonly message: ICursorMessage | string | readonly ICursorBlock[];
  readonly timestamp?: string | number;
}
