import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { Environment } from './design/EnvBadge'

export type TlsMode = 'disabled' | 'preferred' | 'required' | 'verify-ca' | 'verify-full'
export type Tls = { mode: TlsMode; ca: string | null; cert: string | null; key: string | null }
export type Server = { host: string; port: number; user: string; database: string; tls: Tls; timeout_secs: number; ssh: Ssh | null }
export type SshAuth = { type: 'agent' } | { type: 'key'; path: string } | { type: 'password' }
export type Ssh = { host: string; port: number; user: string; auth: SshAuth }
export type Prompt =
  | { kind: 'host-key'; host: string; fingerprint: string }
  | { kind: 'questions'; title: string; instructions: string; questions: { text: string; echo: boolean }[] }
export type Asked = { id: number; prompt: Prompt }
export type Target =
  | ({ engine: 'postgres' | 'mysql' | 'mssql' } & Server)
  | { engine: 'sqlite'; path: string }
export type Engine = Target['engine']
/** Motores sin SQL: tienen su propia vista, y los componentes SQL no los aceptan. */
export type RedisTarget = { engine: 'redis' } & Server
export type Cluster = { srv: boolean; others: string[]; auth_source: string }
export type MongoTarget = { engine: 'mongo'; cluster: Cluster } & Server
export type Place = Target | RedisTarget | MongoTarget
export type Kind = Place['engine']
export type SharedProfile = {
  id: string
  name: string
  environment: Environment
  engine: Kind
  host: string
  port: number
  database: string
  tls: TlsMode
  timeout_secs: number
  read_only: boolean
  critical: boolean
  cluster?: Cluster
}
export type AnyProfile = {
  id: string
  name: string
  environment: Environment
  target: Place
  read_only: boolean
  critical: boolean
  history: boolean
  allow_plain: boolean
  supabase?: string
  team: SharedProfile | null
}
export type Profile = AnyProfile & { target: Target }
export type RedisProfile = AnyProfile & { target: RedisTarget }
export type MongoProfile = AnyProfile & { target: MongoTarget }
export const isMongo = (p: AnyProfile): p is MongoProfile => p.target.engine === 'mongo'
export const isRedis = (p: AnyProfile): p is RedisProfile => p.target.engine === 'redis'
export type Change = { shared: SharedProfile; is_new: boolean; server_changed: boolean; weakens: boolean }
export type Team = { path: string | null; changes: Change[]; error: string | null }
export type Connection =
  | { status: 'connected'; encrypted: boolean | null }
  | { status: 'needs-password'; reason: string | null }
export type TableRef = { schema: string; name: string }
/** `rows`: filas según las estadísticas del servidor, aproximadas; `null` si no las hay. */
export type Table = TableRef & { view: boolean; rows?: number | null }
export type Column = { schema: string; table: string; name: string; kind: string; nullable: boolean }
export type RoutineKind = 'function' | 'procedure' | 'trigger'
export type Routine = { id: string; schema: string; name: string; signature: string; kind: RoutineKind }
export type QueryResult = {
  columns: string[]
  kinds: string[]
  rows: (string | null)[][]
  rows_affected: number
  truncated: boolean
}
export type Risk = 'read' | 'write' | 'destructive' | 'unknown'
export type Question = { status: 'needs-confirmation'; token: number; risk: Risk; type_name: string | null; commits: boolean; sql: string }
export type Execution = ({ status: 'done' } & QueryResult) | Question
export type Confirmation = { token: number; typed: string }

export type Transaction = { state: 'none' | 'open' | 'failed'; seconds: number; manual: boolean }

export type Cell = null | string | { binary: string }
export type Op =
  | 'equals' | 'not-equals' | 'contains' | 'like' | 'not-like'
  | 'greater' | 'greater-or-equals' | 'less' | 'less-or-equals' | 'in' | 'null' | 'not-null'
