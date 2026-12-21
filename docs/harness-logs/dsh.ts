// .dsh/sessions/<project>/<id>/session[.v<N>].jsonl[.zstd]
// A compressed log can consist of multiple concatenated Zstandard frames.
export interface IDshHeader {
  readonly type: "session";
  readonly id?: string;
  readonly version?: number;
  readonly createdAt?: number;
  readonly cwd?: string;
  readonly origin?: string;
  readonly parentSession?: string;
}

export interface IDshSource {
  readonly kind: string;
  readonly callId?: string;
  readonly model?: string;
}

export interface IDshPart {
  readonly type: string;
  readonly text?: string;
  readonly data?: string;
  readonly mimeType?: string;
  readonly id?: string;
  readonly name?: string;
  readonly arguments?: string | Record<string, unknown>;
}

export interface IDshMessage {
  readonly role?: string;
  readonly source?: IDshSource;
  readonly content?: readonly IDshPart[];
  readonly toolCallId?: string;
  readonly name?: string;
  readonly isError?: boolean;
}

export interface IDshData extends IDshMessage {
  readonly message?: IDshMessage;
  readonly title?: string;
  readonly callId?: string;
}

export interface IDshEvent {
  readonly type: "user/message" | "assistant/message" | "session/title" | "tool/result" | string;
  readonly time?: number;
  readonly seq?: number;
  readonly data: IDshData;
}
