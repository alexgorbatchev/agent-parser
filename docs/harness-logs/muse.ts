// agents/agent-<id>/sessions/<id>.jsonl
// runtime.side_chat marks the first local item after a copied prefix.
// runtime.side_chat_main is the corresponding notice in the parent chat.
export interface IMusePart {
  readonly type: "text" | "file_ref";
  readonly text?: string;
  readonly path?: string;
}

export interface IMuseItem {
  readonly type: "message" | "message_parts" | "thinking" | "commentary_text"
    | "function_call" | "function_call_output" | string;
  readonly role?: string;
  readonly text?: string;
  readonly parts?: readonly IMusePart[];
  readonly thinking?: string;
  readonly name?: string;
  readonly id?: string;
  readonly call_id?: string;
  readonly arguments?: string | Record<string, unknown>;
  readonly output?: unknown;
}

export interface IMuseRecord {
  readonly type: "session_header" | "item" | "compaction_checkpoint";
  readonly session_id?: string;
  readonly agent_id?: string;
  readonly created_at?: string;
  readonly seq?: number;
  readonly source?: string;
  readonly item?: IMuseItem;
  readonly summary?: string;
}
