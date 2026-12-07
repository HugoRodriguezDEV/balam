import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import * as api from './api'
import { Icon } from './design/Icon'

type Props = {
  engine: api.Engine
  database: string
  tables: api.Table[]
  /** Todavía no llega la lista: no es lo mismo que una base vacía. */
  loading: boolean
  busy: boolean
  onRefresh: () => void
  onDatabase: (name: string) => void
  onOpen: (t: api.Table) => void
  onStructure: () => void
  onAdmin: () => void
  onText: (sql: string) => void
  onError: (e: unknown) => void
}

/** 2860 → «2.9 k»: es una estimación, no hace falta más precisión. */
const compact = (n: number) => new Intl.NumberFormat('es-MX', { notation: 'compact', maximumFractionDigits: 1 }).format(n)

const KINDS: Record<api.RoutineKind, string> = { function: 'Funciones', procedure: 'Procedimientos', trigger: 'Triggers' }
const LIMIT = 500

export function Explorer({ engine, database, tables, loading, busy, onRefresh, onDatabase, onOpen, onStructure, onAdmin, onText, onError }: Props) {
  const [filter, setFilter] = useState('')
  // Vacío es todos. Con un solo esquema no hace falta elegir.
  const [only, setOnly] = useState('')
  const [databases, setDatabases] = useState<string[]>([])
  const [routines, setRoutines] = useState<api.Routine[]>([])
  const [routinesError, setRoutinesError] = useState('')

  useEffect(() => {
    api.listDatabases().then(setDatabases).catch(() => setDatabases([]))
    setRoutinesError('')
    api.listRoutines().then(setRoutines).catch((e) => { setRoutines([]); setRoutinesError(String(e)) })
  }, [tables])

  const wanted = filter.trim().toLowerCase()
  const names = useMemo(() => [...new Set(tables.map((t) => t.schema))], [tables])
  const schemas = useMemo(() => {
    const groups = new Map<string, api.Table[]>()
    for (const t of tables) {
      if (only && t.schema !== only) continue
      // «public.users» también encuentra la tabla.
      if (!`${t.schema}.${t.name}`.toLowerCase().includes(wanted)) continue
      const group = groups.get(t.schema)
      if (group) group.push(t)
      else groups.set(t.schema, [t])
    }
    return [...groups]
  }, [tables, wanted, only])
  const found = routines.filter((r) => r.name.toLowerCase().includes(wanted))
  const tree = useRef<HTMLDivElement>(null)

  // Como en la lista de conexiones: Enter abre la única coincidencia y ↓ baja a la lista.
  function onFilterKey(e: KeyboardEvent) {
    const matches = schemas.flatMap(([, items]) => items)
    if (e.key === 'Enter' && matches.length === 1) onOpen(matches[0])
    else if (e.key === 'ArrowDown') tree.current?.querySelector<HTMLElement>('button, summary')?.focus()
    else return
    e.preventDefault()
  }

  return (
    <nav aria-label="Explorador">
      <div className="explorer-top">
        {databases.length > 0 && (
          <select aria-label="Base de datos" value={database} disabled={busy} onChange={(e) => onDatabase(e.target.value)}>
            {!databases.includes(database) && <option>{database}</option>}
            {databases.map((d) => <option key={d}>{d}</option>)}
          </select>
        )}
        {names.length > 1 && (
          <select aria-label="Esquema" value={names.includes(only) ? only : ''} onChange={(e) => setOnly(e.target.value)}>
            <option value="">Todos los esquemas ({names.length})</option>
            {names.map((n) => <option key={n} value={n}>Esquema {n}</option>)}
          </select>
        )}
        <div className="search">
          <input type="search" aria-label="Filtrar objetos" placeholder="Filtrar objetos" value={filter} onChange={(e) => setFilter(e.target.value)} onKeyDown={onFilterKey} title="Enter abre la tabla si solo hay una coincidencia" />
          <button className="square" onClick={onRefresh} disabled={busy} aria-label="Actualizar" title="Actualizar"><Icon name="refresh" /></button>
        </div>
        <div className="explorer-tools">
          <button onClick={onStructure} disabled={busy} title="Estructura y diagrama"><Icon name="diagram" />Estructura</button>
          <button onClick={onAdmin} title="Administración"><Icon name="settings" />Administración</button>
        </div>
      </div>
      <div className="tree" aria-busy={loading} ref={tree}>
        {schemas.map(([schema, items]) => (
          <section key={schema}>
            <h2 title={schema}>{schema}</h2>
            <ul>{items.slice(0, LIMIT).map((t) => <TableItem key={t.name} table={t} onOpen={onOpen} />)}</ul>
            {items.length > LIMIT && <p className="hint">Hay {items.length - LIMIT} más. Escribe en el filtro para encontrarlas.</p>}
          </section>
        ))}
        {loading && <p className="empty">Cargando tablas…</p>}
        {!loading && schemas.length === 0 && <p className="empty">{tables.length ? 'Ninguna tabla coincide.' : 'Esta base no tiene tablas que puedas ver.'}</p>}
        {(Object.keys(KINDS) as api.RoutineKind[])
          // SQLite solo tiene triggers.
          .filter((kind) => engine !== 'sqlite' || kind === 'trigger')
          .map((kind) => {
            const items = found.filter((r) => r.kind === kind)
            return items.length > 0 && (
              <details key={kind}>
                <summary>{KINDS[kind]} ({items.length})</summary>
                <ul>
                  {items.slice(0, LIMIT).map((r) => (
                    <li key={`${r.schema}.${r.id}.${r.signature}`}>
                      <button
                        title={kind === 'trigger' ? `${r.name} en ${r.signature}` : `${r.schema}.${r.name}(${r.signature})`}
                        onClick={() => api.getDefinition(r.kind, r.id).then(onText).catch(onError)}
                      >
                        <Icon name={kind === 'trigger' ? 'trigger' : 'function'} />
                        <span>{r.name}<small> {kind === 'trigger' ? r.signature : `(${r.signature})`}</small></span>
                      </button>
                    </li>
                  ))}
                </ul>
              </details>
            )
          })}
        {routinesError && <p className="error">No se pudieron leer las funciones: {routinesError}</p>}
      </div>
    </nav>
  )
}

