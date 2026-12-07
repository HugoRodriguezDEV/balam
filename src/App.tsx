import { MSSQL, MySQL, PostgreSQL, SQLite, sql as sqlLanguage, type SQLNamespace } from '@codemirror/lang-sql'
import { Prec } from '@codemirror/state'
import { EditorView, keymap } from '@codemirror/view'
import { getCurrentWindow } from '@tauri-apps/api/window'
import CodeMirror from '@uiw/react-codemirror'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Admin } from './Admin'
import * as api from './api'
import { ConfirmDialog, Dialog, verb } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { Tabs } from './design/Tabs'
import { Toast, type Message } from './design/Toast'
import { editorTheme } from './editorTheme'
import { Explorer } from './Explorer'
import { ExportDialog } from './ExportDialog'
import { formatSql } from './format'
import { Grid } from './Grid'
import { FavoritesDialog, HistoryDialog } from './Library'
import { PlanView } from './PlanView'
import { MongoView } from './MongoView'
import { Profiles } from './Profiles'
import { RedisView } from './RedisView'
import { Results } from './Results'
import { SettingsButton } from './Settings'
import { Splitter } from './Splitter'
import { Structure } from './Structure'

const DIALECTS = { postgres: PostgreSQL, mysql: MySQL, mssql: MSSQL, sqlite: SQLite }
const RUN_KEY = navigator.platform.startsWith('Mac') ? '⌘ ↵' : 'Ctrl ↵'
const QUERY = 'query'
const STRUCTURE = 'structure'
const ADMIN = 'admin'
const NO_TX: api.Transaction = { state: 'none', seconds: 0, manual: false }
const tabId = (t: api.Table) => `${t.schema}.${t.name}`
/** Lo que tarde menos que esto no muestra Cancelar ni «trabajando»: no parpadea nada. */
const SLOW_MS = 400

function stored(key: string, fallback: number) {
  try {
    const value = Number(localStorage.getItem(key))
    return Number.isFinite(value) && value > 0 ? value : fallback
  } catch {
    return fallback
  }
}
function store(key: string, value: number) {
  try { localStorage.setItem(key, String(value)) } catch { /* sin almacenamiento, no pasa nada */ }
}

type Asked = api.Question & { title?: string; answer: (c: api.Confirmation | null) => void }
const QUESTIONS: Record<api.Risk, string> = {
  read: 'Confirmar',
  write: 'Esto escribe datos',
  destructive: 'Esto puede borrar o cambiar muchos datos',
  unknown: 'Balam no pudo analizar esta consulta',
}

