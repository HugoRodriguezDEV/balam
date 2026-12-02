import { MySQL, PostgreSQL, SQLite, sql } from '@codemirror/lang-sql'
import { Prec } from '@codemirror/state'
import { keymap } from '@codemirror/view'
import CodeMirror from '@uiw/react-codemirror'
import { useMemo, useRef, useState } from 'react'
import * as api from './api'
import { ConnectForm } from './ConnectForm'

const DIALECTS = { postgres: PostgreSQL, mysql: MySQL, sqlite: SQLite }

export function App() {
  const [engine, setEngine] = useState<api.Config['engine'] | null>(null)
  const [tables, setTables] = useState<api.Table[]>([])
  const [code, setCode] = useState('')
  const [result, setResult] = useState<api.QueryResult | null>(null)
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)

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

  const connect = (config: api.Config) =>
    attempt(async () => {
      await api.connect(config)
      setEngine(config.engine)
      setTables(await api.listTables())
    })

  const disconnect = () =>
    attempt(async () => {
      setEngine(null)
      setTables([])
      setResult(null)
      await api.disconnect()
    })

  const run = () =>
    attempt(async () => {
      if (!engine || !code.trim()) return
      setResult(null)
      setResult(await api.execute(code))
    })

  const refresh = () => attempt(async () => setTables(await api.listTables()))

  // El atajo se registra una sola vez y siempre llama a la versión actual de `run`.
  const latestRun = useRef(run)
  latestRun.current = run
  const extensions = useMemo(
    () => [
      Prec.highest(keymap.of([{ key: 'Mod-Enter', run: () => (void latestRun.current(), true) }])),
      sql({
        dialect: DIALECTS[engine ?? 'postgres'],
        schema: Object.fromEntries(tables.map((t) => [t.name, []])),
      }),
    ],
    [engine, tables],
  )

  function openTable({ schema, name }: api.Table) {
    const quote = (id: string) =>
      engine === 'mysql' ? `\`${id.replaceAll('`', '``')}\`` : `"${id.replaceAll('"', '""')}"`
    const query = `SELECT * FROM ${quote(schema)}.${quote(name)} LIMIT 100;`
    setCode((current) => (current.trim() ? `${current.trimEnd()}\n\n${query}` : query))
  }

  return (
    <div className="app">
      <aside>
        <h1>Balam</h1>
        {engine ? (
          <>
            <div className="actions">
              <button onClick={refresh} disabled={busy}>Actualizar</button>
              <button onClick={disconnect} disabled={busy}>Desconectar</button>
            </div>
            <ul>
              {tables.map((t) => (
                <li key={`${t.schema}.${t.name}`}>
                  <button onClick={() => openTable(t)} title={`${t.schema}.${t.name}`}>{t.name}</button>
                </li>
              ))}
            </ul>
            {tables.length === 0 && <p className="muted">Sin tablas</p>}
          </>
        ) : (
          <ConnectForm busy={busy} onConnect={connect} />
        )}
      </aside>
      <main>
        <div className="toolbar">
          <button onClick={run} disabled={busy || !engine}>{busy ? 'Trabajando…' : 'Ejecutar'}</button>
          <span className="muted">Ctrl/Cmd + Enter</span>
        </div>
        <CodeMirror className="editor" height="100%" theme="dark" value={code} onChange={setCode} extensions={extensions} />
        <section className="results">
          {error && <pre className="error" role="alert">{error}</pre>}
          {result && <Results result={result} />}
        </section>
      </main>
    </div>
  )
}

function Results({ result }: { result: api.QueryResult }) {
  if (result.columns.length === 0)
    return <p className="muted">Listo. Filas afectadas: {result.rows_affected}</p>
  return (
    <>
      <p className="muted">
        {result.truncated ? `Solo las primeras ${result.rows.length} filas` : `Filas: ${result.rows.length}`}
      </p>
      <table>
        <thead><tr>{result.columns.map((c, i) => <th key={i}>{c}</th>)}</tr></thead>
        <tbody>
          {result.rows.map((row, i) => (
            <tr key={i}>
              {row.map((cell, j) => <td key={j}>{cell ?? <em className="muted">NULL</em>}</td>)}
            </tr>
          ))}
        </tbody>
      </table>
    </>
  )
}
