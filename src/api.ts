import { invoke } from '@tauri-apps/api/core'
import type { Environment } from './design/EnvBadge'

export type TlsMode = 'disabled' | 'preferred' | 'required' | 'verify-ca' | 'verify-full'
export type Tls = { mode: TlsMode; ca: string | null; cert: string | null; key: string | null }
export type Server = { host: string; port: number; user: string; database: string; tls: Tls; timeout_secs: number }
export type Target =
  | ({ engine: 'postgres' | 'mysql' } & Server)
  | { engine: 'sqlite'; path: string }
export type Engine = Target['engine']
export type SharedProfile = {
  id: string
  name: string
  environment: Environment
  engine: Engine
  host: string
  port: number
  database: string
  tls: TlsMode
  timeout_secs: number
  read_only: boolean
  critical: boolean
}
export type Profile = {
  id: string
  name: string
  environment: Environment
  target: Target
  read_only: boolean
  critical: boolean
  team: SharedProfile | null
}
export type Change = { shared: SharedProfile; is_new: boolean; server_changed: boolean; weakens: boolean }
export type Team = { path: string | null; changes: Change[]; error: string | null }
export type Connection =
  | { status: 'connected'; encrypted: boolean | null }
  | { status: 'needs-password'; reason: string | null }
export type Table = { schema: string; name: string }
export type QueryResult = {
  columns: string[]
  rows: (string | null)[][]
  rows_affected: number
  truncated: boolean
}
export type Risk = 'read' | 'write' | 'destructive' | 'unknown'
export type Question = { status: 'needs-confirmation'; token: number; risk: Risk; type_name: string | null }
export type Execution = ({ status: 'done' } & QueryResult) | Question
export type Confirmation = { token: number; typed: string }

export const listProfiles = () => invoke<Profile[]>('profiles')
export const saveProfile = (profile: Profile, password: string | null) =>
  invoke<{ profile: Profile; warning: string | null }>('save_profile', { profile, password })
export const deleteProfile = (id: string) => invoke<string | null>('delete_profile', { id })
export const connect = (id: string, password: string | null) => invoke<Connection>('connect', { id, password })
export const testConnection = (profile: Profile, password: string | null) =>
  invoke<Connection>('test_connection', { profile, password })
export const disconnect = () => invoke<void>('disconnect')
export const listTables = () => invoke<Table[]>('tables')
export const execute = (sql: string, confirmation: Confirmation | null) =>
  invoke<Execution>('execute', { sql, confirmation })
export const allowWrites = (typed: string) => invoke<void>('allow_writes', { typed })
export const pickFile = () => invoke<string | null>('pick_file')
export const previewExport = (ids: string[]) => invoke<string>('preview_export', { ids })
export const exportProfiles = (ids: string[]) => invoke<boolean>('export_profiles', { ids })
export const getTeam = () => invoke<Team>('team')
export const setTeamFile = (path: string | null) => invoke<void>('set_team_file', { path })
export const applyChange = (shared: SharedProfile) => invoke<void>('apply_change', { shared })

export const ENGINES: Record<Engine, string> = { postgres: 'PostgreSQL', mysql: 'MySQL / MariaDB', sqlite: 'SQLite' }
export const TLS_MODES: Record<TlsMode, string> = {
  disabled: 'Desactivado',
  preferred: 'Preferido: cifra si el servidor puede',
  required: 'Obligatorio: cifra sin verificar el servidor',
  'verify-ca': 'Verificar CA',
  'verify-full': 'Verificar CA y servidor',
}
const TLS_ORDER = Object.keys(TLS_MODES) as TlsMode[]
export const weakerTls = (a: TlsMode, b: TlsMode) => TLS_ORDER.indexOf(a) < TLS_ORDER.indexOf(b)

export const describeTarget = (t: Target) =>
  t.engine === 'sqlite' ? t.path : `${t.database} en ${t.host}:${t.port}`
/** Igual que `Target::database_name` en el núcleo, que es quien decide. */
export const databaseName = (t: Target) => (t.engine === 'sqlite' ? t.path.split(/[\\/]/).pop()! : t.database)
