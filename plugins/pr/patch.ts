// The change as a patch, and the place of a line in it.

import { type Kea, place, Told, why } from "./github.ts";

const PATCH = `sh -c 't=$(gh auth token --hostname github.com --user "$0") || exit; [ -n "$t" ] || exit 4; GH_TOKEN=$t gh api "$1" -H "Accept: application/vnd.github.diff"' {account} {path}`;
const EACH_FILE = `sh -c 't=$(gh auth token --hostname github.com --user "$0") || exit; [ -n "$t" ] || exit 4; GH_TOKEN=$t gh api "$1" --jq ".files[] | {filename, status, previous_filename, patch}" | head -c 1000000' {account} {path}`;
const HEADS = `sh -c 't=$(gh auth token --hostname github.com --user "$0") || exit; [ -n "$t" ] || exit 4; GH_TOKEN=$t gh api "$1" --jq "[.base.sha, .head.sha] | @tsv"' {account} {path}`;
/** Kea takes 1 MB as an answer. */
const MOST = 1_000_000;

// Between two commits that are named, the change never is another one. So it stays here, in memory only.

/** Of all of them, in letters. */
const MOST_KEPT = 16_000_000;
type Known = { account: string; pull: string; text: string; used: number };
/** The one that somebody read last is the last. */
const kept = new Map<string, Known>();
/** Another login may not see it. */
const keyOf = ({ account }: Kea, path: string) => `${account} ${path}`;
/** A branch moves, and a short name can become that of another commit. */
const isFixed = (commit: string) => /^[0-9a-f]{40}$/.test(commit);

export function forgetPatches(which: (one: Known) => boolean = () => true) {
	for (const [path, one] of kept) if (which(one)) kept.delete(path);
}

function keep(path: string, one: Known) {
	kept.delete(path);
	kept.set(path, one);
	let size = [...kept.values()].reduce((sum, { text }) => sum + text.length, 0);
	for (const [oldest, { text }] of kept) {
		if (size <= MOST_KEPT) return;
		kept.delete(oldest);
		size -= text.length;
	}
}

/** From `base` to `commit`. Without them, from the newest base and to the newest commit. `only`: what this one commit
 *  changed. */
export async function patch(kea: Kea, name: string, commit?: string, { only = false, base }: { only?: boolean; base?: string } = {}): Promise<string> {
	const { owner, repo, number } = place(name);
	const here = `repos/${owner}/${repo}`;
	let path = `${here}/commits/${commit}`;
	let ends = [commit ?? ""];
	if (!only || commit === undefined) {
		let [from, to] = [base, commit];
		if (from === undefined || to === undefined) {
			const heads = await kea.run(HEADS, { account: kea.account, path: `${here}/pulls/${number}` });
			if (heads.code !== 0) throw why(heads);
			const [newestBase, newest] = heads.output.trim().split("\t");
			[from, to] = [from ?? newestBase, to ?? newest];
		}
		path = `${here}/compare/${from}...${to}`;
		ends = [from, to];
	}
	const text = kept.get(keyOf(kea, path))?.text ?? (await read(kea, path));
	if (ends.every(isFixed)) keep(keyOf(kea, path), { account: kea.account, pull: `${owner}/${repo}#${number}`, text, used: Date.now() });
	return text;
}

async function read(kea: Kea, path: string): Promise<string> {
	// More than 1 MB: Kea refuses the output.
	const whole = await kea.run(PATCH, { account: kea.account, path }).catch(() => undefined);
	if (whole?.code === 0 && whole.output.length < MOST) return whole.output;
	if (whole !== undefined && whole.code !== 0 && !/too_large|HTTP 406/.test(whole.output + whole.errors)) throw why(whole);
	return joined(kea, path);
}

/** The compare of GitHub names so many files at most. */
const MOST_FILES = 300;

/** File by file, for a change that GitHub does not give as one patch. Each file stands there, and what has no room or what
 *  GitHub keeps back is named in the place of its lines. */
async function joined(kea: Kea, path: string): Promise<string> {
	const ran = await kea.run(EACH_FILE, { account: kea.account, path });
	if (ran.output === "") throw why(ran);
	const heads: string[] = [];
	let [all, count, isCut] = ["", 0, false];
	for (const line of ran.output.trimEnd().split("\n")) {
		let file;
		try {
			file = JSON.parse(line);
		} catch {
			isCut = true; // By `head`.
			continue;
		}
		count++;
		const { filename, status, previous_filename: before = null, patch: lines = null } = file;
		const [old, now] = [spelled(`a/${before ?? filename}`), spelled(`b/${filename}`)];
		const kind = status === "added" ? "new file mode 100644\n" : status === "removed" ? "deleted file mode 100644\n" : before ? `rename from ${spelled(before)}\nrename to ${spelled(filename)}\n` : "";
		const head = `diff --git ${old} ${now}\n${kind}`;
		const sides = `--- ${status === "added" ? "/dev/null" : old}\n+++ ${status === "removed" ? "/dev/null" : now}\n${lines}\n`;
		const hasRoom = all.length + head.length + sides.length < MOST * 0.9;
		if (lines !== null && hasRoom) all += head + sides;
		else heads.push(`${head}${LEFT_OUT}\n`);
	}
	const isWhole = !isCut && count < MOST_FILES;
	return all + heads.join("") + (isWhole ? "" : "More files are changed than this patch has. See them at GitHub\n");
}
/** No line of a patch, so a program that reads it goes on. */
const LEFT_OUT = "Its lines are left out: a binary file, or too large. See it at GitHub";

