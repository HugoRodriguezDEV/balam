import { useEffect, useState, type FormEvent } from 'react'
import * as api from './api'
import iconLicense from './assets/icons/LICENSE?raw'
import sansLicense from './assets/licenses/ibm-plex-sans.txt?raw'
import monoLicense from './assets/licenses/jetbrains-mono.txt?raw'
import { Dialog } from './design/Dialog'
import { EnvBadge, ENVIRONMENTS, type Environment } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { ProfileForm } from './ProfileForm'
import { SettingsButton } from './Settings'
import { SshPrompt } from './SshPrompt'
import { TeamDialog } from './TeamDialog'

const blank = (): api.AnyProfile => ({
  id: '',
  name: '',
  environment: 'local',
  target: {
    engine: 'postgres',
    host: 'localhost',
    port: 5432,
    user: '',
    database: '',
    tls: { mode: 'preferred', ca: null, cert: null, key: null },
    timeout_secs: 10,
    ssh: null,
  },
  read_only: false,
  critical: false,
  history: true,
  allow_plain: false,
  team: null,
})

type Props = { onConnected: (profile: api.AnyProfile, encrypted: boolean | null) => Promise<void> }
type Notice = { kind: 'success' | 'warning' | 'error'; text: string }
type Asking = { reason: string | null; go: (password: string) => void }

