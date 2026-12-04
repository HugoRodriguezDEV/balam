import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { confirmed } from './Admin'
import * as api from './api'
import { verb, ConfirmDialog, Dialog } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { Tabs } from './design/Tabs'
import { Toast, type Message } from './design/Toast'
import { useSlow } from './design/useSlow'
import { FavoritesDialog, HistoryDialog } from './Library'
import { SettingsButton } from './Settings'

type Asked = api.Question & { title?: string; answer: (c: api.Confirmation | null) => void }
type Found = { docs: api.MongoDoc[]; next: number | null }
type By = { filter: string; projection: string; sort: string }
/** `whole`: se leyeron documentos completos, así que se pueden editar. `by`: con qué se buscó. */
type Opened = { name: string; view: boolean; found: Found; whole: boolean; by: By }
type Mark = (id: string, dirty: boolean) => void
const NONE: By = { filter: '', projection: '', sort: '' }
const READ_ONLY = 'Solo lectura: usa «Solo lectura» arriba para permitir escrituras'

/** El salto de línea evita que un comentario del usuario se coma el resto. */
const findText = (name: string, filter: string, projection: string, sort: string) =>
  `db.getCollection(${JSON.stringify(name)}).find(${filter.trim() || '{}'}${projection.trim() ? `\n, ${projection.trim()}` : ''}\n)${sort.trim() ? `.sort(${sort.trim()}\n)` : ''}`

