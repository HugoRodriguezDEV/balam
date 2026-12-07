import { useEffect, useState } from 'react'
import * as api from './api'
import { Dialog } from './design/Dialog'
import { Icon } from './design/Icon'
import { applyPalette, PALETTES, savedPalette, type Palette } from './design/palette'

export function SettingsButton() {
  const [open, setOpen] = useState(false)
  const [palette, setPalette] = useState(savedPalette)

  function choose(next: Palette) {
    setPalette(next)
    applyPalette(next)
  }

  return (
    <>
      <button type="button" className="square" onClick={() => setOpen(true)} aria-label="Configuración" title="Configuración">
        <Icon name="settings" />
      </button>
      <Dialog open={open} title="Configuración" onClose={() => setOpen(false)}>
        <fieldset className="choices">
          <legend>Paleta</legend>
          {(Object.keys(PALETTES) as Palette[]).map((id) => (
            <label key={id}>
              <input
                type="radio"
                name="palette"
                checked={palette === id}
                data-initial-focus={palette === id || undefined}
                onChange={() => choose(id)}
              />
              {PALETTES[id]}
            </label>
          ))}
        </fieldset>
        <TerminalSetting />
        <footer><button type="button" onClick={() => setOpen(false)}>Cerrar</button></footer>
      </Dialog>
    </>
  )
}

/** balam-cli usa las conexiones guardadas; apagado hasta que la persona lo activa. */
function TerminalSetting() {
  const [status, setStatus] = useState<api.TerminalStatus | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => { api.terminalStatus().then(setStatus, (e) => setError(String(e))) }, [])

  async function toggle(enabled: boolean) {
    setError(null)
    try { setStatus(await api.setTerminal(enabled)) } catch (e) { setError(String(e)) }
  }

  return (
    <fieldset className="terminal-setting">
      <legend>Terminal</legend>
      <label className="check">
        <input type="checkbox" checked={status?.enabled ?? false} disabled={!status} onChange={(e) => toggle(e.target.checked)} />
        Permitir que <code>balam-cli</code> use mis conexiones
      </label>
      <p className="hint">
        Cualquier programa de tu usuario, incluido un asistente de IA, podrá consultar sin pedir contraseñas.
        Las escrituras que piden confirmación y las conexiones de producción se aprueban aquí, en esta ventana.
        Al apagarlo se cierran las sesiones de la terminal.
      </p>
      {status?.enabled && <p className="hint">Prueba en una terminal: <code>balam-cli list</code></p>}
      {status?.problem && <p className="failed" role="alert">No se pudo atender a la terminal: {status.problem}</p>}
      {error && <p className="failed" role="alert">{error}</p>}
    </fieldset>
  )
}
