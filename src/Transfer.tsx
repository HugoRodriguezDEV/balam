import { useEffect, useState } from 'react'
import { confirmed, type AdminProps } from './Admin'
import * as api from './api'
import { Icon } from './design/Icon'
import { SureButton } from './design/SureButton'
import { DEFAULT_FORMAT, FormatFields, SeparatorField } from './ExportDialog'

const tableId = (t: api.TableRef) => `${t.schema}.${t.name}`
const CONTENTS: Record<api.Content, string> = { all: 'Estructura y datos', schema: 'Solo estructura', data: 'Solo datos' }
const TOOLS = 'balam.tools'
const today = () => new Date().toLocaleDateString('sv-SE')

export function Transfer(props: AdminProps) {
  const { profile, tables } = props
  const [chosen, setChosen] = useState<string[]>([])
  const real = tables.filter((t) => !t.view)
  const picked = real.filter((t) => chosen.includes(tableId(t)))
  return (
    <div className="admin-columns">
      <fieldset className="table-picker">
        <legend>Tablas ({picked.length || 'todas'})</legend>
        <p className="hint">Sin elegir ninguna, se usan todas.</p>
        <div>
          {real.map((t) => (
            <label key={tableId(t)} className="check">
              <input
                type="checkbox"
                checked={chosen.includes(tableId(t))}
                onChange={(e) => setChosen(e.target.checked ? [...chosen, tableId(t)] : chosen.filter((c) => c !== tableId(t)))}
              />
              {tableId(t)}
            </label>
          ))}
        </div>
      </fieldset>
      <div>
        {profile.target.engine === 'mssql' ? <ServerBackup {...props} /> : <Backup {...props} picked={picked} />}
        {profile.target.engine !== 'mssql' && <Automatic {...props} />}
        <Export {...props} picked={picked.length ? picked : real} />
        <Import {...props} tables={real} />
      </div>
    </div>
  )
}

type Picked = AdminProps & { picked: api.Table[] }
const refs = (tables: api.Table[]): api.TableRef[] => tables.map(({ schema, name }) => ({ schema, name }))