export function MongoView({ profile, encrypted, onClose }: { profile: api.MongoProfile; encrypted: boolean; onClose: () => void }) {
  const [info, setInfo] = useState<Awaited<ReturnType<typeof api.mongoInfo>> | null>(null)
  const [db, setDb] = useState('')
  const [collections, setCollections] = useState<{ name: string; view: boolean }[]>([])
  const [wanted, setWanted] = useState('')
  const [open, setOpen] = useState<Opened | null>(null)
  const [indexes, setIndexes] = useState<api.MongoDoc[] | null>(null)
  const [filter, setFilter] = useState('')
  const [projection, setProjection] = useState('')
  const [sort, setSort] = useState('')
  const [asTable, setAsTable] = useState(false)
  const [tab, setTab] = useState('documents')
  const [fresh, setFresh] = useState('{\n  \n}')
  const [line, setLine] = useState('')
  const [answer, setAnswer] = useState<{ line: string; found: Found } | null>(null)
  const [readOnly, setReadOnly] = useState(profile.read_only)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [asked, setAsked] = useState<Asked | null>(null)
  const [unlocking, setUnlocking] = useState(false)
  const [panel, setPanel] = useState<'history' | 'favorites' | null>(null)
  const [toast, setToast] = useState<Message | null>(null)
  // Qué lista no se pudo cargar: se dice, en vez de mostrarla vacía.
  const [failed, setFailed] = useState<'collections' | 'documents' | null>(null)
  const [leaving, setLeaving] = useState<(() => void) | null>(null)
  const working = useRef(false)
  // Documentos en edición: cambiar de colección o de base no los borra en silencio.
  const drafts = useRef(new Set<string>())
  const mark: Mark = useCallback((key, dirty) => { if (dirty) drafts.current.add(key); else drafts.current.delete(key) }, [])
  const guard = (go: () => void) => (drafts.current.size ? setLeaving(() => go) : go())
  const slow = useSlow(busy && !asked)
  const closeToast = useCallback(() => setToast(null), [])

  async function attempt(action: () => Promise<void>) {
    if (working.current) return
    working.current = true
    setBusy(true)
    setError('')
    try {
      await action()
    } catch (e) {
      setError(String(e))
    } finally {
      working.current = false
      setBusy(false)
    }
  }
  const ask = (question: api.Question & { title?: string }) =>
    new Promise<api.Confirmation | null>((resolve) => setAsked({ ...question, answer: (c) => { setAsked(null); resolve(c) } }))

  const choose = async (name: string) => {
    setDb(name)
    setOpen(null)
    setIndexes(null)
    setAnswer(null)
    setFailed(null)
    try {
      setCollections(await api.mongoCollections(name))
    } catch (e) {
      setCollections([])
      setFailed('collections')
      throw e
    }
  }
  useEffect(() => void attempt(async () => {
    const found = await api.mongoInfo()
    setInfo(found)
    const system = ['admin', 'config', 'local']
    const first = profile.target.database || found.databases.find((d) => !system.includes(d)) || found.databases[0]
    if (first) await choose(first)
  }), [])

  /** `null` si se canceló. */
  const run = async (text: string) => {
    const result = await confirmed(ask, '¿Ejecutar esta operación?', (c) => api.mongoRun(db, text, c))
    return result && result.done.status === 'page' ? result.done : null
  }
  const search = async (of: { name: string; view: boolean }, by: By = { filter, projection, sort }) => {
    setFailed(null)
    try {
      const found = await run(findText(of.name, by.filter, by.projection, by.sort))
      if (found) setOpen({ name: of.name, view: of.view, found, whole: !by.projection.trim() && !of.view, by })
    } catch (e) {
      // Reintentar debe volver a esta colección, no a la anterior.
      setOpen({ name: of.name, view: of.view, found: { docs: [], next: null }, whole: false, by })
      setFailed('documents')
      throw e
    }
  }
  // Los documentos anteriores siguen a la vista hasta que llegan los nuevos: nada parpadea.
  const pickCollection = (c: { name: string; view: boolean }) => guard(() => void attempt(async () => {
    setFilter('')
    setProjection('')
    setSort('')
    setIndexes(null)
    setTab('documents')
    drafts.current.clear()
    await search(c, NONE)
  }))
  const edit = (change: api.MongoEdit, title: string, done: string) => {
    let ok = false
    return attempt(async () => {
      if (!open || !(await confirmed(ask, title, (c) => api.mongoEdit(db, open.name, change, c)))) return
      ok = true
      setToast({ kind: 'success', text: done })
      // Con la misma búsqueda que se ve, no con lo que haya en los campos sin buscar.
      await search(open, open.by)
    }).then(() => ok)
  }
  const more = (found: Found, put: (f: Found) => void) => attempt(async () => {
    const page = await api.mongoMore(found.next!)
    put({ docs: [...found.docs, ...page.docs], next: page.next })
  })
  const pickText = (text: string) => { setTab('console'); setLine(text) }
  const submit = (e: FormEvent) => {
    e.preventDefault()
    void attempt(async () => {
      setAnswer(null)
      const found = await run(line)
      if (!found) return
      setAnswer({ line, found })
      setCollections(await api.mongoCollections(db).catch(() => collections))
    })
  }

  const where = `${db ? `${db} en ` : ''}${info?.name ?? profile.target.host}`
  const listed = collections.filter((c) => c.name.toLowerCase().includes(wanted.trim().toLowerCase()))
  const shown = tab === 'console' ? answer?.found : open?.found

  return (
    <div className="app nosql" data-env={profile.environment}>
      <header className="topbar">
        <Mark />
        <EnvBadge env={profile.environment} />
        <p className="connection" title={`MongoDB: ${where}`}><strong>{profile.name}</strong> <span>{where}</span></p>
        <span className={encrypted ? 'tls' : 'tls warn'}><Icon name={encrypted ? 'encrypted' : 'unencrypted'} />{encrypted ? 'Cifrada' : 'Sin cifrar'}</span>
        {readOnly && <button onClick={() => setUnlocking(true)} disabled={busy || !info} title="Permitir escrituras en esta sesión"><Icon name="read-only" />Solo lectura</button>}
        <SettingsButton />
        <button disabled={busy} onClick={() => attempt(async () => { await api.disconnect(); onClose() })}><Icon name="disconnect" />Desconectar</button>
      </header>

      <nav aria-label="Colecciones">
        <div className="explorer-top">
          <select aria-label="Base" value={db} disabled={busy} onChange={(e) => { const name = e.target.value; guard(() => { drafts.current.clear(); void attempt(() => choose(name)) }) }}>
            {(info?.databases ?? []).map((d) => <option key={d}>{d}</option>)}
          </select>
          <div className="search"><input type="search" aria-label="Buscar colección" placeholder="Buscar colección" value={wanted} onChange={(e) => setWanted(e.target.value)} spellCheck={false} /></div>
        </div>
        <div className="tree">
          <ul>
            {listed.map((c) => (
              <li key={c.name}>
                {/* Sin `disabled`: el foco no se pierde al abrir con Enter; `attempt` ya evita dobles clics. */}
                <button aria-current={open?.name === c.name || undefined} title={c.name} onClick={() => pickCollection(c)}>
                  <Icon name={c.view ? 'view' : 'table'} /><span>{c.name}</span> {c.view && <small>vista</small>}
                </button>
              </li>
            ))}
          </ul>
          {failed === 'collections' && !busy ? (
            <p className="empty">No se pudieron leer las colecciones. <button onClick={() => attempt(() => choose(db))}><Icon name="refresh" />Reintentar</button></p>
          ) : !listed.length && <p className="empty">{busy ? 'Cargando…' : collections.length ? 'Ninguna colección coincide.' : 'Esta base no tiene colecciones.'}</p>}
        </div>
      </nav>

      <main className="work">
        <Tabs label="Pestañas" panelId="mongo-panel" active={tab} onSelect={(next) => {
          setTab(next)
          if (next === 'indexes' && open && !indexes) void attempt(async () => setIndexes(await api.mongoIndexes(db, open.name)))
        }} tabs={[{ id: 'documents', label: 'Documentos' }, { id: 'indexes', label: 'Índices' }, { id: 'new', label: 'Nuevo documento' }, { id: 'console', label: 'Consola' }]} />
        {error && <pre className="error" role="alert">{error}</pre>}
        <div id="mongo-panel" role="tabpanel" className="panel">
          <div className="admin">
            <div className="grid-bar">
              {tab === 'console' && (
                <>
                  <button onClick={() => setPanel('history')}><Icon name="history" />Historial</button>
                  <button onClick={() => setPanel('favorites')}><Icon name="favorite" />Favoritos</button>
                </>
              )}
              {tab !== 'new' && tab !== 'indexes' && (
                <select aria-label="Cómo ver los documentos" value={asTable ? 'table' : 'tree'} onChange={(e) => setAsTable(e.target.value === 'table')}>
                  <option value="tree">Árbol</option>
                  <option value="table">Tabla</option>
                </select>
              )}
              <span>{tab === 'console' ? `Base ${db}` : open ? open.name : 'Ninguna colección'}</span>
            </div>
            <div className="admin-body" tabIndex={0}>
              <div className="admin-stack wide">
                {info?.note && <p className="notice warning"><Icon name="warning" /><span>{info.note}</span></p>}
                {tab !== 'console' && !open && <p className="empty">Elige una colección para verla.</p>}
                {/* Los documentos siguen montados al cambiar de pestaña: una edición abierta no se pierde. */}
                {open && (
                  <div hidden={tab !== 'documents'} className="admin-stack wide">
                    <form onSubmit={(e) => { e.preventDefault(); void attempt(() => search(open)) }}>
                      <label>Filtro<input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder={'{ especie: "jaguar" }'} spellCheck={false} autoComplete="off" /></label>
                      <div className="pair">
                        <label>Campos (opcional)<input value={projection} onChange={(e) => setProjection(e.target.value)} placeholder="{ nombre: 1 }" spellCheck={false} autoComplete="off" /></label>
                        <label>Orden (opcional)<input value={sort} onChange={(e) => setSort(e.target.value)} placeholder="{ nombre: 1 }" spellCheck={false} autoComplete="off" /></label>
                      </div>
                      <p className="buttons"><button className="primary" disabled={busy}><Icon name="search" />Buscar</button></p>
                    </form>
                    {!open.whole && !open.view && !!open.found.docs.length && <p className="hint">Con campos elegidos, los documentos están incompletos y no se editan.</p>}
                    {failed === 'documents' && !busy
                      ? <p className="empty">No se pudieron leer los documentos. <button onClick={() => attempt(() => search(open, open.by))}><Icon name="refresh" />Reintentar</button></p>
                      : <Documents found={open.found} asTable={asTable} busy={busy} locked={!open.whole || readOnly} why={readOnly ? READ_ONLY : !open.whole ? 'Con campos elegidos, el documento está incompleto' : undefined} mark={mark} onMore={() => more(open.found, (found) => setOpen({ ...open, found }))} edit={edit} />}
                  </div>
                )}
                {tab === 'indexes' && open && (indexes ? <Documents found={{ docs: indexes, next: null }} asTable={false} busy={busy} /> : !busy && <p className="empty">No se pudieron leer los índices.</p>)}
                {tab === 'new' && open && (
                  <form onSubmit={(e) => { e.preventDefault(); void edit({ type: 'insert', text: fresh }, `Insertar en ${open.name}`, 'Documento insertado.').then((ok) => { if (ok) { setFresh('{\n  \n}'); setTab('documents') } }) }}>
                    <label>Documento<textarea rows={14} value={fresh} onChange={(e) => setFresh(e.target.value)} spellCheck={false} /></label>
                    <Types />
                    <p className="buttons"><button className="primary" disabled={busy || readOnly || open.view} title={readOnly ? READ_ONLY : open.view ? 'Es una vista: no admite documentos' : undefined}><Icon name="add" />Insertar</button></p>
                  </form>
                )}
                {tab === 'console' && (
                  <>
                    <form onSubmit={submit}>
                      <label>Operación<textarea autoFocus rows={5} value={line} onChange={(e) => setLine(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.currentTarget.form!.requestSubmit() } }} placeholder="db.aves.find({ especie: 'jaguar' }).sort({ nombre: 1 })" spellCheck={false} /></label>
                      <p className="buttons"><button className="primary" disabled={busy || !line.trim() || !db}><Icon name="run" />Ejecutar</button></p>
                      <p className="hint">Entiende las operaciones comunes de mongosh y comandos como {'{ ping: 1 }'}; no ejecuta JavaScript. Balam clasifica cada una y bloquea en solo lectura lo que no conoce.</p>
                    </form>
                    {answer && <Documents found={answer.found} asTable={asTable} busy={busy} onMore={() => more(answer.found, (found) => setAnswer({ ...answer, found }))} />}
                  </>
                )}
              </div>
            </div>
          </div>
        </div>
      </main>

      <footer className="status" role="status">
        {slow ? 'Trabajando…' : error ? <span className="failed">Error</span> : 'Listo'}
        <span className="end" />
        {shown && <span>{api.describeSize(shown.docs.length, 'documento', 'documentos')}{shown.next !== null && ', hay más'}</span>}
      </footer>

      <ConfirmDialog
        open={!!asked}
        title={asked?.title ?? 'Confirmar'}
        env={profile.environment}
        target={where}
        sql={asked?.sql ?? ''}
        action={verb(asked?.title)}
        typeToConfirm={asked?.type_name ?? undefined}
        onCancel={() => asked?.answer(null)}
        onConfirm={(typed) => asked?.answer({ token: asked.token, typed })}
      />
      <ConfirmDialog
        open={unlocking}
        title="Permitir escrituras"
        env={profile.environment}
        target={where}
        sql="Dura hasta que te desconectes."
        action="Permitir escrituras"
        typeToConfirm={profile.critical ? info?.name : undefined}
        onCancel={() => setUnlocking(false)}
        onConfirm={(typed) => { setUnlocking(false); void attempt(async () => { await api.mongoAllowWrites(typed); setReadOnly(false) }) }}
      />
      <HistoryDialog open={panel === 'history'} profile={profile} onClose={() => setPanel(null)} onPick={pickText} />
      <FavoritesDialog open={panel === 'favorites'} profile={profile} code={line} onClose={() => setPanel(null)} onPick={pickText} />
      <Toast message={toast} onClose={closeToast} />
      <Dialog open={!!leaving} title="Hay cambios sin guardar" onClose={() => setLeaving(null)}>
        <p>Estás editando un documento. Se perderá si sigues.</p>
        <footer>
          <button data-initial-focus onClick={() => setLeaving(null)}>Seguir editando</button>
          <button className="danger" onClick={() => { const go = leaving!; setLeaving(null); drafts.current.clear(); go() }}>Descartar cambios</button>
        </footer>
      </Dialog>
    </div>
  )
}

