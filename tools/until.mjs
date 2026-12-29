// The one place the repo's scripts wait on a condition: it asks `check` again every `every` ms until it returns something
// truthy, and throws when `timeout` ms pass first. The wait ends the moment the condition holds.

/** Resolves to `check`'s first truthy result; rejects with `what` after `timeout` ms. */
export async function until(check, { timeout, every = 200, what = 'the condition' }) {
  const end = Date.now() + timeout
  for (;;) {
    const found = await check()
    if (found) return found
    if (Date.now() >= end) throw new Error(`${what} didn't hold within ${Math.round(timeout / 1000)} s.`)
    await new Promise((resolve) => setTimeout(resolve, every))
  }
}
