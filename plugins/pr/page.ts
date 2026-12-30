// What the page shows, for each login. All of it is only in memory, here and in Kea, because it has the texts and the code of other people:
// never on the disk. So it is gone with the process, and after a while that nobody looks at it.

import { follow, nameOf } from "./act.ts";
import { type Kea, Told } from "./github.ts";
import { type Agent, agents } from "./kea.ts";
import { forgetPatches } from "./patch.ts";
import * as read from "./read.ts";

/** `failed` keeps what was there before. */
type Load = { is: "loading" } | { is: "ready" } | { is: "failed"; why: string };
/** `count`: how many the person wants to see. */
type List = { words: string; count: number; load: Load; found?: read.Rows; facets?: read.Facets; used: number };
/** Where a conversation stands in the commit that the page shows. */
type Lines = { line?: number; from?: number; outdated: boolean };
/** One pull request. Those that somebody looked at stay, so that one opened again shows at once. */
type Open = {
	pull: string;
	load: Load;
	about?: read.Pull;
	/** Of before all of this was read. So what changed meanwhile is new at the next question. */
	glance?: read.Glance;
	/** The entries before this one, and not the newest ones. */
	before?: string;
	timeline: read.Timeline;
	/** GitHub counts the lines in the newest commit, and the page can still show the one before. */
	lines: Map<string, Lines>;
	commits: read.Commit[];
	checks: read.Check[];
	files: read.File[];
	agents: Agent[];
	/** The end of what one check says. */
	log?: { check: string; load: Load; text: string };
	used: number;
	/** Each reading has a number. One that ends after a later one says nothing new. */
	readings: { begun: number; taken: number };
};
type Part = "about" | "timeline" | "commits" | "files" | "checks";
const ALL: Part[] = ["about", "timeline", "commits", "files", "checks"];

/** As at GitHub. */
export const ROWS = 25;
const newList = (): List => ({ words: "is:open", count: ROWS, load: { is: "loading" }, used: Date.now() });

/** The page of one login. What one can read, another one maybe cannot, so nothing goes from one to the other. */
type Own = {
	list: List;
	/** By their names. */
	pulls: Map<string, Open>;
	/** The one that the page shows. Without it: the list. */
	shown?: string;
	/** The commit of each that the person looks at. A review and a merge are for this one, and only the person takes a newer
	 *  one. So it stays when the rest is forgotten. `base`: where its change begins. */
	seen: Map<string, { commit: string; base: string }>;
};
const pages = new Map<string, Own>();

function of({ account }: Kea): Own {
	const own = pages.get(account) ?? { list: newList(), pulls: new Map(), seen: new Map() };
	pages.set(account, own);
	return own;
}

function shownOf(kea: Kea): Open | undefined {
	const { pulls, shown } = of(kea);
	return shown === undefined ? undefined : pulls.get(shown);
}

const whyOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

// ---- What goes away ----

const UNUSED = 30 * 60_000;

/** All that the login may not read any more. The page asks again. */
function forget(kea: Kea) {
	const own = of(kea);
	own.pulls.clear();
	forgetPatches(({ account }) => account === kea.account);
	own.list = { ...newList(), words: own.list.words, count: own.list.count };
}

function forgetPull(kea: Kea, pull: string) {
	of(kea).pulls.delete(pull);
	forgetPatches((one) => one.account === kea.account && one.pull === pull);
}

/** Each minute, also when the page is closed. `names`: the logins that there are. */
export async function sweep(names: string[], as: (account: string) => Promise<Kea>) {
	const isOld = ({ used }: { used: number }) => Date.now() - used > UNUSED;
	forgetPatches(isOld);
	const isGone = (account: string) => (names.length === 0 ? account !== "" : !names.includes(account));
	for (const account of [...pages.keys()].filter(isGone)) pages.delete(account);
	forgetPatches(({ account }) => isGone(account));
	for (const [account, own] of pages) {
		const old = [...own.pulls.values()].filter(isOld);
		const isListOld = own.list.found !== undefined && isOld(own.list);
		if (old.length === 0 && !isListOld) continue;
		const kea = await as(account);
		for (const { pull } of old) forgetPull(kea, pull);
		if (isListOld) own.list = { ...newList(), words: own.list.words, count: own.list.count };
		await draw(kea);
	}
}

// ---- What the view gets ----

/** A time as the person reads it. */
type When = { day: string; time: string };
/** A long text ends early, and the page links to GitHub for the rest. */
type Cut = { cut?: true };

