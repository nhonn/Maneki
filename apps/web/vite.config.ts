import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import solid from '@solidjs/vite-plugin'
import { defineConfig, type Plugin } from 'vite'

const path = (relative: string) => fileURLToPath(new URL(relative, import.meta.url))
const { version } = JSON.parse(readFileSync(path('package.json'), 'utf8')) as { version: string }

/** The Clerk key and cloud a build talks to: `apps/shared/Config/<mode>.plist`, as every other app's, or for a local
 * cloud (`npm run cloud:stack`) the variables. */
function account(mode: string) {
  const plist = readFileSync(path(`../shared/Config/${mode === 'main' ? 'main' : 'dev'}.plist`), 'utf8')
  const value = (key: string) => new RegExp(`<key>${key}</key>\\s*<string>([^<]*)</string>`).exec(plist)?.[1] ?? ''
  return {
    environment: mode === 'main' ? 'main' : 'dev',
    clerkPublishableKey: process.env.MANEKI_CLERK_PUBLISHABLE_KEY ?? value('clerkPublishableKey'),
    cloudURL: process.env.MANEKI_CLOUD_URL ?? value('cloudURL'),
  }
}

/** The host's response headers, written beside the build (`_headers`): the page talks only to its cloud and Clerk, and
 * runs only its own scripts, so a hole in a message's rendering has nowhere to load from or send to. */
function headers({ cloudURL, clerkPublishableKey }: ReturnType<typeof account>): Plugin {
  // A publishable key is its instance's Frontend API host in base64, after `pk_<kind>_`.
  const clerk = `https://${Buffer.from(clerkPublishableKey.split('_')[2] ?? '', 'base64').toString().replace(/\$$/, '')}`
  const policy = [
    "default-src 'none'",
    `script-src 'self' ${clerk} https://challenges.cloudflare.com`,
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' blob: data: https://img.clerk.com",
    "font-src 'self'",
    `connect-src 'self' ${cloudURL} ${cloudURL.replace(/^http/, 'ws')} ${clerk}`,
    'frame-src https://challenges.cloudflare.com',
    "worker-src 'self' blob:",
    "form-action 'self'",
    "base-uri 'none'",
    "frame-ancestors 'none'",
  ].join('; ')
  const source = [
    '/*',
    `  Content-Security-Policy: ${policy}`,
    '  Referrer-Policy: no-referrer',
    '  X-Content-Type-Options: nosniff',
    '  Strict-Transport-Security: max-age=31536000',
    '  Permissions-Policy: camera=(), microphone=(), geolocation=()',
    '/assets/*',
    '  Cache-Control: public, max-age=31536000, immutable',
    '',
  ].join('\n')
  return { name: 'headers', apply: 'build', generateBundle() { this.emitFile({ type: 'asset', fileName: '_headers', source }) } }
}

export default defineConfig(({ mode }) => ({
  plugins: [solid(), headers(account(mode))],
  define: { __VERSION__: JSON.stringify(version), __ACCOUNT__: JSON.stringify(account(mode)) },
  resolve: {
    alias: [
      { find: '@shared', replacement: path('../desktop/src/shared') },
      { find: '@desktop', replacement: path('../desktop/src/renderer') },
      { find: /^react$/, replacement: path('src/platform/react-shim.ts') },
    ],
    // The modules shared with the desktop app import these from their own folder: one copy, this app's.
    dedupe: ['@noble/ciphers', '@noble/curves', '@noble/hashes', '@noble/post-quantum', 'linkify-it', 'lucide'],
  },
  server: { host: '127.0.0.1', port: 5183, strictPort: true, fs: { allow: [path('..')] } },
  build: {
    target: 'es2023',
    sourcemap: false,
    // The languages' phrases are most of the page and change least: a file of their own stays cached across releases.
    rolldownOptions: { output: { codeSplitting: { groups: [{ name: 'phrases', test: /Resources\/Languages\/.*\.json$/ }] } } },
  },
}))