export type Filter = { column: string; op: Op; value: string }
export type Sort = { column: string; desc: boolean }
export type PageRequest = { table: TableRef; filters: Filter[]; sort: Sort[]; limit: number; offset: number }
export type Reference = { schema: string; table: string; column: string }
export type GridColumn = { name: string; kind: string; nullable: boolean; key: boolean; editable: boolean; references?: Reference | null }
export type Page = { columns: GridColumn[]; rows: Cell[][]; more: boolean; read_only_reason: string | null }
export type Values = Record<string, Cell>
export type Edit =
  | { type: 'insert'; values: Values }
  | { type: 'update'; old: Values; new: Values }
  | { type: 'delete'; old: Values }
export type Applied = { status: 'done' } | Question | { status: 'conflict'; index: number; current: Cell[] | null }

export type Format =
  | { format: 'csv'; separator: string; neutralize: boolean }
  | { format: 'json' }
  | { format: 'xlsx' }
  | { format: 'sql'; engine: Engine }
export type Content = 'all' | 'schema' | 'data'
export type FileSource = { format: 'csv'; separator: string } | { format: 'json' } | { format: 'xlsx' }
export type ImportRequest = { path: string; source: FileSource; table: TableRef; mapping: { from: string; to: string }[]; skip_rejected: boolean }
export type ImportPreview = { columns: string[]; rows: (string | null)[][] }
export type ImportReport = { status: 'done'; inserted: number; rejected: number; examples: { row: number; error: string }[]; rolled_back: boolean; open: boolean }
export type CopyAction = 'copy' | 'mask' | 'exclude'
export type ColumnPlan = { name: string; kind: string; personal: boolean; can_mask: boolean; required: boolean; action: CopyAction; blocked: string | null }
export type TablePlan = { from: TableRef; to: TableRef; columns: ColumnPlan[] }
export type Copied = { status: 'done'; rows: [string, number][]; open: boolean }
export type BackupOptions = { content: Content; tables: TableRef[]; tools: string | null }
export type Source =
  | { type: 'visible'; result: QueryResult }
  | { type: 'query'; sql: string }
  | { type: 'table'; request: PageRequest }
export type Entry = {
  id: number
  sql: string
  profile: string
  environment: Environment
  at: number
  ms: number
  outcome: 'ok' | 'error' | 'cancelled'
}
export type Favorite = { id: number; name: string; folder: string; sql: string; profile_id: string | null }

export type FkAction = 'no-action' | 'restrict' | 'cascade' | 'set-null' | 'set-default'
export type ColumnDef = {
  name: string
  kind: string
  nullable: boolean
  default: string | null
  generated?: string | null
  extra?: string
  default_name?: string | null
}
export type ForeignKey = {
  name: string
  columns: string[]
  ref_schema: string
  ref_table: string
  ref_columns: string[]
  on_delete: FkAction
  on_update: FkAction
}
export type Index = {
  name: string
  columns: { name: string; desc: boolean; length?: number | null }[]
  unique: boolean
  include?: string[]
  method?: string | null
  filter: string | null
  constraint?: boolean
  invalid?: boolean
  bytes?: number | null
  scans?: number | null
}
export type TableSchema = TableRef & {
  columns: ColumnDef[]
  primary_key: { name: string; columns: string[] } | null
  foreign_keys: ForeignKey[]
  indexes: Index[]
  checks?: { name: string; definition: string }[]
}
export type SchemaChange = { table: TableRef } & (
  | { type: 'create-table'; columns: ColumnDef[]; primary_key: string[] }
  | { type: 'drop-table' }
  | { type: 'rename-table'; to: string }
  | { type: 'add-column'; column: ColumnDef }
  | { type: 'drop-column'; column: string }
  | { type: 'rename-column'; column: string; to: string }
  | { type: 'alter-column'; column: ColumnDef }
  | { type: 'add-primary-key'; columns: string[] }
  | { type: 'drop-primary-key' }
  | { type: 'add-foreign-key'; key: ForeignKey }
  | { type: 'drop-foreign-key'; key: ForeignKey }
  | { type: 'create-index'; index: Index; concurrently: boolean }
  | { type: 'drop-index'; index: string; concurrently: boolean }
)
export type SchemaPlan = { sql: string; warnings: string[]; atomic: boolean; steps: { sql: string; outside: boolean }[] }
export type SchemaApplied = { status: 'done' } | Question | { status: 'failed'; error: string; applied: string[]; done: number[] }
export type PlanNode = {
  label: string
  details: string[]
  cost: number | null
  time_ms: number | null
  rows: number | null
  actual_rows: number | null
  full_scan: boolean
  misestimated: boolean
  share: number | null
  costliest: boolean
  children: PlanNode[]
}
export type Plan = { root: PlanNode; text: string; actual: boolean }
export type Explained = ({ status: 'done' } & Plan) | Question

