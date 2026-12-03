import { useState } from 'react'
import * as api from './api'
import { Dialog } from './design/Dialog'
import { Icon } from './design/Icon'

type Choice = { label: string; source: api.Source }
type Props = { engine: api.Engine; choices: Choice[] | null; onClose: () => void; run: (action: () => Promise<void>) => void; onDone: (text: string) => void }

export function ExportDialog(props: Props) {
  return (
    <Dialog open={!!props.choices} title="Exportar" onClose={props.onClose}>
      <Body {...props} choices={props.choices ?? []} />
    </Dialog>
  )
}

function Body({ engine, choices, onClose, run, onDone }: Props & { choices: Choice[] }) {
  const [index, setIndex] = useState(0)
  const [format, setFormat] = useState<api.Format>(DEFAULT_FORMAT)

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        onClose()
        run(async () => {
          const rows = await api.exportData(choices[index].source, format)
          if (rows !== null) onDone(`Exportado: ${api.describeSize(rows, 'fila', 'filas')}.`)
        })
      }}
    >
      <label>Qué exportar
        <select data-initial-focus value={index} onChange={(e) => setIndex(Number(e.target.value))}>
          {choices.map((c, i) => <option key={c.label} value={i}>{c.label}</option>)}
        </select>
      </label>
      <FormatFields engine={engine} value={format} onChange={setFormat} />
      <footer>
        <button type="button" onClick={onClose}>Cancelar</button>
        <button className="primary"><Icon name="export" />Elegir dónde guardar…</button>
      </footer>
    </form>
  )
}

export const DEFAULT_FORMAT: api.Format = { format: 'csv', separator: ',', neutralize: true }

export function FormatFields({ engine, value, onChange }: { engine: api.Engine; value: api.Format; onChange: (f: api.Format) => void }) {
  function pick(format: string) {
    if (format === 'csv') onChange(DEFAULT_FORMAT)
    else if (format === 'sql') onChange({ format, engine })
    else onChange({ format: format as 'json' | 'xlsx' })
  }
  return (
    <>
      <label>Formato
        <select value={value.format} onChange={(e) => pick(e.target.value)}>
          <option value="csv">CSV (UTF-8)</option>
          <option value="json">JSON</option>
          <option value="xlsx">Excel (.xlsx)</option>
          <option value="sql">SQL</option>
        </select>
      </label>
      {value.format === 'xlsx' && <p className="hint">Una hoja admite hasta 1 048 575 filas. Los números de más de 15 cifras y los que empiezan con cero se guardan como texto.</p>}
      {value.format === 'csv' && (
        <>
          <SeparatorField value={value.separator} onChange={(separator) => onChange({ ...value, separator })} />
          <label className="check">
            <input type="checkbox" checked={value.neutralize} onChange={(e) => onChange({ ...value, neutralize: e.target.checked })} />
            Evitar que Excel ejecute celdas como fórmulas (les antepone un apóstrofo)
          </label>
        </>
      )}
    </>
  )
}

export function SeparatorField({ value, onChange }: { value: string; onChange: (s: string) => void }) {
  return (
    <label>Separador
      <select value={value} onChange={(e) => onChange(e.target.value)}>
        <option value=",">Coma</option>
        <option value=";">Punto y coma</option>
        <option value={'\t'}>Tabulador</option>
        <option value="|">Barra vertical</option>
      </select>
    </label>
  )
}
