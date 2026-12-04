import { useEffect, useRef, useState, type KeyboardEvent } from 'react'
import * as api from './api'
import { Icon } from './design/Icon'

const OPS: Record<api.Op, string> = {
  equals: 'es igual a',
  contains: 'contiene',
  greater: 'es mayor que',
  less: 'es menor que',
  null: 'es NULL',
  'not-null': 'no es NULL',
}
const SIZES = [50, 100, 250, 500]

type Props = {
  table: api.Table
  hidden: boolean
  busy: boolean
  attempt: (action: () => Promise<void>) => Promise<void>
  ask: (q: api.Question) => Promise<api.Confirmation | null>
  onDirty: (dirty: boolean) => void
  onChanged: () => Promise<void>
  onExport: (choices: { label: string; source: api.Source }[]) => void
  onStructure: () => void
  onClose: () => void
}
type Conflict = { mine: api.Values; current: api.Values | null }

const show = (c: api.Cell) => (c === null ? 'NULL' : typeof c === 'string' ? c : c.binary)
const same = (a: api.Cell, b: api.Cell) => JSON.stringify(a) === JSON.stringify(b)

export function Grid({ table, hidden, busy, attempt, ask, onDirty, onChanged, onExport, onStructure, onClose }: Props) {
  const [filters, setFilters] = useState<api.Filter[]>([])
  const [draft, setDraft] = useState<api.Filter[]>([])
  const [sort, setSort] = useState<api.Sort[]>([])
  const [limit, setLimit] = useState(100)
  const [offset, setOffset] = useState(0)
  const [page, setPage] = useState<api.Page | null>(null)
  const [updates, setUpdates] = useState<Record<number, api.Values>>({})
  const [deletes, setDeletes] = useState<number[]>([])
  const [inserts, setInserts] = useState<api.Values[]>([])
  const [active, setActive] = useState<[number, number]>([0, 0])
  const [editing, setEditing] = useState(false)
  const [conflict, setConflict] = useState<Conflict | null>(null)
  const body = useRef<HTMLTableSectionElement>(null)

  const request: api.PageRequest = { table: { schema: table.schema, name: table.name }, filters, sort, limit, offset }
  const changes = Object.keys(updates).filter((i) => !deletes.includes(Number(i))).length + deletes.length + inserts.length
  const editable = page !== null && !page.read_only_reason
  const columns = page?.columns ?? []

  function discard() {
    setUpdates({})
    setDeletes([])
    setInserts([])
    setEditing(false)
    setConflict(null)
  }

  // Si otra acción ocupaba la sesión al abrir la tabla, la carga espera a que termine.
  const started = useRef(false)
  const load = () =>
    attempt(async () => {
      started.current = true
      try {
        setPage(await api.getPage(request))
        discard()
      } finally {
        await onChanged()
      }
    })

  useEffect(() => void load(), [filters, sort, limit, offset])
  useEffect(() => { if (!started.current && !busy) void load() }, [busy])
  useEffect(() => onDirty(changes > 0), [changes > 0])

  // La fila nueva queda al final, fuera de la vista: el foco la lleva a pantalla.
  const added = useRef(0)
  useEffect(() => {
    if (inserts.length > added.current) move(page!.rows.length + inserts.length - 1, 0)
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

  /** Borrar o conservar la fila activa; una fila nueva simplemente se quita. */
  function toggleRow(r: number) {
    const rows = page?.rows.length ?? 0
    if (r >= rows) return setInserts(inserts.filter((_, i) => i !== r - rows))
    setDeletes(deletes.includes(r) ? deletes.filter((d) => d !== r) : [...deletes, r])
  }

  function onKeyDown(e: KeyboardEvent) {
    if (editing) return
    const [r, c] = active
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c') {
      const value = all[r]?.[columns[c]?.name]
      void navigator.clipboard.writeText(value === null || value === undefined ? '' : show(value))
      return
    }
    if (e.key === 'Delete' && editable) toggleRow(r)
    else if (e.key === 'Home') move(r, 0)
    else if (e.key === 'End') move(r, columns.length - 1)
    else if (e.key === 'ArrowUp') move(r - 1, c)
    else if (e.key === 'ArrowDown') move(r + 1, c)
    else if (e.key === 'ArrowLeft') move(r, c - 1)
    else if (e.key === 'ArrowRight') move(r, c + 1)
    else if ((e.key === 'Enter' || e.key === 'F2') && canEdit(r, c)) setEditing(true)
    else return
    e.preventDefault()
  }

  const canEdit = (r: number, c: number) => editable && columns[c]?.editable && !deletes.includes(r)

  /**
   * `next`: se confirmó con Enter, así que se baja a la fila siguiente, como en una hoja de cálculo.
   * `blur`: el foco se fue a otro control; no se le quita.
   */
  function finish(value: api.Cell | undefined, how: 'stay' | 'next' | 'blur' = 'stay') {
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

  const locked = changes > 0 || busy
  const why = changes > 0 ? 'Aplica o descarta los cambios primero' : undefined
  const all = [...(page?.rows ?? []).map((cells) => toValues(cells)), ...inserts]

  return (
    <section className="grid-view" hidden={hidden} aria-label={`Datos de ${table.name}`}>
      <form
        className="grid-bar"
        onSubmit={(e) => { e.preventDefault(); setOffset(0); setFilters(draft) }}
      >
        {draft.map((f, i) => {
          const set = (change: Partial<api.Filter>) => setDraft(draft.map((d, j) => (j === i ? { ...d, ...change } : d)))
          return (
            <span key={i} className="filter">
              <select aria-label="Columna" value={f.column} onChange={(e) => set({ column: e.target.value })}>{columns.map((c) => <option key={c.name}>{c.name}</option>)}</select>
              <select aria-label="Condición" value={f.op} onChange={(e) => set({ op: e.target.value as api.Op })}>
                {(Object.keys(OPS) as api.Op[]).map((op) => <option key={op} value={op}>{OPS[op]}</option>)}
              </select>
              {f.op !== 'null' && f.op !== 'not-null' && <input aria-label="Valor" value={f.value} onChange={(e) => set({ value: e.target.value })} />}
              <button type="button" className="square" aria-label="Quitar filtro" title="Quitar filtro" onClick={() => setDraft(draft.filter((_, j) => j !== i))}><Icon name="close" /></button>
            </span>
          )
        })}
        <button type="button" disabled={!columns.length} onClick={() => setDraft([...draft, { column: columns[0].name, op: 'equals', value: '' }])}><Icon name="filter" />Agregar filtro</button>
        {(draft.length > 0 || filters.length > 0) && (
          // Un filtro escrito pero sin aplicar se nota: lo que ves todavía no lo usa.
          <button disabled={locked} title={why ?? (JSON.stringify(draft) !== JSON.stringify(filters) ? 'Hay cambios en los filtros sin aplicar' : undefined)}>
            Filtrar{JSON.stringify(draft) !== JSON.stringify(filters) && ' •'}
          </button>
        )}
        <span className="push" />
        {!table.view && <button type="button" onClick={onStructure} disabled={busy}><Icon name="schema" />Estructura</button>}
        <button type="button" onClick={() => onExport([
          { label: 'La tabla completa, con estos filtros y orden', source: { type: 'table', request } },
          { label: 'Solo esta página', source: { type: 'visible', result: {
            columns: columns.map((c) => c.name),
            kinds: columns.map((c) => c.kind),
            rows: (page?.rows ?? []).map((r) => r.map((c) => (c === null ? null : show(c)))),
            rows_affected: 0,
            truncated: false,
          } } },
        ])}><Icon name="export" />Exportar</button>
        <button type="button" className="square" disabled={locked} onClick={load} aria-label="Recargar datos" title={why ?? 'Recargar datos'}><Icon name="refresh" /></button>
        <button type="button" onClick={onClose}>Cerrar tabla</button>
      </form>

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
        <table role="grid">
          <thead>
            <tr>
              <th className="number" scope="col"><span className="sr-only">Fila</span></th>
              {columns.map((c) => {
                const index = sort.findIndex((s) => s.column === c.name)
                const s = sort[index]
                return (
                  <th key={c.name} scope="col" aria-sort={s ? (s.desc ? 'descending' : 'ascending') : undefined}>
                    <button disabled={locked} onClick={(e) => toggleSort(c.name, e.shiftKey)} title={why ?? `${c.kind}${c.key ? ', llave' : ''}. Clic ordena; con Mayús, agrega otra columna.`}>
                      {c.key && <Icon name="primary-key" />}{c.name}{s && <span>{s.desc ? '↓' : '↑'}{sort.length > 1 && index + 1}</span>}
                    </button>
                  </th>
                )
              })}
            </tr>
          </thead>
          <tbody ref={body} onKeyDown={onKeyDown}>
            {all.map((row, r) => {
              const rows = page!.rows.length
              const isNew = r >= rows
              const gone = deletes.includes(r)
              return (
                <tr key={isNew ? `new-${r - rows}` : r} className={isNew ? 'added' : gone ? 'removed' : undefined}>
                  {/* El número solo elige la fila; borrar es Supr o el botón de abajo. */}
                  <th scope="row" className={active[0] === r ? 'number current' : 'number'} onClick={() => move(r, active[1])}>
                    {isNew ? '+' : offset + r + 1}
                  </th>
                  {columns.map((c, i) => {
                    const changed = !isNew && !!updates[r] && c.name in updates[r]
                    const unset = isNew && !(c.name in row)
                    const value = changed ? updates[r][c.name] : row[c.name]
                    const here = active[0] === r && active[1] === i
                    return here && editing ? (
                      <td key={c.name} className="editing"><CellEditor value={unset ? '' : value} column={c} onDone={finish} /></td>
                    ) : (
                      <td
                        key={c.name}
                        data-cell={`${r}:${i}`}
                        tabIndex={here ? 0 : -1}
                        className={[changed && 'changed', (unset || value === null) && 'null', typeof value === 'object' && value && 'binary'].filter(Boolean).join(' ') || undefined}
                        title={unset ? 'Valor por omisión' : changed ? `Antes: ${show(row[c.name])}` : show(value)}
                        onFocus={() => setActive([r, i])}
                        onDoubleClick={() => { setActive([r, i]); if (canEdit(r, i)) setEditing(true) }}
                      >
                        {unset ? 'omisión' : value === '' ? <span className="blank">(vacío)</span> : show(value)}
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

      <div className="grid-bar">
        <button disabled={locked || offset === 0} title={why} onClick={() => setOffset(Math.max(0, offset - limit))}>Anterior</button>
        <button disabled={locked || !page?.more} title={why} onClick={() => setOffset(offset + limit)}>Siguiente</button>
        <span className="hint">{page && page.rows.length > 0 && `Filas ${(offset + 1).toLocaleString('es-MX')} a ${(offset + page.rows.length).toLocaleString('es-MX')}`}</span>
        <select aria-label="Filas por página" value={limit} disabled={locked} onChange={(e) => { setOffset(0); setLimit(Number(e.target.value)) }}>
          {SIZES.map((n) => <option key={n} value={n}>{n} por página</option>)}
        </select>
        <span className="push" />
        {editable && (
          <>
            <button disabled={busy} onClick={() => { setInserts([...inserts, {}]) }}><Icon name="add" />Agregar fila</button>
            <button className="danger-quiet" disabled={busy || !all.length} title="Supr" onClick={() => toggleRow(active[0])}>
              {all.length > 0 && active[0] >= (page?.rows.length ?? 0) ? <><Icon name="close" />Quitar fila nueva</> : deletes.includes(active[0]) ? <><Icon name="rollback" />Conservar fila {offset + active[0] + 1}</> : <><Icon name="delete" />{all.length ? `Borrar fila ${offset + active[0] + 1}` : 'Borrar fila'}</>}
            </button>
            <button disabled={!changes || busy} onClick={discard}>Descartar</button>
            <button className="primary" disabled={!changes || busy} onClick={apply}>Aplicar{changes > 0 && ` (${changes})`}…</button>
          </>
        )}
      </div>
    </section>
  )
}

function CellEditor({ value, column, onDone }: { value: api.Cell; column: api.GridColumn; onDone: (v: api.Cell | undefined, how?: 'stay' | 'next' | 'blur') => void }) {
  const [text, setText] = useState(typeof value === 'string' ? value : '')
  const done = useRef(false)
  const end = (v: api.Cell | undefined, how: 'stay' | 'next' | 'blur' = 'stay') => {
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
