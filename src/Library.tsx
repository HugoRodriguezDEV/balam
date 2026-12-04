import { useEffect, useRef, useState } from 'react'
import * as api from './api'
import { Dialog } from './design/Dialog'
import { EnvBadge, ENVIRONMENTS, type Environment } from './design/EnvBadge'
import { Icon } from './design/Icon'

type Shared = { open: boolean; profile: api.AnyProfile; onClose: () => void; onPick: (sql: string) => void }
const OUTCOMES = { ok: 'Correcta', error: 'Error', cancelled: 'Cancelada' }

export function HistoryDialog(props: Shared) {
  return <Dialog open={props.open} title="Historial" onClose={props.onClose}><HistoryBody {...props} /></Dialog>
}

function HistoryBody({ profile, onClose, onPick }: Shared) {
  const [environment, setEnvironment] = useState<Environment | null>(profile.environment)
  const [search, setSearch] = useState('')
  const [data, setData] = useState<{ entries: api.Entry[]; days: number } | null>(null)
  const [error, setError] = useState('')
  const [wiping, setWiping] = useState(false)
  // Al escribir rápido, una respuesta vieja puede llegar después de la nueva: solo cuenta la última.
  const asked = useRef(0)
  const load = () => {
    const n = ++asked.current
    return api.getHistory(environment, search)
      .then((d) => { if (n === asked.current) { setData(d); setError('') } })
      .catch((e) => { if (n === asked.current) setError(String(e)) })
  }
  useEffect(() => void load(), [environment, search])
  const change = (action: Promise<void>) => action.then(load).catch((e) => setError(String(e)))

  return (
    <div className="library">
      <div className="pair">
        <input data-initial-focus type="search" aria-label="Buscar en el historial" placeholder="Buscar" value={search} onChange={(e) => setSearch(e.target.value)} />
        <select aria-label="Entorno" value={environment ?? ''} onChange={(e) => setEnvironment((e.target.value || null) as Environment | null)}>
          {(Object.keys(ENVIRONMENTS) as Environment[]).map((id) => <option key={id} value={id}>{ENVIRONMENTS[id]}</option>)}
          <option value="">Todos los entornos</option>
        </select>
      </div>
      {error && <p className="error" role="alert">{error}</p>}
      {!profile.history && <p className="notice warning"><Icon name="warning" /><span>Este perfil no guarda historial.</span></p>}
      <ul className="entries">
        {data?.entries.map((e) => (
          <li key={e.id}>
            <button className="entry" onClick={() => { onPick(e.sql); onClose() }} title="Copiar al editor">
              <code>{e.sql}</code>
              <span className="meta">
                <EnvBadge env={e.environment} /> {e.profile} · {new Date(e.at * 1000).toLocaleString('es-MX')} · {e.ms.toLocaleString('es-MX')} ms ·{' '}
                <span className={e.outcome === 'error' ? 'failed' : undefined}>{OUTCOMES[e.outcome]}</span>
              </span>
            </button>
            <button className="square danger-quiet" aria-label="Borrar del historial" title="Borrar del historial" onClick={() => change(api.forgetHistory(e.id, null))}><Icon name="delete" /></button>
          </li>
        ))}
      </ul>
      {data === null && !error && <p className="empty">Cargando…</p>}
      {data?.entries.length === 0 && <p className="empty">No hay consultas.</p>}
      <p className="hint">Se guarda solo en esta computadora. No incluye filas ni sentencias que fijan contraseñas.</p>
      {wiping ? (
        // Borrar en masa no se deshace: se confirma aquí mismo, sin abrir otro diálogo encima.
        <p className="notice warning wipe" role="alert">
          <Icon name="warning" />
          <span>Se borrarán {data?.entries.length ?? 0} consultas{environment ? ` de ${ENVIRONMENTS[environment].toLowerCase()}` : ''}. No se puede deshacer.</span>
          <button data-initial-focus onClick={() => setWiping(false)}>Cancelar</button>
          <button className="danger" onClick={() => { setWiping(false); void change(api.forgetHistory(null, environment)) }}>Borrar</button>
        </p>
      ) : null}
      <footer>
        <button className="danger-quiet" onClick={() => setWiping(true)} disabled={!data?.entries.length || wiping}>
          <Icon name="delete" />Borrar {environment ? ENVIRONMENTS[environment].toLowerCase() : 'todo'}…
        </button>
        {data && (
          <label className="inline">Conservar
            <select value={data.days} onChange={(e) => change(api.setHistoryDays(Number(e.target.value)))}>
              {[7, 30, 90, 365].map((d) => <option key={d} value={d}>{d} días</option>)}
            </select>
          </label>
        )}
        <button onClick={onClose}>Cerrar</button>
      </footer>
    </div>
  )
}

