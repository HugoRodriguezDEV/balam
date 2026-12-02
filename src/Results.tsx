import { memo } from 'react'
import type { QueryResult } from './api'

export const Results = memo(function Results({ result }: { result: QueryResult }) {
  if (result.columns.length === 0)
    return (
      <p className="empty">
        {result.rows_affected > 0 ? 'Cambios aplicados.' : 'La consulta terminó y no devolvió filas.'}
      </p>
    )
  return (
    <table>
      <thead>
        <tr>
          <th className="number" scope="col"><span className="sr-only">Fila</span></th>
          {result.columns.map((c, i) => <th key={i} scope="col">{c}</th>)}
        </tr>
      </thead>
      <tbody>
        {result.rows.map((row, i) => (
          <tr key={i}>
            <td className="number">{i + 1}</td>
            {row.map((cell, j) =>
              cell === null ? <td key={j} className="null">NULL</td> : <td key={j} title={cell}>{cell}</td>,
            )}
          </tr>
        ))}
      </tbody>
    </table>
  )
})
