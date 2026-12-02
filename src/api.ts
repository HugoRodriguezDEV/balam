import { invoke } from '@tauri-apps/api/core'

export type Server = { host: string; port: number; user: string; password: string; database: string }
export type Config =
  | ({ engine: 'postgres' | 'mysql' } & Server)
  | { engine: 'sqlite'; path: string }
export type Table = { schema: string; name: string }
export type QueryResult = {
  columns: string[]
  rows: (string | null)[][]
  rows_affected: number
  truncated: boolean
}

export const connect = (config: Config) => invoke<void>('connect', { config })
export const disconnect = () => invoke<void>('disconnect')
export const listTables = () => invoke<Table[]>('tables')
export const execute = (sql: string) => invoke<QueryResult>('execute', { sql })
