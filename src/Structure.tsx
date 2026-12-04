import { useEffect, useRef, useState } from 'react'
import * as api from './api'
import { Diagram, type ColumnRef, type DiagramHandle } from './Diagram'
import { Dialog } from './design/Dialog'
import { Icon } from './design/Icon'
import { arrange, cardinality, heightOf, tableId, targetId, type Positions } from './layout'
import { ACTIONS, describe, StructureForm, type Editing } from './StructureForms'

type Props = {
  profile: api.Profile
  hidden: boolean
  busy: boolean
  readOnly: boolean
  focus: { id: string } | null
  attempt: (action: () => Promise<void>) => Promise<void>
  ask: (q: api.Question) => Promise<api.Confirmation | null>
  onDirty: (dirty: boolean) => void
  onApplied: () => Promise<void>
  onToast: (text: string) => void
  onClose: () => void
}

function stored(key: string): Positions {
  try {
    return JSON.parse(localStorage.getItem(key) ?? '{}')
  } catch {
    return {}
  }
}

export function Structure(props: Props) {
  const { profile, hidden, busy, readOnly, focus, attempt, ask, onDirty, onApplied, onToast, onClose } = props
  const engine = profile.target.engine
  const key = `balam.diagram.${profile.id}.${api.databaseName(profile.target)}`
  const [saved, setSaved] = useState<api.TableSchema[] | null>(null)
  const [model, setModel] = useState<api.TableSchema[]>([])
  const [changes, setChanges] = useState<api.SchemaChange[]>([])
  const [positions, setPositions] = useState<Positions>({})
  const [list, setList] = useState(false)
  const [filter, setFilter] = useState('')
  const [near, setNear] = useState(false)
  const [selected, setSelected] = useState<string | null>(null)
  const [editing, setEditing] = useState<Editing | null>(null)
  const [review, setReview] = useState<api.SchemaPlan | null>(null)
  const [discarding, setDiscarding] = useState(false)
  const [failed, setFailed] = useState<Extract<api.SchemaApplied, { status: 'failed' }> | null>(null)
  const diagram = useRef<DiagramHandle>(null)

  function place(tables: api.TableSchema[], known: Positions) {
    const missing = tables.filter((t) => !known[tableId(t)])
    if (!missing.length) return known
    // Sin nada acomodado, todas. Si no, las nuevas debajo, sin mover las que ya están.
    if (missing.length === tables.length) return arrange(tables)
    const placed = tables.filter((t) => known[tableId(t)])
    const bottom = Math.max(...placed.map((t) => known[tableId(t)].y + heightOf(t))) + 60
    const left = Math.min(...placed.map((t) => known[tableId(t)].x))
    const fresh = Object.entries(arrange(missing)).map(([id, p]) => [id, { x: p.x + left, y: p.y + bottom }])
    return { ...known, ...Object.fromEntries(fresh) }
  }

  async function show(base: api.TableSchema[], pending: api.SchemaChange[], known = positions) {
    const next = pending.length ? await api.previewSchema(base, pending) : base
    setModel(next)
    setPositions(place(next, known))
  }

  const load = () =>
    attempt(async () => {
      setLoadFailed(false)
      let base: api.TableSchema[]
      try {
        base = await api.getSchema()
      } catch (e) {
        setLoadFailed(true)
        throw e
      }
      setSaved(base)
      await show(base, changes, { ...stored(key), ...positions })
    })

  useEffect(() => void load(), [])
  useEffect(() => onDirty(changes.length > 0), [changes.length > 0])
  useEffect(() => { if (focus) { setSelected(focus.id); setFilter('') } }, [focus])

  // Lo acomodado a mano se puede recuperar después de «Acomodar».
  const [before, setBefore] = useState<Positions | null>(null)
  const [loadFailed, setLoadFailed] = useState(false)

  function keep(next: Positions) {
    setPositions(next)
    // Solo una comodidad: sin espacio, se acomodan de nuevo la próxima vez.
    try { localStorage.setItem(key, JSON.stringify(next)) } catch {}
  }

  const setPending = (next: api.SchemaChange[]) => {
    setChanges(next)
    setFailed(null)
    void show(saved ?? [], next).catch((e) => attempt(() => Promise.reject(e)))
  }
  const add = (more: api.SchemaChange[]) => {
    setEditing(null)
    const rename = more.find((c) => c.type === 'rename-table')
    if (rename) {
      const [old, id] = [tableId(rename.table), `${rename.table.schema}.${rename.to}`]
      const next = { ...positions, [id]: positions[old] }
      setPositions(next)
      setSelected(id)
      setChanges([...changes, ...more])
      return void show(saved ?? [], [...changes, ...more], next)
    }
    setPending([...changes, ...more])
  }

  const apply = () =>
    attempt(async () => {
      let answer = await api.applySchema(changes, null)
      if (answer.status === 'needs-confirmation') {
        // Ya se revisó este mismo SQL. Solo se vuelve a preguntar si cambió o hay que escribir el nombre.
        const seen = answer.sql === review?.sql && !answer.type_name
        setReview(null)
        const confirmation = seen ? { token: answer.token, typed: '' } : await ask(answer)
        if (!confirmation) return
        answer = await api.applySchema(changes, confirmation)
      }
      if (answer.status === 'needs-confirmation') return
      const done = answer.status === 'failed' ? answer.done : changes.map((_, i) => i)
      const left = changes.filter((_, i) => !done.includes(i))
      setChanges(left)
      setFailed(answer.status === 'failed' ? answer : null)
      if (answer.status === 'done') onToast('Estructura actualizada.')
      const base = await api.getSchema()
      setSaved(base)
      await show(base, left)
      await onApplied()
    })

  /** Nada si la tabla o la columna todavía son un cambio pendiente: se comprueba al aplicar. */
  async function check(table: api.TableRef, fk: api.ForeignKey) {
    try {
      return await api.getViolations(table, fk)
    } catch {
      return null
    }
  }

  async function save(png: boolean) {
    const svg = diagram.current!.toSvg()
    if (!png) return (await api.saveDiagram(new TextEncoder().encode(svg))) && onToast('Diagrama guardado.')
    const image = new Image()
    image.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
    await image.decode().catch(() => { throw new Error('El diagrama es demasiado grande para PNG. Usa SVG o muestra menos tablas.') })
    const canvas = document.createElement('canvas')
    // Los navegadores no dibujan lienzos más grandes.
    const scale = Math.min(2, 8000 / Math.max(image.width, image.height))
    canvas.width = Math.round(image.width * scale)
    canvas.height = Math.round(image.height * scale)
    canvas.getContext('2d')!.drawImage(image, 0, 0, canvas.width, canvas.height)
    const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/png'))
    if (!blob) throw new Error('No se pudo crear la imagen.')
    if (await api.saveDiagram(new Uint8Array(await blob.arrayBuffer()))) onToast('Diagrama guardado.')
  }

  const wanted = filter.trim().toLowerCase()
  const current = model.find((t) => tableId(t) === selected) ?? null
  const neighbors = new Set(selected ? [selected] : [])
  for (const t of model)
    for (const k of t.foreign_keys) {
      if (tableId(t) === selected) neighbors.add(targetId(k))
      if (targetId(k) === selected) neighbors.add(tableId(t))
    }
  const shown = model.filter((t) => t.name.toLowerCase().includes(wanted) && (!near || !current || neighbors.has(tableId(t))))
  const editable = !readOnly && !busy
  const link = (from: ColumnRef, to: ColumnRef) =>
    setEditing({ form: 'foreign-key', table: model.find((t) => tableId(t) === from.table)!, column: from.column, target: to.table, refColumn: to.column })
  const schema = current?.schema ?? model[0]?.schema ?? { postgres: 'public', mysql: api.databaseName(profile.target), mssql: 'dbo', sqlite: 'main' }[engine]

  return (
    <div className="structure" hidden={hidden}>
      <div className="grid-bar">
        <input type="search" aria-label="Buscar tablas" placeholder="Buscar tablas" value={filter} onChange={(e) => setFilter(e.target.value)} />
        <button aria-pressed={near} disabled={!current} onClick={() => setNear(!near)}>Solo relacionadas</button>
        <button aria-pressed={list} onClick={() => setList(!list)}>Ver como lista</button>
        {before ? (
          <button onClick={() => { keep(before); setBefore(null) }}><Icon name="rollback" />Deshacer acomodo</button>
        ) : (
          <button onClick={() => { setBefore(positions); keep(arrange(model)) }} disabled={list} title="Reemplaza las posiciones; se puede deshacer">Acomodar</button>
        )}
        <span className="push" />
        <button className="square" onClick={load} disabled={busy} aria-label="Actualizar estructura" title="Actualizar"><Icon name="refresh" /></button>
        <button disabled={list || !shown.length} onClick={() => attempt(async () => void (await save(false)))}><Icon name="export" />SVG</button>
        <button disabled={list || !shown.length} onClick={() => attempt(async () => void (await save(true)))}><Icon name="export" />PNG</button>
        <button disabled={!editable} title={readOnly ? 'La sesión es de solo lectura' : undefined} onClick={() => setEditing({ form: 'table', schema })}><Icon name="add" />Tabla nueva</button>
        <button className="square" onClick={onClose} aria-label="Cerrar estructura" title="Cerrar"><Icon name="close" /></button>
      </div>
      <div className={current ? 'structure-body with-detail' : 'structure-body'}>
        {saved === null ? (
          loadFailed && !busy
            ? <p className="empty">No se pudo leer la estructura. <button onClick={load}><Icon name="refresh" />Reintentar</button></p>
            : <p className="empty">Cargando estructura…</p>
        ) : saved.length === 0 && !model.length ? (
          <p className="empty">Esta base no tiene tablas. Crea la primera con «Tabla nueva».</p>
        ) : list ? (
          <ul className="structure-list" aria-label="Tablas y relaciones">
            {shown.map((t) => (
              <li key={tableId(t)}>
                <button aria-pressed={selected === tableId(t)} onClick={() => setSelected(tableId(t))}><Icon name="table" />{tableId(t)}</button>
                <span className="meta">{api.describeSize(t.columns.length, 'columna', 'columnas')}</span>
                {t.foreign_keys.map((k, i) => {
                  const { many, one } = cardinality(t, k)
                  return <p key={i} className="meta">{k.columns.join(', ')} → {targetId(k)} ({k.ref_columns.join(', ')}) · de {many} a {one}</p>
                })}
              </li>
            ))}
            {!shown.length && <li className="empty">Ninguna tabla coincide.</li>}
          </ul>
        ) : !shown.length ? (
          <p className="empty">Ninguna tabla coincide.</p>
        ) : (
          <Diagram
            ref={diagram}
            tables={shown}
            positions={positions}
            selected={selected}
            editable={editable}
            onMove={(id, to) => { setBefore(null); keep({ ...positions, [id]: to }) }}
            onSelect={setSelected}
            onLink={link}
          />
        )}
        {current && (
          <Detail key={selected} table={current} model={model} engine={engine} editable={editable} production={profile.environment === 'production'} onAdd={add} onEdit={setEditing} onClose={() => { setSelected(null); setNear(false) }} />
        )}
      </div>
      {failed && (
        <div className="notice error" role="alert">
          <Icon name="error" />
          <div>
            <p>{failed.error}</p>
            {failed.applied.length ? <><p>Sí quedó aplicado:</p><ul>{failed.applied.map((s, i) => <li key={i}><code>{s}</code></li>)}</ul></> : <p>No se aplicó ningún cambio.</p>}
          </div>
        </div>
      )}
      {changes.length > 0 && (
        <section className="pending" aria-label="Cambios pendientes">
          <ol>
            {changes.map((c, i) => (
              <li key={i}>
                <span>{describe(c)}</span>
                {/* Los siguientes pueden depender de este: se quitan desde el final. */}
                {i === changes.length - 1 && <button className="link" disabled={busy} onClick={() => setPending(changes.slice(0, -1))}>Deshacer</button>}
              </li>
            ))}
          </ol>
          <span className="push" />
          {/* Lejos de «Revisar SQL»: descartar varios cambios no se deshace. */}
          <button className="danger-quiet" disabled={busy} onClick={() => (changes.length < 2 ? setPending([]) : setDiscarding(true))}>Descartar todo</button>
          <span className="gap" />
          <button className="primary" disabled={!editable} onClick={() => attempt(async () => setReview(await api.planSchema(changes)))}>Revisar SQL ({changes.length})</button>
        </section>
      )}
      <StructureForm editing={editing} engine={engine} production={profile.environment === 'production'} model={model} check={check} onAdd={add} onClose={() => setEditing(null)} />
      <Dialog open={discarding} title={`Descartar ${changes.length} cambios`} onClose={() => setDiscarding(false)}>
        <p>Se pierden todos los cambios pendientes. La base no ha cambiado.</p>
        <footer>
          <button data-initial-focus onClick={() => setDiscarding(false)}>Conservarlos</button>
          <button className="danger" onClick={() => { setDiscarding(false); setPending([]) }}>Descartar</button>
        </footer>
      </Dialog>
      <Dialog open={!!review} title="Cambios de estructura" onClose={() => setReview(null)}>
        <div className="review">
          {review?.warnings.map((w) => <p key={w} className="notice warning"><Icon name="warning" /><span>{w}</span></p>)}
          <p className="hint">
            {review?.atomic
              ? review.steps.some((s) => s.outside)
                ? 'Se aplica todo o nada, salvo los índices CONCURRENTLY, que van al final y por separado.'
                : 'Se aplica todo o nada.'
              : 'Este motor no puede deshacer cambios de estructura.'}
          </p>
          <pre className="confirm-sql" tabIndex={0}>{review?.sql}</pre>
          <footer>
            <button data-initial-focus onClick={() => setReview(null)}>Cancelar</button>
            <button className="danger" disabled={busy} onClick={apply}><Icon name="warning" />Aplicar</button>
          </footer>
        </div>
      </Dialog>
    </div>
  )
}

