// Written by `kea guide claude`. It shows the file that the person looks at in Kea above the input of
// Claude Code, tells the model of it with each prompt, and puts the messages of other agents in.
// Adapted from Kea v1 (`claude-plugin/hooks/register.tsx`).
import type { CommandRunResult, EngineInterface, PromptOrigin, Register } from 'claude-code'

/** What `kea claude sees` says. */
type Sees = { label: string; file?: string; line?: number }

/** Who shows the file. Kea takes Claude Code's own label away only while `kea claude sees --known` runs, so
 *  each way out of `plugin`, also the end of this module, gives it back. */
type Label =
  /** Claude Code, and nobody asks Kea: this Claude Code did not draw the place above its input yet. */
  | { kind: 'claude' }
  /** Claude Code, because Kea did not answer. It is asked again. */
  | { kind: 'asking' }
  /** This plugin. An empty text: there is no file. */
  | { kind: 'plugin'; text: string }

let label: Label = { kind: 'claude' }

const FIRST_WAIT = 1_000
const LONGEST_WAIT = 30_000

/** Without `known`: at once. With it, Kea answers when there is another label, or after a minute. */
async function sees($: EngineInterface, known?: string): Promise<Sees> {
  const kea = await $.env.get('KEA_BIN')
  if (kea === undefined) throw new Error('not in a pane of Kea')
  const args = known === undefined ? [] : [`--known=${known}`]
  const timeoutMs = known === undefined ? 2_000 : 90_000
  const ran = await $.process.run([kea, 'claude', 'sees', ...args, '--json'], { timeoutMs })
  if (ran.exitCode !== 0) throw new Error(ran.stderr)
  const said: Partial<Sees> = JSON.parse(ran.stdout)
  // A name with characters that nobody sees is no file to show or to tell of.
  if (typeof said.label !== 'string' || /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(said.label)) return { label: '' }
  return { label: said.label, file: said.file, line: said.line }
}

/** The model of the main loop, as the API names it. `undefined`: not in an interactive session. */
let model: string | undefined

/** Such as `Opus 5.6` for `claude-opus-5-6`, and `Haiku 4.5` for `claude-haiku-4-5-20251001`. Claude Code tells
 *  a mod no other name. An ID of another form stays as it is. */
function known_as(id: string): string {
  const parts = /^claude-([a-z]+)-(\d+)(?:-(\d{1,2}))?(?:-\d{8})?(?:\[1m\])?$/.exec(id)
  if (parts === null) return id
  const [, family = '', major, minor] = parts
  return `${family.charAt(0).toUpperCase()}${family.slice(1)} ${major}${minor === undefined ? '' : `.${minor}`}`
}

/** Tells Kea, for the card of the pane. A Kea that does not know the command says no, and that is all. */
async function say_model($: EngineInterface) {
  const kea = await $.env.get('KEA_BIN')
  if (kea === undefined || model === undefined) return
  await $.process.run([kea, 'agent', 'model', known_as(model)], { timeoutMs: 2_000 })
}

/** One after the other, so that an older number never comes last. */
let told: Promise<unknown> = Promise.resolve()

/** Tells Kea how full the conversation is now, as with the model. In a new one, or one just compacted, nobody knows it
 *  before the next answer. */
function say_context($: EngineInterface) {
  const say = async () => {
    const kea = await $.env.get('KEA_BIN')
    if (kea === undefined || model === undefined) return
    const { tokens, window, breakdown } = (await $.session.usage({ breakdown: 'summary' })).context
    // Claude Code can compact long before the window of the model is full, and then only this one counts.
    const fits = breakdown?.rawMaxTokens ?? window
    const args = tokens ? ['--tokens', `${tokens}`, '--window', `${fits}`] : []
    await $.process.run([kea, 'agent', 'context', ...args], { timeoutMs: 2_000 })
  }
  told = told.then(say).catch(why => $.ui.log(`kea: ${why}`, { to: 'debug' }))
}

/** How a turn ended, in the words of Kea. */
const ENDED = { answer: 'done', aborted: 'stopped', refusal: 'failed', error: 'failed' } as const