export const getSchema = () => invoke<TableSchema[]>('schema')
export const previewSchema = (model: TableSchema[], changes: SchemaChange[]) =>
  invoke<TableSchema[]>('preview_schema', { model, changes })
export const planSchema = (changes: SchemaChange[]) => invoke<SchemaPlan>('plan_schema', { changes })
export const applySchema = (changes: SchemaChange[], confirmation: Confirmation | null) =>
  invoke<SchemaApplied>('apply_schema', { changes, confirmation })
export const getViolations = (table: TableRef, key: ForeignKey) => invoke<QueryResult>('violations', { table, key })
export const explain = (sql: string, actual: boolean, confirmation: Confirmation | null) =>
  invoke<Explained>('explain', { sql, actual, confirmation })
export const saveDiagram = (bytes: Uint8Array) => invoke<boolean>('save_diagram', bytes)

export const listProfiles = () => invoke<AnyProfile[]>('profiles')
export const saveProfile = (profile: AnyProfile, password: string | null, sshSecret: string | null) =>
  invoke<{ profile: AnyProfile; warning: string | null }>('save_profile', { profile, password, sshSecret })
export const deleteProfile = (id: string) => {
  // Lo acomodado en sus diagramas tampoco debe quedarse.
  for (const key of Object.keys(localStorage)) if (key.startsWith(`balam.diagram.${id}.`)) localStorage.removeItem(key)
  return invoke<string | null>('delete_profile', { id })
}
export const connect = (id: string, password: string | null, sshSecret: string | null) =>
  invoke<Connection>('connect', { id, password, sshSecret })
export const onPrompt = (handler: (asked: Asked) => void) => listen<Asked>('ssh-prompt', (e) => handler(e.payload))
export const answerPrompt = (id: number, answers: string[] | null) => invoke<void>('answer_prompt', { id, answers })

/** balam-cli: lo que la terminal pide y una persona decide aquí. */
export type TerminalAsk = { id: number; profile: Profile; question: Question | null }
export type TerminalStatus = { enabled: boolean; address: string; problem: string | null }
export const onTerminalAsk = (handler: (asked: TerminalAsk) => void) => listen<TerminalAsk>('terminal-ask', (e) => handler(e.payload))
/** `null` rechaza; si no, lo escrito para confirmar (vacío si no se pide). */
export const answerTerminal = (id: number, typed: string | null) => invoke<void>('answer_terminal', { id, typed })
export const terminalStatus = () => invoke<TerminalStatus>('terminal_status')
export const setTerminal = (enabled: boolean) => invoke<TerminalStatus>('set_terminal', { enabled })
export const testConnection = (profile: AnyProfile, password: string | null, sshSecret: string | null) =>
  invoke<Connection>('test_connection', { profile, password, sshSecret })
