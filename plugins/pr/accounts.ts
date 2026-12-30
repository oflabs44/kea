// The logins that `gh` has on this computer. The person switches between them on the page, and a command takes one with
// `account`. Nothing here changes which one is active in the terminals of the person.

import type { Drafts, Kept } from "./act.ts";
import { type Host, type Kea, signedOut, Told } from "./github.ts";
import { elsewhere } from "./kea.ts";

/** The active one first. */
export let names: string[] = [];

/** An agent that uses `gh` itself has the active one. */
export const isActive = ({ account }: Kea) => account === names[0];

/** Before, they had no login. Then they are for the active one: `gh` knew no other way. */
function withLogin(old: Partial<Kept> & { drafts?: Record<string, Drafts> } | null, active: string | undefined) {
	const { drafts, accounts = {} } = old ?? {};
	if (drafts === undefined || Object.keys(drafts).length === 0) return { accounts };
	return active === undefined ? { accounts, drafts } : { accounts: { ...accounts, [active]: { ...drafts, ...accounts[active] } } };
}

/** `gh` asks GitHub about each of them, so this is only for when something is another one.
 *  `false`: it did not say it, such as when it ran too long. Then the names from before stay. */
export async function look(kea: Host): Promise<boolean> {
	const ran = await kea.run(`gh auth status --hostname github.com --json hosts --jq '[(.hosts["github.com"] // [])[] | {login, active}]'`);
	let all: { login: string; active: boolean }[];
	try {
		all = JSON.parse(ran.output);
	} catch {
		return false;
	}
	const had = names.length > 0;
	// One that is in `GH_TOKEN` too is there twice.
	names = [...new Set(all.sort((a, b) => Number(b.active) - Number(a.active)).map(({ login }) => login))];
	await kea.accounts(names);
	// It said that nobody is signed in.
	if (!had && names.length > 0) await kea.memory.set(null);
	await kea.state.change((old) => withLogin(old, names[0]));
	return true;
}

/** All, the active one first. That one is in the settings of `gh`, which asks nobody, so it can be often. A new login is the
 *  active one at first. */
export async function now(kea: Host): Promise<string[]> {
	const { output, code } = await kea.run("gh config get user --host github.com");
	const active = code === 0 ? output.trim() : undefined;
	// Never one that was active before.
	if (active !== names[0] && !(await look(kea))) throw new Told("'gh' does not say which login is active. Try again, or name one with --account");
	return names;
}

/** For the page, which says itself that nobody is signed in: then the account is empty, and the memory is that of none. */
export async function pageOf(kea: Host, account?: string): Promise<Kea> {
	const own = account ?? (await now(kea))[0] ?? "";
	return { run: kea.run, state: kea.state, memory: own === "" ? kea.memory : kea.memory.of(own), account: own };
}

export async function as(kea: Host, account?: string): Promise<Kea> {
	const own = await pageOf(kea, account);
	if (own.account === "") throw signedOut();
	return own;
}

/** `on` is there for one of another computer: its name for `--on`. */
type Account = { account: string; active: boolean; on?: string };

export async function accounts(kea: Host, here: boolean): Promise<Account[]> {
	await look(kea);
	const own = names.map((account, at) => ({ account, active: at === 0 }));
	if (here) return own;
	const others = await elsewhere(kea).catch(() => []);
	return [...own, ...others.flatMap(({ on, said }) => (JSON.parse(said) as Account[]).map((one) => ({ ...one, on })))];
}
