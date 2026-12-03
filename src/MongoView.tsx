import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { confirmed } from './Admin'
import * as api from './api'
import { verb, ConfirmDialog } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { Tabs } from './design/Tabs'
import { Toast, type Message } from './design/Toast'
import { FavoritesDialog, HistoryDialog } from './Library'
import { SettingsButton } from './Settings'

type Asked = api.Question & { title?: string; answer: (c: api.Confirmation | null) => void }
type Found = { docs: api.MongoDoc[]; next: number | null }
/** `whole`: se leyeron documentos completos, así que se pueden editar. */
type Opened = { name: string; view: boolean; found: Found; whole: boolean }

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
  const working = useRef(false)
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
    setCollections([])
    setCollections(await api.mongoCollections(name))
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
  const search = async (of: { name: string; view: boolean }, by = { filter, projection, sort }) => {
    const found = await run(findText(of.name, by.filter, by.projection, by.sort))
    if (found) setOpen({ ...of, found, whole: !by.projection.trim() && !of.view })
  }
  const pickCollection = (c: { name: string; view: boolean }) => attempt(async () => {
    setFilter('')
    setProjection('')
    setSort('')
    setIndexes(null)
    setOpen({ ...c, found: { docs: [], next: null }, whole: false })
    setTab('documents')
    await search(c, { filter: '', projection: '', sort: '' })
  })
  const edit = (change: api.MongoEdit, title: string, done: string) => {
    let ok = false
    return attempt(async () => {
      if (!open || !(await confirmed(ask, title, (c) => api.mongoEdit(db, open.name, change, c)))) return
      ok = true
      setToast({ kind: 'success', text: done })
      await search(open)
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
          <select aria-label="Base" value={db} disabled={busy} onChange={(e) => attempt(() => choose(e.target.value))}>
            {(info?.databases ?? []).map((d) => <option key={d}>{d}</option>)}
          </select>
          <div className="search"><input type="search" aria-label="Buscar colección" placeholder="Buscar colección" value={wanted} onChange={(e) => setWanted(e.target.value)} spellCheck={false} /></div>
        </div>
        <div className="tree">
          <ul>
            {listed.map((c) => (
              <li key={c.name}>
                <button aria-current={open?.name === c.name || undefined} disabled={busy} title={c.name} onClick={() => pickCollection(c)}>
                  <Icon name={c.view ? 'view' : 'table'} /><span>{c.name}</span> {c.view && <small>vista</small>}
                </button>
              </li>
            ))}
          </ul>
          {!listed.length && <p className="empty">{busy ? 'Cargando…' : collections.length ? 'Ninguna colección coincide.' : 'Esta base no tiene colecciones.'}</p>}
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
                {tab === 'documents' && open && (
                  <>
                    <form onSubmit={(e) => { e.preventDefault(); void attempt(() => search(open)) }}>
                      <label>Filtro<input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder={'{ especie: "jaguar" }'} spellCheck={false} autoComplete="off" /></label>
                      <div className="pair">
                        <label>Campos (opcional)<input value={projection} onChange={(e) => setProjection(e.target.value)} placeholder="{ nombre: 1 }" spellCheck={false} autoComplete="off" /></label>
                        <label>Orden (opcional)<input value={sort} onChange={(e) => setSort(e.target.value)} placeholder="{ nombre: 1 }" spellCheck={false} autoComplete="off" /></label>
                      </div>
                      <p className="buttons"><button className="primary" disabled={busy}><Icon name="search" />Buscar</button></p>
                    </form>
                    {!open.whole && !open.view && !!open.found.docs.length && <p className="hint">Con campos elegidos, los documentos están incompletos y no se editan.</p>}
                    <Documents found={open.found} asTable={asTable} busy={busy} locked={!open.whole || readOnly} onMore={() => more(open.found, (found) => setOpen({ ...open, found }))} edit={edit} />
                  </>
                )}
                {tab === 'indexes' && open && (indexes ? <Documents found={{ docs: indexes, next: null }} asTable={false} busy={busy} /> : !busy && <p className="empty">No se pudieron leer los índices.</p>)}
                {tab === 'new' && open && (
                  <form onSubmit={(e) => { e.preventDefault(); void edit({ type: 'insert', text: fresh }, `Insertar en ${open.name}`, 'Documento insertado.').then((ok) => { if (ok) { setFresh('{\n  \n}'); setTab('documents') } }) }}>
                    <label>Documento<textarea rows={14} value={fresh} onChange={(e) => setFresh(e.target.value)} spellCheck={false} /></label>
                    <Types />
                    <p className="buttons"><button className="primary" disabled={busy || readOnly || open.view}><Icon name="add" />Insertar</button></p>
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
        {busy ? 'Trabajando…' : error ? <span className="failed">Error</span> : 'Listo'}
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
    </div>
  )
}

const Types = () => <p className="hint">5 es entero y 5.0 es doble. También NumberLong("5"), NumberDecimal("1.50"), ObjectId("…") e ISODate("2026-01-31T10:00:00Z"). Sin _id, el servidor pone uno.</p>

type DocumentsProps = {
  found: Found
  asTable: boolean
  busy: boolean
  locked?: boolean
  onMore?: () => void
  edit?: (change: api.MongoEdit, title: string, done: string) => Promise<boolean>
}

function Documents({ found: { docs, next }, asTable, busy, locked, onMore, edit }: DocumentsProps) {
  const columns = [...new Set(docs.flatMap((d) => (d.tree.k === 'object' ? d.tree.items.map(([k]) => k) : [])))].slice(0, 100)
  return (
    <>
      {!docs.length && !busy && <p className="empty">Ningún documento.</p>}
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
        <ul className="documents">{docs.map((d, i) => <DocumentItem key={`${i}.${d.text}`} doc={d} busy={busy} locked={locked} edit={edit} />)}</ul>
      )}
      {next !== null && onMore && <p className="buttons"><button disabled={busy} onClick={onMore}><Icon name="more" />Mostrar más</button></p>}
    </>
  )
}

function DocumentItem({ doc, busy, locked, edit }: { doc: api.MongoDoc; busy: boolean } & Pick<DocumentsProps, 'locked' | 'edit'>) {
  const [draft, setDraft] = useState<string | null>(null)
  const { text } = doc
  if (draft !== null && text !== null && edit) {
    return (
      <li>
        <textarea autoFocus aria-label="Documento" rows={Math.min(24, draft.split('\n').length + 1)} value={draft} onChange={(e) => setDraft(e.target.value)} spellCheck={false} />
        <Types />
        <span className="buttons">
          <button className="primary" disabled={busy || draft === text} onClick={() => edit({ type: 'replace', old: text, text: draft }, 'Cambiar el documento', 'Guardado.')}>Guardar</button>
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
          <button disabled={busy || locked} onClick={() => setDraft(text)}>Editar</button>
          <button className="danger-quiet push-right" disabled={busy || locked} onClick={() => edit({ type: 'delete', old: text }, 'Eliminar el documento', 'Documento eliminado.')}><Icon name="delete" />Eliminar</button>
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