export const disconnect = () => invoke<void>('disconnect')
export const listTables = () => invoke<Table[]>('tables')
export const listDatabases = () => invoke<string[]>('databases')
export const listColumns = (table: TableRef | null) => invoke<Column[]>('columns', { table })
export const listRoutines = () => invoke<Routine[]>('routines')
export const getDefinition = (kind: RoutineKind, id: string) => invoke<string>('definition', { kind, id })
export const switchDatabase = (name: string) => invoke<void>('use_database', { name })
export const cancel = () => invoke<boolean>('cancel')
export const getTransaction = () => invoke<Transaction>('transaction')
export const setManual = (manual: boolean) => invoke<void>('set_manual', { manual })
export const commit = () => invoke<void>('commit')
export const rollback = () => invoke<void>('rollback')
export const getPage = (request: PageRequest) => invoke<Page>('page', { request })
export const pageSql = (request: PageRequest) => invoke<string>('page_sql', { request })
export const applyEdits = (table: TableRef, edits: Edit[], confirmation: Confirmation | null) =>
  invoke<Applied>('apply_edits', { table, edits, confirmation })
export const exportData = (source: Source, format: Format) => invoke<number | null>('export_data', { source, format })
export const exportTables = (tables: TableRef[], format: Format, content: Content) =>
  invoke<number | null>('export_tables', { tables, format, content })
export const pickFolder = () => invoke<string | null>('pick_folder')
export const previewImport = (path: string, source: FileSource) => invoke<ImportPreview>('preview_import', { path, source })
export const importData = (request: ImportRequest, confirmation: Confirmation | null) =>
  invoke<ImportReport | Question>('import_data', { request, confirmation })
export const openScript = () => invoke<string | null>('open_script')
export const backup = (options: BackupOptions, name: string) => invoke<number | null>('backup', { options, name })
export const restore = (path: string, tools: string | null, confirmation: Confirmation | null) =>
  invoke<Question | null>('restore', { path, tools, confirmation })
export const backupOnServer = (name: string) => invoke<string>('backup_on_server', { name })
export const restoreOnServer = (path: string, database: string, confirmation: Confirmation | null) =>
  invoke<Question | null>('restore_on_server', { path, database, confirmation })
export const connectOther = (id: string, password: string | null, sshSecret: string | null) =>
  invoke<Connection>('connect_other', { id, password, sshSecret })
export const disconnectOther = () => invoke<void>('disconnect_other')
export const otherTables = () => invoke<Table[]>('other_tables')
export const planCopy = (tables: TableRef[]) => invoke<TablePlan[]>('plan_copy', { tables })
export const copyData = (request: { tables: TablePlan[]; replace: boolean; waiver: string }, confirmation: Confirmation | null) =>
  invoke<Copied | Question>('copy_data', { request, confirmation })
export type Difference = {
  id: number
  object: string
  text: string
  source: string | null
  target: string | null
  destructive: boolean
  replaces: number[]
  problem: string | null
}
export type Comparison = { differences: Difference[]; notes: string[] }
export type RowDifference = { kind: 'new' | 'different' | 'missing'; key: (string | null)[] }
export type TableData = {
  table: TableRef
  key: string[]
  counts: [number, number]
  rows: RowDifference[]
  more: boolean
  skipped: string | null
  notes: string[]
  compared: string[]
  personal: string[]
}
export type CellPair = { column: string; source: string | null; target: string | null; same: boolean }
export type MigrationWork = { kind: 'structure'; ids: number[] } | { kind: 'data'; rows: { table: number; rows: number[] }[] }
export const compareStructure = () => invoke<Comparison>('compare_structure')
export const compareData = (tables: TableRef[], allowed: { table: TableRef; column: string }[]) =>
  invoke<TableData[]>('compare_data', { tables, allowed })
export const rowPair = (table: number, row: number) => invoke<CellPair[]>('row_pair', { table, row })
export const planMigration = (work: MigrationWork) => invoke<SchemaPlan>('plan_migration', { work })
export const saveMigration = (work: MigrationWork) => invoke<boolean>('save_migration', { work })
export const migrate = (work: MigrationWork, confirmation: Confirmation | null) =>
  invoke<SchemaApplied>('migrate', { work, confirmation })
