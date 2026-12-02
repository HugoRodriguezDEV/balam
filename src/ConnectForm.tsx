import { useState, type FormEvent } from 'react'
import iconLicense from './assets/icons/LICENSE?raw'
import sansLicense from './assets/licenses/ibm-plex-sans.txt?raw'
import monoLicense from './assets/licenses/jetbrains-mono.txt?raw'
import type { Config } from './api'
import { Dialog } from './design/Dialog'
import { Mark } from './design/Icon'
import { SettingsButton } from './Settings'

type Engine = Config['engine']
export const ENGINES: Record<Engine, string> = {
  postgres: 'PostgreSQL',
  mysql: 'MySQL / MariaDB',
  sqlite: 'SQLite',
}
const PORTS = { postgres: 5432, mysql: 3306 }

type Props = { busy: boolean; error: string; onConnect: (c: Config) => void }

export function ConnectForm({ busy, error, onConnect }: Props) {
  const [engine, setEngine] = useState<Engine>('postgres')
  const [licenses, setLicenses] = useState(false)

  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const data = new FormData(e.currentTarget)
    const get = (key: string) => String(data.get(key) ?? '')
    onConnect(
      engine === 'sqlite'
        ? { engine, path: get('path') }
        : {
            engine,
            host: get('host'),
            port: Number(get('port')),
            user: get('user'),
            password: get('password'),
            database: get('database'),
          },
    )
  }

  return (
    <main className="welcome">
      <form className="connect" onSubmit={submit} aria-busy={busy}>
        <header>
          <Mark />
          <h1>Conectar a una base de datos</h1>
        </header>
        <fieldset className="choices">
          <legend>Motor</legend>
          {(Object.keys(ENGINES) as Engine[]).map((id) => (
            <label key={id}>
              <input type="radio" name="engine" checked={engine === id} onChange={() => setEngine(id)} />
              {ENGINES[id]}
            </label>
          ))}
        </fieldset>
        {engine === 'sqlite' ? (
          <label>Archivo<input name="path" placeholder="/ruta/a/datos.db" spellCheck={false} required /></label>
        ) : (
          <>
            <div className="row">
              <label>Servidor<input name="host" defaultValue="localhost" spellCheck={false} required /></label>
              <label>
                Puerto
                <input key={engine} name="port" type="number" min={1} max={65535} defaultValue={PORTS[engine]} required />
              </label>
            </div>
            <label>Base de datos<input name="database" spellCheck={false} required /></label>
            <label>Usuario<input name="user" spellCheck={false} autoComplete="off" required /></label>
            <label>Contraseña<input name="password" type="password" /></label>
          </>
        )}
        {error && <p className="error" role="alert">{error}</p>}
        <button className="primary" disabled={busy}>{busy ? 'Conectando…' : 'Conectar'}</button>
        <p className="hint">La contraseña no se guarda. SQL Server llegará en una próxima versión.</p>
        <button type="button" className="link" onClick={() => setLicenses(true)}>Licencias de iconos y fuentes</button>
      </form>
      <div className="corner"><SettingsButton /></div>
      <Dialog open={licenses} title="Licencias" onClose={() => setLicenses(false)}>
        <pre className="licenses" tabIndex={0}>{`Iconos: Lucide\n\n${iconLicense}\n\nIBM Plex Sans\n\n${sansLicense}\n\nJetBrains Mono\n\n${monoLicense}`}</pre>
        <footer><button data-initial-focus onClick={() => setLicenses(false)}>Cerrar</button></footer>
      </Dialog>
    </main>
  )
}
