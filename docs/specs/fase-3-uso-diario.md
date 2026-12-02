# Fase 3 — Uso diario

**Cubre:** 2.1a, 2.1b, 2.3a, 2.3b, 3.1a, 3.1b, 3.1c, 3.2a, 3.2b, 3.4, 4.2a, 4.3b

## Problema
Balam ejecuta SQL, pero obliga a volver a otra herramienta para corregir una celda, encontrar una función, recuperar una consulta de ayer o detener una que se quedó corriendo.

## Objetivos
- Completar explorar, consultar, corregir una fila y exportar sin salir de Balam.
- Cancelar una consulta propia en menos de 2 segundos con el servidor disponible.
- Recuperar cualquier consulta ejecutada, sin mezclar entornos.
- Ninguna edición se pierde ni pisa un cambio ajeno en silencio.

## Fuera de alcance
- **Cambiar estructura:** fase 5.
- **Importar y Excel:** fase 6.
- **Autocompletado con IA:** enviaría esquemas a terceros.

## Historias
- Como desarrollador, quiero navegar bases, tablas, vistas y funciones para entender un sistema ajeno.
- Como analista, quiero filtrar y ordenar sin escribir SQL.
- Como soporte, quiero corregir una fila viendo antes el cambio exacto.
- Como desarrollador, quiero revertir una transacción cuando el resultado no es el esperado.

## Requisitos P0

### 2.1a Bases, tablas y vistas
- [ ] Árbol base → esquema → tablas y vistas → columnas con tipo y nulabilidad.
- [ ] Carga por nivel: una base con 5000 tablas muestra el primer nivel en menos de 1 segundo en red local.
- [ ] Cambiar de base conserva el perfil, el entorno y sus protecciones.
- [ ] Un objeto sin permisos muestra el motivo y no rompe el árbol.

### 2.1b Procedimientos y funciones
- [ ] Lista procedimientos, funciones y triggers con su firma y definición.
- [ ] Distingue funciones sobrecargadas en PostgreSQL.
- [ ] SQLite oculta las secciones que no existen.

### 2.3a Ver, filtrar y ordenar
- [ ] Páginas con tamaño configurable y orden estable; desplazarse por 100 000 filas no carga todas en memoria.
- [ ] Filtros por columna (igual, contiene, mayor, menor, nulo) y orden por varias columnas, ejecutados en el servidor.
- [ ] Los valores viajan como parámetros, nunca concatenados.
- [ ] `NULL`, texto vacío y binario se distinguen.

### 2.3b Insertar, actualizar y eliminar
- [ ] Los cambios quedan pendientes y marcados hasta pulsar "Aplicar", que muestra el SQL.
- [ ] Se aplican en una transacción: todo o nada.
- [ ] Solo se edita con llave primaria o única no nula; si no hay, la cuadrícula explica por qué es de solo lectura.
- [ ] Si otra persona cambió la fila, no se sobrescribe: se muestran ambos valores.
- [ ] Cada `UPDATE` o `DELETE` debe afectar exactamente una fila o se revierte todo.
- [ ] Respeta solo lectura y confirmación de la fase 2.
- [ ] Cerrar con cambios pendientes pide confirmación.

### 3.1a Resaltado
- [ ] Usa el dialecto del motor conectado.

### 3.1b Autocompletado
- [ ] Sugiere palabras clave, esquemas, tablas y columnas, y resuelve alias (`c.` en `FROM clientes c`).
- [ ] Responde en menos de 100 ms con 5000 tablas, usando metadatos en caché.

### 3.1c Formateo
- [ ] Formatea la selección o todo con un atajo y se deshace en un paso.
- [ ] No altera cadenas ni comentarios; si no entiende el SQL, lo deja igual y avisa.

### 3.2a Historial por entorno
- [ ] Guarda SQL, perfil, entorno, fecha, duración y resultado (éxito, error o cancelada), no las filas.
- [ ] Filtra por entorno y, por omisión, muestra solo el actual.
- [ ] Abrir una entrada la copia al editor; nunca la ejecuta.
- [ ] Se puede borrar, limitar por antigüedad y desactivar por perfil. No se guardan sentencias que fijan contraseñas.

### 3.2b Favoritos
- [ ] Guardar con nombre, carpeta y búsqueda; para un perfil o para todos.

### 3.4 Transacciones
- [ ] Modo automático o manual por sesión; manual por omisión en producción cuando se permite escribir.
- [ ] Botones "Confirmar" y "Revertir" con indicador de transacción abierta y su duración.
- [ ] El indicador es correcto aunque se escriba `BEGIN` o `COMMIT` a mano, y muestra si la transacción falló.
- [ ] Desconectar o cerrar con una transacción abierta pregunta qué hacer.
- [ ] Avisa de sentencias que confirman solas, como DDL en MySQL.

### 4.2a Exportar resultados
- [ ] CSV (UTF-8, separador elegible) y JSON, de lo visible o de la consulta completa, sin cargarla en memoria.
- [ ] El CSV ofrece neutralizar celdas que una hoja de cálculo interpretaría como fórmula.

### 4.3b Cancelar consultas propias
- [ ] El botón y `Esc` cancelan en PostgreSQL, MySQL y SQLite, y la sesión sigue utilizable.
- [ ] La interfaz informa si la transacción quedó abierta o revertida.

## Requisitos P1
- Varias pestañas de editor y recuperación de borradores.
- Ejecutar solo la selección o la sentencia del cursor.
- Mostrar todos los conjuntos de resultados de un lote.

## Diseño técnico
- Conexión aparte para metadatos, para que el explorador no interfiera con transacciones ni espere consultas.
- Cancelación: `pg_cancel_backend` y `KILL QUERY` desde una segunda conexión; manejador de progreso en SQLite.
- El comando `execute` deja de bloquear el resto de la app mientras corre.
- Historial y favoritos en un SQLite local con permisos solo para el usuario.
- La cuadrícula necesita tipos y llaves; hoy todo llega como texto. El núcleo agrega metadatos de columna, también para resultados sin filas.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| El historial guarda datos personales escritos en el SQL | Aviso, caducidad y opción de desactivarlo |
| Tipos poco comunes se dañan al editarlos | Lista de tipos editables; los demás son de solo lectura |

## Preguntas abiertas
- No bloquea (usuario): ¿cuántos días conservar el historial? Propuesta: 90.

## Éxito
- 4 de 5 personas completan explorar → filtrar → corregir → exportar sin ayuda.
- 0 escrituras perdidas en las pruebas de edición simultánea.
