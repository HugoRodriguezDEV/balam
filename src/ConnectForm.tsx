import { useState, type FormEvent } from 'react'
import type { Config } from './api'

type Engine = Config['engine']
const PORTS = { postgres: 5432, mysql: 3306 }

export function ConnectForm({ busy, onConnect }: { busy: boolean; onConnect: (c: Config) => void }) {
  const [engine, setEngine] = useState<Engine>('postgres')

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
    <form className="connect" onSubmit={submit}>
      <label>
        Motor
        <select value={engine} onChange={(e) => setEngine(e.target.value as Engine)}>
          <option value="postgres">PostgreSQL</option>
          <option value="mysql">MySQL / MariaDB</option>
          <option value="sqlite">SQLite</option>
          <option disabled>SQL Server (próximamente)</option>
        </select>
      </label>
      {engine === 'sqlite' ? (
        <label>Archivo<input name="path" placeholder="/ruta/a/datos.db" required /></label>
      ) : (
        <>
          <label>Servidor<input name="host" defaultValue="localhost" required /></label>
          <label>
            Puerto
            <input key={engine} name="port" type="number" min={1} max={65535} defaultValue={PORTS[engine]} required />
          </label>
          <label>Usuario<input name="user" required /></label>
          <label>Contraseña<input name="password" type="password" /></label>
          <label>Base de datos<input name="database" required /></label>
        </>
      )}
      <button disabled={busy}>Conectar</button>
    </form>
  )
}
