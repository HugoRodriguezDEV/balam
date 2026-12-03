import { useState, type ReactNode } from 'react'
import { Dialog } from './Dialog'

type Props = {
  /** Lo que dice el botón. */
  children: ReactNode
  /** Título y explicación del diálogo. */
  title: string
  text: string
  /** El verbo del botón que confirma. */
  action: string
  disabled?: boolean
  className?: string
  onConfirm: () => void
}

/** Un botón que pregunta antes, para acciones que no tocan la base pero no se deshacen. */
export function SureButton({ children, title, text, action, disabled, className = 'danger-quiet', onConfirm }: Props) {
  const [open, setOpen] = useState(false)
  return (
    <>
      <button type="button" className={className} disabled={disabled} onClick={() => setOpen(true)}>{children}</button>
      <Dialog open={open} title={title} onClose={() => setOpen(false)}>
        <p>{text}</p>
        <footer>
          <button type="button" data-initial-focus onClick={() => setOpen(false)}>Cancelar</button>
          <button type="button" className="danger" onClick={() => { setOpen(false); onConfirm() }}>{action}</button>
        </footer>
      </Dialog>
    </>
  )
}