export function Profiles({ onConnected }: Props) {
  const [profiles, setProfiles] = useState<api.AnyProfile[]>([])
  const [draft, setDraft] = useState(blank)
  const [password, setPassword] = useState('')
  const [sshSecret, setSshSecret] = useState('')
  const [remember, setRemember] = useState(true)
  const [search, setSearch] = useState('')
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<Notice | null>(null)
  const [asking, setAsking] = useState<Asking | null>(null)
  const [deleting, setDeleting] = useState(false)
  const [teamOpen, setTeamOpen] = useState(false)
  const [team, setTeam] = useState<api.Team | null>(null)
  const [licenses, setLicenses] = useState(false)
  const [failed, setFailed] = useState<api.AutoStatus[]>([])

  const fail = (e: unknown) => setNotice({ kind: 'error', text: String(e) })
  const reloadTeam = () => api.getTeam().then(setTeam).catch(fail)
  const reload = () => api.listProfiles().then(setProfiles).catch(fail)

  useEffect(() => {
    void reload()
    void reloadTeam()
    // Un respaldo que falló de noche se ve al abrir Balam.
    api.autoBackups().then((all) => setFailed(all.filter((s) => s.problem))).catch(fail)
    // Al volver a la ventana se revisa si el archivo del equipo cambió.
    addEventListener('focus', reloadTeam)
    return () => removeEventListener('focus', reloadTeam)
  }, [])

  async function attempt(action: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setNotice(null)
    try {
      await action()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(false)
    }
  }

  function select(profile: api.AnyProfile) {
    setDraft(profile)
    setPassword('')
    setSshSecret('')
    setNotice(null)
  }

  async function save() {
    const saved = await api.saveProfile(draft, remember && password ? password : null, remember && sshSecret ? sshSecret : null)
    setDraft(saved.profile)
    if (saved.warning) setNotice({ kind: 'warning', text: saved.warning })
    await reload()
    void reloadTeam()
    return saved
  }

  async function open(profile: api.AnyProfile, typed: string | null, secret: string | null) {
    const result = await api.connect(profile.id, typed, secret)
    if (result.status === 'connected') return onConnected(profile, result.encrypted)
    setAsking({ reason: result.reason, go: (p) => attempt(() => open(profile, p, secret)) })
  }

  async function test(typed: string | null) {
    const result = await api.testConnection(draft, typed, sshSecret || null)
    if (result.status === 'needs-password') {
      return setAsking({ reason: result.reason, go: (p) => attempt(() => test(p)) })
    }
    const how = { true: ' Cifrada.', false: ' Sin cifrar.', null: '' }[String(result.encrypted)]
    setNotice({ kind: result.encrypted === false ? 'warning' : 'success', text: `La conexión funciona.${how}` })
  }

  const matches = profiles.filter((p) =>
    `${p.name} ${api.describeTarget(p.target)}`.toLowerCase().includes(search.trim().toLowerCase()),
  )
  const pending = team?.changes.length ?? 0

  return (
    <div className="profiles">
      <aside aria-label="Conexiones guardadas">
        <header><Mark /><h1>Balam</h1><SettingsButton /></header>
        <div className="search">
          <input type="search" aria-label="Buscar conexión" placeholder="Buscar conexión" value={search} onChange={(e) => setSearch(e.target.value)} />
          <button className="square" onClick={() => select(blank())} aria-label="Nueva conexión" title="Nueva conexión"><Icon name="add" /></button>
        </div>
        {failed.map((s) => (
          <p key={s.plan.profile} role="alert" className="notice warning"><Icon name="warning" /><span>Respaldo automático de <strong>{profiles.find((p) => p.id === s.plan.profile)?.name ?? s.plan.profile}</strong>: {s.problem}</span></p>
        ))}
        <div className="tree">
          {(Object.keys(ENVIRONMENTS) as Environment[]).map((env) => {
            const items = matches.filter((p) => p.environment === env)
            return items.length > 0 && (
              <section key={env} aria-label={ENVIRONMENTS[env]}>
                <h2><EnvBadge env={env} /></h2>
                <ul>
                  {items.map((p) => (
                    <li key={p.id}>
                      <button
                        aria-current={p.id === draft.id || undefined}
                        title={api.describeTarget(p.target)}
                        onClick={() => select(p)}
                        onDoubleClick={() => attempt(() => open(p, null, null))}
                      >
                        <Icon name={p.team ? 'users' : 'database'} /><span>{p.name}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            )
          })}
          {matches.length === 0 && (
            <p className="empty">{profiles.length ? 'Ninguna conexión coincide.' : 'Aún no hay conexiones guardadas.'}</p>
          )}
        </div>
        <footer>
          <button onClick={() => setTeamOpen(true)}>
            <Icon name="users" />Equipo{pending > 0 && ` (${pending} por revisar)`}
          </button>
          <button className="link" onClick={() => setLicenses(true)}>Licencias</button>
        </footer>
      </aside>

      <main>
        <form
          className="connect"
          aria-busy={busy}
          onSubmit={(e: FormEvent) => {
            e.preventDefault()
            void attempt(async () => open((await save()).profile, password || null, sshSecret || null))
          }}
        >
          <header>
            <h1>{draft.id ? draft.name || 'Conexión' : 'Nueva conexión'}</h1>
            {draft.id && (
              <>
                <button type="button" onClick={() => select({ ...draft, id: '', name: `${draft.name} (copia)`, team: null })}>
                  <Icon name="copy" />Duplicar
                </button>
                <button type="button" onClick={() => setDeleting(true)}><Icon name="delete" />Eliminar</button>
              </>
            )}
          </header>
          <ProfileForm
            profile={draft}
            onChange={setDraft}
            password={password}
            onPassword={setPassword}
            sshSecret={sshSecret}
            onSshSecret={setSshSecret}
            remember={remember}
            onRemember={setRemember}
          />
          {notice && <p className={`notice ${notice.kind}`} role={notice.kind === 'error' ? 'alert' : 'status'}><Icon name={notice.kind} /><span>{notice.text}</span></p>}
          <footer className="actions">
            <button type="button" disabled={busy} onClick={(e) => e.currentTarget.form!.reportValidity() && attempt(() => test(password || null))}>Probar conexión</button>
            <button
              type="button"
              disabled={busy}
              onClick={(e) => e.currentTarget.form!.reportValidity() && attempt(async () => {
                if (!(await save()).warning) setNotice({ kind: 'success', text: 'Conexión guardada.' })
                if (remember) { setPassword(''); setSshSecret('') }
              })}
            >
              Guardar
            </button>
            <button className="primary" disabled={busy}><Icon name="connect" />{busy ? 'Trabajando…' : 'Guardar y conectar'}</button>
          </footer>
        </form>
      </main>

      <SshPrompt />
      <PasswordDialog asking={asking} onClose={() => setAsking(null)} />
      <Dialog open={deleting} title={`Eliminar “${draft.name}”`} onClose={() => setDeleting(false)}>
        <p>Se borran el perfil y sus contraseñas del llavero. La base de datos no cambia.</p>
        <footer>
          <button data-initial-focus onClick={() => setDeleting(false)}>Cancelar</button>
          <button
            className="danger"
            onClick={() => {
              setDeleting(false)
              void attempt(async () => {
                const warning = await api.deleteProfile(draft.id)
                select(blank())
                if (warning) setNotice({ kind: 'warning', text: warning })
                await reload()
                void reloadTeam()
              })
            }}
          >
            <Icon name="delete" />Eliminar perfil
          </button>
        </footer>
      </Dialog>
      <TeamDialog open={teamOpen} profiles={profiles} team={team} onClose={() => setTeamOpen(false)} onChanged={() => { select(blank()); void reload(); void reloadTeam() }} />
      <Dialog open={licenses} title="Licencias" onClose={() => setLicenses(false)}>
        <pre className="licenses" tabIndex={0}>{`Iconos: Lucide\n\n${iconLicense}\n\nIBM Plex Sans\n\n${sansLicense}\n\nJetBrains Mono\n\n${monoLicense}`}</pre>
        <footer><button data-initial-focus onClick={() => setLicenses(false)}>Cerrar</button></footer>
      </Dialog>
    </div>
  )
}

function PasswordDialog({ asking, onClose }: { asking: Asking | null; onClose: () => void }) {
  return (
    <Dialog open={!!asking} title="Contraseña" onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault()
          const typed = String(new FormData(e.currentTarget).get('password') ?? '')
          onClose()
          asking!.go(typed)
        }}
      >
        {asking?.reason && <p className="notice warning"><Icon name="warning" /><span>{asking.reason}</span></p>}
        <label>Se usará solo para esta conexión<input data-initial-focus name="password" type="password" /></label>
        <footer>
          <button type="button" onClick={onClose}>Cancelar</button>
          <button className="primary">Continuar</button>
        </footer>
      </form>
    </Dialog>
  )
}