export type Job = {
  id: string
  name: string
  schedule: string
  command: string
  database: string
  owner: string
  active: boolean
  last: string | null
  next: string[]
}
export type Jobs = { zone: string; jobs: Job[]; notes: string[]; missing: string | null }
export type JobRun = { start: string; end: string | null; ok: boolean; status: string; message: string }
export type When =
  | { every: 'minutes'; n: number }
  | { every: 'hours'; n: number; minute: number }
  | { every: 'day'; hour: number; minute: number }
  | { every: 'week'; days: number[]; hour: number; minute: number }
  | { every: 'month'; day: number; hour: number; minute: number }
  | { every: 'cron'; expression: string }
export type JobChange = { type: 'create'; name: string; when: When; command: string } | { type: 'pause' | 'resume' | 'delete'; job: Job }
export type EdgeStatus = { missing: string | null; vault: boolean; secrets: string[] }
export type EdgeResponse = { id: string; created: string; status: string | null; error: string | null; content: string }
export type EdgeCall = { name: string; when: When; url: string; body: string; secret: string; key: string; accepted: string }
export const getJobs = () => invoke<Jobs>('jobs')
export const jobRuns = (job: Job) => invoke<JobRun[]>('job_runs', { job })
export const changeJob = (change: JobChange, confirmation: Confirmation | null) => invoke<{ status: 'done' } | Question>('change_job', { change, confirmation })
export const edgeStatus = () => invoke<EdgeStatus>('edge_status')
export const edgeResponses = () => invoke<EdgeResponse[]>('edge_responses')
export const scheduleCall = (call: EdgeCall, confirmation: Confirmation | null) => invoke<{ status: 'done' } | Question>('schedule_call', { call, confirmation })
export type AutoPlan = { profile: string; dir: string; hour: number; minute: number; keep: { keep: 'count' | 'days'; n: number }; tools: string | null }
export type AutoStatus = { plan: AutoPlan; last: { at: number; ok: boolean; message: string } | null; problem: string | null }
export const autoBackups = () => invoke<AutoStatus[]>('auto_backups')
export const saveAutoBackup = (plan: AutoPlan) => invoke<void>('save_auto_backup', { plan })
export const stopAutoBackup = (id: string) => invoke<void>('stop_auto_backup', { id })
export const runAutoBackup = (id: string) => invoke<string>('run_auto_backup', { id })
/** Texto, o bytes que no son texto en hexadecimal. */
export type Bytes = string | { hex: string }
export type RedisKey = { key: Bytes; kind: string; ttl: number | null }
export type RedisContent = { kind: string; ttl: number | null; size: number; items: { at: Bytes | null; value: Bytes }[]; next: string | null; cut: boolean }
export type RedisEdit =
  | { type: 'set-string'; old: Bytes | null; value: Bytes }
  | { type: 'set-field'; field: Bytes; old: Bytes | null; value: Bytes }
  | { type: 'delete-field'; field: Bytes }
  | { type: 'set-at'; index: number; old: Bytes; value: Bytes }
  | { type: 'push'; value: Bytes; front: boolean }
  | { type: 'delete-at'; index: number; old: Bytes }
  | { type: 'add' | 'remove' | 'unscore'; value: Bytes }
  | { type: 'score'; value: Bytes; score: number }
  | { type: 'add-entry'; fields: [Bytes, Bytes][] }
  | { type: 'delete-entry'; id: string }
  | { type: 'ttl'; ms: number | null }
  | { type: 'delete-key' }
export const redisDatabases = () => invoke<[number, number][]>('redis_databases')
export const redisSelect = (db: number) => invoke<void>('redis_select', { db })
export const redisName = () => invoke<string>('redis_name')
export const redisKeys = (pattern: string, cursor: string) => invoke<{ keys: RedisKey[]; cursor: string }>('redis_keys', { pattern, cursor })
export const redisRead = (key: Bytes, from: string | null) => invoke<RedisContent>('redis_read', { key, from })
export const redisEdit = (key: Bytes, edit: RedisEdit, confirmation: Confirmation | null) =>
  invoke<{ status: 'done' } | Question>('redis_edit', { key, edit, confirmation })