export function FavoritesDialog(props: Shared & { code: string }) {
  return <Dialog open={props.open} title="Favoritos" onClose={props.onClose}><FavoritesBody {...props} /></Dialog>
}

function FavoritesBody({ profile, code, onClose, onPick }: Shared & { code: string }) {
  const [items, setItems] = useState<api.Favorite[]>([])
  const [search, setSearch] = useState('')
  const [name, setName] = useState('')
  const [folder, setFolder] = useState('')
  const [mine, setMine] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState('')
  // Lo eliminado se puede recuperar mientras el diálogo siga abierto.
  const [removed, setRemoved] = useState<api.Favorite | null>(null)
  const load = () => api.listFavorites(profile.id).then(setItems).catch((e) => setError(String(e)))
  useEffect(() => void load(), [])
  const change = (action: Promise<void>) => action.then(load).catch((e) => setError(String(e)))
  const wanted = search.trim().toLowerCase()
  const found = items.filter((f) => `${f.name} ${f.folder} ${f.sql}`.toLowerCase().includes(wanted))

  return (
    <div className="library">
      <input data-initial-focus type="search" aria-label="Buscar favoritos" placeholder="Buscar" value={search} onChange={(e) => setSearch(e.target.value)} />
      {error && <p className="error" role="alert">{error}</p>}
      {[...new Set(found.map((f) => f.folder))].map((group) => (
        <section key={group}>
          {group && <h3>{group}</h3>}
          <ul className="entries">
            {found.filter((f) => f.folder === group).map((f) => (
              <li key={f.id}>
                <button className="entry" onClick={() => { onPick(f.sql); onClose() }} title="Copiar al editor">
                  <strong>{f.name}{f.profile_id && ' · solo este perfil'}</strong><code>{f.sql}</code>
                </button>
                <button className="square danger-quiet" aria-label={`Eliminar ${f.name}`} title="Eliminar" onClick={() => { setSaved(''); void change(api.deleteFavorite(f.id).then(() => setRemoved(f))) }}><Icon name="delete" /></button>
              </li>
            ))}
          </ul>
        </section>
      ))}
      {removed && (
        <p className="notice success" role="status">
          <Icon name="success" /><span>Se eliminó “{removed.name}”.</span>
          <button onClick={() => { const f = removed; setRemoved(null); void change(api.saveFavorite({ ...f, id: 0 })) }}><Icon name="rollback" />Deshacer</button>
        </p>
      )}
      {found.length === 0 && <p className="empty">{items.length ? 'Ninguno coincide.' : 'Aún no hay favoritos.'}</p>}
      <form
        onSubmit={(e) => {
          e.preventDefault()
          const kept = name.trim()
          setSaved('')
          setRemoved(null)
          // El nombre se borra solo si se guardó: un error no pierde lo escrito.
          void change(api.saveFavorite({ id: 0, name: kept, folder: folder.trim(), sql: code, profile_id: mine ? profile.id : null }).then(() => {
            setName('')
            setSaved(`Se guardó “${kept}” en Favoritos.`)
          }))
        }}
      >
        <h3>Guardar lo que está en el editor</h3>
        <div className="pair">
          <label>Nombre<input value={name} onChange={(e) => setName(e.target.value)} required /></label>
          <label>Carpeta (opcional)<input value={folder} onChange={(e) => setFolder(e.target.value)} /></label>
        </div>
        <label className="check"><input type="checkbox" checked={mine} onChange={(e) => setMine(e.target.checked)} />Solo para este perfil</label>
        {saved && <p className="notice success" role="status"><Icon name="success" /><span>{saved}</span></p>}
        <footer>
          <button type="button" onClick={onClose}>Cerrar</button>
          <button className="primary" disabled={!code.trim()} title={code.trim() ? undefined : 'Escribe SQL en el editor primero'}><Icon name="favorite" />Guardar</button>
        </footer>
      </form>
    </div>
  )
}