/** Tells Kea that a turn ended, or that Claude Code leaves this conversation. Nothing waits for it. */
async function say_turn($: EngineInterface, ended: 'done' | 'stopped' | 'failed' | 'left', id?: string) {
  const kea = await $.env.get('KEA_BIN')
  if (kea === undefined || model === undefined) return
  const [conversation, { transcriptPath }] = await Promise.all([id ?? $.session.id(), $.session.info()])
  await $.process.run([kea, 'agent', 'turn', ended, conversation, transcriptPath], { timeoutMs: 2_000 })
}

/** For as long as this module lives. */
async function follow($: EngineInterface) {
  let wait = FIRST_WAIT
  for (;;) {
    try {
      const text = (await sees($, label.kind === 'plugin' ? label.text : '')).label
      label = { kind: 'plugin', text }
      wait = FIRST_WAIT
      $.ui.invalidate('ui.render')
    } catch (why) {
      label = { kind: 'asking' }
      $.ui.invalidate('ui.render')
      $.ui.log(`kea: ${why}`, { to: 'debug' })
      await $.clock.sleep(wait)
      wait = Math.min(wait * 2, LONGEST_WAIT)
    }
  }
}

/** This Claude Code fetches messages: it is interactive, and `claude.link` allows it. */
let linked = false

/** The person ended a turn with Esc, and sent nothing since. They can want to say something first. So Claude Code takes
 *  no prompt of a plugin until then, and Kea opens no other conversation. */
let stopped = false

/** What they sent before the Esc, and what comes by itself, such as the end of a background task, does not count. */
async function hear($: EngineInterface, from: PromptOrigin) {
  if (!stopped || (from.kind !== 'composer' && from.kind !== 'bridge')) return
  stopped = false
  await say_conversation($)
}

/** So that who writes to this agent hears it. */
async function say_stopped($: EngineInterface) {
  const kea = await $.env.get('KEA_BIN')
  if (kea === undefined || !linked) return
  await $.process.run([kea, 'message', 'stopped'], { timeoutMs: 10_000 })
}

/** After a refusal: until the next prompt, or for a while. */
async function rest($: EngineInterface) {
  const { promptId } = await $.session.info()
  for (let waited = 0; waited < LONGEST_WAIT; waited += FIRST_WAIT) {
    await $.clock.sleep(FIRST_WAIT)
    if ((await $.session.info()).promptId !== promptId) return
  }
}

type Switch = 'on' | 'off'

/** The remote control of this conversation. Claude Code says only if it is connected now, and `off` must be sure. */
type Remote =
  /** This module just started, and Claude Code can connect by itself, such as after `--resume`. */
  | 'new'
  /** Nobody is connected, and nothing here can still connect. */
  | 'off'
  /** A `/remote-control` is open here, and can still connect. */
  | 'asked'
  | 'on'
  /** The person ended it in the dialog, and it is still connected for a moment. */
  | 'ending'
  /** Not connected now, but Claude Code can connect again by itself, such as after a lost network. */
  | 'unknown'

let remote: Remote = 'new'
let began: number | undefined

const CONNECTS = { plugin: 'kea', key: 'connects' } as const
let kept: boolean | undefined

/** A reload of this module forgets `remote`, and must not make it `off`. */
async function keep($: EngineInterface) {
  if (kept === undefined) {
    kept = (await $.state.get(CONNECTS)).value === true
    if (kept && remote === 'new') remote = 'unknown'
  }
  const connects = remote !== 'new' && remote !== 'off'
  if (connects === kept) return
  await $.state.set(CONNECTS, connects)
  kept = connects
}

const LONGEST_START = 60_000
const LONGEST_SWITCH = 15_000
/** What `/remote-control` answers after "Disconnect this session". With other words, `off` stays unsure. */
const DISCONNECTED = 'Remote Control disconnected'

/** Looks how it is now. */
async function look($: EngineInterface): Promise<Remote> {
  await keep($)
  const now = await $.clock.now()
  began ??= now
  // Claude Code says `true` too when it cannot tell.
  const is = (await $.session.usage({ breakdown: 'summary' })).context.breakdown?.isPersistedOffBox
  if (is === undefined) return 'unknown'
  if (is) remote = remote === 'ending' ? 'ending' : 'on'
  else if (remote === 'ending') remote = 'off'
  else if (remote === 'on') remote = 'unknown'
  else if (remote === 'new' && now - began >= LONGEST_START) remote = 'off'
  await keep($)
  return remote
}