export const redisAllowWrites = (typed: string) => invoke<void>('redis_allow_writes', { typed })
export const redisRun = (line: string, confirmation: Confirmation | null) =>
  invoke<{ status: 'answer'; text: string } | Question>('redis_run', { line, confirmation })
export type MongoNode =
  | { k: 'object'; items: [string, MongoNode][] }
  | { k: 'array'; items: MongoNode[] }
  | { k: 'value'; kind: 'string' | 'number' | 'null' | 'other'; text: string }
/** `text` es `null` si el documento es demasiado grande. */
export type MongoDoc = { text: string | null; tree: MongoNode }
export type MongoPage = { status: 'page'; docs: MongoDoc[]; next: number | null }
export type MongoEdit = { type: 'insert'; text: string } | { type: 'replace'; old: string; text: string } | { type: 'delete'; old: string }
export const mongoInfo = () => invoke<{ name: string; note: string | null; databases: string[] }>('mongo_info')
export const mongoCollections = (db: string) => invoke<{ name: string; view: boolean }[]>('mongo_collections', { db })
export const mongoIndexes = (db: string, collection: string) => invoke<MongoDoc[]>('mongo_indexes', { db, collection })
export const mongoRun = (db: string, line: string, confirmation: Confirmation | null) => invoke<MongoPage | Question>('mongo_run', { db, line, confirmation })
export const mongoMore = (id: number) => invoke<MongoPage>('mongo_more', { id })
export const mongoEdit = (db: string, collection: string, edit: MongoEdit, confirmation: Confirmation | null) =>
  invoke<null | Question>('mongo_edit', { db, collection, edit, confirmation })
export const mongoAllowWrites = (typed: string) => invoke<void>('mongo_allow_writes', { typed })
export const parseMongoUri = (uri: string) => invoke<{ target: Server & { cluster: Cluster }; password: string; ignored: string[] }>('parse_mongo_uri', { uri })
export type EdgeFunction = { slug: string; name: string; status: string; version: number; updated_at: number; verify_jwt: boolean | null }
export type SupabaseOverview = { project: string; functions: EdgeFunction[]; secrets: string[] }
export type SupabaseSource = { files: { path: string; text: string | null }[]; problem: string | null }
export type SupabasePublish = { folder: string; slug: string; verify_jwt: boolean; seen: number | null }
type SupabaseDone = { status: 'done'; warning: string | null } | Question
export const supabaseProject = () => invoke<string | null>('supabase_project')
export const setSupabase = (project: [reference: string, token: string] | null) => invoke<void>('set_supabase', { project })
export const supabaseOverview = () => invoke<SupabaseOverview>('supabase_overview')
export const supabaseSource = (slug: string) => invoke<SupabaseSource>('supabase_source', { slug })
export const supabaseLocal = (folder: string) => invoke<string[]>('supabase_local', { folder })
export const supabasePublish = (publish: SupabasePublish, confirmation: Confirmation | null) => invoke<SupabaseDone>('supabase_publish', { publish, confirmation })
export const supabaseDelete = (slug: string, seen: number, confirmation: Confirmation | null) => invoke<SupabaseDone>('supabase_delete', { slug, seen, confirmation })
export type Principal = { name: string; host: string | null; role: boolean; admin: boolean; member_of: string[]; mine: boolean; system: boolean }
export type Access = { object: string; privilege: string; origin: string; denied: boolean }
export type Scope = { on: 'database' } | { on: 'schema'; schema: string } | { on: 'table'; table: { schema: string; name: string } }
export type Level = 'read' | 'write' | 'admin'
export type UserChange =
  | { type: 'create'; name: string; host: string; role: boolean; password: string }
  | { type: 'password'; who: Principal; password: string }
  | { type: 'drop'; who: Principal }
  | { type: 'member'; who: Principal; role: Principal; grant: boolean }
  | { type: 'access'; who: Principal; scope: Scope; level: Level; grant: boolean }
