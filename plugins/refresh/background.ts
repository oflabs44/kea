// Gives the orchestrator of a project a fresh conversation in the same pane.
//
// The old conversation writes what is open into the README of the project. A new one reads it in a hidden pane, and
// names the open tasks, so that one sees that it looked. Then the seat, which is the pane of the orchestrator, opens the
// new conversation. Until then nothing of the old one changes, so each failure means that the old one goes on.

type Ran = { output: string; errors: string; code: number };
/** What Kea gives to each function: `kea guide plugin`. Only the parts that are used here. */
type Kea = {
	run: (line: string, values?: Record<string, string | number>) => Promise<Ran>;
	state: { get: () => Promise<any>; change: (how: (old: any) => unknown) => Promise<any> };
	notify: (what: { key: string; title: string; text: string; level: "warning" }) => Promise<void>;
	footer: (word?: { text: string }, of?: { project: number }) => Promise<void>;
	/** The pane that called. `far`: it is on another computer. */
	from: { pane?: number; far?: true };
};

/** Times are in seconds since 1970, and conversations are their IDs. */
type Refresh =
	| { is: "off" }
	/** For calm. `after`: not before this time. `why`: the word of the old one. */
	| { is: "waits"; since: number; after?: number; why?: string }
	/** The old one writes. `readme`: the sum of the README before that. `message`: what asks it to. `taken`: when it got
	 *  that. */
	| { is: "writes"; asked: number; readme: string; message?: number; taken?: number }
	/** Messages wait. `open`: the tasks at the beginning. `prompts`: so many were in the old one then. */
	| { is: "reads"; old: string; since: number; open: number[]; prompts: number; beside?: number; took?: true }
	/** `prompts`: as before. Not there on the way back, where the seat may work first. `why`: it could not yet. */
	| { is: "swaps"; old: string; to: string; since: number; beside?: number; prompts?: number; why?: string };

/** `before`: the conversation that `back` opens. `byItself`: nobody asked for this refresh. `isDone`: nothing begins by
 *  itself until the conversation was less full than the settings say. So a new one that is full at once, one that the
 *  person went back to, and one where it failed do not begin again and again. */
type Seat = { refresh: Refresh; last?: { at: number; how: string }; before?: string; byItself?: boolean; isDone?: boolean };
/** By the number of its pane. */
type Seats = Record<string, Seat>;

type Agent = { pane: number; project: number; app?: string; state: string; since?: number; role?: any; context?: { percent: number } };
type Task = { id: number; title: string; state: string; pane?: number; from?: number };
type Entry = { number: number; kind: string; from?: number; to?: number };
type Message = { id: number; to: number; state: string; since: number; text: string };

const TICK = 2_000;
/** How often it looks how full each orchestrator is. */
const LOOKS = 20_000;
/** After another conversation opened, so long the pane can still say how full the one before was. */
const SETTLES = 30;
const CALM = 20;
const ANSWERS_IN = 5 * 60;
const ASKED_AGAIN = 10 * 60;
/** Such as while the server starts. */
const FAILS_FOR = 60;
/** What a sender reads. Always the same words, because Kea gives a longer hold only to those. */
const HOLD = "the orchestrator gets a fresh conversation";
const ASKS = "Refresh: a fresh conversation takes over this pane.";
const BACK = "Refresh: you are back in this pane.";
const NOT_BACK = "Refresh: the way back did not happen.";

const now = () => Math.floor(Date.now() / 1000);
const isOver = (since: number) => now() - since > ANSWERS_IN;

/** Kea said no. `reason` is for programs. */
class Refused extends Error {
	reason: string;
	constructor(reason: string, why: string) {
		super(why);
		this.reason = reason;
	}
}

async function ask({ run }: Kea, line: string, values = {}): Promise<any> {
	const { output, errors, code } = await run(line, values);
	if (code === 0) return output.trim() === "" ? {} : JSON.parse(output);
	let error;
	try {
		error = JSON.parse(errors.slice(errors.indexOf('{"error"'))).error;
	} catch {}
	throw new Refused(error?.reason ?? "unknown", error?.message ?? errors.trim());
}

