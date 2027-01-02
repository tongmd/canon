export declare const PACKAGE_VERSION: string;
export declare const MCP_PROTOCOL_VERSION: string;
export declare const SKILL_PATH: string;

export type SeedmemDomain =
  | "all"
  | "ui-taste"
  | "personal-apps"
  | "personal-life"
  | "communication"
  | "writing"
  | "coding"
  | "ops"
  | "research"
  | "benchmark"
  | (string & {});

export type SeedmemClientKind = "app" | "personal-agent" | "coding-agent";

export interface SeedmemClientOptions {
  url?: string;
  owner?: string;
  token?: string;
  tokenFile?: string;
  clientId?: string;
  timeoutMs?: number;
  homeDir?: string;
}

export interface HandshakeManifest {
  client_id?: string;
  clientId?: string;
  display_name?: string;
  displayName?: string;
  kind?: SeedmemClientKind;
  app?: string;
  project?: string;
  domains?: SeedmemDomain[];
  scopes?: string[];
  writable_domains?: SeedmemDomain[];
  writableDomains?: SeedmemDomain[];
  writable_scopes?: string[];
  writableScopes?: string[];
  capabilities?: string[];
  since_rev?: number;
  sinceRev?: number;
}

export interface RecallQuery {
  client_id?: string;
  clientId?: string;
  domains?: SeedmemDomain[] | string;
  scopes?: string[] | string;
  project?: string;
  query?: string;
  since_rev?: number;
  sinceRev?: number;
  max_chars?: number;
  maxChars?: number;
}

export interface RecallMemory {
  revision: number;
  rules: Array<Record<string, unknown>>;
  context: string;
  truncated: boolean;
  protocol_version: number;
  client_id?: string;
  effective_domains?: string[];
  manifest_revision?: number;
}

export interface AlignQuery {
  client_id?: string;
  clientId?: string;
  scope?: string;
  project?: string;
  domains?: SeedmemDomain[];
  text: string;
  condition?: string;
}

export interface IngestInput {
  idempotency_key?: string;
  idempotencyKey?: string;
  agent_id?: string;
  agentId?: string;
  client_id?: string;
  clientId?: string;
  kind?: "upsert" | "delete" | "observation" | "revert";
  delete?: boolean;
  scope?: string;
  domains?: SeedmemDomain[];
  project?: string;
  rule_id?: string;
  ruleId?: string;
  text?: string;
  evidence?: string;
  condition?: string;
  remind_at?: string;
  remindAt?: string;
  expires_at?: string;
  expiresAt?: string;
  priority?: number;
}

export interface Receipt {
  revision: number;
  status: string;
  rule_id?: string;
  commit_id?: string;
  event_id?: string;
  conflict_notes?: string[];
  latency_us?: number;
  effective_domains?: string[];
}

export declare function defaultTokenFile(homeDir?: string): string;
export declare function normalizeBaseUrl(rawUrl?: string): URL;
export declare function parseTimeInput(raw?: string | null): string | undefined;
export declare function deriveIdempotencyKey(params: {
  clientId?: string;
  agentId?: string;
  scope?: string;
  domains?: string[];
  text?: string;
  ruleId?: string;
  remindAt?: string;
  deleteRule?: boolean;
}): string;
export declare function loadSkillMarkdown(): string;

export declare class SeedmemClient {
  readonly base: URL;
  readonly owner: string;
  readonly clientId?: string;
  readonly timeoutMs: number;
  readonly token?: string;

  constructor(options?: SeedmemClientOptions);
  upsertEntity(body: EntityInput): Promise<EntityReceipt>;
  getEntity(id: string): Promise<Entity>;
  listEntities(): Promise<Entity[]>;
  patchEntityFields(id: string, body: Record<string, unknown>): Promise<EntityReceipt>;
  deleteEntity(id: string): Promise<EntityReceipt>;
  upsertBinding(body: BindingInput): Promise<Binding>;
  listBindings(entityId?: string): Promise<Binding[]>;
  deleteBinding(id: string): Promise<Binding>;
  listTriggerRuns(entityId?: string): Promise<TriggerRun[]>;
  verifyOntology(entityId?: string): Promise<VerifyItem[]>;
  syncOntology(entityId?: string): Promise<TriggerRun[]>;
  health(): Promise<Record<string, unknown>>;
  protocol(): Promise<Record<string, unknown>>;
  clients(): Promise<Record<string, unknown>>;
  handshake(manifest?: HandshakeManifest): Promise<Record<string, unknown>>;
  recall(params?: RecallQuery): Promise<RecallMemory>;
  sync(params?: {
    client_id?: string;
    clientId?: string;
    domains?: SeedmemDomain[] | string;
    project?: string;
    since_rev?: number;
    sinceRev?: number;
  }): Promise<Record<string, unknown>>;
  align(params: AlignQuery): Promise<Record<string, unknown>>;
  ingest(event: IngestInput): Promise<Receipt>;
  ingestBatch(events: IngestInput[]): Promise<Record<string, unknown>>;
  revert(params: {
    commit_id?: string;
    commitId?: string;
    event_id?: string;
    eventId?: string;
    idempotency_key?: string;
    idempotencyKey?: string;
    reason?: string;
    agent_id?: string;
    agentId?: string;
  }): Promise<Receipt>;
  history(limit?: number): Promise<Record<string, unknown>>;
  export(format?: "markdown" | "md" | "json"): Promise<string>;
  status(): Promise<Record<string, unknown>>;
}

export interface Relation {
  predicate: string;
  target_id: string;
  metadata?: Record<string, unknown>;
}
export interface EntityInput {
  id: string;
  kind: string;
  title: string;
  aliases?: string[];
  fields?: Record<string, unknown>;
  relations?: Relation[];
}
export interface Entity extends Required<EntityInput> {
  version: number;
  revision: number;
  active: boolean;
  updated_at: string;
}
export type DriverKind = "file_block" | "json_patch" | "github_repo" | "webhook" | "command";
export type TriggerMode = "auto" | "dry_run" | "manual";
export interface BindingInput {
  id: string;
  entity_id: string;
  name?: string;
  driver: DriverKind;
  watch_fields?: string[];
  config: Record<string, unknown>;
  mode?: TriggerMode;
  enabled?: boolean;
}
export interface Binding extends Required<BindingInput> { updated_at: string }
export interface TriggerRun {
  run_id: string;
  idempotency_key: string;
  entity_id: string;
  entity_version: number;
  binding_id: string;
  driver: DriverKind;
  mode: TriggerMode;
  changed_fields: string[];
  status: "queued" | "running" | "succeeded" | "dry_run_ok" | "failed" | "skipped";
  summary: string;
  output: unknown;
  created_at: string;
  finished_at: string | null;
}
export interface EntityReceipt {
  entity: Entity;
  revision: number;
  changed_fields: string[];
  runs: TriggerRun[];
}
export interface VerifyItem {
  binding_id: string;
  entity_id: string;
  driver: DriverKind;
  in_sync: boolean;
  summary: string;
  expected_preview: string;
  actual_preview: string;
}