/** Somebody runs `/remote-control` here, and `run` ends with it: also when its dialog closed. */
async function ask($: EngineInterface, run: () => Promise<CommandRunResult>): Promise<CommandRunResult> {
  await look($).catch(() => {})
  if (remote !== 'on') remote = 'asked'
  void say_conversation($).catch(() => {})
  let done: CommandRunResult | undefined
  try {
    done = await run()
    return done
  } finally {
    if (done?.text?.includes(DISCONNECTED)) remote = 'ending'
    // It connects a moment later, or never.
    else if (remote === 'asked') remote = 'unknown'
    void settle($).catch(() => {})
  }
}

/** Kea hears it when it changed, and not a minute later. */
async function settle($: EngineInterface) {
  const before = remote
  for (let waited = 0; waited < LONGEST_SWITCH && (await look($)) === before; waited += FIRST_WAIT) {
    await $.clock.sleep(FIRST_WAIT)
  }
  await say_conversation($)
}

/** In the words of Kea. */
const SAYS = { new: 'unknown', off: 'off', asked: 'asked', on: 'on', ending: 'on', unknown: 'unknown' } as const

/** Which conversation is here, and how its remote control is. */
async function has($: EngineInterface): Promise<string[]> {
  const is = await look($).catch((): Remote => 'unknown')
  return [`--conversation=${await $.session.id()}`, `--remote-control=${SAYS[is]}`]
}

/** Kea wants it so for its project, named `name`. It types nothing, and what somebody has half typed stays. */
async function switch_remote_control($: EngineInterface, to: Switch, name: string) {
  let why: string | undefined
  try {
    const before = await look($)
    // With one that is on, the command would open a dialog.
    if (before === to) return say_conversation($)
    if (to === 'off') {
      // Claude Code has no other way for this conversation alone. A setting could end it too, but it is one for all
      // conversations of the person.
      why = 'only the person can end this connection'
    } else if (before === 'asked') {
      why = 'a /remote-control is open there already'
    } else {
      // Kea knows it before it runs, so that nobody hears "off" meanwhile.
      remote = 'asked'
      await say_conversation($).catch(() => {})
      // Claude Code would keep the command until the turn ends, and nobody can take it back. Kea asks again.
      const now = await $.session.info().catch(() => undefined)
      if (stopped || now?.state?.status !== 'idle') {
        if (remote === 'asked') remote = before
        return say_conversation($)
      }
      // The first time ever, it opens a dialog, and does not end before somebody answered.
      void $.command.run({ command: 'remote-control', args: name }).then(
        () => {
          if (remote === 'asked') remote = 'unknown'
        },
        no => {
          // It did not run.
          if (remote === 'asked') remote = before
          why = `${no}`
        },
      )
    }
    for (let waited = 0; why === undefined && waited < LONGEST_SWITCH; waited += FIRST_WAIT) {
      if ((await look($)) === to) return say_conversation($)
      await $.clock.sleep(FIRST_WAIT)
    }
  } catch (no) {
    why = `${no}`
  }
  why ??= `Claude Code did not switch it ${to}. /remote-control there says more`
  $.ui.log(
    to === 'on'
      ? `Kea could not switch remote control on here: ${why}`
      : 'Remote control is off for this project, but this conversation is still connected, or can connect again. To end it: "Disconnect this session" in /remote-control, or archive the session on the phone',
  )
  return say_conversation($, why)
}

/** Says that the link is here, and with which conversation, so that Kea opens it nowhere else. Answers at once. */
async function say_conversation($: EngineInterface, why?: string) {
  const kea = await $.env.get('KEA_BIN')
  if (kea === undefined || !linked) return
  const says = [...(await has($)), ...(why === undefined ? [] : [`--why=${why.slice(0, 300)}`])]
  return $.process.run([kea, 'message', 'next', '--timeout', '0', ...says], { timeoutMs: 10_000 })
}