const dayOf = (at: string, long: boolean) => {
	const isThisYear = new Date(at).getFullYear() === new Date().getFullYear();
	return new Date(at).toLocaleDateString("en-GB", { day: "numeric", month: long ? "long" : "short", ...(!isThisYear && { year: "numeric" }) });
};

function when(at: string): When {
	const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(at).setHours(0, 0, 0, 0)) / 86_400_000);
	const day = days === 0 ? "Today" : days === 1 ? "Yesterday" : dayOf(at, true);
	return { day, time: new Date(at).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" }) };
}

/** Such as `12 min`, `3 h`, `8 d`. */
function age(at: string): string {
	const minutes = Math.max(0, Math.floor((Date.now() - Date.parse(at)) / 60_000));
	if (minutes < 1) return "now";
	if (minutes < 60) return `${minutes} min`;
	const days = Math.round(minutes / 1440);
	return minutes < 1440 ? `${Math.floor(minutes / 60)} h` : days < 30 ? `${days} d` : dayOf(at, false);
}

function ago(at: string): string {
	const minutes = Math.max(0, Math.floor((Date.now() - Date.parse(at)) / 60_000));
	if (minutes < 1) return "now";
	if (minutes < 60) return `${minutes} min ago`;
	const { day } = when(at);
	if (day === "Today" || minutes < 6 * 60) return `${Math.floor(minutes / 60)} h ago`;
	const days = Math.round(minutes / 1440);
	return day === "Yesterday" ? "yesterday" : days < 30 ? `${Math.max(2, days)} days ago` : `on ${day}`;
}

/** A view draws 200,000 letters at most. */
const MOST = 150_000;
/** Of one text. */
const LONGEST = 12_000;

function short<T extends { text: string }>(said: T): T & Cut {
	return said.text.length > LONGEST ? { ...said, text: said.text.slice(0, LONGEST), cut: true } : said;
}
const timed = <T extends { at: string }>({ at, ...rest }: T): Omit<T, "at"> & When => ({ ...rest, ...when(at) });

function openOf({ pull, load, about, before, timeline, lines, commits, checks, files, agents, log }: Open, own?: { commit: string; base: string }) {
	const at = commits.findIndex(({ id }) => own?.commit.startsWith(id));
	const isOld = about !== undefined && own !== undefined && own.commit !== about.commit;
	const open = {
		pull,
		load,
		seen: own?.commit,
		seen_base: own?.base,
		/** Somebody pushed since. `commits` is not there after a forced push. */
		...(isOld && { newer: at === -1 ? {} : { commits: commits.length - 1 - at } }),
		...(about && { about: { ...short(about), age: age(about.opened) } }),
		has_newer_entries: before !== undefined,
		has_older: timeline.has_older,
		entries: timeline.entries.map((entry) => timed(short(entry))),
		threads: timeline.threads.map((thread) => {
			const { line, from, ...rest } = thread;
			// Without a line where nobody knows the one in the older commit.
			const place = isOld ? (lines.get(thread.id) ?? { outdated: false }) : thread;
			return { ...rest, line: place.line, from: place.from, outdated: place.outdated, comments: thread.comments.map((said) => timed(short(said))) };
		}),
		commits: commits.map(({ id, title }) => ({ id, title })),
		checks: checks.map(({ started, ...check }) => ({ ...check, ...(started && { seconds: Math.max(0, Math.round((Date.now() - Date.parse(started)) / 1000)) }) })),
		files,
		agents,
		log,
	};
	// What is worth least goes first, until a view can draw it.
	const over = () => JSON.stringify(open).length > MOST;
	if (over()) open.files = open.files.slice(0, 300);
	while (over() && open.entries.length > 10) {
		open.entries.shift();
		open.has_older = true;
	}
	while (over() && open.threads.length > 0) open.threads.shift();
	while (over() && open.entries.length > 1) open.entries.shift();
	return open;
}

function listOf({ words, count, load, found, facets }: List) {
	const few = <T>(all: T[]) => all.slice(0, 20);
	return {
		words,
		count,
		load,
		...(found && { found: { total: found.total, pulls: found.pulls.map((row) => ({ ...row, opened: ago(row.opened) })) } }),
		...(facets && { facets: { ...facets, repositories: few(facets.repositories), authors: few(facets.authors), labels: few(facets.labels) } }),
	};
}

const page = (kea: Kea) => {
	const { list, seen } = of(kea);
	const open = shownOf(kea);
	return { account: kea.account, list: listOf(list), ...(open && { open: openOf(open, seen.get(open.pull)) }) };
};
export type Page = ReturnType<typeof page>;

