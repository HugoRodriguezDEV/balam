import { format } from 'sql-formatter'
import type { Engine } from './api'

const LANGUAGES = { postgres: 'postgresql', mysql: 'mysql', mssql: 'transactsql', sqlite: 'sqlite' } as const

/** Cadenas, identificadores entre comillas y comentarios: lo que nunca debe cambiar. */
const fixed = (sql: string) =>
  (sql.match(/\$(\w*)\$[\s\S]*?\$\1\$|\[[^\]]*\]|'(?:[^'\\]|\\.|'')*'|"(?:[^"]|"")*"|`(?:[^`]|``)*`|--[^\n]*|#[^\n]*|\/\*[\s\S]*?\*\//g) ?? [])
    .map((t) => t.trimEnd())
    .join('\n')
const bare = (sql: string) => sql.replace(/\s+/g, '')

/** Solo puede cambiar espacios. Si cambia cualquier otra cosa o no entiende el SQL, falla. */
export function formatSql(sql: string, engine: Engine): string {
  const out = format(sql, { language: LANGUAGES[engine], keywordCase: 'preserve' })
  if (bare(out) !== bare(sql) || fixed(out) !== fixed(sql)) throw new Error('El formato cambiaría el SQL')
  return out
}