/** Kea names it when somebody runs `kea agent open`. */
async function open_conversation($: EngineInterface, kea: string, id: string) {
  let why: string | undefined
  try {
    // While a turn runs or a dialog is open, this throws and changes nothing. After an Esc it would not.
    if (stopped) why = 'somebody stopped it with Esc'
    else why = (await $.session.load({ id })).skip
  } catch (no) {
    why = `${no}`.replace(/^.*\$\.session\.load: /, '')
  }
  const says = why === undefined ? [] : [`--why=${why.slice(0, 300)}`]
  const told = await $.process.run([kea, 'agent', 'opened', id, ...says], { timeoutMs: 10_000 })
  if (told.exitCode !== 0) throw new Error(told.stderr)
}

/** Asks Kea for the next message when Claude Code rests, puts it in, and says so: for as long as this module lives. */
async function messages($: EngineInterface) {
  const kea = await $.env.get('KEA_BIN')
  if (kea === undefined) return
  const wanted = await $.process.run([kea, 'settings', 'get', 'claude.link'], { timeoutMs: 2_000 })
  if (wanted.stdout.trim() !== 'true') return
  linked = true
  // Now, because it can begin with a long turn, and until then nobody could write to it.
  await say_conversation($)
  // Until then it can connect by itself, and a first turn can take long. After an Esc, `hear` says it.
  void $.clock.sleep(LONGEST_START).then(() => (stopped ? undefined : say_conversation($))).catch(() => {})
  /** It is in the conversation, and Kea does not know that yet. */
  let untold: number | undefined
  let wait = FIRST_WAIT
  for (;;) {
    try {
      // Before all else, so that it never comes a second time, also not in another conversation.
      if (untold !== undefined) {
        const took = await $.process.run([kea, 'message', 'taken', `${untold}`], { timeoutMs: 10_000 })
        if (took.exitCode !== 0) throw new Error(took.stderr)
        untold = undefined
      }
      // Also not while it asks the person something: a turn would take some of these questions away.
      if (stopped || (await $.session.info()).state?.status !== 'idle') {
        await $.clock.sleep(FIRST_WAIT)
        continue
      }
      if (wait > FIRST_WAIT) {
        // This answers at once and starts no server. Then Kea is back, and a new server knows neither of the two.
        const back = await say_conversation($)
        if (back?.exitCode !== 0) throw new Error(back?.stderr)
        wait = FIRST_WAIT
        void say_model($).catch(() => {})
        say_context($)
      }
      const ran = await $.process.run([kea, 'message', 'next', ...(await has($)), '--json'], { timeoutMs: 90_000 })
      if (ran.exitCode !== 0) throw new Error(ran.stderr)
      wait = FIRST_WAIT
      const { message, text, open, remote_control: to, name } = JSON.parse(ran.stdout)
      if (typeof open === 'string') {
        await open_conversation($, kea, open)
        continue
      }
      if (to === 'on' || to === 'off') {
        await switch_remote_control($, to, `${name ?? ''}`)
        continue
      }
      if (typeof message !== 'number') continue
      // It waited up to a minute, and the person can have opened a dialog.
      if (stopped || (await $.session.info()).state?.status !== 'idle') continue
      // It has a turn of its own, and leaves what is typed alone.
      const entered = await $.prompt.submit({ text })
      if (entered.drop === undefined) {
        untold = message
        continue
      }
      // Kea still has it. Such as an Esc that came before this module was loaded, or a hook that does not want it.
      $.ui.log(`kea: ${entered.drop}`, { to: 'debug' })
      await rest($)
    } catch (why) {
      $.ui.log(`kea: ${why}`, { to: 'debug' })
      await $.clock.sleep(wait)
      wait = Math.min(wait * 2, LONGEST_WAIT)
    }
  }
}

/** Short from the left, so that the name of the file stays. */
function short(text: string, columns: number): string {
  const all = [...text]
  if (all.length <= columns) return text
  return columns < 2 ? '' : `…${all.slice(1 - columns).join('')}`
}

