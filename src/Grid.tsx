import { json } from '@codemirror/lang-json'
import CodeMirror from '@uiw/react-codemirror'
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react'
import * as api from './api'
import { Icon } from './design/Icon'
import { editorTheme } from './editorTheme'

/** En el orden del menú. El símbolo es lo que el núcleo escribe en SQL. */
const OPS: Record<api.Op, { label: string; sql: string; hint?: string }> = {
  equals: { label: 'es igual a', sql: '=' },
  'not-equals': { label: 'no es igual a', sql: '<>' },
  contains: { label: 'contiene', sql: 'ILIKE %…%' },
  like: { label: 'coincide con el patrón', sql: 'LIKE', hint: '% es cualquier texto y _ una letra' },
  'not-like': { label: 'no coincide con el patrón', sql: 'NOT LIKE', hint: '% es cualquier texto y _ una letra' },
  greater: { label: 'es mayor que', sql: '>' },
  'greater-or-equals': { label: 'es mayor o igual a', sql: '>=' },
  less: { label: 'es menor que', sql: '<' },
  'less-or-equals': { label: 'es menor o igual a', sql: '<=' },
  in: { label: 'es uno de', sql: 'IN', hint: 'Separados por coma: 1, 2, 3' },
  null: { label: 'es NULL', sql: 'IS NULL' },
  'not-null': { label: 'no es NULL', sql: 'IS NOT NULL' },
}
const SIZES = [50, 100, 250, 500]

type Props = {
  table: api.Table
  hidden: boolean
  busy: boolean
  /** Filtros que llegan de fuera, como al seguir una relación. `n` cambia en cada envío. */
  preset?: { filters: api.Filter[]; n: number }
  attempt: (action: () => Promise<void>) => Promise<void>
  ask: (q: api.Question) => Promise<api.Confirmation | null>
  onDirty: (dirty: boolean) => void
  onChanged: () => Promise<void>
  onExport: (choices: { label: string; source: api.Source }[]) => void
  onStructure: () => void
  /** Abre la fila a la que apunta una llave foránea. */
  onFollow: (to: api.Reference, value: string) => void
  /** Lleva SQL al editor. */
  onSql: (sql: string) => void
  onClose: () => void
}
type Conflict = { mine: api.Values; current: api.Values | null }
type How = 'stay' | 'next' | 'blur'

const show = (c: api.Cell) => (c === null ? 'NULL' : typeof c === 'string' ? c : c.binary)
const same = (a: api.Cell, b: api.Cell) => JSON.stringify(a) === JSON.stringify(b)
const count = (n: number) => n.toLocaleString('es-MX')