type DetailProps = {
  table: api.TableSchema
  model: api.TableSchema[]
  engine: api.Engine
  editable: boolean
  production: boolean
  onAdd: (c: api.SchemaChange[]) => void
  onEdit: (e: Editing) => void
  onClose: () => void
}

function Detail({ table, model, engine, editable, production, onAdd, onEdit, onClose }: DetailProps) {
  const at: api.TableRef = { schema: table.schema, name: table.name }
  const remove = (label: string, change: api.SchemaChange) => (
    <button className="square" disabled={!editable} aria-label={label} title={label} onClick={() => onAdd([change])}><Icon name="delete" /></button>
  )
  const incoming = model.flatMap((t) => t.foreign_keys.filter((k) => targetId(k) === tableId(table)).map(() => tableId(t)))
  const size = (n: number) => (n < 1048576 ? `${Math.round(n / 1024)} KB` : `${(n / 1048576).toFixed(1)} MB`)
  return (
    <aside className="detail" aria-label={`Estructura de ${table.name}`}>
      <header>
        <h2 title={tableId(table)}>{table.name}</h2>
        <button className="square" disabled={!editable} aria-label="Renombrar tabla" title="Renombrar tabla" onClick={() => onEdit({ form: 'rename', table })}><Icon name="edit" /></button>
        {remove('Eliminar tabla', { type: 'drop-table', table: at })}
        <button className="square" aria-label="Cerrar detalle" title="Cerrar detalle" onClick={onClose}><Icon name="close" /></button>
      </header>
      <h3>Columnas</h3>
      <ul>
        {table.columns.map((c) => (
          <li key={c.name}>
            <div>
              <code>{c.name}</code>
              <p className="meta">{c.kind}{c.nullable ? '' : ' · no nulo'}{c.default !== null ? ` · ${c.default}` : ''}{c.generated ? ` · ${c.generated}` : ''}</p>
            </div>
            <button
              className="square"
              disabled={!editable || typeof c.generated === 'string'}
              aria-label={`Modificar ${c.name}`}
              title={typeof c.generated === 'string' ? 'Es calculada o de identidad: modifícala con SQL' : `Modificar ${c.name}`}
              onClick={() => onEdit({ form: 'column', table, column: c })}
            >
              <Icon name="edit" />
            </button>
            {remove(`Eliminar ${c.name}`, { type: 'drop-column', table: at, column: c.name })}
          </li>
        ))}
      </ul>
      <button disabled={!editable} onClick={() => onEdit({ form: 'column', table, column: null })}><Icon name="add" />Columna</button>

      <h3>Llave primaria</h3>
      {table.primary_key ? (
        <ul><li><div><code>{table.primary_key.columns.join(', ')}</code></div>{remove('Quitar la llave primaria', { type: 'drop-primary-key', table: at })}</li></ul>
      ) : (
        <p className="meta">No tiene.</p>
      )}
      <button disabled={!editable} onClick={() => onEdit({ form: 'primary-key', table })}><Icon name="primary-key" />{table.primary_key ? 'Cambiar' : 'Crear'}</button>

      <h3>Relaciones</h3>
      <ul>
        {table.foreign_keys.map((k, i) => (
          <li key={i}>
            <div>
              <code>{k.columns.join(', ')} → {targetId(k)}</code>
              {(k.on_delete !== 'no-action' || k.on_update !== 'no-action') && <p className="meta">Al borrar: {ACTIONS[k.on_delete]}. Al cambiar: {ACTIONS[k.on_update]}.</p>}
            </div>
            {remove(`Quitar la relación con ${k.ref_table}`, { type: 'drop-foreign-key', table: at, key: k })}
          </li>
        ))}
      </ul>
      {incoming.length > 0 && <p className="meta">Apuntan aquí: {[...new Set(incoming)].join(', ')}</p>}
      <button disabled={!editable} onClick={() => onEdit({ form: 'foreign-key', table })}><Icon name="foreign-key" />Relación</button>

      <h3>Índices</h3>
      <ul>
        {table.indexes.map((x) => (
          <li key={x.name}>
            <div>
              <code>{x.name}</code>
              <p className="meta">
                {x.columns.map((c) => c.name + (c.desc ? ' ↓' : '')).join(', ')}
                {x.unique && ' · único'}{x.method && ` · ${x.method}`}{x.filter && ` · solo ${x.filter}`}
                {typeof x.bytes === 'number' && ` · ${size(x.bytes)}`}{typeof x.scans === 'number' && ` · ${api.describeSize(x.scans, 'uso', 'usos')}`}
              </p>
              {x.invalid && <p className="notice warning"><Icon name="warning" /><span>Inválido: el motor no lo usa. Elimínalo y créalo otra vez.</span></p>}
            </div>
            {remove(`Eliminar ${x.name}`, { type: 'drop-index', table: at, index: x.name, concurrently: engine === 'postgres' && production && !x.constraint })}
          </li>
        ))}
      </ul>
      <button disabled={!editable} onClick={() => onEdit({ form: 'index', table })}><Icon name="index" />Índice</button>
    </aside>
  )
}
