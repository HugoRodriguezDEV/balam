import { useCallback, useEffect, useRef, useState } from 'react'
import type { SectionProps } from './Admin'
import * as api from './api'
import { ConfirmDialog } from './design/Dialog'
import { Icon } from './design/Icon'

const EVERY = 5000
const duration = (s: number) => (s < 60 ? `${s.toFixed(1)} s` : s < 3600 ? `${Math.floor(s / 60)} min ${Math.floor(s % 60)} s` : `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`)
const size = (n: number) => (n >= 2 ** 30 ? `${(n / 2 ** 30).toFixed(2)} GB` : n >= 2 ** 20 ? `${(n / 2 ** 20).toFixed(1)} MB` : `${(n / 1024).toFixed(0)} KB`)

/** Quien bloquea, arriba; debajo, quienes lo esperan. Un ciclo se corta al repetirse. */
function tree(sessions: api.Activity[]) {
  const out: { depth: number; session: api.Activity }[] = []
  const seen = new Set<number>()
  const add = (session: api.Activity, depth: number) => {
    if (seen.has(session.id)) return
    seen.add(session.id)
    out.push({ depth, session })
    for (const s of sessions) if (s.blocked_by.includes(session.id)) add(s, depth + 1)
  }
  const blocking = new Set(sessions.flatMap((s) => s.blocked_by))
  for (const s of sessions) if (blocking.has(s.id) && !s.blocked_by.some((b) => sessions.some((x) => x.id === b))) add(s, 0)
  // Lo que quede: un ciclo, o quien bloquea es una sesión que no se puede ver.
  for (const s of sessions) if (s.blocked_by.length) add(s, seen.has(s.id) ? 1 : 0)
  return out
}

