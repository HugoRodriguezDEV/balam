import { useEffect, useState } from 'react'
import { confirmed, type SectionProps } from './Admin'
import * as api from './api'
import { Icon } from './design/Icon'

const PLAIN = 'LLAVE VISIBLE'
const DAYS = ['dom', 'lun', 'mar', 'mié', 'jue', 'vie', 'sáb']
const KINDS: Record<api.When['every'], string> = { minutes: 'Cada varios minutos', hours: 'Cada varias horas', day: 'Cada día', week: 'Cada semana', month: 'Cada mes', cron: 'Expresión de cron' }
const two = (n: number) => String(n).padStart(2, '0')
const STARTS: { [K in api.When['every']]: Extract<api.When, { every: K }> } = {
  minutes: { every: 'minutes', n: 15 },
  hours: { every: 'hours', n: 1, minute: 0 },
  day: { every: 'day', hour: 3, minute: 0 },
  week: { every: 'week', days: [1], hour: 3, minute: 0 },
  month: { every: 'month', day: 1, hour: 3, minute: 0 },
  cron: { every: 'cron', expression: '0 3 * * *' },
}

/** Solo intervalos parejos y días que todos los meses tienen. */
function WhenFields({ when, set, engine, zone }: { when: api.When; set: (w: api.When) => void; engine: api.Engine; zone: string }) {
  const kinds = (Object.keys(KINDS) as api.When['every'][]).filter((k) => k !== 'cron' || engine === 'postgres')
  const clock = 'hour' in when && (
    <label>Hora ({zone})
      <input type="time" required value={`${two(when.hour)}:${two(when.minute)}`} onChange={(e) => {
        const [hour, minute] = e.target.value.split(':').map(Number)
        if (e.target.value) set({ ...when, hour, minute })
      }} />
    </label>
  )
  return (
    <div className="pair">
      <label>Frecuencia
        <select value={when.every} onChange={(e) => set(STARTS[e.target.value as api.When['every']])}>
          {kinds.map((k) => <option key={k} value={k}>{KINDS[k]}</option>)}
        </select>
      </label>
      {when.every === 'minutes' && (
        <label>Minutos
          <select value={when.n} onChange={(e) => set({ ...when, n: Number(e.target.value) })}>{[1, 2, 5, 10, 15, 20, 30].map((n) => <option key={n}>{n}</option>)}</select>
        </label>
      )}
      {when.every === 'hours' && (
        <>
          <label>Horas
            <select value={when.n} onChange={(e) => set({ ...when, n: Number(e.target.value) })}>{[1, 2, 3, 4, 6, 8, 12].map((n) => <option key={n}>{n}</option>)}</select>
          </label>
          <label>En el minuto
            <input type="number" required min={0} max={59} value={when.minute} onChange={(e) => set({ ...when, minute: Number(e.target.value) })} />
          </label>
        </>
      )}
      {when.every === 'month' && (
        <label>Día, del 1 al 28
          <input type="number" required min={1} max={28} value={when.day} onChange={(e) => set({ ...when, day: Number(e.target.value) })} />
        </label>
      )}
      {clock}
      {when.every === 'week' && (
        <fieldset className="days">
          <legend>{engine === 'mysql' ? 'Día' : 'Días'}</legend>
          {DAYS.map((d, i) => (
            <label key={d} className="check">
              <input
                type={engine === 'mysql' ? 'radio' : 'checkbox'}
                name="day"
                checked={when.days.includes(i)}
                onChange={(e) => set({ ...when, days: engine === 'mysql' ? [i] : e.target.checked ? [...when.days, i] : when.days.filter((x) => x !== i) })}
              />
              {d}
            </label>
          ))}
        </fieldset>
      )}
      {when.every === 'cron' && (
        <label>Minuto, hora, día, mes y día de la semana ({zone})
          <input required value={when.expression} onChange={(e) => set({ ...when, expression: e.target.value })} spellCheck={false} />
        </label>
      )}
    </div>
  )
}

const CALL: api.EdgeCall = { name: '', when: STARTS.day, url: 'https://', body: '{}', secret: '', key: '', accepted: '' }

