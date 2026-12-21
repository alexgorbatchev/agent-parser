// .gemini/tmp/<project>/chats/session-*.json[l] and chats/<parent>/<child>.json[l].
// JSONL messages replace by ID. $set.messages replaces the conversation.
// $rewindTo removes the target and later messages. See ../session-readers.md.
export interface IGeminiMedia {
  readonly mimeType: string;
  readonly data: string;
}

export interface IGeminiCall {
  readonly id?: string;
  readonly name: string;
  readonly args?: Record<string, unknown>;
  readonly result?: unknown;
  readonly status?: string;
}

export interface IGeminiResponse {
  readonly id?: string;
  readonly name?: string;
  readonly response: unknown;
}

export interface IGeminiPart {
  readonly text?: string;
  readonly thought?: boolean;
  readonly inlineData?: IGeminiMedia;
  readonly functionCall?: IGeminiCall;
  readonly functionResponse?: IGeminiResponse;
}

export interface IGeminiTokens {
  readonly input?: number;
  readonly output?: number;
  readonly thoughts?: number;
  readonly cached?: number;
  readonly total?: number;
}

export interface IGeminiMessage {
  readonly id?: string;
  readonly timestamp?: string;
  readonly type: string;
  readonly content?: string | readonly IGeminiPart[];
  readonly model?: string;
  readonly tokens?: IGeminiTokens;
  readonly toolCalls?: readonly IGeminiCall[];
}

export interface IGeminiSession {
  readonly sessionId: string;
  readonly projectHash?: string;
  readonly messages?: readonly IGeminiMessage[];
  readonly lastUpdated?: string;
}

export interface IGeminiUpdate {
  readonly $set: Partial<IGeminiSession>;
}

export interface IGeminiRewind {
  readonly $rewindTo: string;
}

export type GeminiRecord = IGeminiSession | IGeminiMessage | IGeminiUpdate | IGeminiRewind;

// Project logs.json is an array spanning multiple sessions.
export interface IGeminiLogEntry {
  readonly sessionId: string;
  readonly type: string;
  readonly message: string;
  readonly timestamp?: string;
}
