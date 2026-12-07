# Specs de Balam

Estado: **borrador para revisión** · 2 de diciembre de 2026

Ocho fases. La 1 define la base visual; de la 2 a la 7 cubren los 19 requisitos originales, divididos en 41 puntos verificables. Después se agregaron las Edge Functions de Supabase: 4.4c en la fase 6 y la fase 8 completa.
Un requisito solo se marca como cubierto cuando pasan **todos** sus criterios P0 en los motores que le aplican.

| Fase | Spec | Resultado para el usuario | Tamaño | Depende de |
|---|---|---|---|---|
| 1 | [Design system, assets y SVG](fase-1-design-system.md) | Una interfaz coherente, con todo dentro del repo | S | — |
| 2 | [Seguridad y entornos](fase-2-seguridad.md) | Conectarse a producción sin miedo a equivocarse | M | 1 |
| 3 | [Uso diario](fase-3-uso-diario.md) | Trabajar todo el día en Balam | L | 2 |
| 4 | [Conectividad](fase-4-conectividad.md) | Llegar a servidores privados y a SQL Server | M | 2 |
| 5 | [Estructura y rendimiento](fase-5-estructura.md) | Diseñar tablas y entender consultas lentas | L | 3 |
| 6 | [Administración](fase-6-administracion.md) | Respaldar, comparar, vigilar y dar permisos | XL | 3, 5 |
| 7 | [NoSQL](fase-7-nosql.md) | Usar MongoDB y Redis en la misma app | L | 2, 4 |
| 8 | [Edge Functions de Supabase](fase-8-edge-functions.md) | Ver y publicar funciones junto a su base | M | 2 |
| 9 | [Navegar datos](fase-9-navegacion.md) | Seguir relaciones, editar JSON y elegir varias filas | M | 3 |
| 10 | [Terminal e IA](fase-10-terminal.md) | Usar las conexiones de Balam desde la terminal o un asistente de IA | M | 2, 3 |

El tamaño es relativo, no una fecha. La fase 4 puede ir antes que la 3 si SSH o SQL Server urgen.

## Trazabilidad

| ID | Necesidad | Fase | Hoy |
|---|---|---|---|
| 1.1 | Perfiles local, staging y producción, personales y de equipo | 2 | ✅ |
| 1.2 | Identificación visual del entorno | 2 | ✅ |
| 1.3 | Modo de solo lectura | 2 | ✅ |
| 1.4 | Confirmación en entornos críticos | 2 | ✅ |
| 1.5a | Túneles SSH | 4 | ✅ |
| 1.5b | Certificados SSL/TLS | 2 | ✅ |
| 1.5c | VPN | 2 y 4 | ✅ la del sistema, probada con WireGuard |
| 1.5d | Autenticación multifactor | 4 | ✅ por SSH |
| 1.6a | PostgreSQL, MySQL/MariaDB y SQLite | 2 | ✅ |
| 1.6b | SQL Server | 4 | ✅ con excepciones escritas |
| 1.6c | MongoDB | 7 | ✅ con excepciones escritas |
| 1.6d | Redis | 7 | ✅ con excepciones escritas |
| 2.1a | Explorar bases, tablas y vistas | 3 | ✅ |
| 2.1b | Explorar procedimientos y funciones | 3 | ✅ |
| 2.2a | Diagrama entidad-relación | 5 | ✅ |
| 2.2b | Crear y modificar tablas, columnas, tipos y relaciones | 5 | ✅ |
| 2.3a | Cuadrícula: ver, filtrar y ordenar | 3 | ✅ |
| 2.3b | Cuadrícula: insertar, actualizar y eliminar | 3 | ✅ |
| 2.4a | Llaves primarias y foráneas | 5 | ✅ |
| 2.4b | Índices | 5 | ✅ |
| 3.1a | Resaltado de sintaxis | 3 | ✅ |
| 3.1b | Autocompletado de tablas, columnas y palabras clave | 3 | ✅ |
| 3.1c | Formateo automático | 3 | ✅ |
| 3.2a | Historial separado por entorno | 3 | ✅ |
| 3.2b | Consultas favoritas | 3 | ✅ |
| 3.3 | Plan de ejecución (Explain) | 5 | ✅ |
| 3.4 | Transacciones manuales | 3 | ✅ |
| 4.1a | Comparar estructura | 6 | ✅ |
| 4.1b | Comparar datos | 6 | ✅ |
| 4.1c | Generar scripts de migración | 6 | ✅ |
| 4.2a | Exportar resultados a CSV y JSON | 3 | ✅ |
| 4.2b | Exportar e importar SQL, CSV, JSON y Excel | 6 | ✅ |
| 4.2c | Respaldar y restaurar estructura o datos | 6 | ✅ |
| 4.2d | Mover datos entre entornos | 6 | ✅ |
| 4.3a | Ver conexiones y consultas activas | 6 | ✅ |
| 4.3b | Cancelar consultas | 3 | ✅ |
| 4.3c | Ver uso de memoria | 6 | ✅ |
| 4.3d | Ver bloqueos (locks) | 6 | ✅ |
| 4.4a | Tareas programadas en el servidor | 6 | ✅ |
| 4.4b | Respaldos automáticos | 6 | ✅ |
| 4.4c | Llamar Edge Functions con horario | 6 | ✅ |
| 4.5 | Usuarios, roles y permisos granulares | 6 | ✅ |
| 5.1 | Conectar un proyecto de Supabase | 8 | ✅ probado solo con un servidor simulado |
| 5.2 | Ver Edge Functions | 8 | ✅ probado solo con un servidor simulado |
| 5.3 | Publicar y eliminar Edge Functions | 8 | ✅ probado solo con un servidor simulado |