export const register: Register = on => {
  let folder = ''
  let hears = false

  on('session.start', async ($, e, next) => {
    folder = `${e.cwd}/`
    // Not in `claude -p`, which an agent in this pane can start.
    if (e.isInteractive && !hears) {
      hears = true
      void messages($).catch(() => {})
    }
    // Also after a reload of this module.
    if (e.isInteractive) {
      model = await $.session.model()
      void say_model($).catch(() => {})
      say_context($)
    }
    return next(e)
  })

  // Another conversation in the same process (`/clear`, `/resume`), or a compacted one. Its status can be new too.
  on('classic.SessionStart', async ($, e, next) => {
    const done = await next(e)
    void say_model($).catch(() => {})
    say_context($)
    if (e.source !== 'startup') void say_conversation($).catch(() => {})
    return done
  }).catch(($, e, next) => next(e))

  // After each turn, and Kea can have forgotten it with the status.
  on('session.measure', ($, e, next) => {
    say_context($)
    return next(e)
  }).catch(($, e, next) => next(e))

  on('session.stop', ($, e, next) => {
    if (e.isTurnRunning) {
      stopped = true
      void say_stopped($).catch(() => {})
    }
    return next(e)
  }).catch(($, e, next) => next(e))

  // Also after Esc and an error, where the settings hook `Stop` says nothing. A helper inside Claude Code has an `agentId`.
  on('turn.complete', ($, e, next) => {
    if (e.agentId === undefined) void say_turn($, ENDED[e.reason]).catch(() => {})
    return next(e)
  }).catch(($, e, next) => next(e))

  on('session.end', ($, e, next) => {
    if (e.reason !== 'unload') void say_turn($, 'left', e.sessionId).catch(() => {})
    return next(e)
  }).catch(($, e, next) => next(e))

  // By `/model`, a resume, or a fallback that stays.
  on('classic.PostModelSwitch', async ($, e, next) => {
    if (model !== undefined) {
      model = e.to_model
      void say_model($).catch(() => {})
    }
    return next(e)
  }).catch(($, e, next) => next(e))

  // Each turn says it again, because Kea forgets it with the status. A step can have a fallback's model.
  on('turn.step', async function* ($, e, next) {
    if (model !== undefined && e.agentId === undefined && (e.index === 0 || e.model !== model)) {
      model = e.model
      void say_model($).catch(() => {})
    }
    return yield* next(e)
  })

  // The place to the right of the input. A box of no width there takes no room, and what floats from it
  // stands on the line above the input.
  on('ui.render', { component: 'BesidePrompt' }, async ($, e, next) => {
    if (e.surface !== 'terminal') return next(e)
    if (label.kind === 'claude') {
      label = { kind: 'asking' }
      void follow($)
    }
    const whole = label.kind === 'plugin' ? label.text : ''
    const path = whole.startsWith(folder) ? whole.slice(folder.length) : whole
    const text = short(path, Math.min(60, e.props.floatColumns - 8))
    if (text === '') return next(e)
    const { Box, Text } = $.ui.resolve(e)
    return (
      <Box width={0}>
        <Box position="absolute" anchor="above" bottom={-2} right={1}>
          <Text dimColor>{`\u00a0${text}\u00a0`}</Text>
        </Box>
      </Box>
    )
  })

  on('command.run', ($, e, next) => {
    void hear($, e.origin).catch(() => {})
    return e.command === 'remote-control' ? ask($, () => next(e)) : next(e)
  }).catch(($, e, next) => next(e))

  on('prompt.submit', async ($, e, next) => {
    void hear($, e.origin).catch(() => {})
    if (label.kind !== 'plugin' || e.command !== undefined || e.isMeta) return next(e)
    const { label: shown, file, line } = await sees($)
    if (file === undefined) return next(e)
    // Claude Code keeps the name of a file back that it may not read, and so does this.
    const { decision } = await $.tool.check({ tool: 'Read', input: { file_path: file } })
    if (decision === 'deny') return next(e)
    // Claude Code sends the text of a selection by itself, and only once.
    const lines = shown.slice(file.length + 1)
    const where = lines !== '' ? `, lines ${lines} selected` : line !== undefined ? `, with the cursor on line ${line}` : ''
    const says = `The editor in Kea shows ${JSON.stringify(file)}${where}.`
    return next({ ...e, context: [...(e.context ?? []), says] })
  }).catch(($, e, next) => next(e))
}
