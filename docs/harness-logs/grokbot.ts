// sand-data/search-index.db, messages table. Each agent_id is one text history.
// Sequence numbers sort before missing sequences, then timestamp_ms and id.
export interface IGrokBotMessageRow {
  readonly id: number | string;
  readonly agent_id: string;
  readonly role: string;
  readonly body: string;
  readonly timestamp_ms: number;
  readonly seq: number | null;
  readonly in_main_chat?: number;
}
