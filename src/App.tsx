import { MySQL, PostgreSQL, SQLite, sql } from '@codemirror/lang-sql'
import { Prec } from '@codemirror/state'
import { EditorView, keymap } from '@codemirror/view'
import CodeMirror from '@uiw/react-codemirror'
import { useMemo, useRef, useState } from 'react'
import * as api from './api'
import { ConnectForm, ENGINES } from './ConnectForm'
import { Icon, Mark } from './design/Icon'
import { editorTheme } from './editorTheme'
import { Results } from './Results'
import { SettingsButton } from './Settings'
import { Splitter } from './Splitter'

const DIALECTS = { postgres: PostgreSQL, mysql: MySQL, sqlite: SQLite }
const RUN_KEY = navigator.platform.startsWith('Mac') ? '⌘ ↵' : 'Ctrl ↵'
const count = (n: number, one: string, many: string) => `${n.toLocaleString('es-MX')} ${n === 1 ? one : many}`

function target(config: api.Config) {
  return config.engine === 'sqlite' ? config.path : `${config.database} en ${config.host}:${config.port}`
}

export function App() {
  const [config, setConfig] = useState<api.Config | null>(null)
  const [tables, setTables] = useState<api.Table[]>([])
  const [filter, setFilter] = useState('')
  const [code, setCode] = useState('')
  const [result, setResult] = useState<api.QueryResult | null>(null)
  const [elapsed, setElapsed] = useState(0)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [sidebar, setSidebar] = useState(240)
  const [editor, setEditor] = useState(40)
  const engine = config?.engine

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

  const connect = (next: api.Config) =>
    attempt(async () => {
      await api.connect(next)
      // La contraseña ya está en el núcleo; aquí no hace falta conservarla.
      setConfig(next.engine === 'sqlite' ? next : { ...next, password: '' })
      setTables(await api.listTables())
    })

  const disconnect = () =>
    attempt(async () => {
      setConfig(null)
      setTables([])
      setFilter('')
      setResult(null)
      await api.disconnect()
    })

  const run = () =>
    attempt(async () => {
      if (!engine || !code.trim()) return
      const start = performance.now()
      try {
        setResult(await api.execute(code))
      } catch (e) {
        setResult(null)
        throw e
      } finally {
        setElapsed(performance.now() - start)
      }
    })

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

  if (!config) return <ConnectForm busy={busy} error={error} onConnect={connect} />

  function openTable({ schema, name }: api.Table) {
    const quote = (id: string) =>
      engine === 'mysql' ? `\`${id.replaceAll('`', '``')}\`` : `"${id.replaceAll('"', '""')}"`
    const query = `SELECT * FROM ${quote(schema)}.${quote(name)} LIMIT 100;`
    setCode((current) => (current.trim() ? `${current.trimEnd()}\n\n${query}` : query))
  }

  return (
    <div className="app" style={{ gridTemplateColumns: `${sidebar}px 1px minmax(0, 1fr)` }}>
      <header className="topbar">
        <Mark />
        <h1>Balam</h1>
        <p className="connection" title={target(config)}>
          <strong>{ENGINES[config.engine]}</strong> <span>{target(config)}</span>
        </p>
        <SettingsButton />
        <button onClick={disconnect} disabled={busy}><Icon name="disconnect" />Desconectar</button>
        <button className="primary" onClick={run} disabled={busy || !code.trim()}>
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
    </div>
  )
}
