# Fase 9 — Navegar datos

**Cubre:** mejoras de la cuadrícula y del explorador

## Problema
Para revisar datos relacionados había que escribir SQL a mano: buscar la fila a la que apunta una llave foránea, editar un JSON largo en una celda de una línea o borrar varias filas una por una.

## Objetivos
- Moverse entre tablas relacionadas sin escribir SQL.
- Ver cuánto hay en cada tabla antes de abrirla.
- Pasar de la cuadrícula al editor sin perder los filtros.

## Fuera de alcance
- **Copiar el aspecto de otra herramienta:** se adoptan patrones de uso comunes en navegadores de datos, no su diseño.
- **Conteos exactos en el explorador:** son las estadísticas del servidor; contar cada tabla sería lento en bases grandes.
- **Llaves foráneas de varias columnas:** no se ofrecen como enlace.

## Requisitos
- [x] Casillas para elegir filas, con «elegir todas»; Supr y el botón de abajo borran o conservan las elegidas.
- [x] «Columnas» oculta y muestra columnas. La elección se guarda solo en este equipo y siempre queda una visible.
- [x] Arriba a la derecha: filas, tiempo de la consulta, filas por página y «Desde la fila».
- [x] Cada condición del filtro muestra su símbolo SQL (`=`, `<>`, `LIKE`, `IN`, `IS NULL`…). Se agregan `<>`, `>=`, `<=`, `LIKE`, `NOT LIKE` e `IN`.
- [x] «Abrir en SQL» lleva la consulta de la cuadrícula, con filtros, orden y página, al editor.
- [x] El explorador muestra las filas aproximadas de cada tabla y deja elegir un esquema cuando hay varios.
- [x] Las columnas JSON se editan en un panel con resaltado, formato y validación; una columna `json` no acepta JSON inválido.
- [x] Una llave foránea de una columna se ve como enlace: la flecha o `Ctrl+Enter` abren la tabla relacionada filtrada en esa fila.

## Pruebas
- `daily.rs` cubre los operadores nuevos, el SQL de «Abrir en SQL» (con comillas escapadas) y la detección de llaves foráneas en PostgreSQL, MySQL/MariaDB, SQL Server y SQLite.
- Revisión en la app real con datos inventados.