function Backup({ profile, busy, readOnly, picked, attempt, ask, onChanged, onToast }: Picked) {
  const sqlite = profile.target.engine === 'sqlite'
  const [content, setContent] = useState<api.Content>('all')
  const [tools, setTools] = useState(() => localStorage.getItem(TOOLS))
  const extension = sqlite ? 'db' : profile.target.engine === 'postgres' ? 'dump' : 'sql'
  const name = api.databaseName(profile.target).replace(/\.[^.]*$/, '')

  const save = () =>
    attempt(async () => {
      const options = { content: sqlite ? 'all' : content, tables: sqlite ? [] : refs(picked), tools } as const
      const bytes = await api.backup(options, `${name}-${today()}.${extension}`)
      if (bytes !== null) onToast(`Respaldo correcto: ${(bytes / 1024).toLocaleString('es-MX', { maximumFractionDigits: 0 })} KB.`)
    })
  const restore = () =>
    attempt(async () => {
      const path = await api.pickFile()
      if (!path) return
      const done = await confirmed(ask, 'Restaurar en esta base', (c) => api.restore(path, tools, c))
      if (!done) return
      await onChanged()
      onToast('Respaldo restaurado.')
    })

  return (
    <section>
      <h3>Respaldar y restaurar</h3>
      {sqlite ? (
        <p className="hint">Copia la base completa y comprueba que quedó íntegra. Para restaurar, abre la copia como otra conexión.</p>
      ) : (
        <>
          <label>Contenido
            <select value={content} onChange={(e) => setContent(e.target.value as api.Content)}>
              {Object.entries(CONTENTS).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
            </select>
          </label>
          <p className="hint">
            Usa las herramientas oficiales del motor{tools ? <> en <code>{tools}</code></> : ' que estén instaladas'}. {' '}
            <button type="button" className="link" onClick={() => attempt(async () => {
              const folder = await api.pickFolder()
              if (!folder) return
              localStorage.setItem(TOOLS, folder)
              setTools(folder)
            })}>Elegir su carpeta…</button>
            {tools && <button type="button" className="link" onClick={() => { localStorage.removeItem(TOOLS); setTools(null) }}>Buscarlas solas</button>}
          </p>
        </>
      )}
      <p className="buttons">
        <button className="primary" disabled={busy} onClick={save}><Icon name="backup" />Respaldar…</button>
        {!sqlite && <button disabled={busy || readOnly} onClick={restore} title="Solo en una base vacía"><Icon name="restore" />Restaurar aquí…</button>}
      </p>
      <p className="hint">El archivo no va cifrado y solo tu usuario puede leerlo. Restaurar exige una base vacía: nunca escribe encima de datos.</p>
    </section>
  )
}

function Automatic({ profile, busy, attempt, onToast }: AdminProps) {
  const [status, setStatus] = useState<api.AutoStatus | null>(null)
  const [time, setTime] = useState('03:00')
  const [dir, setDir] = useState('')
  const [keep, setKeep] = useState<api.AutoPlan['keep']>({ keep: 'count', n: 7 })
  // Si no se pudo leer, no se finge que no hay plan.
  const [failed, setFailed] = useState(false)
  const load = async () => {
    setFailed(false)
    let all: api.AutoStatus[]
    try {
      all = await api.autoBackups()
    } catch (e) {
      setFailed(true)
      throw e
    }
    const mine = all.find((s) => s.plan.profile === profile.id) ?? null
    setStatus(mine)
    if (!mine) return
    setTime(`${String(mine.plan.hour).padStart(2, '0')}:${String(mine.plan.minute).padStart(2, '0')}`)
    setDir(mine.plan.dir)
    setKeep(mine.plan.keep)
  }
  useEffect(() => void attempt(load), [])
  const save = () =>
    attempt(async () => {
      const [hour, minute] = time.split(':').map(Number)
      await api.saveAutoBackup({ profile: profile.id, dir, hour, minute, keep, tools: localStorage.getItem(TOOLS) })
      onToast('Respaldo programado.')
      await load()
    })
  return (
    <section>
    <form onSubmit={(e) => { e.preventDefault(); void save() }}>
      <h3>Respaldo automático diario</h3>
      {failed && !busy && <p className="notice error" role="alert"><Icon name="error" /><span>No se pudo leer si ya hay un respaldo programado.</span><button type="button" onClick={() => attempt(load)}><Icon name="refresh" />Reintentar</button></p>}
      {status?.problem && <p className="notice warning"><Icon name="warning" /><span>{status.problem}</span></p>}
      {status && <p className="hint">{status.last ? `${status.last.ok ? 'Último correcto' : 'Último intento, fallido'}: ${new Date(status.last.at * 1000).toLocaleString('es-MX')}. ${status.last.ok ? status.last.message : ''}` : 'Programado. Todavía no ha corrido.'}</p>}
      <div className="pair">
        <label>Hora<input type="time" required value={time} onChange={(e) => setTime(e.target.value)} /></label>
        <label>Guardar
          <select value={keep.keep} onChange={(e) => setKeep({ ...keep, keep: e.target.value as 'count' | 'days' })}>
            <option value="count">Los últimos, por cantidad</option>
            <option value="days">Los de los últimos días</option>
          </select>
        </label>
        <label>{keep.keep === 'count' ? 'Cuántos' : 'Días'}<input type="number" required min={1} max={3650} value={keep.n} onChange={(e) => setKeep({ ...keep, n: Number(e.target.value) })} /></label>
      </div>
      <p className="buttons">
        <button type="button" disabled={busy} onClick={() => attempt(async () => setDir((await api.pickFolder()) ?? dir))}>Elegir carpeta…</button>
        {dir && <code>{dir}</code>}
      </p>
      <p className="hint">Respalda la base completa {api.databaseName(profile.target)} aunque Balam esté cerrado, si tu sesión está iniciada y el llavero abierto. Necesita la contraseña guardada en el perfil. El respaldo más nuevo nunca se borra.</p>
      <p className="buttons">
        <button disabled={busy || !dir || failed} title={!dir ? 'Elige la carpeta primero' : undefined}><Icon name="schedule" />{status ? 'Guardar cambios' : 'Programar'}</button>
        {status && <button type="button" disabled={busy} onClick={() => attempt(async () => { try { onToast(`Respaldo correcto: ${await api.runAutoBackup(profile.id)}`) } finally { await load() } })}>Correr ahora</button>}
        {status && (
          <SureButton
            className="danger-quiet push-right"
            disabled={busy}
            title="Dejar de respaldar solo"
            text="Se quita el respaldo diario del programador del sistema. Los archivos que ya se hicieron se quedan."
            action="Dejar de respaldar"
            onConfirm={() => attempt(async () => { await api.stopAutoBackup(profile.id); onToast('Ya no se respaldará solo. Los archivos hechos se quedan.'); await load() })}
          >
            Dejar de respaldar
          </SureButton>
        )}
      </p>
    </form>
    </section>
  )
}

function ServerBackup({ profile, busy, readOnly, attempt, ask, onToast }: AdminProps) {
  const base = api.databaseName(profile.target)
  const [name, setName] = useState(`${base}-${today()}.bak`)
  const [path, setPath] = useState('')
  const [database, setDatabase] = useState(`${base}_restaurada`)
  return (
    <section>
      <h3>Respaldar y restaurar en el servidor</h3>
      <p className="notice warning"><Icon name="warning" /><span>SQL Server guarda la copia en <strong>su</strong> disco, no en esta computadora.</span></p>
      <label>Nombre del archivo<input value={name} onChange={(e) => setName(e.target.value)} spellCheck={false} /></label>
      <p className="buttons">
        <button disabled={busy || readOnly || !name.trim()} onClick={() => attempt(async () => {
          // Un espacio o un salto de línea pegado al final no es parte del nombre.
          const made = await api.backupOnServer(name.trim())
          setPath(made)
          onToast(`Respaldo comprobado: ${made}`)
        })}><Icon name="backup" />Respaldar</button>
      </p>
      <label>Archivo en el servidor<input value={path} onChange={(e) => setPath(e.target.value)} spellCheck={false} /></label>
      <label>Base nueva<input value={database} onChange={(e) => setDatabase(e.target.value)} spellCheck={false} /></label>
      <p className="buttons">
        <button disabled={busy || readOnly || !path.trim() || !database.trim()} onClick={() => attempt(async () => {
          const done = await confirmed(ask, 'Restaurar en una base nueva', (c) => api.restoreOnServer(path.trim(), database.trim(), c))
          if (done) onToast(`Se creó la base ${database.trim()}.`)
        })}><Icon name="restore" />Restaurar en una base nueva</button>
      </p>
    </section>
  )
}

function Export({ profile, busy, picked, attempt, onToast }: Picked) {
  const [format, setFormat] = useState<api.Format>(DEFAULT_FORMAT)
  const [content, setContent] = useState<api.Content>('all')
  return (
    <section>
      <h3>Exportar tablas</h3>
      <FormatFields engine={profile.target.engine} value={format} onChange={setFormat} />
      {format.format === 'sql' && (
        <>
          <label>Contenido
            <select value={content} onChange={(e) => setContent(e.target.value as api.Content)}>
              {Object.entries(CONTENTS).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
            </select>
          </label>
          <p className="hint">Incluye tablas, índices y relaciones. No incluye vistas, funciones, triggers ni permisos.</p>
        </>
      )}
      <p className="buttons">
        <button disabled={busy || !picked.length} onClick={() => attempt(async () => {
          const rows = await api.exportTables(refs(picked), format, content)
          if (rows !== null) onToast(`Exportado: ${api.describeSize(rows, 'fila', 'filas')} de ${api.describeSize(picked.length, 'tabla', 'tablas')}.`)
        })}>
          <Icon name="export" />{format.format === 'csv' || format.format === 'json' ? 'Elegir una carpeta vacía…' : 'Elegir dónde guardar…'}
        </button>
      </p>
    </section>
  )
}

function Import({ busy, readOnly, tables, attempt, ask, onChanged, onText, onToast }: AdminProps) {
  const [file, setFile] = useState<{ path: string; source: api.FileSource } | null>(null)
  const [preview, setPreview] = useState<api.ImportPreview | null>(null)
  const [target, setTarget] = useState('')
  const [columns, setColumns] = useState<api.Column[]>([])
  /** Columna del archivo → columna de la tabla; vacío es no importarla. */
  const [mapping, setMapping] = useState<Record<string, string>>({})
  const [skip, setSkip] = useState(false)
  const [report, setReport] = useState<api.ImportReport | null>(null)

  const match = (from: string[], to: api.Column[]) =>
    Object.fromEntries(from.map((f) => [f, to.find((c) => c.name.toLowerCase() === f.trim().toLowerCase())?.name ?? '']))

  async function read(path: string, source: api.FileSource) {
    setReport(null)
    setFile({ path, source })
    setPreview(null)
    const next = await api.previewImport(path, source)
    setPreview(next)
    setMapping(match(next.columns, columns))
  }
  const open = () =>
    attempt(async () => {
      const path = await api.pickFile()
      if (!path) return
      const kind = path.split('.').pop()!.toLowerCase()
      await read(path, kind === 'json' ? { format: 'json' } : kind === 'xlsx' ? { format: 'xlsx' } : { format: 'csv', separator: ',' })
    })
  const choose = (id: string) => {
    setTarget(id)
    setReport(null)
    const table = tables.find((t) => tableId(t) === id)
    return attempt(async () => {
      const found = table ? await api.listColumns({ schema: table.schema, name: table.name }) : []
      setColumns(found)
      if (preview) setMapping(match(preview.columns, found))
    })
  }
  const used = Object.entries(mapping).filter(([, to]) => to)
  const repeated = new Set(used.map(([, to]) => to)).size < used.length
  const missing = columns.filter((c) => !c.nullable && !used.some(([, to]) => to === c.name))

  const run = () =>
    attempt(async () => {
      const table = tables.find((t) => tableId(t) === target)!
      const request = {
        ...file!,
        table: { schema: table.schema, name: table.name },
        mapping: used.map(([from, to]) => ({ from, to })),
        skip_rejected: skip,
      }
      const result = await confirmed(ask, `Importar a ${target}`, (c) => api.importData(request, c))
      if (!result) return
      setReport(result.done)
      await onChanged()
      if (!result.done.rolled_back) onToast(`Importado: ${api.describeSize(result.done.inserted, 'fila', 'filas')}.${result.done.open ? ' Falta confirmar la transacción.' : ''}`)
    })

  return (
    <section>
      <h3>Importar</h3>
      <p className="buttons">
        <button disabled={busy} onClick={open}><Icon name="import" />CSV, JSON o Excel…</button>
        <button disabled={busy} onClick={() => attempt(async () => { const sql = await api.openScript(); if (sql) onText(sql) })} title="Se abre en el editor para que lo revises antes de ejecutarlo">
          <Icon name="document" />Script SQL…
        </button>
      </p>
      {file && <p><code>{file.path}</code></p>}
      {file?.source.format === 'csv' && (
        <SeparatorField value={file.source.separator} onChange={(separator) => void attempt(() => read(file.path, { format: 'csv', separator }))} />
      )}
      {file && !preview && <p className="empty">{busy ? 'Leyendo archivo…' : 'No se pudo leer el archivo. Revisa el error de arriba o elige otro.'}</p>}
      {preview && (
        <>
          <label>Tabla de destino
            <select value={target} onChange={(e) => void choose(e.target.value)}>
              <option value="">Elige una tabla</option>
              {tables.map((t) => <option key={tableId(t)}>{tableId(t)}</option>)}
            </select>
          </label>
          <div className="scroll">
            <table className="admin-table">
              <thead>
                <tr>
                  {preview.columns.map((c) => (
                    <th key={c} scope="col">
                      {c || '(sin nombre)'}
                      <select aria-label={`Columna de destino para ${c}`} value={mapping[c] ?? ''} disabled={!columns.length} onChange={(e) => setMapping({ ...mapping, [c]: e.target.value })}>
                        <option value="">No importar</option>
                        {columns.map((o) => <option key={o.name} value={o.name}>{o.name} ({o.kind})</option>)}
                      </select>
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {preview.rows.map((row, i) => (
                  <tr key={i}>{row.map((cell, j) => <td key={j}>{cell === null ? <em>NULL</em> : cell}</td>)}</tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="hint">Se muestran las primeras {preview.rows.length} filas. Una celda vacía se importa como NULL; en CSV, <code>""</code> es texto vacío.</p>
          {repeated && <p className="error" role="alert">Dos columnas del archivo van a la misma columna de la tabla.</p>}
          {target && missing.length > 0 && <p className="hint">Sin valor del archivo y no admiten NULL: {missing.map((c) => c.name).join(', ')}. Solo funciona si tienen un valor por omisión.</p>}
          <label className="check">
            <input type="checkbox" checked={skip} onChange={(e) => setSkip(e.target.checked)} />
            Omitir las filas rechazadas y guardar el resto. Sin marcar, es todo o nada.
          </label>
          <p className="buttons">
            <button disabled={busy || readOnly || !target || !used.length || repeated} onClick={run}><Icon name="import" />Importar</button>
            {/* Un botón desactivado dice qué falta. */}
            {!target ? <span className="hint">Elige la tabla de destino.</span> : !used.length ? <span className="hint">Asigna al menos una columna.</span> : readOnly ? <span className="hint">La sesión es de solo lectura.</span> : null}
          </p>
        </>
      )}
      {report && (
        <div role="status">
          <p className={report.rejected ? 'notice warning' : undefined}>
            {report.rejected > 0 && <Icon name="warning" />}
            <span>
              {report.rolled_back ? 'No se guardó nada. ' : `Se guardaron ${api.describeSize(report.inserted, 'fila', 'filas')}. `}
              {report.rejected > 0 && `El servidor rechazó ${api.describeSize(report.rejected, 'fila', 'filas')}${report.examples.length < report.rejected || report.rolled_back && report.rejected >= 100 ? ', o más' : ''}.`}
            </span>
          </p>
          {report.examples.length > 0 && (
            <ul className="rejected">{report.examples.map((r) => <li key={r.row}><strong>Fila {r.row.toLocaleString('es-MX')}:</strong> {r.error}</li>)}</ul>
          )}
        </div>
      )}
    </section>
  )
}
