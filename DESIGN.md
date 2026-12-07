# Design system de Balam

Densa, sobria y clara: es una herramienta que se usa todo el día. Para verlo todo: `npm run dev` y abrir `http://localhost:1420/design.html`.

| Qué | Dónde |
|---|---|
| Colores, tipografía, espacio y movimiento | `src/design/tokens.css` |
| Estilos de los componentes | `src/styles.css` |
| Iconos | `src/assets/icons/*.svg`, registrados en `src/design/icons.ts` |
| Marca | `src/assets/brand/*.svg` |
| Galería (no entra en la app compilada) | `src/design/gallery.tsx` |
| Comprobación automática | `npm run check:design`, también en CI |

## Color
- Los valores viven solo en `tokens.css`; el resto del código usa `var(--token)`.
- Hay tres paletas en Configuración: **Obsidiana** (por omisión, en `tokens.css`), **Jade** y **Medianoche** (en `palettes.css`). El verificador revisa el contraste de las tres.
- Obsidiana es negro neutro y acción principal casi blanca (`--accent`). El color se reserva para entornos, estados y SQL, para que producción resalte.
- **Entornos:** verde local, azul pruebas, rojo producción. Siempre con icono y nombre: usa `EnvBadge`.
- El texto cumple 4.5:1 y los bordes de campos, 3:1.
- Solo hay modo oscuro.

## Tipografía y espacio
- **IBM Plex Sans** para la interfaz y **JetBrains Mono** para SQL y datos. Van incluidas en la app; no se descarga nada.
- Tamaños de 12, 13, 14 y 20 px. Espacio en múltiplos de 4. Radio único de 4 px.

## Movimiento y espera
- Solo respuesta al presionar y cambios de color. Lo que se hace con el teclado no se anima, y una fila de lista o una pestaña no se encoge al presionarla.
- Se respeta "reducir movimiento".
- **Lo rápido no parpadea:** Cancelar, «Ejecutando…» y el atenuado de botones y tablas aparecen solo si la acción pasa de 400 ms (300 ms en CSS). Pasado un segundo, la barra de estado cuenta los segundos y recuerda que `Esc` cancela.
- Mientras Balam espera una confirmación, no corre ningún contador.
- Una vista que carga dice «Cargando…»; nunca muestra un vacío falso como «no hay tablas».

## Componentes
| Componente | Uso |
|---|---|
| `Dialog`, `ConfirmDialog` | El foco empieza en "Cancelar" y `Enter` en el campo no confirma |
| `Tabs` | Flechas, Inicio y Fin; con `onClose`, se cierran con ×, clic central, Supr o `Ctrl+W` |
| `SureButton` | Botón que confirma con un diálogo antes de una acción que no se deshace |
| `Menu` | Menú contextual; se monta al abrir |
| `Toast` | Los errores no desaparecen solos |
| `EnvBadge`, `Icon`, `Mark` | Entorno, iconos y símbolo |

- Una sola acción principal (`button.primary`) por vista. Un botón desactivado dice qué falta, en `title` o en una pista al lado.
- **Peso del rojo:** `button.danger` (rojo sólido) solo confirma, dentro de un diálogo. Borrar en una fila o barra usa `button.danger-quiet` y va al otro extremo de las acciones frecuentes (`push-left` o `push-right`).
- Lo que no se deshace y no pasa por el núcleo (olvidar un token, dejar de respaldar, borrar el historial) se confirma con `SureButton` o en el mismo panel.
- Cambiar de conexión, de sección o de pestaña nunca borra en silencio lo que estabas escribiendo.
- Los campos de texto recortan los espacios de los bordes antes de guardar; pegar `servidor:puerto` o una dirección del panel de Supabase se separa solo.
- Un botón de solo icono (`button.square`) lleva `aria-label` y `title`.
- Cada vista define sus estados: vacío, cargando, error y con datos. El error dice qué pasó y usa `role="alert"`.
- Si una carga falla, la vista lo dice y ofrece «Reintentar»: nunca se queda en «Cargando…» ni muestra un vacío falso.
- Un error se muestra en la pestaña donde ocurrió, no en la siguiente que abras.
- Las etiquetas de espera («Conectando…», «Trabajando…») aparecen solo si la espera pasa de 400 ms (`useSlow`): lo rápido no parpadea.
- Un editor en línea responde igual en toda la app: Esc cancela y Enter (o Ctrl+Enter si admite varias líneas) guarda.
- Cuando el botón pulsado desaparece, el foco va a un lugar útil (el primer campo, la acción principal, la lista), nunca a la página.
- Lo que se borra sin pasar por el núcleo (un favorito, el acomodo del diagrama) ofrece «Deshacer».
- Los objetivos miden al menos 24 px, incluso los que se ven como texto (`button.link`).
- El texto largo se recorta con puntos suspensivos y queda completo en `title`.

### Cuadrícula
- Cada condición del filtro muestra su símbolo SQL junto al nombre, para quien ya sabe SQL.
- Lo que la cuadrícula muestra se puede llevar al editor («Abrir en SQL»); nunca hay una consulta escondida.
- Una llave foránea se ve como enlace: la flecha aparece tenue y se aviva al pasar o enfocar; `Ctrl+Enter` la sigue desde el teclado.
- Con filas elegidas, Supr y el botón de borrar actúan sobre ellas; sin elegir, sobre la fila activa.
- Las columnas ocultas y otras preferencias de vista se guardan solo en este equipo.

## Iconos
- Cuadrícula de 24, trazo de 2 y `currentColor`. El nombre describe el concepto (`rollback`), no el dibujo.
- Se usan con `<Icon name="table" />`. Son decorativos: el significado va en texto.
- Vienen de [Lucide](https://lucide.dev) 1.86.0 (ISC; algunos derivan de Feather, MIT). La licencia está en `src/assets/icons/LICENSE`.
- **Sin logos de PostgreSQL, MySQL y demás:** son marcas ajenas. Se usa `database` y el nombre escrito.

Para agregar uno: crea `src/assets/icons/<nombre>.svg`, regístralo en `icons.ts` y corre `npm run check:design`.

## Marca
| Archivo | Uso |
|---|---|
| `mark-mono.svg` | Símbolo; toma el color del texto, y en la app el de `--accent` |
| `logo-on-dark.svg`, `logo-on-light.svg` | Símbolo con nombre, según el fondo |
| `app-icon.svg` | Origen de `src-tauri/icons` |

El nombre está convertido a trazos, así que no depende de fuentes instaladas. Para regenerar los iconos de la app:

```bash
npx tauri icon src/assets/brand/app-icon.svg && rm -rf src-tauri/icons/{ios,android}
```
