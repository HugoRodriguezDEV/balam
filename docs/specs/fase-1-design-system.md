# Fase 1 — Design system, assets y SVG

**Cubre:** D.1, D.2, D.3, D.4, D.5 · Reglas de uso en [DESIGN.md](../../DESIGN.md)

## Problema
Las fases siguientes agregan muchas pantallas. Sin una base común, cada una inventaría sus colores, iconos y estados, y las señales de seguridad, como "estás en producción", perderían consistencia.

## Objetivos
- Construir las fases 2 a 7 sin colores sueltos.
- Que todos los assets estén en el repo y la app no descargue ninguno.
- Que CI detecte contrastes insuficientes y SVG inseguros.

## Fuera de alcance
- **Librería publicada en npm:** solo la usa Balam.
- **Logos de los motores:** son marcas ajenas.
- **Landing page:** es otro proyecto.

## Historias
- Como colaborador, quiero ver componentes e iconos en un lugar para no duplicarlos.
- Como usuario, quiero distinguir el entorno aunque no perciba bien los colores.

## Requisitos P0

### D.1 Tokens
- [x] Color, tipografía, espacio, forma y movimiento en un solo archivo.
- [x] Colores de entorno separados del color de la marca.
- [x] Tres paletas oscuras elegibles en Configuración: Obsidiana (por omisión), Jade y Medianoche. La elección persiste.
- [x] Ningún color fuera de ese archivo, salvo en los SVG de marca.

### D.2 Componentes y estados
- [x] Botones, campos, resultados y etiqueta de entorno.
- [x] Diálogo de confirmación, con foco inicial en "Cancelar".
- [x] Pestañas, menú contextual y aviso temporal.
- [x] Cada componente muestra en la galería sus estados normal, foco, desactivado, cargando, vacío y error, cuando apliquen.

### D.3 Marca y assets
- [x] Símbolo de un color, logo para fondo claro y oscuro, e icono de la app, en SVG.
- [x] El logo no depende de fuentes instaladas.
- [x] Fuentes incluidas en la app.
- [x] Logos e icono de la app con los colores de Obsidiana, fijos en todas las paletas.
- [x] Símbolo del jaguar aprobado el 2 de diciembre de 2026.

### D.4 Iconos SVG
- [x] Iconos para las funciones previstas en las fases 2 a 7.
- [x] Un archivo por concepto, con `currentColor`, cuadrícula de 24 y nombre comprobado por TypeScript.
- [x] Licencia incluida en el repo.
- [x] La app compilada incluye los avisos de licencia de iconos y fuentes, visibles desde la pantalla de conexión.

### D.5 Galería y comprobación
- [x] `design.html` muestra marca, colores, componentes e iconos, y no entra en la app compilada.
- [x] `npm run check:design` corre en CI.

## Requisitos P1
- Modo claro.
- Imagen para compartir en redes y GitHub.
- Ilustraciones para estados vacíos.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| Construir componentes que nadie usa | Se agregan cuando una fase los necesita; el diálogo es el primero, por la fase 2 |
| Un SVG externo con código | CI rechaza scripts, eventos, estilos y referencias externas |

## Éxito
- 0 colores sueltos y 0 contrastes insuficientes en CI.
- La fase 2 se construye sin agregar colores nuevos.
