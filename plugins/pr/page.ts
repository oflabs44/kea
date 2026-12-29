// What the page shows. The state has only that: the list, one pull request, and the drafts.

import { type Agent, agents, ask, follow, type Kept, nameOf, panes } from "./act.ts";
import type { Kea } from "./github.ts";
import * as read from "./read.ts";

/** `failed` keeps what was there before. */
type Load = { is: "loading" } | { is: "ready"; at: number } | { is: "failed"; why: string; at: number };
/** A time as the person reads it. */
type When = { day: string; time: string };
/** A long text ends early, and the page links to GitHub for the rest. */
type Cut = { cut?: true };

type Row = Omit<read.Row, "opened"> & { opened: string };
/** `count`: how many the person wants to see. */
type List = { words: string; count: number; load: Load; found?: { total: number; pulls: Row[] }; facets?: read.Facets };
type Said = Omit<read.Said, "at"> & When & Cut;
type Thread = Omit<read.Thread, "comments"> & { comments: Said[] };
type Entry = Omit<read.Timeline["entries"][number], "at"> & When & Cut;
type Commit = Omit<read.Commit, "at"> & When;
type Open = {
	pull: string;
	load: Load;
	/** The commit that the person looks at. A review and a merge are for this one. */
	seen?: string;
	/** Somebody pushed since. `commits` is not there after a forced push. */
	newer?: { commits?: number };
	about?: Omit<read.Pull, "opened"> & When & Cut;
	/** The entries before this one, and not the newest ones. */
	before?: string;
	entries: Entry[];
	has_older: boolean;
	threads: Thread[];
	commits: Commit[];
	checks: read.Check[];
	files: read.File[];
	agents: Agent[];
	/** The end of what one check says. */
	log?: { check: string; load: Load; text: string };
};
export type State = Kept & { page: "list" | "pull"; list: List; open?: Open };

/** As at GitHub. */
export const ROWS = 25;
const EMPTY: State = { page: "list", list: { words: "is:open", count: ROWS, load: { is: "loading" } }, drafts: {} };
const whole = (old: any): State => ({ ...EMPTY, ...old });
const now = () => Math.floor(Date.now() / 1000);
const whyOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

// ---- Times ----

