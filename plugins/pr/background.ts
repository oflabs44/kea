// Pull requests of GitHub, to read, review, and merge. Each function is a command: `kea pr --help`.
//
// `github.ts` runs `gh`, `read.ts` and `patch.ts` read, `act.ts` changes, and `page.ts` is what `view.tsx` shows.

import * as act from "./act.ts";
import type { Kea } from "./github.ts";
import * as page from "./page.ts";
import { patch as patchOf } from "./patch.ts";
import * as read from "./read.ts";

type One = { pull: string };

// ---- Read ----

export const list = ({ words = "is:open", count = page.ROWS }: { words?: string; count?: number }, kea: Kea) => read.list(kea, words, count);
export const show = ({ pull }: One, kea: Kea) => read.show(kea, pull);
export const timeline = ({ pull, before }: One & { before?: string }, kea: Kea) => read.timeline(kea, pull, before);
export const commits = ({ pull }: One, kea: Kea) => read.commits(kea, pull);
export const checks = ({ pull }: One, kea: Kea) => read.checks(kea, pull);
export const log = ({ pull, check }: One & { check: string }, kea: Kea) => read.log(kea, pull, check);
export const files = ({ pull }: One, kea: Kea) => read.files(kea, pull);
export const patch = ({ pull, commit, only }: One & { commit?: string; only?: boolean }, kea: Kea) => patchOf(kea, pull, commit, only);
export const drafts = ({ pull }: One, kea: Kea) => act.drafts(kea, pull);
export const agents = async ({ pull }: One, kea: Kea) => act.agents(kea, (await read.show(kea, pull)).branch.split(":").at(-1)!);

// ---- Review and act ----

/** GitHub took it. The page reads it again, and what goes wrong there is no failure of the command. */
async function did(kea: Kea, pull: string, says: string) {
	await page.shows(kea, pull).catch(() => {});
	return says;
}

type Note = One & { file: string; line: number; text: string; from?: number; old?: boolean; commit?: string; now?: boolean };
export async function draft({ pull, now = false, ...note }: Note, kea: Kea) {
	await act.draft(kea, pull, note, now);
	return now ? did(kea, pull, "Commented") : "It waits for your review";
}
export async function undraft({ pull, id }: One & { id: number }, kea: Kea) {
	await act.undraft(kea, pull, id);
	return "Taken away";
}
export async function review({ pull, commit, verdict, text }: One & { commit: string; verdict: string; text?: string }, kea: Kea) {
	const count = await act.review(kea, pull, commit, verdict, text);
	return did(kea, pull, count === 0 ? "Reviewed" : `Reviewed, with ${count} ${count === 1 ? "comment" : "comments"}`);
}
export async function comment({ pull, text }: One & { text: string }, kea: Kea) {
	await act.comment(kea, pull, text);
	return did(kea, pull, "Commented");
}
export async function reply({ pull, thread, text }: One & { thread: string; text: string }, kea: Kea) {
	await act.reply(kea, thread, text);
	return did(kea, pull, "Replied");
}
export async function resolve({ pull, thread, not }: One & { thread: string; not?: boolean }, kea: Kea) {
	await act.resolve(kea, thread, not);
	return did(kea, pull, not ? "Open again" : "Resolved");
}
export async function viewed({ pull, file, not }: One & { file: string; not?: boolean }, kea: Kea) {
	await act.viewed(kea, pull, file, not);
	return did(kea, pull, not ? "Not viewed" : "Viewed");
}
export async function merge({ pull, commit, method }: One & { commit: string; method?: string }, kea: Kea) {
	const used = await act.merge(kea, pull, commit, method);
	return did(kea, pull, `Merged (${used})`);
}
export async function close({ pull }: One, kea: Kea) {
	await act.close(kea, pull);
	return did(kea, pull, "Closed");
}
export async function reopen({ pull }: One, kea: Kea) {
	await act.reopen(kea, pull);
	return did(kea, pull, "Open again");
}
export async function rerun({ pull, check }: One & { check: string }, kea: Kea) {
	await act.rerun(kea, pull, check);
	return did(kea, pull, "It runs again");
}
export async function send({ pull, pane, text, ...about }: One & { pane: number; text: string } & act.About, kea: Kea) {
	await act.send(kea, pull, pane, text, about);
	return `Sent to pane ${pane}`;
}

// ---- The page ----

export const search = async ({ words = "", count = page.ROWS }: { words?: string; count?: number }, kea: Kea) => void (await page.search(kea, words, count));
export const open = async ({ pull }: One, kea: Kea) => void (await page.open(kea, pull));
export const back = async (_: unknown, kea: Kea) => void (await page.back(kea));
export const fresh = async (_: unknown, kea: Kea) => void (await page.fresh(kea));
export const newest = async (_: unknown, kea: Kea) => void (await page.newest(kea));
export const older = async ({ not = false }: { not?: boolean }, kea: Kea) => void (await page.older(kea, not));
export const read_log = async ({ check }: { check: string }, kea: Kea) => void (await page.readLog(kea, check));

/** Only while a pane shows the page. */
export function start(kea: Kea) {
	let isBusy = false;
	setInterval(async () => {
		if (isBusy) return;
		isBusy = true;
		// What fails at GitHub stands on the page. Kea itself can be away for a moment while it starts.
		await page.look(kea).catch(() => {});
		isBusy = false;
	}, 10_000);
}