/** As Git writes a name that has more than plain letters. */
const spelled = (name: string) => (/[\x00-\x1f"\\\x7f]/.test(name) ? JSON.stringify(name).replace(/\\u00(..)/g, (_, hex) => `\\${parseInt(hex, 16).toString(8).padStart(3, "0")}`) : name);

// ---- Lines ----

export type Side = "old" | "new";
/** `from_side` is there when the first line is on the other side, such as from a removed line to the new one. */
export type Spot = { file: string; side: Side; line: number; from?: number; from_side?: Side };
/** With its sign, and its number on each side that has it. */
type Line = { text: string; old?: number; new?: number };

/** Each file of a patch by its newest name. */
export function linesOf(patch: string): Map<string, Line[]> {
	const files = new Map<string, Line[]>();
	let lines: Line[] = [];
	let [old, now, name] = [0, 0, ""];
	// How many lines the hunk still has. A removed line such as `-- a` looks like a head of a file.
	let [olds, news] = [0, 0];
	for (const text of patch.split("\n")) {
		if (olds > 0 || news > 0) {
			const sign = text[0] ?? " ";
			if (sign === "\\") continue;
			const [isOld, isNew] = [sign !== "+", sign !== "-"];
			lines.push({ text, ...(isOld && { old: old++ }), ...(isNew && { new: now++ }) });
			if (isOld) olds--;
			if (isNew) news--;
			continue;
		}
		const hunk = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
		if (hunk) {
			[old, olds, now, news] = [Number(hunk[1]), Number(hunk[2] ?? 1), Number(hunk[3]), Number(hunk[4] ?? 1)];
		} else if (text.startsWith("--- ")) name = named(text);
		else if (text.startsWith("+++ ")) {
			lines = [];
			files.set(text === "+++ /dev/null" ? name : named(text), lines);
		}
	}
	return files;
}

/** Git puts a name with other signs in quotes, with the bytes of each as `\303`, and a tab after one with a space. */
function named(line: string): string {
	const name = line.slice(4).replace(/\t$/, "");
	if (!name.startsWith('"')) return name.slice(2);
	const bytes: number[] = [];
	const inner = name.slice(1, -1).matchAll(/\\([0-7]{3})|\\(.)|([^\\]+)/g);
	const signs: Record<string, string> = { n: "\n", t: "\t", r: "\r", b: "\b", f: "\f" };
	for (const [, octal, sign, plain] of inner) {
		if (octal) bytes.push(parseInt(octal, 8));
		else bytes.push(...Buffer.from(plain ?? signs[sign] ?? sign));
	}
	return Buffer.from(bytes).toString().slice(2);
}

/** The lines of a spot, with their signs. GitHub takes a comment only on lines that the patch has. */
export function quoted(files: Map<string, Line[]>, { file, side, line, from = line, from_side = side }: Spot): string {
	const lines = files.get(file);
	if (lines === undefined) throw new Told(`The pull request does not change ${file}`);
	const at = (number: number, side: Side) => lines.findIndex((one) => one[side] === number);
	const [first, last] = [at(from, from_side), at(line, side)];
	if (first === -1 || last === -1 || first > last) {
		throw new Told(`The change of ${file} does not show line ${first === -1 ? `${from} on its ${from_side}` : `${line} on its ${side}`} side`);
	}
	return lines.slice(first, last + 1).map(({ text }) => text).join("\n");
}

/** Where the same words are in a newer patch: the nearest place. A sign can be another one now. */
export function moved(files: Map<string, Line[]>, spot: Spot, quote: string): Spot | undefined {
	const lines = files.get(spot.file) ?? [];
	const { file, side, from_side } = spot;
	const words = quote.split("\n").map((text) => text.slice(1));
	const fits = lines.flatMap((_, at) => {
		const some = lines.slice(at, at + words.length);
		const [from, line] = [some[0]?.[from_side ?? side], some.at(-1)?.[side]];
		const isSame = some.length === words.length && some.every(({ text }, n) => text.slice(1) === words[n]);
		return isSame && from !== undefined && line !== undefined ? [{ from, line }] : [];
	});
	const far = ({ line }: { line: number }) => Math.abs(line - spot.line);
	const best = fits.sort((a, b) => far(a) - far(b))[0];
	if (best === undefined) return undefined;
	return { file, side, line: best.line, ...(from_side && { from_side }), ...((from_side || best.from !== best.line) && { from: best.from }) };
}
