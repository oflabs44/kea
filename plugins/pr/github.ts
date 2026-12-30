// The way to GitHub: the program `gh`, with a login that it has. Each line that asks GitHub gets the token of one login from
// `gh` and gives it to one `gh`, as a variable of that process alone. So this plugin never sees it, it stands in no argument,
// and the active login of the person stays the active one. Without a token the line ends: it never takes another login.

export type Ran = { output: string; errors: string; code: number };
/** Never on the disk. */
type Memory = { get: () => Promise<any>; set: (value: unknown) => Promise<void> };
/** What Kea gives to each function: `kea guide plugin`. */
export type Host = {
	run: (line: string, values?: Record<string, string | number>) => Promise<Ran>;
	state: { get: () => Promise<any>; change: (how: (old: any) => unknown) => Promise<any> };
	memory: Memory & { of: (account: string) => Memory };
	accounts: (names: string[]) => Promise<void>;
};
/** The same for one login. All that this plugin reads, keeps, and changes is of `account`, and `memory` has only its page. */
export type Kea = Pick<Host, "run" | "state"> & { memory: Memory; account: string };

/** `signed_out`: `gh` has no login. `gone`: it is not there, or not for this login. */
type Kind = "signed_out" | "gone" | "other";

/** What the person can read in one line. Without a stack, Kea shows it with no place in the code. */
export class Told extends Error {
	kind: Kind;
	constructor(why: string, kind: Kind = "other") {
		super(why);
		this.stack = why;
		this.kind = kind;
	}
}

export const signedOut = () => new Told("Not signed in to GitHub. Run: gh auth login", "signed_out");

/** A pull request: `corner/shop#412`. */
export type Place = { owner: string; repo: string; number: number };

export function place(pull: string): Place {
	const address = /^(?:https:\/\/github\.com\/)?([\w.-]+)\/([\w.-]+)(?:#|\/pull\/)(\d+)(?:[/?#].*)?$/;
	const [, owner, repo, number] = address.exec(pull.trim()) ?? [];
	if (!number) throw new Told(`Not a pull request: ${pull}. Write it as owner/name#12, or as its address`);
	return { owner, repo, number: Number(number) };
}

/** Why `gh` could not do it, as one line that says what helps. */
export function why({ output, errors, code }: Ran): Told {
	const said = errors.trim();
	if (code === 4 || /HTTP 401|gh auth login|no oauth token found/.test(said)) return signedOut();
	if (/rate limit|HTTP 429/i.test(said + output)) return new Told("GitHub's limit is reached. Try again in some minutes");
	const isAway = /dial tcp|lookup |proxyconnect|error connecting|connection re|timeout|network is unreachable|EOF$/;
	if (isAway.test(said)) return new Told("No connection to GitHub");
	return new Told(said.replace(/^gh: /, "").split("\n")[0] || "gh failed, and did not say why");
}

/** Reads and changes. The request is one argument, so no word in it can become an option or a file. */
export async function graphql({ run, account }: Kea, query: string, variables: object): Promise<any> {
	if (account === "") throw signedOut();
	const request = JSON.stringify({ query, variables });
	const ran = await run(`sh -c 't=$(gh auth token --hostname github.com --user "$0") || exit; [ -n "$t" ] || exit 4; printf %s "$1" | GH_TOKEN=$t gh api graphql --input -' {account} {request}`, { account, request });
	let answer;
	try {
		answer = JSON.parse(ran.output);
	} catch {}
	const data = answer?.data;
	// An organisation that wants another login leaves holes in a list, and all else is there.
	if (data && Object.values(data).every((value) => value !== null)) return data;
	const error = answer?.errors?.[0];
	const isGone = error?.type === "NOT_FOUND" || error?.type === "FORBIDDEN";
	if (error && error.type !== "RATE_LIMITED") throw new Told(error.message, isGone ? "gone" : "other");
	throw why(ran);
}
