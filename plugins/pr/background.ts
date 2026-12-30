// Pull requests of GitHub, to read, review, and merge. Each function is a command: `kea pr --help`.
//
// `github.ts` runs `gh`, `accounts.ts` knows its logins, `kea.ts` asks Kea, `read.ts` and `patch.ts` read, `act.ts`
// changes, and `page.ts` is what `view.tsx` shows. Each command works for one login: `account`, or the active one.

import * as login from "./accounts.ts";
import * as act from "./act.ts";
import type { Host, Kea } from "./github.ts";
import { agents as agentsOf } from "./kea.ts";
import * as page from "./page.ts";
import { patch as patchOf } from "./patch.ts";
import * as read from "./read.ts";

type Of = { account?: string };
type One = Of & { pull: string };

/** The function of a command, for its login. */
const by = <T extends Of, R>(does: (args: T, kea: Kea) => R) => async ({ account, ...args }: T, kea: Host): Promise<Awaited<R>> =>
	await does(args as T, await login.as(kea, account));
/** The same for what the page shows. It says itself when nobody is signed in. */
const on = <T extends Of>(does: (args: T, kea: Kea) => Promise<void>) => async ({ account, ...args }: T, kea: Host) =>
	void (await does(args as T, await login.pageOf(kea, account)));

export async function start(kea: Host) {
	setInterval(() => sweep(kea), 60_000);
	await login.look(kea);
	const { names } = login;
	const all = await Promise.all((names.length === 0 ? [""] : names).map((name) => login.pageOf(kea, name)));
	await Promise.all(all.map(page.begin));
}

async function sweep(kea: Host) {
	const names = await login.now(kea).catch(() => login.names);
	await page.sweep(names, (name) => login.pageOf(kea, name));
}

/** The logins, not only of this computer. */
export const accounts = ({ here = false }: { here?: boolean }, kea: Host) => login.accounts(kea, here);

// ---- Read ----

export const list = by(({ words = "is:open", count = page.ROWS }: Of & { words?: string; count?: number }, kea: Kea): Promise<read.Rows> => read.list(kea, words, count));
export const show = by(({ pull }: One, kea: Kea) => read.show(kea, pull));
export const timeline = by(({ pull, before }: One & { before?: string }, kea: Kea) => read.timeline(kea, pull, before));
export const commits = by(({ pull }: One, kea: Kea) => read.commits(kea, pull));
export const checks = by(({ pull }: One, kea: Kea) => read.checks(kea, pull));
export const log = by(({ pull, check }: One & { check: string }, kea: Kea) => read.log(kea, pull, check));
export const files = by(({ pull }: One, kea: Kea) => read.files(kea, pull));
export const patch = by(({ pull, commit, ...how }: One & { commit?: string; base?: string; only?: boolean }, kea: Kea) => patchOf(kea, pull, commit, how));
export const drafts = by(({ pull }: One, kea: Kea) => act.drafts(kea, pull));
export const agents = by(async ({ pull }: One, kea: Kea) => agentsOf(kea, (await read.show(kea, pull)).branch.split(":").at(-1)!));

// ---- Review and act ----

/** GitHub took it. The page reads again what is another one now, and what goes wrong there is no failure of the command. */
async function did(kea: Kea, pull: string, says: string, parts: Parameters<typeof page.did>[2] = ["about", "timeline"]) {
	await page.did(kea, pull, parts).catch(() => {});
	return says;
}

type Note = One & act.Lines & { text: string; commit?: string; to?: string; now?: boolean };
export const draft = by(async ({ pull, now = false, ...note }: Note, kea: Kea) => {
	await act.draft(kea, pull, note, now);
	return now ? did(kea, pull, "Commented") : "It waits for your review";
});
export const undraft = by(async ({ pull, id }: One & { id: number }, kea: Kea) => {
	await act.undraft(kea, pull, id);
	return "Taken away";
});
export const review = by(async ({ pull, commit, verdict, text }: One & { commit: string; verdict: string; text?: string }, kea: Kea) => {
	const count = await act.review(kea, pull, commit, verdict, text);
	return did(kea, pull, count === 0 ? "Reviewed" : `Reviewed, with ${count} ${count === 1 ? "comment" : "comments"}`);
});
export const comment = by(async ({ pull, text }: One & { text: string }, kea: Kea) => {
	await act.comment(kea, pull, text);
	return did(kea, pull, "Commented");
});
export const reply = by(async ({ pull, thread, text }: One & { thread: string; text: string }, kea: Kea) => {
	await act.reply(kea, thread, text);
	return did(kea, pull, "Replied");
});
export const resolve = by(async ({ pull, thread, not }: One & { thread: string; not?: boolean }, kea: Kea) => {
	await act.resolve(kea, thread, not);
	return did(kea, pull, not ? "Open again" : "Resolved");
});
export const viewed = by(async ({ pull, file, not }: One & { file: string; not?: boolean }, kea: Kea) => {
	await act.viewed(kea, pull, file, not);
	return did(kea, pull, not ? "Not viewed" : "Viewed", ["files"]);
});
export const merge = by(async ({ pull, commit, method }: One & { commit: string; method?: string }, kea: Kea) => {
	const used = await act.merge(kea, pull, commit, method);
	return did(kea, pull, `Merged (${used})`, ["about"]);
});
export const close = by(async ({ pull }: One, kea: Kea) => {
	await act.close(kea, pull);
	return did(kea, pull, "Closed", ["about"]);
});
export const reopen = by(async ({ pull }: One, kea: Kea) => {
	await act.reopen(kea, pull);
	return did(kea, pull, "Open again", ["about"]);
});
export const rerun = by(async ({ pull, check }: One & { check: string }, kea: Kea) => {
	await act.rerun(kea, pull, check);
	return did(kea, pull, "It runs again", ["about", "checks"]);
});
export const send = by(async ({ pull, pane, text, ...about }: One & { pane: number; text: string } & act.About, kea: Kea) => {
	await act.send(kea, pull, pane, text, about);
	return `Sent to pane ${pane}`;
});

// ---- The page ----

export const search = on(async ({ words = "", count = page.ROWS }: Of & { words?: string; count?: number }, kea: Kea) => page.search(kea, words, count));
export const open = on(async ({ pull }: One, kea: Kea) => page.open(kea, pull));
export const back = on(async (_: Of, kea: Kea) => page.back(kea));
export const fresh = async (args: Of & { all?: boolean }, kea: Host) => {
	// A login can come or go without another one that is active.
	if (args.all) await login.look(kea);
	await on(({ all }: typeof args, kea: Kea) => page.fresh(kea, all))(args, kea);
};
export const newest = on(async (_: Of, kea: Kea) => page.newest(kea));
export const older = on(async ({ not = false }: Of & { not?: boolean }, kea: Kea) => page.older(kea, not));
export const read_log = on(async ({ check }: Of & { check: string }, kea: Kea) => page.readLog(kea, check));