const NEW = "kea tab new --from {pane} --name {name} --pane-name {name} --folder {folder} --json -- sh -c {line}";
const agents = async (kea: Kea): Promise<Agent[]> => (await ask(kea, "kea agent list --json")).agents;
const project = (kea: Kea, id: number) => ask(kea, "kea project show {project} --json", { project: id }).then((all) => all.project);
async function readmeOf(kea: Kea, id: number) {
	const { notes_folder } = await project(kea, id);
	if (notes_folder === undefined) throw new Error("the project has no README");
	return `${notes_folder}/README.md`;
}
const given = async (kea: Kea, seat: number): Promise<Task[]> => {
	const tasks: Task[] = (await ask(kea, "kea task list --json")).tasks;
	return tasks.filter((task) => task.from === seat && task.state !== "done");
};

/** `kea plugin off` in a project. Kea refuses only the calls from its panes, and `start` belongs to no project. */
async function isOffIn(kea: Kea, id: number) {
	const plugins: { name: string; off: string[] }[] = (await ask(kea, "kea plugin list --json")).plugins;
	const { name } = await project(kea, id);
	return plugins.some((plugin) => plugin.name === "refresh" && plugin.off.includes(name));
}

/** Each pane of a project, also those in a split and the hidden ones. */
function panes(within: any): { id: number; name?: string; folder: string; content: any }[] {
	if (typeof within !== "object" || within === null) return [];
	const own = within.content !== undefined && within.folder !== undefined ? [within] : [];
	return [...own, ...Object.values(within).flatMap(panes)];
}

/** The conversation of the Claude Code in a pane, and the line that starts one with the same options. */
async function known(kea: Kea, pane: number) {
	const { command = "", unknown } = await ask(kea, "kea pane again {pane} --json", { pane });
	const [, start, id, end] = /^(claude(?: .*)?) --resume ([\w-]+)( .*)?$/.exec(command) ?? [];
	const why = unknown ? `because of the option ${unknown}` : "or it is no Claude Code";
	if (id === undefined) throw new Error(`Kea does not know the conversation of pane ${pane}, ${why}`);
	return { id, start: start + (end ?? "") };
}

/** How many prompts a conversation has, of anybody, also those that came in the middle of a turn, and what the person ran
 *  there with `!`. Claude Code writes each one down at once, all but the last kind with where it came from. Its status could not say it: a turn can begin and end between two looks. */
async function promptsIn({ run }: Kea, conversation: string) {
	const line = "sh -c 'IFS=; grep -ch -e .origin.:{.kind.:. -e .content.:..bash-input. ${CLAUDE_CONFIG_DIR:-$HOME/.claude}/projects/*/$0.jsonl' {conversation}";
	const { output } = await run(line, { conversation });
	const count = output.split("\n").reduce((all, some) => all + Number(some), 0);
	if (count === 0) throw new Error("the file of the conversation has no prompts that this plugin can read");
	return count;
}

/** Changes with the file. Empty: there is none. */
const sumOf = async ({ run }: Kea, file: string) => (await run("cksum {file}", { file })).output;

const rests = (agent: Agent) => agent.state === "idle" || agent.state === "done";

