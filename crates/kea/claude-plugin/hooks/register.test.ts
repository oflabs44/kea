// Run it with `claude plugin test crates/kea/claude-plugin`. Kea and Claude Code are played here, and nothing connects.
import type { On } from 'claude-code'
import { expect, mock, test, type Engine } from 'claude-code/testing'

type Gives = { remote_control: 'on' | 'off'; name: string }

/** Kea gives `gives` one after the other to a Claude Code that rests. */
function play($: Engine, on: On, gives: Gives[], is = { connected: false, status: 'idle' }) {
  const clock = mock.clock(on)
  /** What Kea heard, the commands that ran, and what stands in the pane. */
  const heard: string[] = []
  const ran: string[] = []
  const shown: string[] = []
  const claude = { ...is, run: async (): Promise<{ text?: string }> => ({}), fetched: () => {} }
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('classic.SessionStart', () => ({}))
  on('session.model', () => ({ value: 'claude-haiku-5-5' }))
  on('session.id', () => ({ value: 'one' }))
  on('session.info', () => ({ value: { transcriptPath: '', state: { status: claude.status } } as never }))
  on('session.usage', () => ({ value: { context: { breakdown: { isPersistedOffBox: claude.connected } } } as never }))
  on('env.get', () => ({ value: 'kea' }))
  on('ui.log', (_, e) => {
    if (e.to !== 'debug') shown.push(e.text)
    return { value: undefined }
  })
  on('command.run', (_, e) => {
    ran.push(`/${e.command} ${e.args}`)
    return claude.run()
  })
  on('process.run', async (_, e) => {
    const words = e.argv.slice(1).join(' ')
    const ok = (stdout: string) => ({ value: { exitCode: 0, stdout, stderr: '' } as never })
    if (words.startsWith('settings get')) return ok('true')
    if (!words.startsWith('message next')) return ok('{}')
    heard.push(words.replace(/^.*--remote-control=| --json$/g, ''))
    if (words.includes('--timeout 0')) return ok('{}')
    const next = gives.shift()
    if (next === undefined) return new Promise<never>(() => {})
    claude.fetched()
    return ok(JSON.stringify(next))
  })
  const starts = async () => {
    await $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })
    await clock.settle()
  }
  return { clock, heard, ran, shown, claude, starts }
}

const ON: Gives = { remote_control: 'on', name: 'shop' }
const OFF: Gives = { remote_control: 'off', name: 'shop' }

test('it goes on, and Kea hears first that it is asked', async ($, on) => {
  const { clock, heard, ran, shown, claude, starts } = play($, on, [ON])
  claude.run = async () => ((claude.connected = true), {})
  await starts()
  await clock.advance(2_000)
  expect(ran).toEqual(['/remote-control shop'])
  expect(shown).toEqual([])
  expect(heard).toContain('asked')
  expect(heard.at(-1)).toBe('on')
})

test('one that is on gets no dialog', async ($, on) => {
  const { heard, ran, starts } = play($, on, [ON], { connected: true, status: 'idle' })
  await starts()
  expect(ran).toEqual([])
  expect(heard.at(-1)).toBe('on')
})

test('nothing runs when a turn began meanwhile', async ($, on) => {
  const { clock, heard, ran, claude, starts } = play($, on, [ON])
  claude.fetched = () => (claude.status = 'busy')
  await starts()
  await clock.advance(20_000)
  expect(ran).toEqual([])
  expect(heard.at(-1)).toBe('unknown')
})

test('off is never said while a /remote-control is open', async ($, on) => {
  const { clock, heard, ran, shown, claude, starts } = play($, on, [ON, OFF])
  let answer = () => {}
  claude.run = () => new Promise(done => (answer = () => done({})))
  await starts()
  await clock.advance(120_000)
  expect(ran).toHaveLength(1)
  expect(heard).toContain('asked --why=Claude Code did not switch it on. /remote-control there says more')
  expect(heard).toContain('asked --why=only the person can end this connection')
  expect(heard).not.toContain('off')
  expect(shown).toHaveLength(2)
  // It ended, and can connect a moment later.
  answer()
  await clock.advance(120_000)
  expect(heard).not.toContain('off')
})

test('a command that Claude Code refuses can not connect later', async ($, on) => {
  const { clock, heard, shown, claude, starts } = play($, on, [ON])
  claude.run = async () => {
    throw new Error('no')
  }
  await starts()
  await clock.advance(2_000)
  expect(shown[0]).toContain('could not switch remote control on here')
  await clock.advance(60_000)
  await $.classic.SessionStart({ source: 'clear' })
  await clock.settle()
  expect(heard.at(-1)).toBe('off')
})

test('off is sure only a minute after the start', async ($, on) => {
  const { clock, heard, claude, starts } = play($, on, [])
  await starts()
  expect(heard.at(-1)).toBe('unknown')
  await clock.advance(61_000)
  await $.classic.SessionStart({ source: 'clear' })
  await clock.settle()
  expect(heard.at(-1)).toBe('off')
  // It connected by itself, and lost the network.
  for (const [connected, says] of [[true, 'on'], [false, 'unknown']] as const) {
    claude.connected = connected
    await $.classic.SessionStart({ source: 'clear' })
    await clock.settle()
    expect(heard.at(-1)).toBe(says)
  }
})

test('an agent that works says it once more after the minute', async ($, on) => {
  const { clock, heard, starts } = play($, on, [], { connected: false, status: 'busy' })
  await starts()
  expect(heard).toEqual(['unknown'])
  await clock.advance(61_000)
  expect(heard).toEqual(['unknown', 'off'])
})

test('after an Esc it says nothing by itself, or Kea would take the Esc back', async ($, on) => {
  const { clock, heard, starts } = play($, on, [], { connected: false, status: 'busy' })
  on('session.stop', () => ({ isTurnRunning: true }))
  await starts()
  await $.session.stop({ isTurnRunning: true })
  await clock.advance(61_000)
  expect(heard).toEqual(['unknown'])
})

test('a reload of the link does not make it off', async ($, on) => {
  // As the link before the reload kept it.
  on('state.get', (_, e) => ({ value: { value: e.key === 'connects', version: 1 } as never }))
  const { clock, heard, starts } = play($, on, [])
  await starts()
  await clock.advance(120_000)
  await $.classic.SessionStart({ source: 'clear' })
  await clock.settle()
  expect(heard.at(-1)).toBe('unknown')
})

test('off ends no connection, and the dialog of the person does', async ($, on) => {
  const { clock, heard, ran, shown, claude, starts } = play($, on, [OFF], { connected: true, status: 'idle' })
  await starts()
  expect(ran).toEqual([])
  expect(shown[0]).toContain('Disconnect this session')
  expect(heard).toContain('on --why=only the person can end this connection')
  claude.run = async () => ({ text: 'Remote Control disconnected.' })
  await $.command.run({ command: 'remote-control', args: '', origin: { kind: 'composer' }, presentation: {} } as never)
  await clock.settle()
  // It is still connected for a moment.
  expect(heard.at(-1)).toBe('on')
  claude.connected = false
  await clock.advance(2_000)
  expect(heard.at(-1)).toBe('off')
})