const Types = () => <p className="hint">5 es entero y 5.0 es doble. También NumberLong("5"), NumberDecimal("1.50"), ObjectId("…") e ISODate("2026-01-31T10:00:00Z"). Sin _id, el servidor pone uno.</p>

type DocumentsProps = {
  found: Found
  asTable: boolean
  busy: boolean
  locked?: boolean
  /** Por qué no se puede editar. */
  why?: string
  mark?: Mark
  onMore?: () => void
  edit?: (change: api.MongoEdit, title: string, done: string) => Promise<boolean>
}

function Documents({ found: { docs, next }, asTable, busy, locked, why, mark, onMore, edit }: DocumentsProps) {
  const columns = [...new Set(docs.flatMap((d) => (d.tree.k === 'object' ? d.tree.items.map(([k]) => k) : [])))].slice(0, 100)
  return (
    <>
      {!docs.length && <p className="empty">{busy ? 'Cargando…' : 'Ningún documento.'}</p>}
      {asTable && !!docs.length ? (
        <div className="scroll tall" tabIndex={0}>
          <table className="admin-table">
            <thead><tr>{columns.map((c) => <th key={c} scope="col">{c}</th>)}</tr></thead>
            <tbody>
              {docs.map((d, i) => {
                const cells = new Map(d.tree.k === 'object' ? d.tree.items : [])
                return <tr key={i}>{columns.map((c) => { const text = cells.has(c) ? brief(cells.get(c)!) : ''; return <td key={c} title={text}>{text}</td> })}</tr>
              })}
            </tbody>
          </table>
        </div>
      ) : (
        <ul className="documents">{docs.map((d, i) => <DocumentItem key={`${i}.${d.text}`} id={`${i}`} doc={d} busy={busy} locked={locked} why={why} mark={mark} edit={edit} />)}</ul>
      )}
      {next !== null && onMore && <p className="buttons"><button disabled={busy} onClick={onMore}><Icon name="more" />Mostrar más</button></p>}
    </>
  )
}

