import type { EngineInterface, Register, SessionRateLimit } from 'claude-code'

async function tell($: EngineInterface, limits: readonly SessionRateLimit[]) {
  const week = limits.find(limit => limit.kind === 'seven_day')
  const kea = await $.env.get('KEA_BIN')
  // Not in a pane of Kea, no subscription, or no answer yet.
  if (kea === undefined || week?.resetsAt === undefined) return
  // Up, so that Kea never says that more is left than there is.
  const used = String(Math.ceil(week.percentUsed))
  const resets = String(Math.floor(Date.parse(week.resetsAt) / 1000))
  const ran = await $.process.run([kea, 'claude-week', 'heard', used, resets], { timeoutMs: 10_000 })
  if (ran.exitCode !== 0) throw new Error(ran.stderr)
}

export const register: Register = on => {
  on('session.measure', ($, e, next) => {
    // Only then the number is new, and not one that this Claude has from hours ago.
    if (e.changed.includes('rateLimits')) {
      void tell($, e.rateLimits).catch(why => $.ui.log(`week-for-kea: ${why}`, { to: 'debug' }))
    }
    return next(e)
  })
}