/** Una columna JSON, o un texto que es un objeto o una lista JSON. */
function isJson(column: api.GridColumn, value: api.Cell) {
  if (/json/i.test(column.kind)) return true
  if (typeof value !== 'string' || !/^\s*[[{]/.test(value)) return false
  try { JSON.parse(value); return true } catch { return false }
}

const HIDDEN = (t: api.Table) => `balam.hidden:${t.schema}.${t.name}`
function storedHidden(t: api.Table): string[] {
  try { return JSON.parse(localStorage.getItem(HIDDEN(t)) ?? '[]') } catch { return [] }
}

export function Grid({ table, hidden, busy, preset, attempt, ask, onDirty, onChanged, onExport, onStructure, onFollow, onSql, onClose }: Props) {
  const [filters, setFilters] = useState<api.Filter[]>(preset?.filters ?? [])
  const [draft, setDraft] = useState<api.Filter[]>(preset?.filters ?? [])
  const [showFilters, setShowFilters] = useState(!!preset?.filters.length)
  const [sort, setSort] = useState<api.Sort[]>([])
  const [limit, setLimit] = useState(100)
  const [offset, setOffset] = useState(0)
  const [from, setFrom] = useState('1')
  const [page, setPage] = useState<api.Page | null>(null)
  const [ms, setMs] = useState<number | null>(null)
  const [updates, setUpdates] = useState<Record<number, api.Values>>({})
  const [deletes, setDeletes] = useState<number[]>([])
  const [inserts, setInserts] = useState<api.Values[]>([])
  const [picked, setPicked] = useState<number[]>([])
  const [active, setActive] = useState<[number, number]>([0, 0])
  const [editing, setEditing] = useState(false)
  const [conflict, setConflict] = useState<Conflict | null>(null)
  const [concealed, setConcealed] = useState(() => storedHidden(table))
  const body = useRef<HTMLTableSectionElement>(null)

  const request: api.PageRequest = { table: { schema: table.schema, name: table.name }, filters, sort, limit, offset }
  const changes = Object.keys(updates).filter((i) => !deletes.includes(Number(i))).length + deletes.length + inserts.length
  const editable = page !== null && !page.read_only_reason
  const columns = page?.columns ?? []
  // Índices de las columnas a la vista: `active` sigue usando el índice real.
  const visible = columns.map((_, i) => i).filter((i) => !concealed.includes(columns[i].name))
  const unapplied = JSON.stringify(draft) !== JSON.stringify(filters)

  function discard() {
    setUpdates({})
    setDeletes([])
    setInserts([])
    setPicked([])
    setEditing(false)
    setConflict(null)
  }

  // Si otra acción ocupaba la sesión al abrir la tabla, la carga espera a que termine.
  const started = useRef(false)
  const load = () =>
    attempt(async () => {
      started.current = true
      try {
        const begun = performance.now()
        const next = await api.getPage(request)
        setMs(Math.round(performance.now() - begun))
        setPage(next)
        discard()
      } finally {
        await onChanged()
      }
    })

  useEffect(() => void load(), [filters, sort, limit, offset])
  useEffect(() => { if (!started.current && !busy) void load() }, [busy])
  useEffect(() => onDirty(changes > 0), [changes > 0])
  useEffect(() => setFrom(String(offset + 1)), [offset])

  // Otra relación hacia esta misma tabla: se muestra el filtro y, si no hay cambios, se aplica.
  const seen = useRef(preset?.n)
  useEffect(() => {
    if (!preset || preset.n === seen.current) return
    seen.current = preset.n
    setDraft(preset.filters)
    setShowFilters(true)
    if (changes === 0) { setOffset(0); setFilters(preset.filters) }
  }, [preset?.n])

  function conceal(next: string[]) {
    setConcealed(next)
    try { localStorage.setItem(HIDDEN(table), JSON.stringify(next)) } catch { /* solo una comodidad */ }
    if (next.includes(columns[active[1]]?.name)) setActive([active[0], visible.find((i) => !next.includes(columns[i].name)) ?? 0])
  }

  // La fila nueva queda al final, fuera de la vista: el foco la lleva a pantalla.
  const added = useRef(0)
  useEffect(() => {
    if (inserts.length > added.current) move(page!.rows.length + inserts.length - 1, visible[0] ?? 0)
    added.current = inserts.length
  }, [inserts.length])

  const toValues = (cells: api.Cell[]) => Object.fromEntries(columns.map((c, i) => [c.name, cells[i]]))

  function setCell(row: number, column: string, value: api.Cell) {
    const rows = page!.rows.length
    if (row >= rows) return setInserts(inserts.map((v, i) => (i === row - rows ? { ...v, [column]: value } : v)))
    const { [column]: _, ...rest } = updates[row] ?? {}
    const original = page!.rows[row][columns.findIndex((c) => c.name === column)]
    const next = same(original, value) ? rest : { ...rest, [column]: value }
    const { [row]: __, ...others } = updates
    setUpdates(Object.keys(next).length ? { ...others, [row]: next } : others)
  }

  const apply = () =>
    attempt(async () => {
      const rows = page!.rows
      const changed = Object.keys(updates).map(Number).filter((i) => !deletes.includes(i))
      const edits: api.Edit[] = [
        ...deletes.map((i) => ({ type: 'delete' as const, old: toValues(rows[i]) })),
        ...changed.map((i) => ({ type: 'update' as const, old: toValues(rows[i]), new: updates[i] })),
        ...inserts.map((values) => ({ type: 'insert' as const, values })),
      ]
      let result = await api.applyEdits(request.table, edits, null)
      if (result.status === 'needs-confirmation') {
        const confirmation = await ask(result)
        if (!confirmation) return
        result = await api.applyEdits(request.table, edits, confirmation)
      }
      await onChanged()
      if (result.status === 'conflict') {
        const edit = edits[result.index]
        return setConflict({
          mine: edit.type === 'update' ? edit.new : {},
          current: result.current && toValues(result.current),
        })
      }
      if (result.status === 'needs-confirmation') return
      setPage(await api.getPage(request))
      discard()
    })

  function move(row: number, column: number) {
    const total = (page?.rows.length ?? 0) + inserts.length
    const r = Math.max(0, Math.min(total - 1, row))
    const c = Math.max(0, Math.min(columns.length - 1, column))
    setActive([r, c])
    body.current?.querySelector<HTMLElement>(`[data-cell="${r}:${c}"]`)?.focus()
  }
  /** La columna visible a `d` pasos de `c`. */
  const step = (c: number, d: number) => {
    const at = Math.max(0, visible.indexOf(c))
    return visible[Math.max(0, Math.min(visible.length - 1, at + d))] ?? 0
  }

  /** Borrar o conservar filas; una fila nueva simplemente se quita. */
  function toggleRows(list: number[]) {
    const rows = page?.rows.length ?? 0
    const fresh = list.filter((r) => r >= rows).map((r) => r - rows)
    if (fresh.length) setInserts(inserts.filter((_, i) => !fresh.includes(i)))
    const old = list.filter((r) => r < rows)
    if (!old.length) return
    // Si todas ya estaban marcadas, se conservan; si no, se marcan todas.
    const all = old.every((r) => deletes.includes(r))
    setDeletes(all ? deletes.filter((d) => !old.includes(d)) : [...new Set([...deletes, ...old])])
  }
  // Con filas elegidas, Supr y el botón actúan sobre ellas; si no, sobre la fila activa.
  const target = () => (picked.length ? picked : [active[0]])

  function onKeyDown(e: KeyboardEvent) {
    if (editing) return
    const [r, c] = active
    const value = all[r]?.[columns[c]?.name]
    const to = columns[c]?.references
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && to && typeof value === 'string') {
      // Antes que el atajo de ejecutar: aquí sigue la relación.
      e.stopPropagation()
      e.preventDefault()
      return onFollow(to, value)
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c') {
      void navigator.clipboard.writeText(value === null || value === undefined ? '' : show(value))
      return
    }
    if (e.key === ' ' && r < (page?.rows.length ?? 0)) togglePick(r)
    else if (e.key === 'Delete' && editable) toggleRows(target())
    else if (e.key === 'Home') move(r, visible[0] ?? 0)
    else if (e.key === 'End') move(r, visible.at(-1) ?? 0)
    else if (e.key === 'ArrowUp') move(r - 1, c)
    else if (e.key === 'ArrowDown') move(r + 1, c)
    else if (e.key === 'ArrowLeft') move(r, step(c, -1))
    else if (e.key === 'ArrowRight') move(r, step(c, 1))
    else if ((e.key === 'Enter' || e.key === 'F2') && canEdit(r, c)) setEditing(true)
    else return
    e.preventDefault()
  }

  const togglePick = (r: number) => setPicked(picked.includes(r) ? picked.filter((p) => p !== r) : [...picked, r])
  const canEdit = (r: number, c: number) => editable && columns[c]?.editable && !deletes.includes(r)

  /**
   * `next`: se confirmó con Enter, así que se baja a la fila siguiente, como en una hoja de cálculo.
   * `blur`: el foco se fue a otro control; no se le quita.
   */
  function finish(value: api.Cell | undefined, how: How = 'stay') {
    const [r, c] = active
    if (value !== undefined) setCell(r, columns[c].name, value)
    setEditing(false)
    if (how !== 'blur') requestAnimationFrame(() => move(how === 'next' ? r + 1 : r, c))
  }

  function toggleSort(column: string, add: boolean) {
    const current = sort.find((s) => s.column === column)
    const others = add ? sort.filter((s) => s.column !== column) : []
    setOffset(0)
    if (!current) setSort([...others, { column, desc: false }])
    else if (!current.desc) setSort([...others, { column, desc: true }])
    else setSort(others)
  }

  function goTo(text: string) {
    const n = Number.parseInt(text.replace(/[^\d]/g, ''), 10)
    if (Number.isFinite(n) && n >= 1) setOffset(n - 1)
    else setFrom(String(offset + 1))
  }

  const locked = changes > 0 || busy
  const why = changes > 0 ? 'Aplica o descarta los cambios primero' : undefined
  const all = [...(page?.rows ?? []).map((cells) => toValues(cells)), ...inserts]
  const rows = page?.rows.length ?? 0
  const everything = rows > 0 && picked.length === rows
  const marked = target()
  const keeping = marked.filter((r) => r < rows).every((r) => deletes.includes(r)) && marked.some((r) => r < rows)

  return (
    <section className="grid-view" hidden={hidden} aria-label={`Datos de ${table.name}`}>
      <div className="grid-bar">
        <button aria-pressed={showFilters} aria-controls={`filters-${table.schema}.${table.name}`} onClick={() => setShowFilters(!showFilters)}>
          <Icon name="filter" />Filtros{filters.length > 0 && ` (${filters.length})`}{unapplied && ' •'}
        </button>
        <ColumnsMenu columns={columns} concealed={concealed} onChange={conceal} />
        <span className="push" />
        {/* Lo que se ve, cuánto tardó y dónde estás: como en un navegador de datos. */}
        <span className="hint" role="status">{page && `${count(rows)} ${rows === 1 ? 'fila' : 'filas'}${page.more ? ', hay más' : ''}${ms !== null ? ` · ${count(ms)} ms` : ''}`}</span>
        <span className="pager" role="group" aria-label="Páginas">
          <button className="square" disabled={locked || offset === 0} title={why ?? 'Página anterior'} aria-label="Página anterior" onClick={() => setOffset(Math.max(0, offset - limit))}><Icon name="previous" /></button>
          <select aria-label="Filas por página" title="Filas por página" value={limit} disabled={locked} onChange={(e) => { setOffset(0); setLimit(Number(e.target.value)) }}>
            {SIZES.map((n) => <option key={n} value={n}>{n}</option>)}
          </select>
          <input
            aria-label="Desde la fila"
            title="Desde la fila: escribe un número y Enter"
            inputMode="numeric"
            value={from}
            disabled={locked}
            onChange={(e) => setFrom(e.target.value)}
            onBlur={(e) => goTo(e.target.value)}
            onKeyDown={(e) => { if (e.key === 'Enter') goTo(e.currentTarget.value) }}
          />
          <button className="square" disabled={locked || !page?.more} title={why ?? 'Página siguiente'} aria-label="Página siguiente" onClick={() => setOffset(offset + limit)}><Icon name="next" /></button>
        </span>
        <button className="square" disabled={locked} onClick={load} aria-label="Recargar datos" title={why ?? 'Recargar datos'}><Icon name="refresh" /></button>
        <button onClick={() => onExport([
          { label: 'La tabla completa, con estos filtros y orden', source: { type: 'table', request } },
          { label: 'Solo esta página', source: { type: 'visible', result: {
            columns: columns.map((c) => c.name),
            kinds: columns.map((c) => c.kind),
            rows: (page?.rows ?? []).map((r) => r.map((c) => (c === null ? null : show(c)))),
            rows_affected: 0,
            truncated: false,
          } } },
        ])}><Icon name="export" />Exportar</button>
        {!table.view && <button onClick={onStructure} disabled={busy}><Icon name="schema" />Estructura</button>}
        <button className="square" onClick={onClose} aria-label="Cerrar tabla" title="Cerrar tabla · Ctrl+W"><Icon name="close" /></button>
      </div>

      {showFilters && (
        <form
          id={`filters-${table.schema}.${table.name}`}
          className="grid-bar filters"
          aria-label="Filtros"
          onSubmit={(e) => { e.preventDefault(); setOffset(0); setFilters(draft) }}
        >
          {draft.map((f, i) => {
            const set = (change: Partial<api.Filter>) => setDraft(draft.map((d, j) => (j === i ? { ...d, ...change } : d)))
            const op = OPS[f.op]
            return (
              <span key={i} className="filter">
                <span className="where">{i === 0 ? 'donde' : 'y'}</span>
                <select aria-label="Columna" value={f.column} onChange={(e) => set({ column: e.target.value })}>{columns.map((c) => <option key={c.name}>{c.name}</option>)}</select>
                {/* El símbolo SQL al lado: quien sabe SQL lo reconoce sin leer. */}
                <select aria-label="Condición" value={f.op} title={op.hint} onChange={(e) => set({ op: e.target.value as api.Op })}>
                  {(Object.keys(OPS) as api.Op[]).map((o) => <option key={o} value={o}>{OPS[o].label}  ·  {OPS[o].sql}</option>)}
                </select>
                {f.op !== 'null' && f.op !== 'not-null' && (
                  <input aria-label="Valor" value={f.value} placeholder={op.hint ?? 'Valor'} onChange={(e) => set({ value: e.target.value })} spellCheck={false} />
                )}
                <button type="button" className="square" aria-label="Quitar filtro" title="Quitar filtro" onClick={() => setDraft(draft.filter((_, j) => j !== i))}><Icon name="close" /></button>
              </span>
            )
          })}
          <button type="button" disabled={!columns.length} onClick={() => setDraft([...draft, { column: columns[visible[0] ?? 0].name, op: 'equals', value: '' }])}><Icon name="add" />Agregar filtro</button>
          {(draft.length > 0 || filters.length > 0) && (
            // Un filtro escrito pero sin aplicar se nota: lo que ves todavía no lo usa.
            <button className={unapplied ? 'primary' : undefined} disabled={locked} title={why ?? (unapplied ? 'Hay cambios en los filtros sin aplicar' : undefined)}>
              Filtrar{unapplied && ' •'}
            </button>
          )}
          <span className="push" />
          <button type="button" disabled={busy || !columns.length} title="Lleva esta consulta, con filtros y orden, al editor" onClick={() => attempt(async () => onSql(await api.pageSql({ ...request, filters: draft })))}>
            <Icon name="run" />Abrir en SQL
          </button>
          {(draft.length > 0 || filters.length > 0) && (
            <button type="button" className="link" disabled={locked} onClick={() => { setDraft([]); setOffset(0); setFilters([]) }}>Quitar filtros</button>
          )}
        </form>
      )}

      {page?.read_only_reason && <p className="notice info"><Icon name="info" /><span>No se puede editar aquí: {page.read_only_reason}</span></p>}
      {conflict && (
        <div className="notice warning" role="alert">
          <Icon name="warning" />
          <div>
            <p>{conflict.current ? 'Otra persona cambió esta fila. No se aplicó nada.' : 'Otra persona borró esta fila. No se aplicó nada.'}</p>
            {conflict.current && (
              <ul>{(Object.keys(conflict.mine).length ? Object.keys(conflict.mine) : columns.map((c) => c.name)).map((name) => (
                <li key={name}><strong>{name}</strong>: ahora <code>{show(conflict.current![name])}</code>{name in conflict.mine && <>, tu cambio <code>{show(conflict.mine[name])}</code></>}</li>
              ))}</ul>
            )}
            <button onClick={load}>Descartar mis cambios y recargar</button>
          </div>
        </div>
      )}

      <div className="results" aria-busy={busy}>
        <table role="grid" aria-multiselectable>
          <thead>
            <tr>
              <th className="pick" scope="col">
                <input
                  type="checkbox"
                  aria-label="Elegir todas las filas de esta página"
                  title="Elegir todas"
                  disabled={!rows}
                  checked={everything}
                  ref={(el) => { if (el) el.indeterminate = picked.length > 0 && !everything }}
                  onChange={() => setPicked(everything ? [] : Array.from({ length: rows }, (_, i) => i))}
                />
              </th>
              <th className="number" scope="col"><span className="sr-only">Fila</span></th>
              {visible.map((i) => {
                const c = columns[i]
                const index = sort.findIndex((s) => s.column === c.name)
                const s = sort[index]
                return (
                  <th key={c.name} scope="col" aria-sort={s ? (s.desc ? 'descending' : 'ascending') : undefined}>
                    <button disabled={locked} onClick={(e) => toggleSort(c.name, e.shiftKey)} title={why ?? `${c.kind}${c.key ? ', llave' : ''}${c.references ? `, apunta a ${c.references.table}.${c.references.column}` : ''}. Clic ordena; con Mayús, agrega otra columna.`}>
                      {c.key && <Icon name="primary-key" />}{c.references && <Icon name="foreign-key" />}{c.name}
                      {s ? <span className="sorted">{s.desc ? '↓' : '↑'}{sort.length > 1 && index + 1}</span> : <span className="sortable" aria-hidden><Icon name="sort" /></span>}
                    </button>
                  </th>
                )
              })}
            </tr>
          </thead>
          <tbody ref={body} onKeyDown={onKeyDown}>
            {all.map((row, r) => {
              const isNew = r >= rows
              const gone = deletes.includes(r)
              const chosen = picked.includes(r)
              return (
                <tr key={isNew ? `new-${r - rows}` : r} className={[isNew && 'added', gone && 'removed', chosen && 'picked'].filter(Boolean).join(' ') || undefined} aria-selected={chosen || undefined}>
                  <td className="pick">
                    {!isNew && <input type="checkbox" tabIndex={-1} aria-label={`Elegir la fila ${offset + r + 1}`} checked={chosen} onChange={() => togglePick(r)} />}
                  </td>
                  {/* El número solo elige la fila activa; borrar es Supr o el botón de abajo. */}
                  <th scope="row" className={active[0] === r ? 'number current' : 'number'} onClick={() => move(r, active[1])}>
                    {isNew ? '+' : offset + r + 1}
                  </th>
                  {visible.map((i) => {
                    const c = columns[i]
                    const changed = !isNew && !!updates[r] && c.name in updates[r]
                    const unset = isNew && !(c.name in row)
                    const value = changed ? updates[r][c.name] : row[c.name]
                    const here = active[0] === r && active[1] === i
                    if (here && editing) {
                      return (
                        <td key={c.name} className="editing">
                          {isJson(c, value)
                            ? <JsonEditor value={unset ? '' : value} column={c} onDone={finish} />
                            : <CellEditor value={unset ? '' : value} column={c} onDone={finish} />}
                        </td>
                      )
                    }
                    const follow = c.references && typeof value === 'string' && !unset ? c.references : null
                    return (
                      <td
                        key={c.name}
                        data-cell={`${r}:${i}`}
                        tabIndex={here ? 0 : -1}
                        className={[changed && 'changed', (unset || value === null) && 'null', typeof value === 'object' && value && 'binary', follow && 'linked'].filter(Boolean).join(' ') || undefined}
                        title={unset ? 'Valor por omisión' : changed ? `Antes: ${show(row[c.name])}` : follow ? `${show(value)} · Ctrl+Enter abre la fila en ${follow.table}` : show(value)}
                        onFocus={() => setActive([r, i])}
                        onDoubleClick={() => { setActive([r, i]); if (canEdit(r, i)) setEditing(true) }}
                      >
                        {unset ? 'omisión' : value === '' ? <span className="blank">(vacío)</span> : <span className="value">{show(value)}</span>}
                        {follow && (
                          <button
                            type="button"
                            className="follow"
                            tabIndex={-1}
                            aria-label={`Abrir ${follow.table} donde ${follow.column} es ${value}`}
                            onClick={(e) => { e.stopPropagation(); onFollow(follow, value as string) }}
                            onDoubleClick={(e) => e.stopPropagation()}
                          >
                            <Icon name="follow" />
                          </button>
                        )}
                      </td>
                    )
                  })}
                </tr>
              )
            })}
          </tbody>
        </table>
        {!page && (busy || !started.current) && <p className="empty">Cargando filas…</p>}
        {page && all.length === 0 && <p className="empty">No hay filas{filters.length > 0 && ' con estos filtros'}.</p>}
      </div>

      {editable && (
        <div className="grid-bar">
          {picked.length > 0 && (
            <>
              <span className="hint">{picked.length === 1 ? '1 fila elegida' : `${count(picked.length)} filas elegidas`}</span>
              <button className="link" onClick={() => setPicked([])}>Quitar selección</button>
            </>
          )}
          <span className="push" />
          <button disabled={busy} onClick={() => { setInserts([...inserts, {}]) }}><Icon name="add" />Agregar fila</button>
          <button className="danger-quiet" disabled={busy || !all.length} title="Supr" onClick={() => toggleRows(marked)}>
            {marked.length > 1
              ? keeping ? <><Icon name="rollback" />Conservar {count(marked.length)} filas</> : <><Icon name="delete" />Borrar {count(marked.length)} filas</>
              : all.length > 0 && active[0] >= rows ? <><Icon name="close" />Quitar fila nueva</>
              : keeping ? <><Icon name="rollback" />Conservar fila {offset + active[0] + 1}</>
              : <><Icon name="delete" />{all.length ? `Borrar fila ${offset + active[0] + 1}` : 'Borrar fila'}</>}
          </button>
          <button disabled={!changes || busy} onClick={discard}>Descartar</button>
          <button className="primary" disabled={!changes || busy} onClick={apply}>Aplicar{changes > 0 && ` (${changes})`}…</button>
        </div>
      )}
    </section>
  )
}

/** Qué columnas se ven. Se recuerda por tabla, solo en esta computadora. */
function ColumnsMenu({ columns, concealed, onChange }: { columns: api.GridColumn[]; concealed: string[]; onChange: (names: string[]) => void }) {
  const [open, setOpen] = useState(false)
  const box = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const outside = (e: PointerEvent) => { if (!box.current?.contains(e.target as Node)) setOpen(false) }
    addEventListener('pointerdown', outside)
    return () => removeEventListener('pointerdown', outside)
  }, [open])
  const hiddenCount = columns.filter((c) => concealed.includes(c.name)).length
  const shown = columns.length - hiddenCount
  return (
    <div className="columns-menu" ref={box} onKeyDown={(e) => { if (e.key === 'Escape' && open) { e.stopPropagation(); setOpen(false) } }}>
      <button aria-expanded={open} aria-haspopup="true" disabled={!columns.length} onClick={() => setOpen(!open)}>
        <Icon name="columns" />Columnas{hiddenCount > 0 && ` (${hiddenCount} ocultas)`}
      </button>
      {open && (
        <fieldset className="popover">
          <legend className="sr-only">Columnas a la vista</legend>
          {columns.map((c) => {
            const on = !concealed.includes(c.name)
            return (
              <label key={c.name} className="check">
                {/* Siempre queda al menos una. */}
                <input type="checkbox" checked={on} disabled={on && shown === 1} autoFocus={c === columns[0]} onChange={() => onChange(on ? [...concealed, c.name] : concealed.filter((n) => n !== c.name))} />
                <span>{c.name}</span> <small>{c.kind}</small>
              </label>
            )
          })}
          {hiddenCount > 0 && <button className="link" onClick={() => onChange([])}>Mostrar todas</button>}
        </fieldset>
      )}
    </div>
  )
}

