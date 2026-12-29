// The iPhone's colors: node tools/phone-palette-test.mjs. The website's live phone takes its own from the iPhone's
// `Palette`, and the ground, ink and bubbles are the ones the visual language names (docs/design/visual-language.md#color).
// Changing one of those is a design decision: change it here too.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const read = (path) => readFileSync(join(import.meta.dirname, '..', path), 'utf8')

/**
 * Each token of a `Palette`, `{ name: value }`: `[light, dark]`, one color for both themes, or a tint as `text at 0.06`.
 * `patterns` captures a token's name and, for each of the three, its values as its platform writes them.
 */
const palette = (source, { pair, single, tint }) => Object.fromEntries([
  ...[...source.matchAll(pair)].map(([, name, light, dark]) => [name, [light, dark]]),
  ...[...source.matchAll(single)].map(([, name, hex]) => [name, hex]),
  ...[...source.matchAll(tint)].map(([, name, of, share]) => [name, `${of} at ${Number(share)}`]),
])

const ios = palette(read('apps/ios/Kit/Sources/CodyncKit/Design/Theme.swift'), {
  pair: /static let (\w+) = Color\(light: 0x(\w{6}), dark: 0x(\w{6})\)/g,
  single: /static let (\w+) = Color\(hex: 0x(\w{6})\)/g,
  tint: /static let (\w+) = (\w+)\.opacity\(([\d.]+)\)/g,
})
const web = Object.fromEntries([...read('web/app/components/live-phone/data.ts').matchAll(/^ {2}(\w+): "#(\w{6})",$/gm)].map(([, name, hex]) => [name, hex]))

const pinned = {
  background: ['FFFFFF', '0A0A0A'],
  surface: ['F4F4F4', '141414'],
  bubbleAgent: ['F0F0F0', '1C1C1C'],
  bubbleUser: ['E2E2E2', '363636'],
  text: ['141414', 'F2F2F2'],
  secondary: ['6B6B6B', '9A9A9A'],
  tertiary: ['767676', '929292'],
  codeBackground: ['F4F4F4', '111111'],
}
for (const [name, pair] of Object.entries(pinned)) assert.deepEqual(ios[name], pair, `iPhone ${name}`)

assert.ok(Object.keys(web).length, 'no website colors read')
for (const [name, hex] of Object.entries(web)) assert.equal(hex, Array.isArray(ios[name]) ? ios[name][0] : ios[name], `website ${name}`)

console.log('phone palette: ok')
