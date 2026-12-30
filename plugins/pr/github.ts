// The way to GitHub: the program `gh`, with the login of the person. This plugin never sees a token.

export type Ran = { output: string; errors: string; code: number };
/** What Kea gives to each function: `kea guide plugin`. */
export type Kea = {
	run: (line: string, values?: Record<string, string | number>) => Promise<Ran>;
	state: { get: () => Promise<any>; change: (how: (old: any) => unknown) => Promise<any> };
	/** Never on the disk. */
	memory: { get: () => Promise<any>; set: (value: unknown) => Promise<void> };
};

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
	if (code === 4 || /HTTP 401|gh auth login/.test(said)) return new Told("Not signed in to GitHub. Run: gh auth login", "signed_out");
	if (/rate limit|HTTP 429/i.test(said + output)) return new Told("GitHub's limit is reached. Try again in some minutes");
	const isAway = /dial tcp|lookup |proxyconnect|error connecting|connection re|timeout|network is unreachable|EOF$/;
	if (isAway.test(said)) return new Told("No connection to GitHub");
	return new Told(said.replace(/^gh: /, "").split("\n")[0] || "gh failed, and did not say why");
}

/** Reads and changes. The request is one argument, so no word in it can become an option or a file. */
export async function graphql({ run }: Kea, query: string, variables: object): Promise<any> {
	const request = JSON.stringify({ query, variables });
	const ran = await run(`sh -c 'printf %s "$0" | gh api graphql --input -' {request}`, { request });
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