function CellEditor({ value, column, onDone }: { value: api.Cell; column: api.GridColumn; onDone: (v: api.Cell | undefined, how?: How) => void }) {
  const [text, setText] = useState(typeof value === 'string' ? value : '')
  const done = useRef(false)
  const end = (v: api.Cell | undefined, how: How = 'stay') => {
    if (done.current) return
    done.current = true
    onDone(v, how)
  }
  // Salir sin escribir nada no debe convertir un NULL en texto vacío.
  const result = () => (value === null && text === '' ? undefined : text)
  return (
    <span className="cell-editor">
      <textarea
        autoFocus
        rows={Math.min(6, text.split('\n').length)}
        aria-label={column.name}
        value={text}
        spellCheck={false}
        onChange={(e) => setText(e.target.value)}
        onFocus={(e) => e.currentTarget.select()}
        onBlur={() => end(result(), 'blur')}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); end(result(), 'next') }
          if (e.key === 'Escape') { e.stopPropagation(); end(undefined) }
        }}
      />
      {/* onMouseDown ocurre antes del blur del campo. */}
      <button type="button" tabIndex={-1} title="Dejar vacío" onMouseDown={(e) => { e.preventDefault(); end('') }}>Vacío</button>
      {column.nullable && <button type="button" tabIndex={-1} title="Poner NULL" onMouseDown={(e) => { e.preventDefault(); end(null) }}>NULL</button>}
    </span>
  )
}

