/** Installed identities. Production values stay unchanged when adding Codync Dev. */
export function environmentProfile(environment: 'main' | 'dev') {
  const dev = environment === 'dev'
  return {
    environment,
    name: dev ? 'Maneki Dev' : 'Maneki',
    appId: dev ? 'com.nhonn.Maneki.dev' : 'com.nhonn.Maneki',
    scheme: dev ? 'maneki-dev' : 'maneki',
    dataFolder: dev ? '.maneki-dev' : '.maneki',
    port: dev ? 19233 : 19232,
    hostLabel: dev ? 'com.nhonn.maneki.dev.host' : 'com.nhonn.maneki.host',
    systemdUnit: dev ? 'maneki-dev-host.service' : 'maneki-host.service',
    windowsService: dev ? 'ManekiDevHost' : 'ManekiHost',
    supervisor: dev ? 'maneki-dev-hostw.exe' : 'maneki-hostw.exe',
    screenLabel: dev ? 'com.nhonn.Maneki.dev.screen' : 'com.nhonn.Maneki.screen',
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