export function App() {
  const [profile, setProfile] = useState<api.Profile | null>(null)
  const [redis, setRedis] = useState<api.RedisProfile | null>(null)
  const [mongo, setMongo] = useState<api.MongoProfile | null>(null)
  const [encrypted, setEncrypted] = useState<boolean | null>(null)
  const [readOnly, setReadOnly] = useState(false)
  const [unlocking, setUnlocking] = useState(false)
  const [asked, setAsked] = useState<Asked | null>(null)
  const [leaving, setLeaving] = useState<(() => void) | null>(null)
  const [tables, setTables] = useState<api.Table[]>([])
  const [columns, setColumns] = useState<api.Column[]>([])
  const [open, setOpen] = useState<api.Table[]>([])
  const [presets, setPresets] = useState<Record<string, { filters: api.Filter[]; n: number }>>({})
  const [tab, setTab] = useState(QUERY)
  const [dirty, setDirty] = useState<string[]>([])
  const [code, setCode] = useState('')
  const [result, setResult] = useState<api.QueryResult | null>(null)
  const [plan, setPlan] = useState<api.Plan | null>(null)
  const [structure, setStructure] = useState<{ id: string } | 'all' | null>(null)
  const [admin, setAdmin] = useState(false)
  const [ran, setRan] = useState('')
  const [elapsed, setElapsed] = useState(0)
  const [tx, setTx] = useState(NO_TX)
  const [error, setError] = useState('')
  // El error se queda en la pestaña donde ocurrió: no aparece al abrir otra.
  const [errorTab, setErrorTab] = useState(QUERY)
  const [busy, setBusy] = useState(false)
  // Segundos de la acción en curso; `null` mientras sea rápida.
  const [slow, setSlow] = useState<number | null>(null)
  const [selected, setSelected] = useState(false)
  const [loaded, setLoaded] = useState(false)
  const [showPlan, setShowPlan] = useState(true)
  const [toast, setToast] = useState<Message | null>(null)
  const [exporting, setExporting] = useState<{ label: string; source: api.Source }[] | null>(null)
  const [panel, setPanel] = useState<'history' | 'favorites' | null>(null)
  const [sidebar, setSidebar] = useState(() => stored('balam.sidebar', 240))
  const [editor, setEditor] = useState(() => stored('balam.editor', 40))
  const view = useRef<EditorView | null>(null)
  const working = useRef(false)
  const engine = profile?.target.engine
  const closeToast = useCallback(() => setToast(null), [])

  function fail(e: unknown) {
    setError(String(e))
    setErrorTab(tab)
  }
  const shownError = errorTab === tab ? error : ''

  async function attempt(action: () => Promise<void>) {
    // Una ref: dos acciones en el mismo render verían `busy` en falso las dos.
    if (working.current) return
    working.current = true
    setBusy(true)
    setError('')
    try {
      await action()
    } catch (e) {
      fail(e)
    } finally {
      working.current = false
      setBusy(false)
    }
  }

  const ask = (question: api.Question & { title?: string }) =>
    new Promise<api.Confirmation | null>((resolve) =>
      setAsked({ ...question, answer: (c) => { setAsked(null); resolve(c) } }),
    )
  const updateTx = async () => setTx(await api.getTransaction())

  async function loadTables() {
    setTables(await api.listTables())
    setLoaded(true)
    // Para autocompletar; si tarda o falla, el editor sigue sirviendo.
    api.listColumns(null).then(setColumns).catch(() => setColumns([]))
  }

  async function connected(next: api.AnyProfile, isEncrypted: boolean | null) {
    setEncrypted(isEncrypted)
    if (api.isRedis(next)) return setRedis(next)
    if (api.isMongo(next)) return setMongo(next)
    setProfile(next as api.Profile)
    setReadOnly(next.read_only)
    setError('')
    setLoaded(false)
    await attempt(async () => { await loadTables(); await updateTx() })
    // Al conectar, lo siguiente casi siempre es escribir.
    view.current?.focus()
  }

  function closeTabs() {
    setOpen([])
    setStructure(null)
    setAdmin(false)
    setDirty([])
    setTab(QUERY)
  }

  const disconnect = () =>
    attempt(async () => {
      setProfile(null)
      setLoaded(false)
      setTables([])
      setColumns([])
      closeTabs()
      setResult(null)
      setPlan(null)
      setTx(NO_TX)
      await api.disconnect()
    })

  /** Lo que se perdería al salir obliga a preguntar. */
  const pending = tx.state !== 'none' || dirty.length > 0
  const guard = (action: () => void) => (pending ? setLeaving(() => action) : action())

  /** Lo seleccionado o, si no hay selección, todo el editor. */
  function chosenSql() {
    const state = view.current?.state
    const range = state?.selection.main
    return range && !range.empty ? state.sliceDoc(range.from, range.to) : code
  }

  const run = () =>
    attempt(async () => {
      const code = chosenSql()
      if (!engine || !code.trim()) return
      let start = performance.now()
      try {
        let answer = await api.execute(code, null)
        if (answer.status === 'needs-confirmation') {
          const confirmation = await ask(answer)
          if (!confirmation) return
          start = performance.now()
          answer = await api.execute(code, confirmation)
        }
        if (answer.status === 'done') {
          setResult(answer)
          setPlan(null)
          setShowPlan(false)
          setRan(code)
        }
      } catch (e) {
        setResult(null)
        setPlan(null)
        throw e
      } finally {
        setElapsed(performance.now() - start)
        await updateTx()
      }
    })

  const explain = (actual: boolean) =>
    attempt(async () => {
      const sql = chosenSql()
      try {
        let answer = await api.explain(sql, actual, null)
        if (answer.status === 'needs-confirmation') {
          const confirmation = await ask({ ...answer, title: 'El plan real sí ejecuta la consulta' })
          if (!confirmation) return
          answer = await api.explain(sql, actual, confirmation)
        }
        if (answer.status === 'done') {
          setPlan(answer)
          setShowPlan(true)
        }
      } catch (e) {
        setPlan(null)
        throw e
      } finally {
        await updateTx()
      }
    })

  function openStructure(table?: api.TableRef) {
    setStructure(table ? { id: tabId({ ...table, view: false }) } : 'all')
    setTab(STRUCTURE)
  }

  const cancel = () => api.cancel().catch(fail)
  const end = (action: () => Promise<void>, text: string) =>
    attempt(async () => {
      try {
        await action()
        setToast({ kind: 'success', text })
      } finally {
        await updateTx()
      }
    })

  const unlock = (typed: string) => {
    setUnlocking(false)
    return attempt(async () => {
      await api.allowWrites(typed)
      setReadOnly(false)
      closeTabs()
      await updateTx()
    })
  }

  const switchDatabase = (name: string) =>
    guard(() => void attempt(async () => {
      await api.switchDatabase(name)
      setProfile({ ...profile!, target: { ...profile!.target, database: name } as api.Target })
      closeTabs()
      setResult(null)
      setLoaded(false)
      await loadTables()
      await updateTx()
    }))

  function formatCode() {
    const editorView = view.current
    if (!editorView || !engine) return
    const { from, to, empty } = editorView.state.selection.main
    const [start, finish] = empty ? [0, editorView.state.doc.length] : [from, to]
    try {
      const insert = formatSql(editorView.state.sliceDoc(start, finish), engine)
      // Una sola transacción del editor: se deshace en un paso.
      editorView.dispatch({ changes: { from: start, to: finish, insert } })
    } catch {
      setToast({ kind: 'warning', text: 'No se pudo dar formato sin riesgo. El SQL quedó igual.' })
    }
  }

  /** Inserta en el cursor, deja lo insertado seleccionado y lo muestra. */
  function addText(text: string) {
    setTab(QUERY)
    const editorView = view.current
    if (!editorView) return setCode((current) => (current.trim() ? `${current.trimEnd()}\n\n${text}` : text))
    const { from, to } = editorView.state.selection.main
    const doc = editorView.state.doc
    // En medio de una línea con texto, lo nuevo va en su propio párrafo.
    const before = from > 0 && doc.sliceString(from - 1, from) !== '\n' ? '\n\n' : ''
    const insert = before + text
    editorView.dispatch({
      changes: { from, to, insert },
      selection: { anchor: from + before.length, head: from + insert.length },
      scrollIntoView: true,
    })
    setTimeout(() => editorView.focus())
  }

  // Como en un navegador: cerrar la pestaña activa lleva a la vecina; cerrar otra no te mueve.
  const tabIds = () => [QUERY, ...(structure ? [STRUCTURE] : []), ...(admin ? [ADMIN] : []), ...open.map(tabId)]
  function closeTab(id: string) {
    const close = () => {
      if (id === tab) {
        const ids = tabIds()
        const i = ids.indexOf(id)
        setTab(ids[i + 1] ?? ids[i - 1] ?? QUERY)
      }
      if (id === ADMIN) setAdmin(false)
      if (id === STRUCTURE) setStructure(null)
      setOpen((all) => all.filter((x) => tabId(x) !== id))
      setDirty((all) => all.filter((x) => x !== id))
    }
    if (dirty.includes(id)) setLeaving(() => close)
    else close()
  }

  /** `filters`: se abre ya filtrada, como al seguir una relación. */
  function openTable(table: api.Table, filters?: api.Filter[]) {
    const id = tabId(table)
    if (!open.some((t) => tabId(t) === id)) setOpen([...open, table])
    if (filters) setPresets((all) => ({ ...all, [id]: { filters, n: (all[id]?.n ?? 0) + 1 } }))
    setTab(id)
  }
  function follow(to: api.Reference, value: string) {
    const table = tables.find((t) => t.schema === to.schema && t.name === to.table) ?? { schema: to.schema, name: to.table, view: false }
    openTable(table, [{ column: to.column, op: 'equals', value }])
  }


  // Los atajos se registran una sola vez y siempre llaman a la versión actual.
  const latest = useRef({ run, formatCode, guard, cancel, busy, tab, closeTab })
  latest.current = { run, formatCode, guard, cancel, busy, tab, closeTab }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Esc también cierra el autocompletado: en ese caso no cancela la consulta.
      if (e.key === 'Escape' && latest.current.busy && !document.querySelector('dialog[open], .cm-tooltip-autocomplete')) void latest.current.cancel()
      // Ctrl+W cierra la pestaña; la de consulta se queda.
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'w' && latest.current.tab !== QUERY && !document.querySelector('dialog[open]')) {
        e.preventDefault()
        latest.current.closeTab(latest.current.tab)
      }
    }
    addEventListener('keydown', onKey)
    const closing = getCurrentWindow().onCloseRequested((e) => {
      e.preventDefault()
      latest.current.guard(() => void getCurrentWindow().destroy())
    })
    return () => {
      removeEventListener('keydown', onKey)
      void closing.then((stop) => stop())
    }
  }, [])

  // Cancelar y el contador aparecen solo si la acción tarda: así un doble clic no cancela lo recién lanzado.
  // Mientras Balam espera tu confirmación, la que espera eres tú: no corre el contador.
  const waiting = busy && !asked
  useEffect(() => {
    if (!waiting) return setSlow(null)
    const started = performance.now()
    const shown = setTimeout(() => setSlow(0), SLOW_MS)
    const ticking = setInterval(() => setSlow(Math.floor((performance.now() - started) / 1000)), 1000)
    return () => { clearTimeout(shown); clearInterval(ticking) }
  }, [waiting])

  useEffect(() => store('balam.sidebar', sidebar), [sidebar])
  useEffect(() => store('balam.editor', editor), [editor])

  // El contador de la transacción abierta avanza solo.
  useEffect(() => {
    if (tx.state === 'none') return
    const timer = setInterval(() => setTx((t) => ({ ...t, seconds: t.seconds + 1 })), 1000)
    return () => clearInterval(timer)
  }, [tx.state])

  const extensions = useMemo(() => {
    const schema: Record<string, Record<string, string[]>> = {}
    for (const t of tables) (schema[t.schema] ??= {})[t.name] = []
    for (const c of columns) schema[c.schema]?.[c.table]?.push(c.name)
    const names = Object.keys(schema)
    return [
      EditorView.contentAttributes.of({ 'aria-label': 'Editor SQL' }),
      EditorView.updateListener.of((u) => { if (u.selectionSet) setSelected(!u.state.selection.main.empty) }),
      Prec.highest(keymap.of([
        { key: 'Mod-Enter', run: () => (void latest.current.run(), true) },
        { key: 'Shift-Alt-f', run: () => (latest.current.formatCode(), true) },
      ])),
      sqlLanguage({
        dialect: DIALECTS[engine ?? 'postgres'],
        schema: schema as SQLNamespace,
        defaultSchema: names.includes('public') ? 'public' : names[0],
      }),
    ]
  }, [engine, tables, columns])

  if (redis) return <RedisView key={redis.id} profile={redis} encrypted={!!encrypted} onClose={() => setRedis(null)} />
  if (mongo) return <MongoView key={mongo.id} profile={mongo} encrypted={!!encrypted} onClose={() => setMongo(null)} />
  if (!profile) return <Profiles onConnected={connected} />
  const where = api.describeTarget(profile.target)
  const manualLabel = tx.manual ? 'Transacciones manuales' : 'Confirma solo'

  return (
    <div className="app" data-env={profile.environment} style={{ gridTemplateColumns: `${sidebar}px 1px minmax(0, 1fr)` }}>
      <header className="topbar">
        <Mark />
        <EnvBadge env={profile.environment} />
        <p className="connection" title={`${api.ENGINES[profile.target.engine]}: ${where}`}>
          <strong>{profile.name}</strong> <span>{where}</span>
        </p>
        {encrypted !== null && (
          <span className={encrypted ? 'tls' : 'tls warn'}><Icon name={encrypted ? 'encrypted' : 'unencrypted'} />{encrypted ? 'Cifrada' : 'Sin cifrar'}</span>
        )}
        {readOnly && (
          <button onClick={() => setUnlocking(true)} disabled={busy} title="Permitir escrituras en esta sesión"><Icon name="read-only" />Solo lectura</button>
        )}
        <button onClick={() => guard(() => void disconnect())} disabled={busy}><Icon name="disconnect" />Desconectar</button>
        <SettingsButton />
        {/* Ejecutar queda aparte de Desconectar, y solo donde tiene sentido. */}
        <span className="run-slot">
          {slow !== null && !asked ? (
            <button onClick={cancel}><Icon name="cancel" />Cancelar <kbd>Esc</kbd></button>
          ) : tab === QUERY && (
            <button className="primary" onClick={run} disabled={busy || !code.trim()} title={selected ? 'Ejecuta solo lo seleccionado' : 'Ejecuta todo el editor'}>
              <Icon name="run" />{selected ? 'Ejecutar selección' : 'Ejecutar'} <kbd>{RUN_KEY}</kbd>
            </button>
          )}
        </span>
      </header>

      <Explorer
        engine={profile.target.engine}
        database={api.databaseName(profile.target)}
        tables={tables}
        loading={!loaded}
        busy={busy}
        onRefresh={() => attempt(loadTables)}
        onDatabase={switchDatabase}
        onOpen={(t) => openTable(t)}
        onStructure={() => openStructure()}
        onAdmin={() => { setAdmin(true); setTab(ADMIN) }}
        onText={addText}
        onError={fail}
      />

      <Splitter
        label="Ancho del explorador"
        orientation="vertical"
        value={sidebar}
        min={180}
        max={420}
        step={20}
        onChange={setSidebar}
        fromPointer={(e) => e.clientX}
      />

      <main className="work">
        <Tabs
          label="Pestañas"
          panelId="work-panel"
          active={tab}
          onSelect={setTab}
          onClose={closeTab}
          closable={(id) => id !== QUERY}
          tabs={[{ id: QUERY, label: 'Consulta' }, ...(structure ? [{ id: STRUCTURE, label: dirty.includes(STRUCTURE) ? 'Estructura •' : 'Estructura' }] : []), ...(admin ? [{ id: ADMIN, label: 'Administración' }] : []), ...open.map((t) => ({ id: tabId(t), label: `${t.name}${dirty.includes(tabId(t)) ? ' •' : ''}` }))]}
        />
        {tab !== QUERY && shownError && <pre className="error" role="alert">{shownError}</pre>}
        <div id="work-panel" role="tabpanel" className="panel">
          <div className="query" hidden={tab !== QUERY} style={{ gridTemplateRows: `auto ${editor}% 1px minmax(0, 1fr)` }}>
            <div className="grid-bar">
              <button onClick={formatCode} disabled={!code.trim()} title={code.trim() ? 'Mayús + Alt + F' : 'Escribe SQL primero'}><Icon name="format" />Dar formato</button>
              <button onClick={() => explain(false)} disabled={busy || !code.trim()} title={code.trim() ? 'Plan estimado: no ejecuta la consulta' : 'Escribe SQL primero'}><Icon name="explain" />Explicar</button>
              {engine !== 'sqlite' && <button onClick={() => explain(true)} disabled={busy || !code.trim()} title={code.trim() ? 'Ejecuta la consulta y mide cada paso' : 'Escribe SQL primero'}>Plan real</button>}
              <button onClick={() => setPanel('history')}><Icon name="history" />Historial</button>
              <button onClick={() => setPanel('favorites')}><Icon name="favorite" />Favoritos</button>
              <span className="push" />
              <button
                disabled={!result?.columns.length}
                title={result?.columns.length ? undefined : 'Ejecuta una consulta con resultados primero'}
                onClick={() => setExporting([
                  { label: 'La consulta completa (la ejecuta de nuevo)', source: { type: 'query', sql: ran } },
                  { label: 'Solo las filas visibles', source: { type: 'visible', result: result! } },
                ])}
              >
                <Icon name="export" />Exportar
              </button>
            </div>
            <CodeMirror
              className="editor"
              height="100%"
              theme={editorTheme}
              value={code}
              onChange={setCode}
              onCreateEditor={(v) => { view.current = v }}
              extensions={extensions}
              placeholder="Escribe SQL o elige una tabla"
              autoFocus
            />
            <Splitter
              label="Alto del editor"
              orientation="horizontal"
              value={editor}
              min={15}
              max={80}
              step={5}
              onChange={setEditor}
              fromPointer={(e) => {
                const box = e.currentTarget.parentElement!.getBoundingClientRect()
                return ((e.clientY - box.top) / box.height) * 100
              }}
            />
            <section className="results" aria-label="Resultados" aria-busy={busy} tabIndex={0}>
              {shownError && <pre className="error" role="alert">{shownError}</pre>}
              {plan && result && (
                <div className="grid-bar switch" role="group" aria-label="Qué mostrar">
                  <button aria-pressed={!showPlan} onClick={() => setShowPlan(false)}>Resultados</button>
                  <button aria-pressed={showPlan} onClick={() => setShowPlan(true)}>Plan</button>
                </div>
              )}
              {plan && (showPlan || !result) ? <PlanView plan={plan} /> : result && <Results result={result} />}
              {!result && !plan && !shownError && (
                slow !== null
                  ? <p className="empty">Ejecutando…</p>
                  : <p className="empty">Aquí verás los resultados. Ejecuta con <kbd>{RUN_KEY}</kbd>; con texto seleccionado, se ejecuta solo eso.</p>
              )}
            </section>
          </div>
          {structure && (
            <Structure
              profile={profile}
              hidden={tab !== STRUCTURE}
              busy={busy}
              readOnly={readOnly}
              focus={structure === 'all' ? null : structure}
              attempt={attempt}
              ask={ask}
              onDirty={(d) => setDirty((all) => [...all.filter((x) => x !== STRUCTURE), ...(d ? [STRUCTURE] : [])])}
              onApplied={async () => { await loadTables(); await updateTx() }}
              onToast={(text) => setToast({ kind: 'success', text })}
              onClose={() => closeTab(STRUCTURE)}
            />
          )}
          {admin && (
            <Admin
              profile={profile}
              hidden={tab !== ADMIN}
              busy={busy}
              readOnly={readOnly}
              tables={tables}
              attempt={attempt}
              ask={ask}
              onChanged={async () => { await loadTables(); await updateTx() }}
              onText={addText}
              onToast={(text) => setToast({ kind: 'success', text })}
              onClose={() => closeTab(ADMIN)}
            />
          )}
          {open.map((t) => {
            const id = tabId(t)
            return (
              <Grid
                key={id}
                table={t}
                hidden={tab !== id}
                busy={busy}
                attempt={attempt}
                ask={ask}
                onDirty={(d) => setDirty((all) => (d ? [...all.filter((x) => x !== id), id] : all.filter((x) => x !== id)))}
                onChanged={updateTx}
                onExport={setExporting}
                onStructure={() => openStructure(t)}
                preset={presets[id]}
                onFollow={follow}
                onSql={addText}
                onClose={() => closeTab(id)}
              />
            )
          })}
        </div>
      </main>

      <footer className="status" role="status">
        {/* Lo rápido no parpadea: el estado cambia solo cuando la espera se nota. */}
        {busy && slow !== null ? (
          slow ? <span>Trabajando · {slow} s · <kbd>Esc</kbd> cancela</span> : 'Trabajando…'
        ) : shownError ? (
          <span className="failed">Error</span>
        ) : result && tab === QUERY ? (
          <>
            <span>
              {result.columns.length
                ? api.describeSize(result.rows.length, 'fila', 'filas')
                : api.describeSize(result.rows_affected, 'fila afectada', 'filas afectadas')}
            </span>
            {result.truncated && <span className="warn">Hay más filas; se muestran las primeras {result.rows.length.toLocaleString('es-MX')}</span>}
            <span>{Math.round(elapsed).toLocaleString('es-MX')} ms</span>
          </>
        ) : (
          'Listo'
        )}
        <span className="end" />
        {tx.state !== 'none' && (
          <>
            <span className={tx.state === 'failed' ? 'failed' : 'warn'}>
              {tx.state === 'failed' ? 'La transacción falló: reviértela' : `Transacción abierta · ${tx.seconds} s`}
            </span>
            {tx.state === 'open' && <button onClick={() => end(api.commit, 'Cambios confirmados.')} disabled={busy}><Icon name="commit" />Confirmar</button>}
            <button onClick={() => end(api.rollback, 'Cambios revertidos.')} disabled={busy}><Icon name="rollback" />Revertir</button>
          </>
        )}
        {!readOnly && tx.state === 'none' && (
          <button
            disabled={busy}
            aria-pressed={tx.manual}
            title={tx.manual ? 'Cada escritura abre una transacción que tú confirmas' : 'Cada sentencia se guarda al ejecutarse'}
            onClick={() => attempt(async () => { await api.setManual(!tx.manual); await updateTx() })}
          >
            {manualLabel}
          </button>
        )}
        <span>{api.describeSize(tables.length, 'tabla', 'tablas')}</span>
      </footer>

      <ConfirmDialog
        open={!!asked}
        title={asked?.title ?? (asked?.commits ? 'Esto confirmará la transacción abierta' : asked ? QUESTIONS[asked.risk] : '')}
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
        sql="Balam abrirá una conexión nueva con permiso de escritura. Se pierden las tablas temporales y lo que haya en una transacción abierta. Dura hasta que te desconectes."
        action="Permitir escrituras"
        typeToConfirm={profile.critical ? api.databaseName(profile.target) : undefined}
        onCancel={() => setUnlocking(false)}
        onConfirm={unlock}
      />
      <Dialog open={!!leaving} title="Hay cambios sin guardar" onClose={() => setLeaving(null)}>
        {dirty.length > 0 && <p>Cambios sin aplicar en: {dirty.map((d) => (d === STRUCTURE ? 'Estructura' : d)).join(', ')}. Se perderán.</p>}
        {tx.state !== 'none' && <p>Hay una transacción abierta. Si sales sin confirmarla, se revierte.</p>}
        <footer>
          <button data-initial-focus onClick={() => setLeaving(null)}>Quedarme</button>
          {tx.state === 'open' && (
            <button onClick={() => { const go = leaving!; setLeaving(null); void attempt(async () => { await api.commit(); await updateTx() ; setTimeout(go) }) }}>
              Confirmar transacción y seguir
            </button>
          )}
          <button
            className="danger"
            onClick={() => {
              const go = leaving!
              setLeaving(null)
              void attempt(async () => { if (tx.state !== 'none') { await api.rollback(); await updateTx() } setTimeout(go) })
            }}
          >
            Descartar y seguir
          </button>
        </footer>
      </Dialog>
      <ExportDialog engine={profile.target.engine} choices={exporting} onClose={() => setExporting(null)} run={(a) => void attempt(a)} onDone={(text) => setToast({ kind: 'success', text })} />
      <HistoryDialog open={panel === 'history'} profile={profile} onClose={() => setPanel(null)} onPick={addText} />
      <FavoritesDialog open={panel === 'favorites'} profile={profile} code={code} onClose={() => setPanel(null)} onPick={addText} />
      <Toast message={toast} onClose={closeToast} />
    </div>
  )
}
