import { useEffect, useState } from 'react'
import { confirmed, type SectionProps } from './Admin'
import * as api from './api'
import { Icon } from './design/Icon'

const LEVELS: Record<api.Level, string> = { read: 'Lectura', write: 'Lectura y escritura', admin: 'Administración' }
const label = (p: api.Principal) => (p.host === null ? p.name : `${p.name}@${p.host}`)

export function Users({ profile, busy, readOnly, tables, attempt, ask, onToast }: SectionProps) {
  const engine = profile.target.engine
  const [found, setFound] = useState<{ list: api.Principal[]; notes: string[] } | null>(null)
  const [creating, setCreating] = useState(false)
  const [role, setRole] = useState(false)
  const [name, setName] = useState('')
  const [host, setHost] = useState('%')
  const [password, setPassword] = useState('')
  const [selected, setSelected] = useState('')
  const [access, setAccess] = useState<{ list: api.Access[]; notes: string[] } | null>(null)
  const [next, setNext] = useState('')
  const [accepted, setAccepted] = useState('')
  const [newRole, setNewRole] = useState('')
  const [level, setLevel] = useState<api.Level>('read')
  const [scope, setScope] = useState<api.Scope['on']>('table')
  const [object, setObject] = useState('')

  const who = found?.list.find((p) => label(p) === selected)
  const show = async (p: api.Principal | undefined) => {
    setSelected(p ? label(p) : '')
    setAccess(null)
    setNext('')
    setAccepted('')
    setNewRole('')
    if (p) setAccess(await api.userAccess(p))
  }
  /** `name`: el recién creado, que es al que se le darán permisos enseguida. */
  const load = async (name?: string) => {
    const all = await api.principals()
    setFound(all)
    await show(all.list.find((p) => (name ? p.name === name : label(p) === selected)))
  }
  useEffect(() => { if (engine !== 'sqlite') void attempt(load) }, [])
  if (engine === 'sqlite') return <p className="hint">SQLite no tiene usuarios: los permisos son los del archivo.</p>

  const change = (c: api.UserChange, title: string, done: string) =>
    attempt(async () => {
      if (!(await confirmed(ask, title, (x) => api.changeUser(c, accepted.trim(), x)))) return
      // Las contraseñas no se quedan en memoria.
      setPassword('')
      setNext('')
      setCreating(false)
      onToast(done)
      await load(c.type === 'create' ? c.name.trim() : undefined)
    })

  const schemas = [...new Set(tables.map((t) => t.schema))]
  const objects = scope === 'schema' ? schemas : tables.map((t) => `${t.schema}.${t.name}`)
  const chosen = objects.includes(object) ? object : (objects[0] ?? '')
  const grant = (give: boolean) => {
    if (!who) return
    const table = tables.find((t) => `${t.schema}.${t.name}` === chosen)
    const target: api.Scope | null =
      scope === 'database' ? { on: scope } : scope === 'schema' ? { on: scope, schema: chosen } : table ? { on: scope, table: { schema: table.schema, name: table.name } } : null
    if (!target) return
    void change({ type: 'access', who, scope: target, level, grant: give }, `${give ? 'Dar permiso a' : 'Quitar permiso a'} ${label(who)}`, give ? 'Permiso dado.' : 'Permiso quitado.')
  }
  const roles = found?.list.filter((r) => r.role && who && label(r) !== label(who) && !who.member_of.includes(label(r))) ?? []
  const adding = roles.find((r) => label(r) === newRole) ?? roles[0]

  return (
    <div className="admin-stack wide">
      <section>
        <p className="buttons">
          <button disabled={busy} onClick={() => attempt(() => load())}><Icon name="refresh" />Actualizar</button>
          <button disabled={busy || readOnly} aria-pressed={creating} onClick={() => setCreating(!creating)}><Icon name="add" />Nuevo usuario o rol</button>
        </p>
        {readOnly && <p className="hint">Esta conexión está en solo lectura: puedes ver los permisos, no cambiarlos.</p>}
        {found?.notes.map((n) => <p key={n} className="hint">{n}</p>)}
      </section>

      {creating && (
        <form onSubmit={(e) => { e.preventDefault(); void change({ type: 'create', name, host, role, password: role ? '' : password }, `Crear ${name}`, 'Creado. Todavía no tiene permisos.') }}>
          <h3>Nuevo usuario o rol</h3>
          <div className="pair">
            <label>Tipo
              <select value={role ? 'role' : 'user'} onChange={(e) => setRole(e.target.value === 'role')}>
                <option value="user">Usuario, que puede entrar</option>
                <option value="role">Rol, que agrupa permisos</option>
              </select>
            </label>
            <label>Nombre<input required value={name} onChange={(e) => setName(e.target.value)} spellCheck={false} /></label>
            {!role && engine === 'mysql' && <label>Desde qué servidor (% es cualquiera)<input required value={host} onChange={(e) => setHost(e.target.value)} spellCheck={false} /></label>}
            {!role && (
              <label>Contraseña{engine === 'mssql' && ' (vacía si el inicio de sesión ya existe)'}
                <input type="password" required={engine !== 'mssql'} value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="new-password" />
              </label>
            )}
          </div>
          {!role && <p className="hint">Balam no guarda la contraseña ni la muestra en la vista previa. El servidor sí podría anotarla si registra todas las sentencias.</p>}
          <p className="buttons"><button className="primary" disabled={busy}><Icon name="users" />Revisar y crear</button></p>
        </form>
      )}

      {!found && <p className="empty">{busy ? 'Cargando…' : <>No se pudieron leer los usuarios. <button onClick={() => attempt(() => load())}><Icon name="refresh" />Reintentar</button></>}</p>}
      {found && (
        <section>
          <label>Usuario o rol
            <select value={selected} disabled={busy} onChange={(e) => attempt(() => show(found.list.find((p) => label(p) === e.target.value)))}>
              <option value="">Elige uno de {found.list.length}</option>
              {[false, true].map((r) => (
                <optgroup key={String(r)} label={r ? 'Roles' : 'Usuarios'}>
                  {found.list.filter((p) => p.role === r).map((p) => <option key={label(p)} value={label(p)}>{label(p)}{p.admin ? ' (administra todo)' : ''}{p.mine ? ' (en uso por ti)' : ''}</option>)}
                </optgroup>
              ))}
            </select>
          </label>
        </section>
      )}

      {who && (
        <>
          {who.mine && !readOnly && (
            <section>
              <p className="notice warning"><Icon name="warning" /><span>Es tu usuario o un rol que usas. Si le quitas permisos puedes perder el acceso.</span></p>
              <label><span>Para quitarle algo, escribe <code>{label(who)}</code></span>
                <input value={accepted} onChange={(e) => setAccepted(e.target.value)} spellCheck={false} autoComplete="off" />
              </label>
            </section>
          )}
          <section>
            <h3>Roles de {label(who)}</h3>
            {!who.member_of.length && <p>No tiene roles.</p>}
            <ul className="differences all">
              {who.member_of.map((m) => {
                const r = found?.list.find((p) => label(p) === m)
                return (
                  <li key={m}><p className="buttons"><strong>{m}</strong>
                    {r && <button className="danger-quiet" disabled={busy || readOnly} onClick={() => change({ type: 'member', who, role: r, grant: false }, `Quitar ${m} a ${label(who)}`, 'Rol quitado.')}>Quitar</button>}
                  </p></li>
                )
              })}
            </ul>
            {adding && (
              <p className="buttons">
                <select aria-label="Rol que quieres dar" value={label(adding)} onChange={(e) => setNewRole(e.target.value)}>{roles.map((r) => <option key={label(r)}>{label(r)}</option>)}</select>
                <button disabled={busy || readOnly} onClick={() => change({ type: 'member', who, role: adding, grant: true }, `Dar ${label(adding)} a ${label(who)}`, 'Rol asignado.')}><Icon name="add" />Dar rol</button>
              </p>
            )}
          </section>
          <form onSubmit={(e) => { e.preventDefault(); grant(true) }}>
            <h3>Dar o quitar permisos</h3>
            <div className="pair">
              <label>Permiso<select value={level} onChange={(e) => setLevel(e.target.value as api.Level)}>{(Object.keys(LEVELS) as api.Level[]).map((l) => <option key={l} value={l}>{LEVELS[l]}</option>)}</select></label>
              <label>Sobre
                <select value={scope} onChange={(e) => setScope(e.target.value as api.Scope['on'])}>
                  <option value="table">Una tabla</option>
                  {engine !== 'mysql' && <option value="schema">Un esquema</option>}
                  <option value="database">Toda la base {api.databaseName(profile.target)}</option>
                </select>
              </label>
              {scope !== 'database' && <label>{scope === 'table' ? 'Tabla' : 'Esquema'}<select value={chosen} onChange={(e) => setObject(e.target.value)}>{objects.map((o) => <option key={o}>{o}</option>)}</select></label>}
            </div>
            <p className="hint">Verás el SQL exacto antes de aplicarlo. Quitar la escritura conserva la lectura.{engine === 'postgres' && ' En un esquema o una base alcanza a las tablas que existen hoy, no a las que se creen después.'}</p>
            <p className="buttons">
              {/* Una sola acción principal: mientras se crea un usuario, esa es la principal. */}
              <button className={creating ? undefined : 'primary'} disabled={busy || readOnly}>Revisar y dar</button>
              <button type="button" className="danger-quiet push-right" disabled={busy || readOnly} onClick={() => grant(false)}>Revisar y quitar</button>
            </p>
          </form>
          <section>
            <h3>Qué puede hacer{access ? ` (${access.list.length})` : busy ? ' (…)' : ''}</h3>
            {access?.notes.map((n) => <p key={n} className="hint">{n}</p>)}
            {access && !access.list.length && <p>No tiene permisos en esta base.</p>}
            {!!access?.list.length && (
              <div className="scroll" tabIndex={0}>
                <table className="admin-table">
                  <thead><tr><th scope="col">Objeto</th><th scope="col">Permiso</th><th scope="col">De dónde viene</th></tr></thead>
                  <tbody>{access.list.map((a, i) => <tr key={i} className={a.denied ? 'odd' : undefined}><td title={a.object}>{a.object}</td><td title={a.privilege}>{a.denied && 'Negado: '}{a.privilege}</td><td>{a.origin}</td></tr>)}</tbody>
                </table>
              </div>
            )}
          </section>
          {!who.system && (
            <form onSubmit={(e) => { e.preventDefault(); void change({ type: 'password', who, password: next }, `Cambiar la contraseña de ${label(who)}`, 'Contraseña cambiada.') }}>
              <h3>{who.role ? 'Eliminar' : 'Contraseña y baja'}</h3>
              {!who.role && <label>Contraseña nueva<input type="password" required value={next} onChange={(e) => setNext(e.target.value)} autoComplete="new-password" /></label>}
              <p className="buttons">
                {!who.role && <button disabled={busy || readOnly}>Cambiar contraseña</button>}
                <button type="button" className="danger-quiet push-right" disabled={busy || readOnly} onClick={() => change({ type: 'drop', who }, `Eliminar ${label(who)}`, 'Eliminado.')}><Icon name="delete" />Eliminar</button>
              </p>
              {engine === 'mssql' && !who.role && <p className="hint">Elimina el usuario de esta base. Su inicio de sesión en el servidor se queda.</p>}
            </form>
          )}
        </>
      )}
    </div>
  )
}
