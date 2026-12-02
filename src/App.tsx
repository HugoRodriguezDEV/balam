import { MySQL, PostgreSQL, SQLite, sql } from '@codemirror/lang-sql'
import { Prec } from '@codemirror/state'
import { EditorView, keymap } from '@codemirror/view'
import CodeMirror from '@uiw/react-codemirror'
import { useMemo, useRef, useState } from 'react'
import * as api from './api'
import { ConfirmDialog } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { editorTheme } from './editorTheme'
import { Profiles } from './Profiles'
import { Results } from './Results'
import { SettingsButton } from './Settings'
import { Splitter } from './Splitter'

const DIALECTS = { postgres: PostgreSQL, mysql: MySQL, sqlite: SQLite }
const RUN_KEY = navigator.platform.startsWith('Mac') ? '⌘ ↵' : 'Ctrl ↵'
const count = (n: number, one: string, many: string) => `${n.toLocaleString('es-MX')} ${n === 1 ? one : many}`

type Pending = api.Question & { sql: string }

const QUESTIONS: Record<api.Risk, string> = {
  read: 'Confirmar',
  write: 'Esta consulta escribe datos',
  destructive: 'Esta consulta puede borrar o cambiar muchos datos',
  unknown: 'Balam no pudo analizar esta consulta',
}

