/** Installed identities. Production values stay unchanged when adding Codync Dev. */
export function environmentProfile(environment: 'main' | 'dev') {
  const dev = environment === 'dev'
  return {
    environment,
    name: dev ? 'Codync Dev' : 'Codync',
    appId: dev ? 'com.pokai.Codync.dev' : 'com.pokai.Codync',
    scheme: dev ? 'maneki-dev' : 'codync',
    dataFolder: dev ? '.maneki-dev' : '.codync',
    port: dev ? 19223 : 19222,
    hostLabel: dev ? 'com.pokai.codync.dev.host' : 'com.pokai.codync.host',
    systemdUnit: dev ? 'maneki-dev-host.service' : 'maneki-host.service',
    windowsService: dev ? 'CodyncDevHost' : 'CodyncHost',
    supervisor: dev ? 'maneki-dev-hostw.exe' : 'maneki-hostw.exe',
    screenLabel: dev ? 'com.pokai.Codync.dev.screen' : 'com.pokai.Codync.screen',
    screenName: dev ? 'CodyncDevScreen' : 'CodyncScreen',
    // No build looks for updates until this project publishes releases of its own (electron-builder.yml, `publish`).
    releaseUpdates: false,
  }
}

/** Refuse to manage a different environment's daemon, including pre-isolation dev hosts. */
export function hostEnvironmentError(expected: 'main' | 'dev', actual?: string): string | null {
  if (actual === expected || (expected === 'main' && actual === undefined)) return null
  return 'This app found the host of another environment. Start the matching host on its own port.'
}