const draw = (kea: Kea) => kea.memory.set(page(kea));

/** Kea still has the page of the version before. This one knows nothing of it but its place and its commit, and reads it anew. */
export async function begin(kea: Kea) {
	const own = of(kea);
	const before: Page | null = await kea.memory.get();
	const open = before?.open;
	own.shown = open?.pull;
	if (open !== undefined) own.pulls.set(open.pull, newOpen(open.pull));
	if (open?.seen && open.seen_base) own.seen.set(open.pull, { commit: open.seen, base: open.seen_base });
	if (before === null) await draw(kea);
	else await fresh(kea);
}

// ---- The list ----

async function loadList(kea: Kea) {
	const own = of(kea);
	const { words, count } = own.list;
	/** Only when the person did not search for something else since. */
	const take = async (what: Partial<List>) => {
		if (own.list.words !== words || own.list.count !== count) return;
		own.list = { ...own.list, ...what, used: Date.now() };
		await draw(kea);
	};
	// The rows do not wait for the numbers of the filters.
	const rows = async () => take({ found: await read.list(kea, words, count), load: { is: "ready" } });
	const filters = async () => take({ facets: await read.facets(kea) });
	try {
		await Promise.all([rows(), filters()]);
	} catch (error) {
		if (error instanceof Told && error.kind === "signed_out") forget(kea);
		await take({ load: { is: "failed", why: whyOf(error) } });
	}
}

export async function search(kea: Kea, words: string, count: number) {
	const own = of(kea);
	own.shown = undefined;
	own.list = { ...own.list, words, count, load: { is: "loading" } };
	await draw(kea);
	await loadList(kea);
}

// ---- One pull request ----

const newOpen = (pull: string): Open => ({
	pull, load: { is: "loading" }, timeline: { entries: [], threads: [], has_older: false }, lines: new Map(), commits: [], checks: [], files: [], agents: [],
	used: Date.now(), readings: { begun: 0, taken: 0 },
});

const linesNow = ({ timeline }: Open) => new Map(timeline.threads.map(({ id, line, from, outdated }) => [id, { line, from, outdated }]));

/** What is another one than when it was read. */
function changed(old: read.Glance, now: read.Glance): Part[] {
	const is = (name: keyof read.Glance) => old[name] !== now[name];
	const isCode = is("commit") || is("base");
	return [
		...(isCode || is("updated") || is("checks") || is("merge") ? ["about" as const] : []),
		...(isCode || is("updated") || is("resolved") ? ["timeline" as const] : []),
		...(isCode ? ["commits" as const, "files" as const] : []),
		...(isCode || is("checks") ? ["checks" as const] : []),
	];
}

/** Reads these parts, or with one small question those that are new. `takes`: the newest commit too, when there is another
 *  one. Else the page only says that there is one. */
async function load(kea: Kea, pull: string, wants: Part[] | "new", takes = false) {
	const own = of(kea);
	const { pulls, seen } = own;
	const open = pulls.get(pull);
	if (open === undefined) return;
	const number = ++open.readings.begun;
	open.used = Date.now();
	try {
		let parts = wants === "new" ? ALL : wants;
		let glance = open.glance;
		if (wants === "new" && glance !== undefined) {
			const now = await read.glance(kea, pull);
			parts = changed(glance, now);
			glance = now;
		}
		const has = (part: Part) => parts.includes(part);
		const [shows, timeline, commits, checks, files] = await Promise.all([
			has("about") ? read.showWithGlance(kea, pull) : undefined,
			has("timeline") ? read.timeline(kea, pull, open.before) : undefined,
			has("commits") ? read.commits(kea, pull) : undefined,
			has("checks") ? read.checks(kea, pull) : undefined,
			has("files") ? read.files(kea, pull) : undefined,
		]);
		const about = shows?.about ?? open.about;
		if (takes && about) await follow(kea, pull, about.commit).catch(() => {});
		// Meanwhile a later one can be done, or all is forgotten.
		if (pulls.get(pull) !== open || number < open.readings.taken) return;
		open.readings.taken = number;
		// It can go into another branch now, and then its change is another one, also with the same commit. After the page forgot
		// the rest, it does not know the branch from before.
		const looksAt = seen.get(pull);
		const isOther = open.about ? about?.base !== open.about.base : about?.commit === looksAt?.commit;
		if (looksAt && about && isOther) looksAt.base = about.base_commit;
		Object.assign(open, {
			load: { is: "ready" },
			about,
			// Some parts alone say nothing about the others.
			glance: parts === ALL ? shows?.glance : glance,
			...(timeline && { timeline }),
			...(commits && { commits }),
			...(checks && { checks }),
			...(files && { files }),
		});
		if (about && (takes || looksAt === undefined)) seen.set(pull, { commit: about.commit, base: about.base_commit });
		if (about && seen.get(pull)?.commit === about.commit) open.lines = linesNow(open);
	} catch (error) {
		if (error instanceof Told && error.kind === "signed_out") forget(kea);
		if (error instanceof Told && error.kind === "gone") {
			forgetPull(kea, pull);
			seen.delete(pull);
		}
		const now = pulls.get(pull) ?? (own.shown === pull ? newOpen(pull) : undefined);
		if (now === undefined) return;
		pulls.set(pull, now);
		now.load = { is: "failed", why: whyOf(error) };
	}
	if (own.shown === pull) await draw(kea);
}