export function Jobs({ profile, busy, readOnly, attempt, ask, onToast }: SectionProps) {
  const engine = profile.target.engine
  const [found, setFound] = useState<api.Jobs | null>(null)
  const [form, setForm] = useState<'sql' | 'edge' | null>(null)
  const [name, setName] = useState('')
  const [command, setCommand] = useState('')
  const [when, setWhen] = useState<api.When>(STARTS.day)
  const [call, setCall] = useState(CALL)
  const [edge, setEdge] = useState<api.EdgeStatus | null>(null)
  const [responses, setResponses] = useState<api.EdgeResponse[] | null>(null)
  const [runs, setRuns] = useState<{ job: api.Job; list: api.JobRun[] } | null>(null)

  const load = async () => setFound(await api.getJobs())
  useEffect(() => { if (engine !== 'sqlite') void attempt(load) }, [])
  if (engine === 'sqlite') return <p className="hint">SQLite no tiene servidor: no puede correr tareas por su cuenta.</p>

  const change = (c: api.JobChange, title: string, done: string) =>
    attempt(async () => {
      if (!(await confirmed(ask, title, (x) => api.changeJob(c, x)))) return
      setForm(null)
      onToast(done)
      await load()
    })
  const schedule = () =>
    attempt(async () => {
      if (!(await confirmed(ask, 'Programar la llamada', (x) => api.scheduleCall({ ...call, accepted: call.accepted.trim() }, x)))) return
      // La llave no se queda en memoria.
      setCall(CALL)
      setForm(null)
      onToast('Llamada programada.')
      await load()
    })
  const known = !!edge?.secrets.includes(call.secret)
  const why = !found ? 'Espera a que se lean las tareas' : found.missing ? found.missing : undefined

  return (
    <div className="admin-stack wide">
      <section>
        <p className="buttons">
          <button disabled={busy} onClick={() => attempt(load)}><Icon name="refresh" />Actualizar</button>
          <button disabled={busy || readOnly || !found || !!found.missing} title={readOnly ? 'La sesión es de solo lectura' : why} aria-pressed={form === 'sql'} onClick={() => setForm(form === 'sql' ? null : 'sql')}><Icon name="add" />Nueva tarea</button>
          {engine === 'postgres' && (
            <>
              <button disabled={busy} aria-pressed={form === 'edge'} onClick={() => attempt(async () => { setEdge(await api.edgeStatus()); setForm(form === 'edge' ? null : 'edge') })}><Icon name="function" />Llamar una Edge Function</button>
              <button disabled={busy || !found || !!found.missing} title={why} aria-pressed={!!responses} onClick={() => attempt(async () => setResponses(responses ? null : await api.edgeResponses()))}><Icon name="history" />Respuestas HTTP</button>
            </>
          )}
        </p>
        {readOnly && <p className="hint">Esta conexión está en solo lectura: puedes ver las tareas, no cambiarlas.</p>}
        {found?.missing && <p className="notice warning"><Icon name="warning" /><span>{found.missing}</span></p>}
        {found?.notes.map((n) => <p key={n} className="hint">{n}</p>)}
        {!found && <p className="empty">{busy ? 'Cargando…' : <>No se pudieron leer las tareas. <button onClick={() => attempt(load)}><Icon name="refresh" />Reintentar</button></>}</p>}
      </section>

      {form === 'sql' && found && (
        <form onSubmit={(e) => { e.preventDefault(); void change({ type: 'create', name, when, command }, 'Crear la tarea', 'Tarea creada.') }}>
          <h3>Nueva tarea en {api.databaseName(profile.target)}</h3>
          <label>Nombre<input required value={name} onChange={(e) => setName(e.target.value)} /></label>
          <WhenFields when={when} set={setWhen} engine={engine} zone={found.zone} />
          <label>SQL que debe correr
            <textarea required rows={5} value={command} onChange={(e) => setCommand(e.target.value)} spellCheck={false} />
          </label>
          <p className="hint">Corre en el servidor con tus permisos, aunque Balam esté cerrado, y Balam no le aplica sus protecciones.{engine === 'mysql' && ' Para varias sentencias usa BEGIN … END.'}</p>
          <p className="buttons"><button className="primary" disabled={busy}><Icon name="schedule" />Crear tarea</button></p>
        </form>
      )}

      {form === 'edge' && edge && (edge.missing ? <p className="notice warning"><Icon name="warning" /><span>{edge.missing}</span></p> : (
        <form onSubmit={(e) => { e.preventDefault(); void schedule() }}>
          <h3>Llamar una Edge Function con horario</h3>
          <label>Nombre de la tarea<input required value={call.name} onChange={(e) => setCall({ ...call, name: e.target.value })} /></label>
          <WhenFields when={call.when} set={(when) => setCall({ ...call, when })} engine={engine} zone={found?.zone ?? 'GMT'} />
          <label>Dirección de la función
            <input required value={call.url} onChange={(e) => setCall({ ...call, url: e.target.value })} placeholder="https://proyecto.supabase.co/functions/v1/nombre" spellCheck={false} />
          </label>
          <label>Cuerpo, en JSON
            <textarea rows={3} value={call.body} onChange={(e) => setCall({ ...call, body: e.target.value })} spellCheck={false} />
          </label>
          {edge.vault ? (
            <>
              <label>Nombre del secreto en Vault
                <input required list="vault-secrets" value={call.secret} onChange={(e) => setCall({ ...call, secret: e.target.value, key: '' })} spellCheck={false} />
                <datalist id="vault-secrets">{edge.secrets.map((s) => <option key={s} value={s} />)}</datalist>
              </label>
              {known ? <p className="hint">Se usará el secreto que ya existe. Balam no lo lee.</p> : (
                <label>Llave de la función
                  <input type="password" required value={call.key} onChange={(e) => setCall({ ...call, key: e.target.value })} autoComplete="off" />
                </label>
              )}
              <p className="hint">La llave se cifra en Vault y la tarea solo la menciona por nombre. Balam no la guarda.</p>
            </>
          ) : (
            <>
              <label>Llave de la función
                <input type="password" required value={call.key} onChange={(e) => setCall({ ...call, key: e.target.value })} autoComplete="off" />
              </label>
              <p className="notice warning"><Icon name="warning" /><span>Aquí no hay Supabase Vault, o tu usuario no puede usarlo. La llave quedaría escrita en la tarea, legible para quien pueda verla, y quizá en el registro del servidor.</span></p>
              <label><span>Escribe <code>{PLAIN}</code> para aceptarlo</span>
                <input value={call.accepted} onChange={(e) => setCall({ ...call, accepted: e.target.value })} spellCheck={false} autoComplete="off" />
              </label>
            </>
          )}
          <p className="buttons"><button className="primary" disabled={busy || readOnly}><Icon name="schedule" />Revisar y programar</button></p>
        </form>
      ))}

      {responses && (
        <section>
          <h3>Últimas respuestas HTTP</h3>
          <p className="hint">pg_net las borra a las pocas horas y no dice de qué tarea es cada una.</p>
          {!responses.length ? <p>No hay respuestas guardadas.</p> : (
            <div className="scroll" tabIndex={0}>
              <table className="admin-table">
                <thead><tr><th scope="col">Cuándo</th><th scope="col">Estado</th><th scope="col">Error</th><th scope="col">Respuesta</th></tr></thead>
                <tbody>{responses.map((r) => <tr key={r.id}><td>{r.created}</td><td>{r.status ?? '—'}</td><td title={r.error ?? ''}>{r.error}</td><td title={r.content}>{r.content}</td></tr>)}</tbody>
              </table>
            </div>
          )}
        </section>
      )}

      {found && !found.missing && (
        <section>
          <h3>Tareas ({found.jobs.length})</h3>
          {!found.jobs.length && <p>No hay tareas programadas.</p>}
          <ul className="differences all">
            {found.jobs.map((j) => {
              const title = j.name || `Sin nombre (${j.id})`
              return (
              <li key={j.id} className="job">
                <p><strong>{title}</strong> <code>{j.schedule}</code> {!j.active && <span className="warn">En pausa</span>}</p>
                <pre tabIndex={0}>{j.command}</pre>
                <small>{[j.database, j.owner, j.last ? `última: ${j.last}` : 'no hay registro de ejecuciones'].filter(Boolean).join(' · ')}</small>
                <small>{j.next.length ? `Próximas (${found.zone}): ${j.next.join(', ')}` : j.active ? 'Próximas: Balam no sabe calcularlas para este horario.' : ''}</small>
                <p className="buttons">
                  {engine !== 'mysql' && <button disabled={busy} onClick={() => attempt(async () => setRuns(runs?.job.id === j.id ? null : { job: j, list: await api.jobRuns(j) }))}><Icon name="history" />Ejecuciones</button>}
                  <button disabled={busy || readOnly} onClick={() => change({ type: j.active ? 'pause' : 'resume', job: j }, `${j.active ? 'Pausar' : 'Reanudar'} ${title}`, j.active ? 'Tarea en pausa.' : 'Tarea activa.')}>{j.active ? 'Pausar' : 'Reanudar'}</button>
                  <button className="danger-quiet push-right" disabled={busy || readOnly} onClick={() => change({ type: 'delete', job: j }, `Eliminar ${title}`, 'Tarea eliminada.')}><Icon name="delete" />Eliminar</button>
                </p>
                {runs?.job.id === j.id && (!runs.list.length ? <p>El servidor no guarda ejecuciones de esta tarea.</p> : (
                  <div className="scroll" tabIndex={0}>
                    <table className="admin-table">
                      <thead><tr><th scope="col">Inicio</th><th scope="col">Fin</th><th scope="col">Estado</th><th scope="col">Mensaje</th></tr></thead>
                      <tbody>{runs.list.map((r, i) => <tr key={i} className={r.ok ? undefined : 'odd'}><td>{r.start}</td><td>{r.end ?? '—'}</td><td>{r.status}</td><td title={r.message}>{r.message}</td></tr>)}</tbody>
                    </table>
                  </div>
                ))}
              </li>
              )
            })}
          </ul>
        </section>
      )}
    </div>
  )
}
