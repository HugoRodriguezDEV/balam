import { useState } from 'react'
import * as api from './api'
import { Dialog } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon } from './design/Icon'

type Props = { open: boolean; profiles: api.AnyProfile[]; team: api.Team | null; onClose: () => void; onChanged: () => void }

export function TeamDialog(props: Props) {
  return (
    <Dialog open={props.open} title="Conexiones de equipo" onClose={props.onClose}>
      <TeamBody {...props} />
    </Dialog>
  )
}

function TeamBody({ profiles, team, onClose, onChanged }: Props) {
  const [chosen, setChosen] = useState<string[]>([])
  const [preview, setPreview] = useState('')
  const [message, setMessage] = useState<{ error: boolean; text: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const shareable = profiles.filter((p) => p.target.engine !== 'sqlite')

  const attempt = (action: () => Promise<unknown>) => {
    if (busy) return
    setBusy(true)
    setMessage(null)
    action().catch((e) => setMessage({ error: true, text: String(e) })).finally(() => setBusy(false))
  }

  function toggle(id: string) {
    const next = chosen.includes(id) ? chosen.filter((c) => c !== id) : [...chosen, id]
    setChosen(next)
    setPreview('')
    if (next.length) attempt(async () => setPreview(await api.previewExport(next)))
  }

  return (
    <div className="team">
      <section>
        <h3>Archivo del equipo</h3>
        <p className="hint">Balam lo lee y te avisa cuando cambia. Nunca trae usuarios ni contraseñas: cada persona pone los suyos.</p>
        {team?.path && <p><code>{team.path}</code></p>}
        {team?.error && <p className="error" role="alert">{team.error}</p>}
        <p className="buttons">
          <button data-initial-focus disabled={busy} onClick={() => attempt(async () => { const path = await api.pickFile(); if (path) { await api.setTeamFile(path); onChanged() } })}>
            {team?.path ? 'Cambiar archivo…' : 'Elegir archivo…'}
          </button>
          {team?.path && <button disabled={busy} onClick={() => attempt(async () => { await api.setTeamFile(null); onChanged() })}>Dejar de usarlo</button>}
        </p>
        <ul className="changes">
          {team?.changes.map((change) => {
            const { shared, is_new, server_changed, weakens } = change
            return (
              <li key={shared.id}>
                <p><EnvBadge env={shared.environment} /> <strong>{shared.name}</strong> {is_new ? '(nueva)' : '(cambió)'}</p>
                <p><code>{api.ENGINES[shared.engine]}: {shared.database} en {shared.host}:{shared.port}{shared.cluster?.srv && ' (mongodb+srv)'}{shared.cluster?.others.map((n) => `, ${n}`)}</code></p>
                <p className="hint">
                  {api.TLS_MODES[shared.tls]} · {shared.read_only ? 'Solo lectura' : 'Permite escribir'} · {shared.critical ? 'Confirma escrituras' : 'Sin confirmar escrituras comunes'}
                </p>
                {server_changed && <p className="notice warning"><Icon name="warning" /><span>Apunta a otro servidor. Tendrás que escribir tu contraseña otra vez.</span></p>}
                {weakens && <p className="notice warning"><Icon name="warning" /><span>Quita protecciones que hoy tienes.</span></p>}
                <button disabled={busy} onClick={() => attempt(async () => { await api.applyChange(shared); onChanged() })}>{is_new ? 'Agregar' : 'Aplicar cambio'}</button>
              </li>
            )
          })}
        </ul>
      </section>

      <section>
        <h3>Compartir conexiones</h3>
        {shareable.length === 0 && <p className="hint">Guarda primero una conexión a un servidor.</p>}
        {shareable.map((p) => (
          <label key={p.id} className="check">
            <input type="checkbox" checked={chosen.includes(p.id)} onChange={() => toggle(p.id)} />{p.name}
          </label>
        ))}
        {preview && (
          <>
            <p className="notice warning"><Icon name="warning" /><span>Incluye nombres de servidores y bases. Guárdalo en un lugar privado.</span></p>
            <pre className="confirm-sql" tabIndex={0} aria-label="Contenido exacto del archivo">{preview}</pre>
            <button disabled={busy} onClick={() => attempt(async () => { if (await api.exportProfiles(chosen)) setMessage({ error: false, text: 'Archivo guardado.' }) })}><Icon name="export" />Guardar archivo…</button>
          </>
        )}
      </section>
      {message && (message.error
        ? <p className="error" role="alert">{message.text}</p>
        : <p className="notice success" role="status"><Icon name="success" /><span>{message.text}</span></p>)}
      <footer><button onClick={onClose}>Cerrar</button></footer>
    </div>
  )
}