async function findAgents(kea: Kea, pull: string) {
	const own = of(kea);
	const { pulls } = own;
	const branch = pulls.get(pull)?.about?.branch.split(":").at(-1);
	if (branch === undefined) return;
	const near = await agents(kea, branch).catch(() => []);
	const open = pulls.get(pull);
	if (open === undefined || JSON.stringify(open.agents) === JSON.stringify(near)) return;
	open.agents = near;
	if (own.shown === pull) await draw(kea);
}

/** GitHub looks for conflicts only when somebody asks, and says it a moment later. */
async function findConflicts(kea: Kea, pull: string) {
	const about = of(kea).pulls.get(pull)?.about;
	if (about?.merge !== "unknown" || about.state === "merged" || about.state === "closed") return;
	await new Promise((done) => setTimeout(done, 2_000));
	await load(kea, pull, ["about"]);
}

async function begins(kea: Kea, open: Open) {
	open.load = { is: "loading" };
	await draw(kea);
}

export async function open(kea: Kea, name: string) {
	const pull = nameOf(name);
	const own = of(kea);
	own.shown = pull;
	const open = own.pulls.get(pull) ?? newOpen(pull);
	own.pulls.set(pull, open);
	// The newest entries again.
	open.before = undefined;
	// Where the branch is known, the agents need not wait.
	const isKnown = open.about !== undefined;
	await begins(kea, open);
	await Promise.all([load(kea, pull, ALL, !own.seen.has(pull)), isKnown && findAgents(kea, pull)]);
	await Promise.all([!isKnown && findAgents(kea, pull), findConflicts(kea, pull)]);
}

export async function back(kea: Kea) {
	of(kea).shown = undefined;
	await draw(kea);
	await loadList(kea);
}

/** What shows now, once more. A newer commit is only named. `all`: not only what a small question finds. */
export async function fresh(kea: Kea, all = false) {
	const { pulls, shown: pull } = of(kea);
	if (pull === undefined) return loadList(kea);
	if (pulls.get(pull)?.about === undefined) return open(kea, pull);
	await Promise.all([load(kea, pull, all ? ALL : "new"), findAgents(kea, pull)]);
	await findConflicts(kea, pull);
}

/** After a change of this kind. */
export const did = (kea: Kea, name: string, parts: Part[]) => load(kea, nameOf(name), parts);

/** The person wants to see the newest commit. Its checks and files must be there too, so it asks what is new. */
export async function newest(kea: Kea) {
	const open = shownOf(kea);
	if (open === undefined) return;
	await begins(kea, open);
	await load(kea, open.pull, "new", true);
}

/** Older entries, or the newest ones again. */
export async function older(kea: Kea, not: boolean) {
	const open = shownOf(kea);
	if (open === undefined) return;
	open.before = not ? undefined : open.timeline.entries[0]?.cursor;
	await load(kea, open.pull, ["timeline"]);
}

export async function readLog(kea: Kea, check: string) {
	const open = shownOf(kea);
	if (open === undefined) return;
	const take = async (load: Load, text: string) => {
		if (load.is !== "loading" && open.log?.check !== check) return;
		open.log = { check, load, text };
		if (of(kea).shown === open.pull) await draw(kea);
	};
	await take({ is: "loading" }, "");
	try {
		await take({ is: "ready" }, (await read.log(kea, open.pull, check)).slice(-24_000));
	} catch (error) {
		await take({ is: "failed", why: whyOf(error) }, "");
	}
}
