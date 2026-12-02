# Fase 5 — Estructura y rendimiento

**Cubre:** 2.2a, 2.2b, 2.4a, 2.4b, 3.3

## Problema
Cambiar una tabla o averiguar por qué una consulta tarda exige recordar la sintaxis de cada motor. Es lento y, en tablas grandes, un cambio mal elegido puede bloquear la aplicación.

## Objetivos
- Crear dos tablas relacionadas sin escribir SQL.
- Entender las relaciones de una base desconocida en un diagrama.
- Encontrar el paso más costoso de una consulta de un vistazo.

## Fuera de alcance
- **Comparar bases y migrar:** fase 6, que reutiliza el modelo de esquema de esta.
- **Recomendar índices automáticamente:** requiere datos de carga reales.
- **Diagramas colaborativos.**

## Historias
- Como desarrollador nuevo, quiero ver el diagrama para entender el sistema.
- Como desarrollador, quiero agregar una columna y revisar el SQL antes de aplicarlo.
- Como desarrollador, quiero saber si mi consulta usa un índice.

## Requisitos P0

### 2.2a Diagrama entidad-relación
- [x] Se genera desde las llaves foráneas existentes, con tablas, columnas, tipos y cardinalidad.
- [x] 200 tablas se acomodan en menos de 3 segundos; se puede buscar, acercar y mostrar un subconjunto.
- [x] La posición se guarda por perfil y se exporta a SVG y PNG.
- [x] Hay una lista equivalente para teclado y lector de pantalla.

### 2.2b Crear y modificar tablas, columnas, tipos y relaciones
- [x] Crear, renombrar y eliminar tablas y columnas; cambiar tipo, nulabilidad y valor por omisión.
- [x] Crear una relación arrastrando entre columnas o con un formulario.
- [x] Los cambios se acumulan, se muestran como SQL del motor y se aplican juntos.
- [x] Renombrar genera un renombrado, nunca eliminar y crear.
- [x] Se avisa de pérdida de datos, reescritura o bloqueo de tabla.
- [x] Si algo falla, se indica qué se aplicó; en motores con DDL no transaccional se advierte antes.
- [x] En SQLite, los cambios que exigen recrear la tabla conservan datos, índices y triggers.

### 2.4a Llaves primarias y foráneas
- [x] Crear y eliminar llaves simples y compuestas, con acciones `ON DELETE` y `ON UPDATE`.
- [x] Antes de crear una foránea se muestran las filas que la violarían.

### 2.4b Índices
- [x] Listar, crear y eliminar: únicos, compuestos y con orden; parciales donde existan.
- [x] Muestra tamaño y uso cuando el motor los ofrece.
- [x] PostgreSQL ofrece `CONCURRENTLY`, por omisión en producción, y detecta índices que quedaron inválidos.

### 3.3 Plan de ejecución
- [x] Muestra el plan como árbol y como texto original en PostgreSQL, MySQL/MariaDB, SQLite y SQL Server.
- [x] Resalta el paso más costoso, los recorridos completos y las estimaciones alejadas de lo real, cuando haya datos.
- [x] Por omisión usa el plan estimado, que no ejecuta la consulta.
- [x] El plan real advierte que **sí ejecuta** la consulta y pasa por la compuerta de la fase 2.

## Requisitos P1
- Crear un diagrama desde cero, sin conexión.
- Comparar dos planes.

## Diseño técnico
- `balam-core::schema`: modelo común del esquema y generador de DDL por motor. Es la base de la fase 6.
- Diagrama en SVG propio, el mismo en pantalla y al exportar, con acomodo de `@dagrejs/dagre` (MIT). `elkjs` es EPL-2.0 y `@xyflow/react` no hizo falta.
- Planes: JSON en PostgreSQL y MySQL, `EXPLAIN QUERY PLAN` en SQLite y XML en SQL Server.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| DDL que bloquea una tabla en producción | Advertencias, tiempo límite de espera de bloqueo y confirmación |
| El modelo común pierde detalles propios de un motor | Lo no reconocido se conserva y no se modifica |

## Límites conocidos
- **SQLite:** no publica tamaño ni uso de índices, y no tiene plan real. Si Balam no entiende por completo un `CREATE TABLE`, se niega a recrear la tabla.
- **MySQL 8:** solo ofrece plan real cuando `EXPLAIN ANALYZE` lo admite. MariaDB 10.5 no publica costos estimados.
- **Columnas calculadas y de identidad:** se muestran y se conservan, pero se modifican con SQL.
- **Restricciones `CHECK`, particiones y comentarios:** aún no están en el modelo. Los cambios no las tocan, pero regenerar una tabla desde el modelo no las incluye. La fase 6 debe resolverlo antes de comparar esquemas.
- **PostgreSQL 12 o posterior** para leer la estructura.

## Preguntas abiertas
- No bloquea (usuario): ¿cuántas tablas tiene la base más grande que usarán?

## Éxito
- 4 de 5 personas crean dos tablas relacionadas sin escribir SQL.
- Crear, leer y volver a generar un esquema produce el mismo resultado en todos los motores SQL.