function when(at: string): When {
	const time = new Date(at);
	const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(at).setHours(0, 0, 0, 0)) / 86_400_000);
	const isThisYear = time.getFullYear() === new Date().getFullYear();
	const date = time.toLocaleDateString("en-GB", { day: "numeric", month: "long", ...(!isThisYear && { year: "numeric" }) });
	const day = days === 0 ? "Today" : days === 1 ? "Yesterday" : date;
	return { day, time: time.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" }) };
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

// ---- 64 KB ----

/** Kea keeps 64 KB. */
const MOST = 60_000;
const LONGEST = 8_000;
const size = (what: unknown) => Buffer.byteLength(JSON.stringify(what));

function short<T extends { text: string }>(said: T): T & Cut {
	return said.text.length > LONGEST ? { ...said, text: said.text.slice(0, LONGEST), cut: true } : said;
}

/** Leaves out what is worth least, until all fits. The drafts always stay. */
function fit(state: State): State {
	const over = () => size(state) - MOST;
	/** Takes from `all` until it fits or has only `least`. */
	const thin = <T>(all: T[], least: number, takes: (all: T[]) => void) => {
		while (over() > 0 && all.length > least) takes(all);
	};
	const { open, list } = state;
	if (open && state.page === "pull") {
		thin(list.found?.pulls ?? [], 5, (all) => all.pop());
		for (const thread of open.threads) if (thread.resolved && over() > 0) thread.comments = thread.comments.slice(0, 1).map((one) => ({ ...one, text: one.text.slice(0, 200), cut: true }));
		thin(open.files, 300, (all) => all.splice(-50));
		thin(open.entries, 10, (all) => {
			all.shift();
			open.has_older = true;
		});
		thin(open.threads, 10, (all) => all.shift());
		if (open.log) while (over() > 0 && open.log.text.length > 1000) open.log.text = open.log.text.slice(-open.log.text.length / 2);
		thin(open.files, 50, (all) => all.splice(-10));
		thin(open.entries, 1, (all) => all.shift());
	} else thin(list.found?.pulls ?? [], 5, (all) => all.pop());
	return state;
}

const change = ({ state }: Kea, how: (old: State) => State) => state.change((old) => fit(how(whole(old))));
/** Only when the page still shows this one: the person can be somewhere else when GitHub answers. */
const changeOpen = (kea: Kea, pull: string, how: (old: Open) => Open) =>
	change(kea, (old) => (old.open?.pull === pull ? { ...old, open: how(old.open) } : old));

// ---- The list ----

const rowOf = (row: read.Row): Row => ({ ...row, opened: ago(row.opened) });

async function loadList(kea: Kea, words: string, count: number) {
	const isSame = (list: List) => list.words === words && list.count === count;
	const mine = (how: (old: List) => List) => change(kea, (old) => (isSame(old.list) ? { ...old, list: how(old.list) } : old));
	const rows = async () => {
		const { total, pulls } = await read.list(kea, words, count);
		await mine((old) => ({ ...old, load: { is: "ready", at: now() }, found: { total, pulls: pulls.map(rowOf) } }));
	};
	// The rows do not wait for the numbers of the filters.
	const filters = async () => {
		const { repositories, authors, labels, ...counts } = await read.facets(kea);
		const few = <T>(all: T[]) => all.slice(0, 20);
		await mine((old) => ({ ...old, facets: { ...counts, repositories: few(repositories), authors: few(authors), labels: few(labels) } }));
	};
	try {
		await Promise.all([rows(), filters()]);
	} catch (error) {
		await mine((old) => ({ ...old, load: { is: "failed", why: whyOf(error), at: now() } }));
	}
}

export async function search(kea: Kea, words: string, count: number) {
	await change(kea, (old) => ({ ...old, page: "list", list: { ...old.list, words, count, load: { is: "loading" } } }));
	await loadList(kea, words, count);
}

// ---- One pull request ----

const saidOf = ({ at, ...said }: read.Said): Said => ({ ...short(said), ...when(at) });
const timed = <T extends { at: string }>({ at, ...rest }: T): Omit<T, "at"> & When => ({ ...rest, ...when(at) });

/** `takes`: also the newest commit, when the person asks for it. Else it only says that there is one. */
async function loadPull(kea: Kea, pull: string, before: string | undefined, takes: boolean) {
	try {
		const [about, timeline, commits, checks, files] = await Promise.all([
			read.show(kea, pull),
			read.timeline(kea, pull, before),
			read.commits(kea, pull),
			read.checks(kea, pull),
			read.files(kea, pull),
		]);
		const near = await agents(kea, about.branch.split(":").at(-1)!).catch(() => []);
		if (takes) await follow(kea, nameOf(pull), about.commit).catch(() => {});
		const { opened, ...rest } = about;
		await changeOpen(kea, pull, (old) => {
			const seen = takes ? about.commit : (old.seen ?? about.commit);
			const at = commits.findIndex(({ id }) => seen.startsWith(id));
			return {
				pull,
				load: { is: "ready", at: now() },
				seen,
				...(seen !== about.commit && { newer: at === -1 ? {} : { commits: commits.length - 1 - at } }),
				about: { ...short(rest), ...when(opened) },
				before,
				entries: timeline.entries.map((entry) => timed("text" in entry ? short(entry) : entry)) as Entry[],
				has_older: timeline.has_older,
				threads: timeline.threads.map((thread) => ({ ...thread, comments: thread.comments.map(saidOf) })),
				commits: commits.map(timed),
				checks,
				files,
				agents: near,
				log: old.log,
			};
		});
	} catch (error) {
		await changeOpen(kea, pull, (old) => ({ ...old, load: { is: "failed", why: whyOf(error), at: now() } }));
	}
}

export async function open(kea: Kea, name: string) {
	const pull = nameOf(name);
	const none = { entries: [], threads: [], commits: [], checks: [], files: [], agents: [], has_older: false };
	await change(kea, (old) => {
		// The one from before shows at once.
		const same = old.open?.pull === pull && old.open.about ? old.open : { pull, ...none };
		return { ...old, page: "pull", open: { ...same, load: { is: "loading" } } };
	});
	await loadPull(kea, pull, undefined, true);
}

export const back = (kea: Kea) => change(kea, (old) => ({ ...old, page: "list" }));

/** What shows now, once more. A newer commit is only named. */
export async function fresh(kea: Kea) {
	const { page, list, open } = whole(await kea.state.get());
	if (page === "list" || open === undefined) return loadList(kea, list.words, list.count);
	await loadPull(kea, open.pull, open.before, false);
}

/** After a change: only when the page shows this pull request. */
export async function shows(kea: Kea, name: string) {
	const { page, open } = whole(await kea.state.get());
	if (page === "pull" && open?.pull === nameOf(name)) await fresh(kea);
}

export async function newest(kea: Kea) {
	const { open } = whole(await kea.state.get());
	if (open) await loadPull(kea, open.pull, open.before, true);
}

/** Older entries, or the newest ones again. */
export async function older(kea: Kea, not: boolean) {
	const { open } = whole(await kea.state.get());
	if (open) await loadPull(kea, open.pull, not ? undefined : open.entries[0]?.cursor, false);
}

export async function readLog(kea: Kea, check: string) {
	const { open } = whole(await kea.state.get());
	if (open === undefined) return;
	const mine = (load: Load, text: string) => changeOpen(kea, open.pull, (old) => ({ ...old, log: { check, load, text } }));
	await mine({ is: "loading" }, "");
	try {
		await mine({ is: "ready", at: now() }, (await read.log(kea, open.pull, check)).slice(-24_000));
	} catch (error) {
		await mine({ is: "failed", why: whyOf(error), at: now() }, "");
	}
}

// ---- By itself ----

/** In seconds. GitHub allows 5,000 points in an hour, and one look takes fewer than ten. */
const EVERY = { calm: 60, running: 30 };

/** Somebody can see it: a pane has the view. */
async function isOpen(kea: Kea) {
	const { projects } = await ask(kea, "kea project list --json");
	return panes(projects).some(({ content }) => content.view?.plugin === "pr");
}

/** Reads again what shows, while it is open. After a failure it tries again as calmly. */
export async function look(kea: Kea) {
	const { page, list, open } = whole(await kea.state.get());
	const load = page === "pull" && open ? open.load : list.load;
	const isRunning = page === "pull" && open?.checks.some(({ state }) => state === "running");
	const every = isRunning ? EVERY.running : EVERY.calm;
	// `loading` can be from before a new start of Kea, so it does not count when nothing came of it.
	const isDue = load.is === "loading" ? now() - began > every : now() - load.at >= every;
	if (isDue && (await isOpen(kea))) await fresh(kea);
}
const began = now();
