import { useEffect, useState } from 'react'
import type { SectionProps } from './Admin'
import * as api from './api'
import { EnvBadge } from './design/EnvBadge'
import { Icon } from './design/Icon'

/** Elige y abre otra conexión del mismo motor, siempre en solo lectura. */
export function OtherConnection({ profile, other, setOther, busy, attempt, label }: SectionProps & { label: string }) {
  const [profiles, setProfiles] = useState<api.Profile[]>([])
  const [id, setId] = useState('')
  const [reason, setReason] = useState<string | null>(null)
  const [asking, setAsking] = useState(false)
  const [password, setPassword] = useState('')
  const [failed, setFailed] = useState('')

  useEffect(() => {
    api.listProfiles()
      .then((all) => { setFailed(''); setProfiles(all.filter((p): p is api.Profile => p.target.engine === profile.target.engine)) })
      .catch((e) => { setProfiles([]); setFailed(String(e)) })
  }, [profile.target.engine])

  const open = (typed: string | null) =>
    attempt(async () => {
      const answer = await api.connectOther(id, typed, null)
      if (answer.status === 'needs-password') {
        setAsking(true)
        setReason(answer.reason)
        return
      }
      setAsking(false)
      setPassword('')
      setOther({ profile: profiles.find((p) => p.id === id)!, tables: await api.otherTables() })
    })

  if (other) {
    return (
      <p className="confirm-target">
        <EnvBadge env={other.profile.environment} /> <strong>{other.profile.name}</strong> <code>{api.describeTarget(other.profile.target)}</code>
        <button disabled={busy} onClick={() => attempt(async () => { await api.disconnectOther(); setOther(null) })}><Icon name="disconnect" />Cambiar</button>
      </p>
    )
  }
  return (
    <form onSubmit={(e) => { e.preventDefault(); void open(asking ? password : null) }}>
      <label>{label}
        <select value={id} onChange={(e) => { setId(e.target.value); setAsking(false) }}>
          <option value="">Elige una conexión guardada</option>
          {profiles.map((p) => <option key={p.id} value={p.id}>{p.name} · {api.describeTarget(p.target)}</option>)}
        </select>
      </label>
      {failed && <p className="error" role="alert">No se pudieron leer las conexiones guardadas: {failed}</p>}
      {!failed && profiles.length === 0 && <p className="hint">No hay conexiones de {api.ENGINES[profile.target.engine]} guardada. Créala en la pantalla de conexiones.</p>}
      {asking && (
        <>
          {reason && <p className="notice warning"><Icon name="warning" /><span>{reason}</span></p>}
          <label>Contraseña, solo para esta vez
            <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="off" autoFocus />
          </label>
        </>
      )}
      <p className="buttons"><button disabled={busy || !id}><Icon name="connect" />Abrir en solo lectura</button></p>
    </form>
  )
}
