import { useEffect, useRef, useState } from 'react'
import { confirmed, type SectionProps } from './Admin'
import * as api from './api'
import { EnvBadge } from './design/EnvBadge'
import { Icon } from './design/Icon'
import { OtherConnection } from './OtherConnection'

const tableId = (t: api.TableRef) => `${t.schema}.${t.name}`
const KINDS = { new: 'Falta en el destino', different: 'Distinta', missing: 'Solo en el destino' }

export function Compare(props: SectionProps) {
  const { profile, other, busy, readOnly, tables, attempt, ask, onChanged, onToast } = props
  const [mode, setMode] = useState<'structure' | 'data'>('structure')
  const [found, setFound] = useState<api.Comparison | null>(null)
  const [ids, setIds] = useState<number[]>([])
  const [picked, setPicked] = useState<string[]>([])
  const [data, setData] = useState<api.TableData[] | null>(null)
  const [allowed, setAllowed] = useState<{ table: api.TableRef; column: string }[]>([])
  const [rows, setRows] = useState<number[][]>([])
  const [pair, setPair] = useState<{ table: number; row: number; cells: api.CellPair[] } | null>(null)
  // El detalle queda debajo de la tabla: se lleva a la vista y recibe el foco.
  const detail = useRef<HTMLDivElement>(null)
  useEffect(() => {
    detail.current?.scrollIntoView({ block: 'nearest' })
    detail.current?.focus({ preventScroll: true })
  }, [pair])
  const [plan, setPlan] = useState<api.SchemaPlan | null>(null)
  const [failed, setFailed] = useState<{ error: string; applied: string[] } | null>(null)

  const real = tables.filter((t) => !t.view)
  // En MySQL el esquema es la base, que en cada lado se llama distinto.
  const same = (a: api.TableRef, b: api.TableRef) => a.name === b.name && (a.schema === b.schema || profile.target.engine === 'mysql')
  const shared = other?.tables.filter((t) => !t.view && real.some((r) => same(r, t))) ?? []

  const forget = () => {
    setFound(null)
    setAllowed([])
    setData(null)
    setPlan(null)
    setFailed(null)
    setPair(null)
  }
  const compareStructure = async () => {
    const next = await api.compareStructure()
    setFound(next)
    setPlan(null)
    // Lo que quizá se renombró se decide antes de crear nada.
    const doubtful = next.differences.flatMap((d) => d.replaces)
    setIds(next.differences.filter((d) => !d.destructive && !d.problem && !doubtful.includes(d.id)).map((d) => d.id))
  }
  const compareData = async () => {
    const next = await api.compareData(shared.filter((t) => picked.includes(tableId(t))).map(({ schema, name }) => ({ schema, name })), allowed)
    setData(next)
    setPlan(null)
    setPair(null)
    setRows(next.map((d) => d.rows.flatMap((r, i) => (r.kind === 'missing' ? [] : [i]))))
  }

  const work: api.MigrationWork = mode === 'structure' ? { kind: 'structure', ids } : { kind: 'data', rows: rows.map((r, table) => ({ table, rows: r })) }
  const total = mode === 'structure' ? ids.length : rows.reduce((n, r) => n + r.length, 0)

  const toggle = (d: api.Difference, on: boolean) => {
    setPlan(null)
    if (!on) return setIds(ids.filter((i) => i !== d.id))
    // Renombrar y eliminar lo mismo no pueden ir juntos: gana lo último que se elige.
    const against = found!.differences.filter((x) => x.replaces.includes(d.id)).map((x) => x.id)
    setIds([...ids.filter((i) => !d.replaces.includes(i) && !against.includes(i)), d.id])
  }
  const toggleRows = (table: number, list: number[], on: boolean) => {
    setPlan(null)
    setRows(rows.map((r, i) => (i !== table ? r : on ? [...new Set([...r, ...list])] : r.filter((n) => !list.includes(n)))))
  }

  const run = () =>
    attempt(async () => {
      setFailed(null)
      const result = await confirmed(ask, `Dejar ${profile.name} como ${other!.profile.name}`, (c) => api.migrate(work, c))
      if (!result) return
      const done = result.done as Exclude<api.SchemaApplied, api.Question>
      await onChanged()
      if (done.status === 'failed') setFailed(done)
      else onToast('Migración aplicada.')
      await (mode === 'structure' ? compareStructure() : compareData())
    })

  const list = (title: string, hint: string, all: api.Difference[]) =>
    all.length > 0 && (
      <section>
        <h3>{title} ({all.length})</h3>
        <p className="hint">{hint}</p>
        <ul className="differences">
          {all.map((d) => (
            <li key={d.id}>
              <label className="check">
                <input type="checkbox" disabled={!!d.problem} checked={ids.includes(d.id)} onChange={(e) => toggle(d, e.target.checked)} />
                <span><code>{d.object}</code> {d.text}</span>
              </label>
              {d.problem && <small>{d.problem}</small>}
              {(d.source || d.target) && (
                <details>
                  <summary>Ver los dos lados</summary>
                  <div className="versions">
                    <div><small>Origen</small><pre tabIndex={0}>{d.source ?? 'No existe'}</pre></div>
                    <div><small>Destino</small><pre tabIndex={0}>{d.target ?? 'No existe'}</pre></div>
                  </div>
                </details>
              )}
            </li>
          ))}
        </ul>
      </section>
    )
  const all = found?.differences ?? []

  return (
    <div className="admin-stack">
      <div className="route">
        <section>
          <h3>Origen, como debe quedar</h3>
          <OtherConnection {...props} label="Comparar con" setOther={(o) => { forget(); setPicked([]); props.setOther(o) }} />
        </section>
        <section>
          <h3>Destino, lo que cambiaría</h3>
          <p className="confirm-target"><EnvBadge env={profile.environment} /> <strong>{profile.name}</strong> <code>{api.describeTarget(profile.target)}</code></p>
          {readOnly && <p className="hint">Esta conexión está en solo lectura: puedes comparar y guardar el script, no aplicarlo.</p>}
        </section>
      </div>
      {other && (
        <section>
          <p className="buttons">
            <button aria-pressed={mode === 'structure'} onClick={() => { setMode('structure'); setPlan(null); setFailed(null) }}>Estructura</button>
            <button aria-pressed={mode === 'data'} onClick={() => { setMode('data'); setPlan(null); setFailed(null) }}>Datos</button>
          </p>
          <p className="hint">Comparar solo lee en ambos lados.</p>
          {mode === 'data' && (
            <>
              <div className="check-grid">
                {shared.map((t) => (
                  <label key={tableId(t)} className="check">
                    <input type="checkbox" checked={picked.includes(tableId(t))} onChange={(e) => setPicked(e.target.checked ? [...picked, tableId(t)] : picked.filter((p) => p !== tableId(t)))} />
                    {tableId(t)}
                  </label>
                ))}
              </div>
              <p className="hint">Solo aparecen las tablas que existen en los dos lados. Cada servidor lee completas las que elijas.</p>
            </>
          )}
          <p className="buttons">
            <button disabled={busy || (mode === 'data' && !picked.length)} onClick={() => attempt(async () => { setFailed(null); await (mode === 'structure' ? compareStructure() : compareData()) })}>
              <Icon name="compare" />Comparar
            </button>
          </p>
        </section>
      )}
      {mode === 'structure' && found && (
        <>
          {!all.length && <p className="notice"><Icon name="commit" /><span>No hay diferencias de estructura.</span></p>}
          {list('Cambios', 'No quitan nada.', all.filter((d) => !d.destructive && !d.problem))}
          {list('Posibles renombrados', 'Balam no puede saberlo: confírmalo tú. Elegirlo evita crear y eliminar.', all.filter((d) => d.replaces.length > 0))}
          {list('Pueden perder datos o quitar algo', 'Vienen sin marcar.', all.filter((d) => d.destructive && !d.problem && !d.replaces.length))}
          {list('Balam no sabe escribir estos cambios', 'Hazlos con SQL.', all.filter((d) => d.problem))}
          {found.notes.map((n) => <p key={n} className="hint">{n}</p>)}
        </>
      )}
      {mode === 'data' && data?.map((d, i) => (
        <section key={tableId(d.table)}>
          <h3>{tableId(d.table)}</h3>
          {d.skipped ? <p className="notice warning"><Icon name="warning" /><span>No se comparó. {d.skipped}</span></p> : (
            <p className="hint">
              {api.describeSize(d.counts[0], 'fila', 'filas')} en el origen, {api.describeSize(d.counts[1], 'fila', 'filas')} en el destino.{' '}
              {d.more ? `Hay más diferencias: se muestran ${d.rows.length}. Al aplicarlas, compara otra vez.` : d.rows.length ? `${d.rows.length} con diferencias.` : 'Son iguales.'}
            </p>
          )}
          {d.personal.length > 0 && (
            <div className="notice warning">
              <Icon name="warning" />
              <div>
                <p>El origen es producción y estas columnas parecen personales: no se comparan ni se migran. Marca las que sí quieras y compara otra vez.</p>
                <p className="buttons">
                  {d.personal.map((column) => {
                    const is = (a: { table: api.TableRef; column: string }) => tableId(a.table) === tableId(d.table) && a.column === column
                    return (
                      <label key={column} className="check">
                        <input type="checkbox" checked={allowed.some(is)} onChange={(e) => setAllowed(e.target.checked ? [...allowed, { table: d.table, column }] : allowed.filter((a) => !is(a)))} />
                        {column}
                      </label>
                    )
                  })}
                </p>
              </div>
            </div>
          )}
          {d.compared.length > 0 && <p className="hint">Columnas comparadas, las que se migrarían: {d.compared.join(', ')}.</p>}
          {d.notes.length > 0 && <p className="hint">Sin comparar: {d.notes.join(' ')}</p>}
          {d.rows.length > 0 && (
            <>
              <p className="buttons">
                {(Object.keys(KINDS) as (keyof typeof KINDS)[]).map((kind) => {
                  const of = d.rows.flatMap((r, n) => (r.kind === kind ? [n] : []))
                  return of.length > 0 && (
                    <label key={kind} className="check">
                      <input type="checkbox" checked={of.every((n) => rows[i].includes(n))} onChange={(e) => toggleRows(i, of, e.target.checked)} />
                      {KINDS[kind]} ({of.length}){kind === 'missing' && ': se eliminan'}
                    </label>
                  )
                })}
              </p>
              <div className="scroll" tabIndex={0}>
                <table className="admin-table">
                  <thead><tr><th scope="col">Aplicar</th><th scope="col">{d.key.join(', ')}</th><th scope="col">Diferencia</th><th scope="col">Detalle</th></tr></thead>
                  <tbody>
                    {d.rows.map((r, n) => (
                      <tr key={n}>
                        <td><input type="checkbox" aria-label={`Aplicar ${r.key.join(', ')}`} checked={rows[i].includes(n)} onChange={(e) => toggleRows(i, [n], e.target.checked)} /></td>
                        <td>{r.key.join(', ')}</td>
                        <td>{KINDS[r.kind]}</td>
                        <td><button disabled={busy} aria-label={`Ver la fila ${r.key.join(', ')}`} onClick={() => attempt(async () => setPair({ table: i, row: n, cells: await api.rowPair(i, n) }))}>Ver</button></td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              {pair?.table === i && (
                <div className="scroll" tabIndex={0} ref={detail}>
                  <table className="admin-table">
                    <caption>Fila {d.rows[pair.row].key.join(', ')}</caption>
                    <thead><tr><th scope="col">Columna</th><th scope="col">Origen</th><th scope="col">Destino</th><th scope="col">Igual</th></tr></thead>
                    <tbody>
                      {pair.cells.map((c) => (
                        <tr key={c.column} className={c.same ? undefined : 'odd'}>
                          <td>{c.column}</td><td>{c.source ?? <em>NULL</em>}</td><td>{c.target ?? <em>NULL</em>}</td><td>{c.same ? 'Sí' : 'No'}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </>
          )}
        </section>
      ))}
      {(mode === 'structure' ? all.length > 0 : data?.some((d) => d.rows.length > 0)) && (
        <section>
          <h3>Script ({total})</h3>
          <p className="buttons">
            <button disabled={busy || !total} onClick={() => attempt(async () => setPlan(await api.planMigration(work)))}><Icon name="search" />Ver script</button>
            <button disabled={busy || !total} onClick={() => attempt(async () => { if (await api.saveMigration(work)) onToast('Script guardado.') })}><Icon name="export" />Guardar como archivo</button>
            <button className="primary" disabled={busy || readOnly || !total} onClick={run}><Icon name="run" />Aplicar en {profile.name}</button>
          </p>
          {failed && (
            <div className="error" role="alert">
              <p>{failed.error}</p>
              <p>{failed.applied.length ? `Sí se aplicaron ${api.describeSize(failed.applied.length, 'sentencia', 'sentencias')}: este motor no puede revertir cambios de estructura.` : 'No se aplicó nada.'}</p>
            </div>
          )}
          {plan && (
            <>
              {plan.warnings.map((w) => <p key={w} className="notice warning"><Icon name="warning" /><span>{w}</span></p>)}
              <p className="hint">{plan.atomic ? 'Es todo o nada.' : 'Este motor no puede revertir cambios de estructura: si algo falla a la mitad, lo anterior queda aplicado.'}</p>
              <pre className="scroll" tabIndex={0}>{plan.steps.map((s) => `${s.sql};`).join('\n')}</pre>
            </>
          )}
        </section>
      )}
    </div>
  )
}