const quoted = (word: string) => `'${word.replaceAll("'", `'\\''`)}'`;

const writes = (seat: number, readme: string, byItself?: boolean) => `${ASKS} ${byItself ? "It began by itself, because this conversation is as full as the settings of Kea say (orchestrator.refresh_at)" : `Somebody ran "$KEA_BIN" refresh now ${seat}`}. It reads the project, and nothing of what was said here. You are the old one now, also when you came here by a refresh yourself. The plugin "refresh" of Kea asks this, and "$KEA_BIN" refresh show says so. Do both steps each time that this comes: a "ready" from before counts no more.
1. Bring "Now" in ${readme} up to date, with the time of this handover, and with what only you know: what runs and what is next, what you promised, what the person said that is written nowhere, and which helper still works without an open task. For each open question to the person: what was proposed, what they said to it, and what is still open.
2. Then run, as the very last thing: "$KEA_BIN" refresh ready ${seat}
From then on messages wait. When something still comes after it, such as words of the person, answer, and run "$KEA_BIN" refresh later ${seat} "why".
When this is no good moment, such as when something of yours runs in the background, do none of it, and only run "$KEA_BIN" refresh later ${seat} "why".`;

/** What nobody answered yet, of those who work for this pane. */
async function questions(kea: Kea, seat: number) {
	const tasks: Task[] = (await ask(kea, "kea task list --json")).tasks;
	const threads = tasks
		.filter((task) => task.from === seat)
		.map(async ({ id }) => {
			const { thread = [] }: { thread?: Entry[] } = await ask(kea, "kea task read {task} --json", { task: id });
			const isOpen = (one: Entry) =>
				one.kind === "question" && one.from !== seat && !thread.some((other) => other.to === one.number);
			return thread.filter(isOpen).map((one) => `question ${one.number} in task ${id}`);
		});
	return (await Promise.all(threads)).flat();
}

async function reads(kea: Kea, seat: number, old: string, { name, id, notes_folder }: any) {
	const [all, tasks, asked, messages] = await Promise.all([
		agents(kea),
		given(kea, seat),
		questions(kea, seat),
		ask(kea, "kea messages --json").then((said): Message[] => said.messages),
	]);
	const works = all.filter((agent) => agent.role?.helper?.from === seat && !rests(agent));
	const strange = [
		...works
			.filter((agent) => !tasks.some((task) => task.pane === agent.pane))
			.map((agent) => `pane ${agent.pane} works for you, and has no open task`),
		...tasks
			.filter((task) => task.pane !== undefined && !all.some((agent) => agent.pane === task.pane))
			.map((task) => `task ${task.id} belongs to pane ${task.pane}, where no agent runs`),
	];
	const waiting = messages.filter((message) => message.to === seat && message.state === "waiting").length;
	return `You take over pane ${seat}, the orchestrator of the project ${JSON.stringify(name)}, from a conversation that ends. Now you read in the hidden pane "${nameOf(seat)}", which goes when you are done. Then Kea opens this conversation in pane ${seat}. Until then change nothing, start nothing, and write to nobody.