export function App() {
  const [profile, setProfile] = useState<api.Profile | null>(null)
  const [encrypted, setEncrypted] = useState<boolean | null>(null)
  const [readOnly, setReadOnly] = useState(false)
  const [unlocking, setUnlocking] = useState(false)
  const [pending, setPending] = useState<Pending | null>(null)
  const [tables, setTables] = useState<api.Table[]>([])
  const [filter, setFilter] = useState('')
  const [code, setCode] = useState('')
  const [result, setResult] = useState<api.QueryResult | null>(null)
  const [elapsed, setElapsed] = useState(0)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [sidebar, setSidebar] = useState(240)
  const [editor, setEditor] = useState(40)
  const engine = profile?.target.engine

  async function attempt(action: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      await action()
    } catch (e) {
      setError(String(e))
    } finally {
      setBusy(false)
    }
  }

  async function connected(next: api.Profile, isEncrypted: boolean | null) {
    setProfile(next)
    setEncrypted(isEncrypted)
    setReadOnly(next.read_only)
    setError('')
    await refresh()
  }

  const disconnect = () =>
    attempt(async () => {
      setProfile(null)
      setPending(null)
      setTables([])
      setFilter('')
      setResult(null)
      await api.disconnect()
    })

  const run = (sql = code, confirmation: api.Confirmation | null = null) =>
    attempt(async () => {
      if (!engine || !sql.trim()) return
      const start = performance.now()
      try {
        const answer = await api.execute(sql, confirmation)
        if (answer.status === 'done') setResult(answer)
        else setPending({ ...answer, sql })
      } catch (e) {
        setResult(null)
        throw e
      } finally {
        setElapsed(performance.now() - start)
      }
    })

  const unlock = (typed: string) => {
    setUnlocking(false)
    return attempt(async () => {
      await api.allowWrites(typed)
      setReadOnly(false)
    })
  }

  const refresh = () => attempt(async () => setTables(await api.listTables()))

  // El atajo se registra una sola vez y siempre llama a la versión actual de `run`.
  const latestRun = useRef(run)
  latestRun.current = run
  const extensions = useMemo(
    () => [
      EditorView.contentAttributes.of({ 'aria-label': 'Editor SQL' }),
      Prec.highest(keymap.of([{ key: 'Mod-Enter', run: () => (void latestRun.current(), true) }])),
      sql({
        dialect: DIALECTS[engine ?? 'postgres'],
        schema: Object.fromEntries(tables.map((t) => [t.name, []])),
      }),
    ],
    [engine, tables],
  )

  const schemas = useMemo(() => {
    const groups = new Map<string, api.Table[]>()
    for (const t of tables) {
      if (!t.name.toLowerCase().includes(filter.trim().toLowerCase())) continue
      groups.set(t.schema, [...(groups.get(t.schema) ?? []), t])
    }
    return [...groups]
  }, [tables, filter])

  if (!profile) return <Profiles onConnected={connected} />
  const where = api.describeTarget(profile.target)

  function openTable({ schema, name }: api.Table) {
    const quote = (id: string) =>
      engine === 'mysql' ? `\`${id.replaceAll('`', '``')}\`` : `"${id.replaceAll('"', '""')}"`
    const query = `SELECT * FROM ${quote(schema)}.${quote(name)} LIMIT 100;`
    setCode((current) => (current.trim() ? `${current.trimEnd()}\n\n${query}` : query))
  }

  return (
    <div className="app" data-env={profile.environment} style={{ gridTemplateColumns: `${sidebar}px 1px minmax(0, 1fr)` }}>
      <header className="topbar">
        <Mark />
        <h1>Balam</h1>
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
        <SettingsButton />
        <button onClick={disconnect} disabled={busy}><Icon name="disconnect" />Desconectar</button>
        <button className="primary" onClick={() => run()} disabled={busy || !code.trim()}>
          <Icon name="run" />Ejecutar <kbd>{RUN_KEY}</kbd>
        </button>
      </header>

      <nav aria-label="Tablas">
        <div className="search">
          <input
            type="search"
            aria-label="Filtrar tablas"
            placeholder="Filtrar tablas"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
          <button className="square" onClick={refresh} disabled={busy} aria-label="Actualizar tablas" title="Actualizar tablas">
            <Icon name="refresh" />
          </button>
        </div>
        <div className="tree">
          {schemas.map(([schema, items]) => (
            <section key={schema}>
              <h2 title={schema}>{schema}</h2>
              <ul>
                {items.map((t) => (
                  <li key={t.name}>
                    <button onClick={() => openTable(t)} title={`Escribir SELECT de ${t.name}`}>
                      <Icon name="table" /><span>{t.name}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ))}
          {schemas.length === 0 && (
            <p className="empty">{tables.length ? 'Ninguna tabla coincide.' : 'Esta base no tiene tablas.'}</p>
          )}
        </div>
      </nav>

      <Splitter
        label="Ancho del panel de tablas"
        orientation="vertical"
        value={sidebar}
        min={180}
        max={420}
        step={20}
        onChange={setSidebar}
        fromPointer={(e) => e.clientX}
      />

      <main style={{ gridTemplateRows: `${editor}% 1px minmax(0, 1fr)` }}>
        <CodeMirror
          className="editor"
          height="100%"
          theme={editorTheme}
          value={code}
          onChange={setCode}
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
          {error && <pre className="error" role="alert">{error}</pre>}
          {result && <Results result={result} />}
          {!result && !error && <p className="empty">Aquí verás los resultados. Ejecuta con <kbd>{RUN_KEY}</kbd></p>}
        </section>
      </main>

      <footer className="status" role="status">
        {busy ? (
          'Trabajando…'
        ) : error ? (
          <span className="failed">Error</span>
        ) : result ? (
          <>
            <span>
              {result.columns.length
                ? count(result.rows.length, 'fila', 'filas')
                : count(result.rows_affected, 'fila afectada', 'filas afectadas')}
            </span>
            {result.truncated && <span className="warn">Hay más filas; se muestran las primeras</span>}
            <span>{Math.round(elapsed).toLocaleString('es-MX')} ms</span>
          </>
        ) : (
          'Listo'
        )}
        <span className="end">{count(tables.length, 'tabla', 'tablas')}</span>
      </footer>

      <ConfirmDialog
        open={!!pending}
        title={pending ? QUESTIONS[pending.risk] : ''}
        env={profile.environment}
        target={where}
        sql={pending?.sql ?? ''}
        action="Ejecutar"
        typeToConfirm={pending?.type_name ?? undefined}
        onCancel={() => setPending(null)}
        onConfirm={(typed) => {
          const { sql, token } = pending!
          setPending(null)
          void run(sql, { token, typed })
        }}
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
    </div>
  )
}