function TableItem({ table, onOpen }: { table: api.Table; onOpen: (t: api.Table) => void }) {
  const [open, setOpen] = useState(false)
  const [columns, setColumns] = useState<api.Column[] | null>(null)
  const [error, setError] = useState('')

  function toggle() {
    setOpen(!open)
    if (open) return
    setError('')
    api.listColumns({ schema: table.schema, name: table.name }).then(setColumns).catch((e) => setError(String(e)))
  }

  return (
    <li className="table-item">
      <button className="square twist" aria-expanded={open} aria-label={`Columnas de ${table.name}`} onClick={toggle}><Icon name="expand" /></button>
      <button onClick={() => onOpen(table)} title={`Abrir ${table.name}${table.rows != null ? ` · unas ${table.rows.toLocaleString('es-MX')} filas, según las estadísticas del servidor` : ''}`}>
        <Icon name={table.view ? 'view' : 'table'} /><span>{table.name}</span>
        {table.rows != null && <small className="count" aria-label={`unas ${table.rows.toLocaleString('es-MX')} filas`}>{compact(table.rows)}</small>}
      </button>
      {open && (
        <ul className="columns">
          {error && <li className="error">{error}</li>}
          {!error && columns === null && <li className="meta">Cargando…</li>}
          {columns?.length === 0 && <li>Tu usuario no puede ver sus columnas.</li>}
          {columns?.map((c) => (
            <li key={c.name} title={`${c.name} ${c.kind}`}><span>{c.name}</span> <small>{c.kind}{c.nullable ? '' : ' · no nulo'}</small></li>
          ))}
        </ul>
      )}
    </li>
  )
}
