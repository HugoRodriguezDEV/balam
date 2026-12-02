export const PALETTES = { obsidiana: 'Obsidiana', jade: 'Jade', medianoche: 'Medianoche' }
export type Palette = keyof typeof PALETTES
const KEY = 'balam.palette'

// El almacenamiento puede no estar disponible; en ese caso se usa la paleta por omisión.
export function savedPalette(): Palette {
  try {
    const value = localStorage.getItem(KEY)
    if (value && Object.hasOwn(PALETTES, value)) return value as Palette
  } catch {}
  return 'obsidiana'
}

export function applyPalette(palette: Palette) {
  document.documentElement.dataset.palette = palette
  try {
    localStorage.setItem(KEY, palette)
  } catch {}
}
