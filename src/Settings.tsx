import { useState } from 'react'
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
        <footer><button type="button" onClick={() => setOpen(false)}>Cerrar</button></footer>
      </Dialog>
    </>
  )
}
