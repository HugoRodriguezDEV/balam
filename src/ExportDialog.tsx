import { useState } from 'react'
import * as api from './api'
import { Dialog } from './design/Dialog'
import { Icon } from './design/Icon'

type Choice = { label: string; source: api.Source }
type Props = { choices: Choice[] | null; onClose: () => void; run: (action: () => Promise<void>) => void; onDone: (text: string) => void }

export function ExportDialog(props: Props) {
  return (
    <Dialog open={!!props.choices} title="Exportar" onClose={props.onClose}>
      <Body {...props} choices={props.choices ?? []} />
    </Dialog>
  )
}

function Body({ choices, onClose, run, onDone }: Props & { choices: Choice[] }) {
  const [index, setIndex] = useState(0)
  const [format, setFormat] = useState<'csv' | 'json'>('csv')
  const [separator, setSeparator] = useState(',')
  const [neutralize, setNeutralize] = useState(true)

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        onClose()
        run(async () => {
          const rows = await api.exportData(choices[index].source, format === 'csv' ? { format, separator, neutralize } : { format })
          if (rows !== null) onDone(`Exportado: ${api.describeSize(rows, 'fila', 'filas')}.`)
        })
      }}
    >
      <label>Qué exportar
        <select data-initial-focus value={index} onChange={(e) => setIndex(Number(e.target.value))}>
          {choices.map((c, i) => <option key={c.label} value={i}>{c.label}</option>)}
        </select>
      </label>
      <label>Formato
        <select value={format} onChange={(e) => setFormat(e.target.value as 'csv' | 'json')}>
          <option value="csv">CSV (UTF-8)</option>
          <option value="json">JSON</option>
        </select>
      </label>
      {format === 'csv' && (
        <>
          <label>Separador
            <select value={separator} onChange={(e) => setSeparator(e.target.value)}>
              <option value=",">Coma</option>
              <option value=";">Punto y coma</option>
              <option value={'\t'}>Tabulador</option>
              <option value="|">Barra vertical</option>
            </select>
          </label>
          <label className="check">
            <input type="checkbox" checked={neutralize} onChange={(e) => setNeutralize(e.target.checked)} />
            Evitar que Excel ejecute celdas como fórmulas
          </label>
        </>
      )}
      <footer>
        <button type="button" onClick={onClose}>Cancelar</button>
        <button className="primary"><Icon name="export" />Elegir dónde guardar…</button>
      </footer>
    </form>
  )
}