4.3b aparece en dos fases: la 3 cancela tus propias consultas y la 6, las de otras sesiones.

### Base visual (fase 1)

El estado y los criterios están en [la fase 1](fase-1-design-system.md).

| ID | Necesidad | Fase |
|---|---|---|
| D.1 | Tokens de diseño | 1 |
| D.2 | Componentes y estados | 1 |
| D.3 | Marca y assets | 1 |
| D.4 | Iconos SVG | 1 |
| D.5 | Galería y comprobación automática | 1 |

## Alcance por motor

No todos los motores ofrecen lo mismo. Balam oculta lo que no aplica y explica por qué; no lo simula.

| Capacidad | PostgreSQL | MySQL / MariaDB | SQLite | SQL Server | MongoDB | Redis |
|---|---|---|---|---|---|---|
| Solo lectura en el servidor | Sesión | Sesión | Archivo | Solo por permisos del usuario | Solo por permisos del usuario | Solo por ACL |
| Procedimientos y funciones | Sí | Sí | No existen | Sí | No aplica | No aplica |
| Tareas programadas | Extensión `pg_cron` | Events | No existen | SQL Server Agent | No aplica | No aplica |
| Usuarios y permisos | Sí | Sí | No existen | Sí | Fuera de alcance | Fuera de alcance |
| ERD y llaves foráneas | Sí | Sí | Sí | Sí | No aplica | No aplica |

## Reglas para todas las fases

1. **La seguridad vive en el núcleo de Rust.** Toda escritura pasa por la misma compuerta (solo lectura y confirmación), venga del editor, la cuadrícula, el ERD o una restauración. La interfaz nunca es la única barrera.
2. **Nada se aplica a ciegas.** Toda acción visual que cambia algo muestra antes el SQL o comando exacto.
3. **Sin secretos en disco ni en logs.** Las contraseñas van al llavero del sistema.
4. **Los datos del usuario no salen de su equipo.** Balam es público y cualquiera lo descarga: el repo y los instaladores no llevan datos de nadie, y la app solo se conecta a los servidores que el usuario configura; Supabase también es opcional. Ver [privacidad](fase-2-seguridad.md#privacidad-y-distribución-pública).
5. **Sin telemetría.** El éxito se mide con pruebas automáticas y sesiones de uso, no con rastreo.
6. **Accesible:** todo se puede hacer con teclado, con foco visible y contraste de 4.5:1; el color nunca es la única señal.
7. **Terminado** significa: pruebas contra servidores reales en CI, `clippy` y `fmt` limpios, comprobación en la app real y README al día.

## Decisiones tomadas

- **Uso:** individual y en equipo. Los perfiles se comparten sin credenciales.
- **Acceso remoto:** SSH y TLS, combinables, en todos los motores de servidor, incluidos MongoDB y Redis.
- **Distribución:** código e instaladores públicos, sin datos personales.

- **Tareas y Edge Functions:** `pg_cron`, Events y SQL Server Agent; llamar Edge Functions con horario, y administrarlas en la fase 8.

## Supuestos por confirmar

| Supuesto | Si es falso, cambia |
|---|---|
| El equipo comparte perfiles con un archivo, sin un servidor de Balam | Haría falta un servicio con cuentas, que es otro proyecto |
| El segundo factor prioritario es el código por SSH; Entra ID pasa a P1 | Fase 4: Entra ID volvería a P0 |
| MongoDB y Redis no urgen | La fase 7 subiría de prioridad |
| Linux es la plataforma principal; Windows y macOS deben compilar | CI y pruebas por plataforma desde la fase 2 |