export const principals = () => invoke<{ list: Principal[]; notes: string[] }>('principals')
export const userAccess = (who: Principal) => invoke<{ list: Access[]; notes: string[] }>('user_access', { who })
export const changeUser = (change: UserChange, accepted: string, confirmation: Confirmation | null) =>
  invoke<{ status: 'done' } | Question>('change_user', { change, accepted, confirmation })
export type Activity = {
  id: number
  mark: string
  user: string
  origin: string
  database: string
  state: string
  seconds: number
  query: string
  wait: string | null
  blocked_by: number[]
  lock: string | null
}
export type Memory = { metrics: { name: string; value: string; bytes: number | null }[]; notes: string[] }
export const getActivity = () => invoke<{ sessions: Activity[]; notes: string[] }>('activity')
export const getMemory = () => invoke<Memory>('memory')
export const stopSession = (seen: Activity, how: 'query' | 'connection', typed: string) =>
  invoke<void>('stop_session', { seen, how, typed })
export const getHistory = (environment: Environment | null, search: string) =>
  invoke<{ entries: Entry[]; days: number }>('history', { environment, search })
export const setHistoryDays = (days: number) => invoke<void>('set_history_days', { days })
export const forgetHistory = (id: number | null, environment: Environment | null) =>
  invoke<void>('forget_history', { id, environment })
export const listFavorites = (profileId: string) => invoke<Favorite[]>('favorites', { profileId })
export const saveFavorite = (favorite: Favorite) => invoke<void>('save_favorite', { favorite })
export const deleteFavorite = (id: number) => invoke<void>('delete_favorite', { id })
export const execute = (sql: string, confirmation: Confirmation | null) =>
  invoke<Execution>('execute', { sql, confirmation })
export const allowWrites = (typed: string) => invoke<void>('allow_writes', { typed })
export const pickFile = () => invoke<string | null>('pick_file')
export const previewExport = (ids: string[]) => invoke<string>('preview_export', { ids })
export const exportProfiles = (ids: string[]) => invoke<boolean>('export_profiles', { ids })
export const getTeam = () => invoke<Team>('team')
export const setTeamFile = (path: string | null) => invoke<void>('set_team_file', { path })
export const applyChange = (shared: SharedProfile) => invoke<void>('apply_change', { shared })

export const ENGINES: Record<Kind, string> = { postgres: 'PostgreSQL', mysql: 'MySQL / MariaDB', mssql: 'SQL Server', sqlite: 'SQLite', mongo: 'MongoDB', redis: 'Redis' }
export const TLS_MODES: Record<TlsMode, string> = {
  disabled: 'Desactivado',
  preferred: 'Preferido: cifra si el servidor puede',
  required: 'Obligatorio: cifra sin verificar el servidor',
  'verify-ca': 'Verificar CA',
  'verify-full': 'Verificar CA y servidor',
}
const TLS_ORDER = Object.keys(TLS_MODES) as TlsMode[]
export const weakerTls = (a: TlsMode, b: TlsMode) => TLS_ORDER.indexOf(a) < TLS_ORDER.indexOf(b)

export const describeTarget = (t: Place) =>
  t.engine === 'sqlite' ? t.path : `${t.database ? `${t.database} en ` : ''}${t.host}${t.engine === 'mongo' && t.cluster.srv ? '' : `:${t.port}`}`
/** Igual que `Target::database_name` en el núcleo, que es quien decide. */
export const databaseName = (t: Target) => (t.engine === 'sqlite' ? t.path.split(/[\\/]/).pop()! : t.database)

export const describeSize = (n: number, one: string, many: string) => `${n.toLocaleString('es-MX')} ${n === 1 ? one : many}`
