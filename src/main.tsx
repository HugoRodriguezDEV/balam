import '@fontsource/ibm-plex-sans/latin-400.css'
import '@fontsource/ibm-plex-sans/latin-500.css'
import '@fontsource/ibm-plex-sans/latin-600.css'
import '@fontsource/jetbrains-mono/latin-400.css'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import { SshPrompt } from './SshPrompt'
import { TerminalAsk } from './TerminalAsk'
import { applyPalette, savedPalette } from './design/palette'
import './styles.css'

applyPalette(savedPalette())
createRoot(document.getElementById('root')!).render(
  <>
    <App />
    {/* Fuera de App: también preguntan con una conexión abierta, o por la terminal. */}
    <SshPrompt />
    <TerminalAsk />
  </>,
)
