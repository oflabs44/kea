import { expect, test } from 'claude-code/testing'

const week = (percentUsed: number) => ({ kind: 'seven_day', percentUsed, resetsAt: '2027-01-02T10:00:00.000Z' })
const context = { window: 200_000 } as never

test('it gives Kea a new number, and only a new one', async ($, on) => {
  const ran: (readonly string[])[] = []
  on('env.get', (_, e) => ({ value: e.name === 'KEA_BIN' ? '/bin/kea' : undefined }))
  on('process.run', (_, e) => {
    ran.push(e.argv)
    return { value: { exitCode: 0, stdout: '', stderr: '' } as never }
  })
  on('session.measure', (_, e) => ({ changed: e.changed }))
  await $.session.measure({ context, rateLimits: [week(61.5)], changed: ['context'] })
  await $.session.measure({ context, rateLimits: [], changed: ['rateLimits'] })
  await $.session.measure({ context, rateLimits: [week(61.5)], changed: ['context', 'rateLimits'] })
  await new Promise(done => setTimeout(done, 50))
  expect(ran).toEqual([['/bin/kea', 'claude-week', 'heard', '62', '1798884000']])
})
