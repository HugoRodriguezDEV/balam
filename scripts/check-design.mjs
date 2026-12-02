// Comprueba las reglas de DESIGN.md. Uso: npm run check:design
import fs from 'node:fs'
import path from 'node:path'

const errors = []
const read = (file) => fs.readFileSync(file, 'utf8')
const files = (dir) => fs.readdirSync(dir, { recursive: true }).map((f) => path.join(dir, f)).filter((f) => fs.statSync(f).isFile())

// 1. Contraste
const parse = (css) => Object.fromEntries([...css.matchAll(/--([\w-]+): (#[0-9a-f]{6});/g)].map((m) => [m[1], m[2]]))
const base = parse(read('src/design/tokens.css'))
const palettes = { base }
if (fs.existsSync('src/design/palettes.css'))
  for (const [, name, css] of read('src/design/palettes.css').matchAll(/data-palette='(\w+)'\] \{([^}]*)\}/g)) palettes[name] = { ...base, ...parse(css) }
const luminance = (hex) => {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}
const contrast = (a, b) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x)
  return (hi + 0.05) / (lo + 0.05)
}
const pairs = [
  ...['text', 'muted', 'accent', 'danger', 'warning', 'success', 'info'].flatMap((fg) => ['bg', 'panel', 'raised'].map((bg) => [fg, bg, 4.5])),
  ...['syntax-keyword', 'syntax-string', 'syntax-number', 'syntax-type'].map((fg) => [fg, 'bg', 4.5]),
  ...['env-local', 'env-staging', 'env-production'].map((bg) => ['on-env', bg, 4.5]),
  ['on-accent', 'accent', 4.5],
  ['on-accent', 'accent-hover', 4.5],
  ['on-env', 'danger', 4.5],
  ['control', 'bg', 3],
  ['control', 'panel', 3],
]
for (const [name, tokens] of Object.entries(palettes))
  for (const [fg, bg, min] of pairs) {
    if (!tokens[fg] || !tokens[bg]) errors.push(`Falta el token --${tokens[fg] ? bg : fg}`)
    else if (contrast(tokens[fg], tokens[bg]) < min) errors.push(`${name}: contraste ${contrast(tokens[fg], tokens[bg]).toFixed(2)} < ${min}, --${fg} sobre --${bg}`)
  }

// 2. Ningún color fuera de tokens.css, y ningún token sin definir
const defined = new Set([...read('src/design/tokens.css').matchAll(/(--[\w-]+):/g)].map((m) => m[1]))
for (const file of files('src').filter((f) => /\.(css|tsx?)$/.test(f) && !/(tokens|palettes)\.css$/.test(f))) {
  const text = read(file)
  for (const m of text.matchAll(/#[0-9a-f]{3,8}\b|\b(?:rgb|hsl)a?\(/gi)) errors.push(`${file}: color suelto ${m[0]}`)
  for (const m of text.matchAll(/var\((--[\w-]+)\)/g)) if (!defined.has(m[1])) errors.push(`${file}: ${m[1]} no existe`)
}

// 3. SVG seguros y coherentes
const registry = read('src/design/icons.ts')
const svgs = files('src/assets').filter((f) => f.endsWith('.svg'))
for (const file of svgs) {
  const svg = read(file)
  if (!/viewBox="/.test(svg)) errors.push(`${file}: falta viewBox`)
  if (/<(script|style|image|foreignObject|use)\b|\son\w+=|href=|url\(/i.test(svg)) errors.push(`${file}: contenido no permitido`)
  if (file.includes('icons')) {
    if (!svg.includes('viewBox="0 0 24 24"')) errors.push(`${file}: la cuadrícula debe ser de 24`)
    if (!svg.includes('stroke="currentColor"') || /#[0-9a-f]{3}/i.test(svg)) errors.push(`${file}: debe usar currentColor`)
    if (!registry.includes(`/${path.basename(file)}?raw`)) errors.push(`${file}: falta en src/design/icons.ts`)
  }
}

if (errors.length) {
  console.error(errors.join('\n'))
  process.exit(1)
}
console.log(`Design system correcto: ${pairs.length} contrastes en ${Object.keys(palettes).length} paletas y ${svgs.length} SVG.`)