export function Monitor({ profile, hidden, readOnly, onToast }: SectionProps) {
  const engine = profile.target.engine
  const [sessions, setSessions] = useState<api.Activity[]>([])
  const [notes, setNotes] = useState<string[]>([])
  const [memory, setMemory] = useState<api.Memory | null>(null)
  const [error, setError] = useState('')
  const [paused, setPaused] = useState(false)
  // Hora de la última lectura buena; `null` mientras no llega la primera.
  const [updated, setUpdated] = useState<Date | null>(null)
  // Con el puntero o el foco en la lista no se redibuja: los botones no se mueven bajo el cursor.
  const [holding, setHolding] = useState(false)
  const [stopping, setStopping] = useState<{ seen: api.Activity; how: 'query' | 'connection' } | null>(null)
  const loading = useRef(false)

  const load = useCallback(async () => {
    // Si el servidor tarda más de 5 segundos no se acumulan preguntas.
    if (loading.current) return
    loading.current = true
    try {
      if (engine !== 'sqlite') {
        const next = await api.getActivity()
        setSessions(next.sessions)
        setNotes(next.notes)
      }
      setMemory(await api.getMemory())
      setError('')
      setUpdated(new Date())
    } catch (e) {
      setError(String(e))
    } finally {
      loading.current = false
    }
  }, [engine])

  useEffect(() => {
    if (paused || hidden || stopping || holding) return
    void load()
    const timer = setInterval(() => void load(), EVERY)
    return () => clearInterval(timer)
  }, [load, paused, hidden, stopping, holding])

  const stop = (typed: string) => {
    const { seen, how } = stopping!
    setStopping(null)
    api.stopSession(seen, how, typed)
      .then(() => { onToast(how === 'query' ? `Consulta de ${seen.id} detenida.` : `Conexión ${seen.id} cerrada.`); return load() })
      .catch((e) => { setError(String(e)); setPaused(true) })
  }

  const waits = tree(sessions)
  const actions = (s: api.Activity) => (
    <span className="buttons">
      {engine !== 'mssql' && <button disabled={readOnly} onClick={() => setStopping({ seen: s, how: 'query' })}>Detener consulta</button>}
      <button className="danger-quiet" disabled={readOnly} title="Revierte su transacción abierta" onClick={() => setStopping({ seen: s, how: 'connection' })}>Cerrar conexión</button>
    </span>
  )

  // Con el puntero o el foco en una lista, no se redibuja: los botones no se mueven bajo el cursor.
  const hold = {
    onPointerEnter: () => setHolding(true),
    onPointerLeave: () => setHolding(false),
    onFocus: () => setHolding(true),
    onBlur: (e: React.FocusEvent<HTMLElement>) => { if (!e.currentTarget.contains(e.relatedTarget)) setHolding(false) },
  }

  return (
    <div className="admin-stack wide">
      <p className="buttons">
        <button aria-pressed={paused} onClick={() => setPaused(!paused)}>{paused ? 'Reanudar' : 'Pausar'}</button>
        <button onClick={() => void load()}><Icon name="refresh" />Actualizar</button>
        <span className="hint" role="status">
          {paused ? 'En pausa.' : holding ? 'En pausa mientras usas la lista.' : 'Se actualiza cada 5 segundos.'}
          {updated && ` Última lectura: ${updated.toLocaleTimeString('es-MX')}.`}
          {error && updated && ' Lo de abajo puede estar desactualizado.'}
        </span>
      </p>
      {error && <pre className="error" role="alert">{error}</pre>}
      {notes.map((n) => <p key={n} className="notice warning"><Icon name="warning" /><span>{n}</span></p>)}
      {readOnly && engine !== 'sqlite' && <p className="hint">En solo lectura no se pueden detener otras sesiones.</p>}

      {engine !== 'sqlite' && (
        <section>
          <h3>Bloqueos</h3>
          {!updated ? <p className="empty">Cargando…</p> : waits.length === 0 ? <p className="hint">Nadie está esperando a nadie.</p> : (
            <ul className="lock-tree" aria-label="Quién bloquea a quién" {...hold}>
              {waits.map(({ depth, session: s }) => (
                <li key={s.id} aria-level={depth + 1} style={{ marginLeft: depth * 24 }}>
                  <p>
                    <strong>{depth === 0 ? 'Bloquea' : 'Espera'}: {s.id}</strong> {s.user} · {s.origin} · {s.state} · {duration(s.seconds)}
                    {s.blocked_by.length > 0 && <> · espera a {s.blocked_by.join(', ')}</>}
                    {s.lock && <> · <code>{s.lock}</code></>}
                  </p>
                  <pre>{s.query || '(sin consulta visible)'}</pre>
                  {actions(s)}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {engine !== 'sqlite' && (
        <section>
          <h3>Conexiones{updated && ` (${sessions.length})`}</h3>
          <div
            className={error && updated ? 'scroll tall stale' : 'scroll tall'}
            {...hold}
          >
            <table className="admin-table">
              <thead><tr><th scope="col">Id</th><th scope="col">Usuario</th><th scope="col">Origen</th><th scope="col">Base</th><th scope="col">Estado</th><th scope="col">Duración</th><th scope="col">Espera</th><th scope="col">Consulta</th><th scope="col">Detener</th></tr></thead>
              <tbody>
                {sessions.map((s) => (
                  <tr key={s.id}>
                    <td>{s.id}</td><td>{s.user}</td><td title={s.origin}>{s.origin}</td><td>{s.database}</td><td>{s.state}</td>
                    <td>{duration(s.seconds)}</td><td>{s.wait}</td><td title={s.query}>{s.query.replace(/\s+/g, ' ')}</td><td>{actions(s)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}

      <section>
        <h3>Memoria</h3>
        {memory?.notes.map((n) => <p key={n} className="hint">{n}</p>)}
        {memory && memory.metrics.length > 0 && (
          <div className="scroll">
            <table className="admin-table">
              <thead><tr><th scope="col">Nombre en el motor</th><th scope="col">Valor</th><th scope="col">Equivale a</th></tr></thead>
              <tbody>{memory.metrics.map((m) => <tr key={m.name}><td>{m.name}</td><td>{m.value}</td><td>{m.bytes !== null && size(m.bytes)}</td></tr>)}</tbody>
            </table>
          </div>
        )}
      </section>

      <ConfirmDialog
        open={!!stopping}
        title={stopping?.how === 'query' ? 'Detener la consulta de otra sesión' : 'Cerrar la conexión de otra sesión'}
        env={profile.environment}
        target={api.describeTarget(profile.target)}
        sql={stopping ? `${stopping.how === 'query' ? '-- La conexión sigue abierta' : '-- Su transacción abierta se revierte'}\n-- ${stopping.seen.id} · ${stopping.seen.user} · ${stopping.seen.origin}\n${stopping.seen.query}` : ''}
        action={stopping?.how === 'query' ? 'Detener consulta' : 'Cerrar conexión'}
        typeToConfirm={profile.critical ? api.databaseName(profile.target) : undefined}
        onCancel={() => setStopping(null)}
        onConfirm={stop}
      />
    </div>
  )
}