/** JSON con resaltado, en un panel junto a la celda. Ctrl+Enter guarda y Esc cancela. */
function JsonEditor({ value, column, onDone }: { value: api.Cell; column: api.GridColumn; onDone: (v: api.Cell | undefined, how?: How) => void }) {
  const original = typeof value === 'string' ? value : ''
  // Se abre con formato: una sola línea larga no se puede leer.
  const [text, setText] = useState(() => { try { return JSON.stringify(JSON.parse(original), null, 2) } catch { return original } })
  const anchor = useRef<HTMLSpanElement>(null)
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null)
  const strict = /json/i.test(column.kind)
  let problem = ''
  try { if (text.trim()) JSON.parse(text) } catch (e) { problem = String(e).replace(/^SyntaxError: /, '') }
  // Una columna JSON rechazaría el texto en el servidor: aquí se avisa antes.
  const blocked = strict && !!problem

  useLayoutEffect(() => {
    const cell = anchor.current!.getBoundingClientRect()
    const [width, height] = [Math.min(620, innerWidth - 16), 320]
    setPlace({
      left: Math.max(8, Math.min(cell.left, innerWidth - width - 8)),
      top: cell.bottom + height + 8 < innerHeight ? cell.bottom + 4 : Math.max(8, cell.top - height - 4),
    })
  }, [])

  // Sin cambios no se toca la celda: el formato del panel no cuenta como edición.
  const save = (how: How = 'stay') => {
    if (blocked) return
    let same = false
    try { same = JSON.stringify(JSON.parse(text)) === JSON.stringify(JSON.parse(original)) } catch { same = text === original }
    onDone(same ? undefined : text, how)
  }
  // Como la celda de texto: hacer clic afuera termina la edición y la conserva.
  const latest = useRef(save)
  latest.current = save
  const panel = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const outside = (e: PointerEvent) => { if (!panel.current?.contains(e.target as Node)) latest.current('blur') }
    addEventListener('pointerdown', outside)
    return () => removeEventListener('pointerdown', outside)
  }, [])
  return (
    <span ref={anchor} className="json-anchor">
      {place && (
        <div
          ref={panel}
          className="json-editor"
          role="dialog"
          aria-label={`Editar ${column.name}`}
          style={place}
          onKeyDown={(e) => {
            if (e.key === 'Escape') { e.stopPropagation(); onDone(undefined) }
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.stopPropagation(); save() }
          }}
        >
          <CodeMirror value={text} onChange={setText} theme={editorTheme} extensions={[json()]} height="240px" autoFocus basicSetup={{ foldGutter: true, highlightActiveLine: true }} />
          <footer>
            {problem ? <span className={strict ? 'failed' : 'hint'} role="status">{strict ? 'JSON no válido' : 'No es JSON válido; se guardará como texto'}: {problem}</span> : <span className="hint">Ctrl+Enter guarda · Esc cancela</span>}
            <span className="push" />
            <button type="button" disabled={!!problem || !text.trim()} onClick={() => setText(JSON.stringify(JSON.parse(text), null, 2))}><Icon name="format" />Dar formato</button>
            {column.nullable && <button type="button" onClick={() => onDone(null)}>NULL</button>}
            <button type="button" onClick={() => onDone(undefined)}>Cancelar</button>
            <button type="button" className="primary" disabled={blocked} onClick={() => save()}>Guardar</button>
          </footer>
        </div>
      )}
    </span>
  )
}