function DocumentItem({ id, doc, busy, locked, why, mark, edit }: { id: string; doc: api.MongoDoc; busy: boolean } & Pick<DocumentsProps, 'locked' | 'why' | 'mark' | 'edit'>) {
  const [draft, setDraft] = useState<string | null>(null)
  const { text } = doc
  useEffect(() => { mark?.(id, draft !== null && draft !== text); return () => mark?.(id, false) }, [draft])
  if (draft !== null && text !== null && edit) {
    const save = () => edit({ type: 'replace', old: text, text: draft }, 'Cambiar el documento', 'Guardado.')
    return (
      <li>
        {/* Como en la tabla: Esc cancela y Ctrl+Enter guarda. */}
        <textarea autoFocus aria-label="Documento" rows={Math.min(24, draft.split('\n').length + 1)} value={draft} onChange={(e) => setDraft(e.target.value)} spellCheck={false}
          onKeyDown={(e) => {
            if (e.key === 'Escape') { e.stopPropagation(); setDraft(null) }
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); if (!busy && draft !== text) void save() }
          }} />
        <Types />
        <span className="buttons">
          <button className="primary" disabled={busy || draft === text} title="Ctrl+Enter" onClick={() => void save()}>Guardar</button>
          <button onClick={() => setDraft(null)}>Cancelar</button>
        </span>
      </li>
    )
  }
  return (
    <li>
      <Tree node={doc.tree} open />
      {text === null && <p className="hint">Pesa más de 1 MB: solo se muestra su _id.</p>}
      {edit && text !== null && (
        <span className="buttons">
          <button disabled={busy || locked} title={locked ? why : undefined} onClick={() => setDraft(text)}>Editar</button>
          <button className="danger-quiet push-right" disabled={busy || locked} title={locked ? why : undefined} onClick={() => edit({ type: 'delete', old: text }, 'Eliminar el documento', 'Documento eliminado.')}><Icon name="delete" />Eliminar</button>
        </span>
      )}
    </li>
  )
}

const brief = (n: api.MongoNode) =>
  n.k === 'value' ? n.text : n.k === 'array' ? `[ ${api.describeSize(n.items.length, 'elemento', 'elementos')} ]` : `{ ${api.describeSize(n.items.length, 'campo', 'campos')} }`

function Tree({ node, name, open = false }: { node: api.MongoNode; name?: string; open?: boolean }) {
  const [shown, setShown] = useState(open)
  const label = name !== undefined && <b>{name}: </b>
  if (node.k === 'value') return <div className="node">{label}{node.text}</div>
  const items: [string, api.MongoNode][] = node.k === 'array' ? node.items.map((n, i) => [String(i), n]) : node.items
  return (
    <details className="node" open={shown} onToggle={(e) => { e.stopPropagation(); setShown(e.currentTarget.open) }}>
      <summary>{label}{brief(node)}</summary>
      {shown && items.map(([k, n]) => <Tree key={k} name={k} node={n} />)}
    </details>
  )
}