1. Read ${notes_folder}/README.md, whole, and what it says to read first.
2. Run "$KEA_BIN" task list, and "$KEA_BIN" project show ${id}. Look at the other computers that the README names.
3. What does not fit together, as Kea sees it: ${strange.join("; ") || "nothing"}.
4. Messages that wait for you there: ${waiting}. Questions to you with no answer yet: ${asked.join(", ") || "none"}. The old conversation is ${old}, only to look something up.
5. Run "$KEA_BIN" refresh took ${seat} "28 31", with the numbers of all tasks that pane ${seat} gave and that are not completed, or with "none".
6. End with 4 lines: the goal, what runs, what waits for the person, what is next. Then rest.
What comes after that reaches you in pane ${seat}. From then on you are the orchestrator, and do its work. One day it is your turn: a message that begins with "${ASKS}" asks you to write down what is open for the next one.`;
}

/** What the person reads. */
function says(refresh: Refresh): string {
	switch (refresh.is) {
		case "off":
			return "no refresh";
		case "waits":
			return `waits for a calm moment${refresh.why === undefined ? "" : `: ${refresh.why}`}`;
		case "writes":
			return refresh.taken === undefined
				? "asks the old conversation to write down what is open. After an Esc, it hears that when somebody typed to it"
				: "the old conversation writes down what is open";
		case "reads":
			return "the new conversation reads, and messages wait";
		case "swaps":
			return `opens the ${refresh.prompts === undefined ? "old conversation" : "new conversation, and messages wait"}${refresh.why === undefined ? "" : `: ${refresh.why}`}`;
	}
}

/** One after the other, so that no command comes between two steps of the clock. */
let before: Promise<unknown> = Promise.resolve();
function inTurn<T>(work: () => Promise<T>): Promise<T> {
	const done = before.then(work);
	before = done.catch(() => {});
	return done;
}

const seats = async ({ state }: Kea): Promise<Seats> => (await state.get()) ?? {};
const seatOf = async (kea: Kea, pane: number): Promise<Seat> => (await seats(kea))[pane] ?? { refresh: { is: "off" } };

async function keep({ state }: Kea, pane: number, seat: Partial<Seat>) {
	await state.change((old: Seats | null) => ({ ...old, [pane]: { refresh: { is: "off" }, ...old?.[pane], ...seat } }));
}
const go = (kea: Kea, pane: number, refresh: Refresh) => keep(kea, pane, { refresh });

/** Messages go to the seat again, and the hidden pane ends. Before the state changes: after a crash it is done again. */
async function clean(kea: Kea, pane: number, refresh: Refresh) {
	if (refresh.is !== "reads" && refresh.is !== "swaps") return;
	const beside = refresh.beside ?? (await findBeside(kea, pane));
	if (beside !== undefined) await ask(kea, "kea pane end {pane} --json", { pane: beside }).catch(gone);
	await ask(kea, "kea message release {pane} --json", { pane }).catch(gone);
}
const gone = (why: Refused) => {
	if (why.reason !== "no_such_pane") throw why;
};

const ends = (kea: Kea, pane: number, how: string, seat: Partial<Seat> = {}) =>
	keep(kea, pane, { ...seat, refresh: { is: "off" }, last: { at: now(), how }, byItself: false, isDone: true });

async function off(kea: Kea, pane: number, refresh: Refresh, how: string, seat: Partial<Seat> = {}) {
	await clean(kea, pane, refresh);
	await ends(kea, pane, how, seat);
}

/** The word that it is back waits already, and now the one that is there reads it. */
async function takeBack(kea: Kea, pane: number, refresh: Refresh) {
	if (refresh.is !== "swaps" || refresh.prompts !== undefined) return;
	const isTold = (await sent(kea, pane, BACK, refresh.since))?.state === "waiting";
	if (!isTold || (await sent(kea, pane, NOT_BACK, refresh.since))) return;
	const text = `${NOT_BACK} The message before, that you are back, is not true: no other conversation worked here since your last turn. Go on as before.`;
	await ask(kea, "kea send {pane} {text} --json", { pane, text });
}

async function fail(kea: Kea, pane: number, refresh: Refresh, why: string) {
	await takeBack(kea, pane, refresh);
	await clean(kea, pane, refresh);
	const text = `The refresh did not work: ${why}`;
	const isThere = (await agents(kea)).some((agent) => agent.pane === pane);
	const title = isThere ? `Pane ${pane} keeps its conversation` : `No agent runs in pane ${pane} any more`;
	await kea.notify({ key: `seat-${pane}`, title, text, level: "warning" });
	await ends(kea, pane, `did not work: ${why}`);
}

/** Something was said to the old one, and the new one does not know it. */
async function again(kea: Kea, pane: number, refresh: Refresh) {
	await clean(kea, pane, refresh);
	await go(kea, pane, { is: "waits", since: now(), why: "something came to the old conversation meanwhile" });
}

const returns = (seat: number, readme: string) =>
	`${BACK} Somebody ran "$KEA_BIN" refresh back ${seat}. Since your last turn, another conversation was here and did the work, and you do not know what it did. Before you do anything else, read ${readme} again, and run "$KEA_BIN" task list.`;

const nameOf = (pane: number) => `refresh-${pane}`;
/** Also when the server ended before it knew the number. */
async function findBeside(kea: Kea, pane: number) {
	const seat = (await agents(kea)).find((agent) => agent.pane === pane);
	if (seat === undefined) return undefined;
	return panes(await project(kea, seat.project)).find((one) => one.name === nameOf(pane))?.id;
}

/** The message that the plugin sent there since this time, also when the server ended before that was kept. */
async function sent(kea: Kea, pane: number, begins: string, since: number, id?: number) {
	const messages: Message[] = (await ask(kea, "kea messages --json")).messages;
	const isIt = (one: Message) => one.to === pane && one.since >= since && one.text.startsWith(begins);
	return messages.find((one) => one.id === id || isIt(one));
}

async function waitsAny(kea: Kea, pane: number) {
	const messages: Message[] = (await ask(kea, "kea messages --json")).messages;
	return messages.some((one) => one.to === pane && one.state === "waiting");
}

/** One step of one seat. */
async function step(kea: Kea, pane: number, refresh: Refresh): Promise<void> {
	if (refresh.is === "off") return;
	const all = await agents(kea);
	const seat = all.find((agent) => agent.pane === pane);
	if (seat === undefined) throw new Error("no agent runs there");
	switch (refresh.is) {
		case "waits": {
			const isCalm = rests(seat) && now() - (seat.since ?? refresh.since) >= CALM;
			if (isCalm && now() >= (refresh.after ?? 0)) {
				// It can be off since it began to wait.
				if ((await seatOf(kea, pane)).byItself && (await isOffIn(kea, seat.project))) {
					return keep(kea, pane, { refresh: { is: "off" }, byItself: false });
				}
				// Before its agent does the work for nothing.
				await promptsIn(kea, (await known(kea, pane)).id);
				const readme = await sumOf(kea, await readmeOf(kea, seat.project));
				await go(kea, pane, { is: "writes", asked: now(), readme });
			}
			return;
		}
		case "writes": {
			const message = await sent(kea, pane, ASKS, refresh.asked, refresh.message);
			if (message === undefined && refresh.message === undefined) {
				const { byItself } = await seatOf(kea, pane);
				const text = writes(pane, await readmeOf(kea, seat.project), byItself);
				const { message } = await ask(kea, "kea send {pane} {text} --json", { pane, text });
				return go(kea, pane, { ...refresh, message });
			}
			if (message?.state === "not_delivered") return fail(kea, pane, refresh, "the agent there ended");
			if (message?.state === "waiting") return;
			// Kea forgets one that arrived, after 100 others.
			if (refresh.taken === undefined) return go(kea, pane, { ...refresh, message: message?.id ?? refresh.message, taken: now() });
			// One that still works can take longer.
			if (rests(seat) && isOver(refresh.taken)) await fail(kea, pane, refresh, "the old conversation did not say that it is ready");
			return;
		}
		case "reads": {
			const { old, beside, took } = refresh;
			const has = await known(kea, pane);
			if (has.id !== old) return fail(kea, pane, refresh, "somebody opened another conversation there");
			if ((await promptsIn(kea, old)) !== refresh.prompts) return again(kea, pane, refresh);
			const reader = all.find((agent) => agent.pane === beside);
			if (isOver(refresh.since)) {
				const did = reader?.state === "blocked" ? "asked something that nobody saw" : "did not say that it read all";
				return fail(kea, pane, refresh, `the new conversation ${did}`);
			}
			const own = await project(kea, seat.project);
			if (beside === undefined) {
				const name = nameOf(pane);
				let id = panes(own).find((one) => one.name === name)?.id;
				if (id === undefined) {
					const folder = panes(own).find((one) => one.id === pane)!.folder;
					const line = `exec ${has.start} ${quoted(await reads(kea, pane, old, own))}`;
					const values = { pane, name, folder, line };
					id = (await ask(kea, NEW, values)).pane as number;
				}
				await ask(kea, "kea pane hide {pane} --json", { pane: id });
				return go(kea, pane, { ...refresh, beside: id });
			}
			const program = panes(own).find((one) => one.id === beside)?.content?.terminal?.state;
			if (program?.running === undefined && program !== "starting") {
				return fail(kea, pane, refresh, "the new conversation ended");
			}
			if (!took || reader === undefined || !rests(reader) || !rests(seat)) return;
			const to = (await known(kea, beside)).id;
			// For 10 more minutes.
			await ask(kea, "kea message hold {pane} --why {why} --json", { pane, why: HOLD });
			return go(kea, pane, { is: "swaps", old, to, since: now(), beside, prompts: refresh.prompts });
		}
		case "swaps": {
			const { old, to, beside } = refresh;
			const { id } = await known(kea, pane);
			if (id === to) return off(kea, pane, refresh, refresh.prompts === undefined ? "went back" : "worked", { before: old });
			if (id !== old) return fail(kea, pane, refresh, "somebody opened another conversation there");
			if (refresh.prompts !== undefined && (await promptsIn(kea, old)) !== refresh.prompts) return again(kea, pane, refresh);
			if (refresh.prompts === undefined && !(await sent(kea, pane, BACK, refresh.since))) {
				// They arrive in the order in which they came, and this must be the first that the old one reads.
				if (await waitsAny(kea, pane)) {
					if (isOver(refresh.since)) await fail(kea, pane, refresh, "older messages still wait for the conversation there");
					return;
				}
				await ask(kea, "kea message hold {pane} --why {why} --json", { pane, why: HOLD });
				const text = returns(pane, await readmeOf(kea, seat.project));
				await ask(kea, "kea send {pane} {text} --json", { pane, text });
			}
			// Two panes must not have it.
			if (beside !== undefined) {
				await ask(kea, "kea pane end {pane} --json", { pane: beside }).catch(gone);
				return go(kea, pane, { ...refresh, beside: undefined });
			}
			try {
				await ask(kea, "kea agent open {pane} {conversation} --json", { pane, conversation: to });
			} catch (why) {
				// Such as while somebody types there, or until the hidden pane is gone.
				const isShort = ["running", "in_use", "no_answer"].includes((why as Refused).reason);
				const { message } = why as Error;
				if (!isShort || isOver(refresh.since)) return fail(kea, pane, refresh, message);
				if (message !== refresh.why) await go(kea, pane, { ...refresh, why: message });
			}
		}
	}
}

/** What `start` got: it does not end with a call. */
let own: Kea | undefined;
let isAwake = false;
/** Since when a step of this seat fails, each time. */
const fails = new Map<number, number>();

/** What fails is tried again, because each step looks first at what is there. */
async function next(kea: Kea, pane: number) {
	const { refresh } = await seatOf(kea, pane);
	try {
		await step(kea, pane, refresh);
		fails.delete(pane);
	} catch (why) {
		const since = fails.get(pane) ?? now();
		fails.set(pane, since);
		if (now() - since < FAILS_FOR) return;
		fails.delete(pane);
		await fail(kea, pane, (await seatOf(kea, pane)).refresh, (why as Error).message);
	}
}

/** What the header of the window says of a project, by the pane of its orchestrator. */
const told = new Map<number, { project: number; text: string }>();

async function tell(kea: Kea, all: Seats) {
	for (const [name, { refresh }] of Object.entries(all)) {
		const pane = Number(name);
		const before = told.get(pane);
		const text = refresh.is === "off" ? undefined : refresh.is === "waits" ? "Refreshes when it rests" : "Refreshing";
		if (text === before?.text) continue;
		const project = before?.project ?? (await agents(kea)).find((agent) => agent.pane === pane)?.project;
		if (project === undefined) continue;
		await kea.footer(text === undefined ? undefined : { text }, { project });
		if (text === undefined) told.delete(pane);
		else told.set(pane, { project, text });
	}
}

/** Begins a refresh where a conversation is as full as the settings say. */
async function look(kea: Kea) {
	const level: number | "off" = (await ask(kea, "kea settings get orchestrator.refresh_at --json")).value;
	for (const { pane, project, app, role, context } of await agents(kea)) {
		if (role?.orchestrator === undefined || app !== "claude-code" || context == null) continue;
		const isFull = level !== "off" && context.percent >= level;
		const { refresh, last, byItself, isDone } = await seatOf(kea, pane);
		const mayBegin = (refresh.is === "off" && isFull && !isDone) || (refresh.is === "waits" && byItself);
		const isOff = mayBegin && (await isOffIn(kea, project));
		if (refresh.is === "off" && isFull && !isDone && !isOff) {
			await keep(kea, pane, { refresh: { is: "waits", since: now() }, byItself: true });
		} else if (refresh.is === "off" && !isFull && isDone && now() - (last?.at ?? 0) > SETTLES) {
			await keep(kea, pane, { isDone: false });
		} else if (refresh.is === "waits" && (!isFull || isOff) && byItself) {
			// It compacted by itself, somebody changed the setting, or switched the plugin off here.
			await keep(kea, pane, { refresh: { is: "off" }, byItself: false });
		}
	}
}

/** Goes on until each seat is off. */
async function wake() {
	if (isAwake || own === undefined) return;
	const kea = own;
	isAwake = true;
	try {
		for (;;) {
			const all = await seats(kea);
			await tell(kea, all).catch(() => {});
			const active = Object.entries(all).filter(([, seat]) => seat.refresh.is !== "off");
			if (active.length === 0) return;
			for (const [pane] of active) {
				await inTurn(() => next(kea, Number(pane))).catch(() => {});
			}
			await new Promise((done) => setTimeout(done, TICK));
		}
	} finally {
		isAwake = false;
	}
}

export async function start(kea: Kea) {
	own = kea;
	// Of the version before this one.
	await kea.footer();
	for (;;) {
		await inTurn(() => look(kea)).catch(() => {});
		void wake();
		await new Promise((done) => setTimeout(done, LOOKS));
	}
}

/** Only the seat itself or the person, who is in no pane or in one without an agent. A helper has no say in this. */
async function onlyFrom(kea: Kea, pane: number, whose = `the agent in pane ${pane} itself`) {
	const { from } = kea;
	if (from.pane === undefined || (from.pane === pane && !from.far)) return;
	if (!from.far && !(await agents(kea)).some((agent) => agent.pane === from.pane)) return;
	throw new Error(`only ${whose} can do this, or the person, in a pane without an agent`);
}

export async function now_({ pane }: { pane: number }, kea: Kea) {
	return inTurn(async () => {
		await onlyFrom(kea, pane);
		const { refresh } = await seatOf(kea, pane);
		if (refresh.is !== "off") return `Pane ${pane}: ${says(refresh)}`;
		const seat = (await agents(kea)).find((agent) => agent.pane === pane);
		if (seat?.role?.orchestrator === undefined) throw new Error(`pane ${pane} has no agent that is an orchestrator`);
		await readmeOf(kea, seat.project);
		await promptsIn(kea, (await known(kea, pane)).id);
		await keep(kea, pane, { refresh: { is: "waits", since: now() }, byItself: false });
		void wake();
		return `Pane ${pane} gets a fresh conversation when it rests. "kea refresh show" says how it goes`;
	});
}
export { now_ as now };

export async function show(_: unknown, kea: Kea) {
	const all = Object.entries(await seats(kea)).map(([pane, { refresh, last }]) => {
		const time = last && new Date(last.at * 1000).toLocaleString("en-GB", { weekday: "short", hour: "2-digit", minute: "2-digit" });
		const how = refresh.is === "off" && last !== undefined ? `. The last one, ${time}: ${last.how}` : "";
		return `Pane ${pane}: ${says(refresh)}${how}`;
	});
	return all.join("\n") || "No refresh yet";
}

export async function stop({ pane }: { pane: number }, kea: Kea) {
	return inTurn(async () => {
		await onlyFrom(kea, pane);
		const { refresh } = await seatOf(kea, pane);
		if (refresh.is === "off") return `Pane ${pane}: no refresh`;
		// It can have changed since the last step.
		if (refresh.is === "swaps" && (await known(kea, pane)).id === refresh.to) {
			await step(kea, pane, refresh);
			return `Pane ${pane} has the other conversation already. "kea refresh back ${pane}" goes back`;
		}
		await takeBack(kea, pane, refresh);
		await off(kea, pane, refresh, "stopped");
		return `Pane ${pane}: stopped. Its conversation goes on`;
	});
}

export async function back({ pane }: { pane: number }, kea: Kea) {
	return inTurn(async () => {
		await onlyFrom(kea, pane);
		const { refresh, before } = await seatOf(kea, pane);
		if (refresh.is !== "off") throw new Error(`pane ${pane} ${says(refresh)}. "kea refresh stop ${pane}" ends that`);
		if (before === undefined) throw new Error(`pane ${pane} had no refresh that worked`);
		const { id } = await known(kea, pane);
		await go(kea, pane, { is: "swaps", old: id, to: before, since: now() });
		void wake();
		return `Pane ${pane} opens its old conversation when it rests`;
	});
}

export async function ready({ pane }: { pane: number }, kea: Kea) {
	return inTurn(async () => {
		await onlyFrom(kea, pane);
		const { refresh } = await seatOf(kea, pane);
		if (refresh.is !== "writes") throw new Error(`nothing asked pane ${pane} for this now: ${says(refresh)}`);
		// The step that keeps `taken` can be a moment later than the agent.
		const isTaken = refresh.taken ?? (await sent(kea, pane, ASKS, refresh.asked, refresh.message))?.state === "taken";
		if (!isTaken) throw new Error(`pane ${pane} did not get the request for this yet`);
		const seat = (await agents(kea)).find((agent) => agent.pane === pane);
		if (seat === undefined) throw new Error(`no agent runs in pane ${pane}`);
		const readme = await readmeOf(kea, seat.project);
		if ((await sumOf(kea, readme)) === refresh.readme) {
			throw new Error(`${readme} did not change since the request. Write there what is open, and the time, and then run this again`);
		}
		const { id } = await known(kea, pane);
		// Its agent works on this command, so no message is on its way to it.
		await ask(kea, "kea message hold {pane} --why {why} --json", { pane, why: HOLD });
		const open = (await given(kea, pane)).map((task) => task.id);
		await go(kea, pane, { is: "reads", old: id, since: now(), open, prompts: await promptsIn(kea, id) });
		return "Thank you. End your turn now, and do nothing more. Messages wait for the new conversation";
	});
}

export async function later({ pane, why }: { pane: number; why: string }, kea: Kea) {
	return inTurn(async () => {
		await onlyFrom(kea, pane);
		const { refresh } = await seatOf(kea, pane);
		if (refresh.is !== "writes" && refresh.is !== "reads") throw new Error(`nothing asked pane ${pane} for this now: ${says(refresh)}`);
		await clean(kea, pane, refresh);
		await go(kea, pane, { is: "waits", since: now(), after: now() + ASKED_AGAIN, why: why.slice(0, 200) });
		return "You are asked again after 10 minutes";
	});
}

export async function took({ pane, tasks }: { pane: number; tasks: string }, kea: Kea) {
	return inTurn(async () => {
		const { refresh } = await seatOf(kea, pane);
		if (refresh.is !== "reads") throw new Error(`nobody reads for pane ${pane} now: ${says(refresh)}`);
		await onlyFrom(kea, refresh.beside ?? (await findBeside(kea, pane)) ?? pane, "the new conversation");
		const words = tasks.trim() === "none" ? [] : tasks.split(/[\s,]+/).filter((word) => word !== "");
		if (words.some((word) => !/^\d+$/.test(word))) throw new Error('say only the numbers, such as "28 31", or "none"');
		const said = words.map(Number);
		// A helper can be done while it reads.
		const open = (await given(kea, pane)).map((task) => task.id);
		const isRight =
			open.every((task) => said.includes(task) || !refresh.open.includes(task)) &&
			said.every((task) => open.includes(task) || refresh.open.includes(task));
		if (!isRight) {
			await fail(kea, pane, refresh, "the new conversation named other open tasks than Kea has");
			throw new Error("these are not the open tasks, so the old conversation goes on. End here");
		}
		await go(kea, pane, { ...refresh, took: true });
		return `Right. Say the 4 lines now, and rest. The next thing that you hear reaches you in pane ${pane}`;
	});
}
