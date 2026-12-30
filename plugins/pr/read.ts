// What GitHub says of pull requests, in short and named as this plugin needs it. Nothing here changes anything.

import { graphql, type Kea, type Place, place, Told, why } from "./github.ts";
import { repositories } from "./kea.ts";

export type Checks = { passed: number; failed: number; running: number };
export type Label = { name: string; color: string };
type State = "open" | "draft" | "merged" | "closed";
/** Of all reviews together. `none`: nobody has to review it. */
type Review = "approved" | "changes" | "required" | "none";

export type Row = {
	pull: string;
	title: string;
	state: State;
	by: string;
	opened: string;
	labels: Label[];
	checks: Checks;
	review: Review;
	/** Somebody asked the person for a review. */
	asks_you: boolean;
	comments: number;
};
export type Rows = {
	/** The words that GitHub got. */
	searched: string[];
	total: number;
	pulls: Row[];
};
type Count = { name: string; count: number };
/** Of the open ones: what the filters offer. */
export type Facets = {
	asks_you: number;
	yours: number;
	open: number;
	repositories: Count[];
	authors: Count[];
	labels: (Count & { color: string })[];
};

export type Check = {
	id: string;
	name: string;
	workflow: string;
	state: "passed" | "failed" | "running" | "skipped";
	/** What a service says of it, in one line. */
	says: string;
	seconds: number;
	/** When it runs now. */
	started?: string;
	url: string;
	/** Has a log that `log` can read, and `rerun` can run it again. */
	has_log: boolean;
};
export type Said = { by: string; at: string; text: string };
export type Thread = {
	id: string;
	file: string;
	side: "old" | "new";
	/** The last line, and the first one when there are several. Not there when the line is gone. */
	line?: number;
	from?: number;
	/** The lines that it is about, as they were when it began. */
	code: string;
	resolved: boolean;
	outdated: boolean;
	/** The review that it came with. */
	review?: string;
	comments: Said[];
};
export type Entry =
	| ({ is: "comment" } & Said)
	| ({ is: "review"; id: string; says: "approved" | "changes" | "commented" | "dismissed" } & Said);
export type Commit = { id: string; title: string; by: string; at: string };
export type File = { path: string; added: number; removed: number; change: "added" | "removed" | "renamed" | "changed"; viewed: "yes" | "no" | "changed" };
export type Reviewer = { who: string; says: "waits" | "approved" | "changes" | "commented" };
export type Method = "merge" | "squash" | "rebase";
export type Pull = {
	pull: string;
	/** For GitHub's own requests. */
	id: string;
	url: string;
	title: string;
	state: State;
	by: string;
	opened: string;
	text: string;
	base: string;
	branch: string;
	/** The newest commit. A review and a merge are for this one. */
	commit: string;
	base_commit: string;
	added: number;
	removed: number;
	files: number;
	commits: number;
	labels: Label[];
	closes: { pull: string; title: string }[];
	reviewers: Reviewer[];
	review: Review;
	checks: Checks;
	/** `blocked`: a rule of the repository is not fulfilled. `unknown`: GitHub still computes it. */
	merge: "ready" | "blocked" | "conflicts" | "behind" | "unknown";
	/** What the repository allows. The first one is what the person took last. Empty: the person may not merge. */
	methods: Method[];
	you: string;
	can_close: boolean;
	can_reopen: boolean;
};

const ROLLUP = `statusCheckRollup { contexts { checkRunCountsByState { state count } statusContextCountsByState { state count } } }`;
const FAILED = ["FAILURE", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE", "ERROR"];
const PASSED = ["SUCCESS", "NEUTRAL", "SKIPPED"];

function stateOf(word: string | null | undefined): Check["state"] {
	if (word === "SKIPPED" || word === "NEUTRAL") return "skipped";
	return PASSED.includes(word ?? "") ? "passed" : FAILED.includes(word ?? "") ? "failed" : "running";
}

function counted(rollup: any): Checks {
	const { checkRunCountsByState: runs, statusContextCountsByState: services } = rollup?.contexts ?? {};
	const checks = { passed: 0, failed: 0, running: 0 };
	for (const { state, count } of [...(runs ?? []), ...(services ?? [])]) {
		const is = stateOf(state);
		checks[is === "skipped" ? "passed" : is] += count;
	}
	return checks;
}

const nameOf = (who: any): string => who?.login ?? who?.slug ?? "ghost";
const nodes = (of: any): any[] => (of?.nodes ?? []).filter(Boolean);
const labelsOf = (of: any): Label[] => nodes(of).map(({ name, color }) => ({ name, color: `#${color}` }));
const isState = ({ state, isDraft }: any): State => (state === "OPEN" && isDraft ? "draft" : state.toLowerCase());
const REVIEWS: Record<string, Review> = { APPROVED: "approved", CHANGES_REQUESTED: "changes", REVIEW_REQUIRED: "required" };
const reviewOf = (word: string | null): Review => REVIEWS[word ?? ""] ?? "none";

// ---- The list ----

/** The words that say where or whose. Without one, GitHub searches all of the world. */
const HAS_PLACE = /(?:^|\s)(?:repo|org|user|author|assignee|involves|mentions|commenter|review-requested|user-review-requested|team-review-requested|reviewed-by|team):/;

const ROW = `number title state isDraft createdAt updatedAt reviewDecision totalCommentsCount
	author { login } repository { nameWithOwner }
	labels(first: 5) { nodes { name color } }
	reviewRequests(first: 20) { nodes { requestedReviewer { ... on User { login } } } }
	${ROLLUP}`;
const FACET = `author { login } repository { nameWithOwner } labels(first: 5) { nodes { name color } }`;

/** `and`: the words can have brackets and OR. */
type Search = { and?: true; words: string; only_counts?: true };

/** Without a place or a person: what waits for the person, what is theirs, and what is in the repositories of the projects
 *  on this computer. None is in two of the searches, so their numbers add up. One search for all of it would leave out
 *  private ones: GitHub looks only where a `repo:` in it says. */
async function searchesOf(kea: Kea, words: string): Promise<Search[]> {
	if (HAS_PLACE.test(words)) return [{ words: `is:pr ${words.trim()}` }];
	// In brackets, because an OR among them would else be for the whole search.
	const wants = words.trim() && `(${words.trim()}) `;
	const every = `is:pr ${wants}archived:false`;
	const own: Search = { and: true, words: `${every} (review-requested:@me OR author:@me)` };
	const places = (await repositories(kea)).map((name) => `repo:${name}`);
	if (places.length === 0) return [own];
	return [own, { and: true, words: `${every} -review-requested:@me -author:@me (${places.join(" OR ")})` }];
}

/** All searches in one request. */
async function find(kea: Kea, searches: Search[], count: number, fields: string) {
	const rows = `nodes { ... on PullRequest { ${fields} } }`;
	const asks = searches.map(({ and, only_counts }, at) => {
		const how = `type: ${and ? "ISSUE_ADVANCED" : "ISSUE"}, query: $s${at}${only_counts ? "" : `, first: ${count}`}`;
		return `s${at}: search(${how}) { issueCount ${only_counts ? "" : rows} }`;
	});
	const query = `query (${searches.map((_, at) => `$s${at}: String!`)}) { viewer { login } ${asks.join("\n")} }`;
	const { viewer, ...found } = await graphql(kea, query, Object.fromEntries(searches.map(({ words }, at) => [`s${at}`, words])));
	const all = searches.map((_, at) => found[`s${at}`]);
	return {
		you: viewer.login as string,
		counts: all.map(({ issueCount }) => issueCount as number),
		// Of an organisation that wants another login, only a hole is there.
		pulls: all.map((one) => nodes(one).filter(({ repository }) => repository !== undefined)),
	};
}

const SORTS: Record<string, (pull: any) => number> = {
	created: ({ createdAt }) => Date.parse(createdAt),
	updated: ({ updatedAt }) => Date.parse(updatedAt),
	comments: ({ totalCommentsCount }) => totalCommentsCount ?? 0,
};
/** Of two searches in one order, as GitHub has it. */
function sorted(pulls: any[], words: string) {
	const [, by = "created", way] = /(?:^|\s)sort:([a-z]+)(?:-(asc|desc))?/.exec(words) ?? [];
	const of = SORTS[by] ?? SORTS.created;
	return pulls.sort((a, b) => (way === "asc" ? of(a) - of(b) : of(b) - of(a)));
}

/** The most frequent ones first. */
function counts(names: string[]): Count[] {
	const all = new Map<string, number>();
	for (const name of names) all.set(name, (all.get(name) ?? 0) + 1);
	return [...all].map(([name, count]) => ({ name, count })).sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

const sum = (all: number[]) => all.reduce((a, b) => a + b, 0);

export async function list(kea: Kea, words: string, count: number): Promise<Rows & { you: string }> {
	const searches = await searchesOf(kea, words);
	// GitHub gives 100 at once.
	const most = Math.min(Math.max(count, 1), 100);
	const { you, counts, pulls } = await find(kea, searches, most, ROW);
	const all = pulls.length === 1 ? pulls[0] : sorted(pulls.flat(), words).slice(0, most);
	return {
		you,
		searched: searches.map(({ words }) => words),
		total: sum(counts),
		pulls: all.map((pull) => ({
			pull: `${pull.repository.nameWithOwner}#${pull.number}`,
			title: pull.title,
			state: isState(pull),
			by: nameOf(pull.author),
			opened: pull.createdAt,
			labels: labelsOf(pull.labels),
			checks: counted(pull.statusCheckRollup),
			review: reviewOf(pull.reviewDecision),
			asks_you: nodes(pull.reviewRequests).some(({ requestedReviewer }) => requestedReviewer?.login === you),
			comments: pull.totalCommentsCount ?? 0,
		})),
	};
}

/** Who is signed in with `gh`. */
export const login = async (kea: Kea): Promise<string> => (await graphql(kea, "query { viewer { login } }", {})).viewer.login;

export async function facets(kea: Kea): Promise<Facets> {
	const every = "is:pr is:open archived:false";
	const own = ["review-requested:@me", "author:@me"].map((who): Search => ({ words: `${every} ${who}`, only_counts: true }));
	const { counts: found, pulls } = await find(kea, [...own, ...(await searchesOf(kea, "is:open"))], 100, FACET);
	const [asks_you, yours, ...open] = found;
	const all = pulls.flat();
	const labels = all.flatMap((pull) => labelsOf(pull.labels));
	return {
		asks_you,
		yours,
		open: sum(open),
		repositories: counts(all.map(({ repository }) => repository.nameWithOwner)),
		authors: counts(all.map(({ author }) => nameOf(author))),
		labels: counts(labels.map(({ name }) => name)).map((label) => ({
			...label,
			color: labels.find(({ name }) => name === label.name)!.color,
		})),
	};
}

// ---- One pull request ----

/** Asks for fields of one pull request. `more`: other variables, such as a cursor. */
async function ask(kea: Kea, { owner, repo, number }: Place, fields: string, beside = "", more: Record<string, string> = {}) {
	const names = Object.keys(more).map((name) => `, $${name}: String`);
	const query = `query ($owner: String!, $repo: String!, $number: Int!${names.join("")}) {
		viewer { login } repository(owner: $owner, name: $repo) { ${beside} pullRequest(number: $number) { ${fields} } }
	}`;
	const { viewer, repository } = await graphql(kea, query, { owner, repo, number, ...more });
	if (!repository.pullRequest) throw new Told(`There is no pull request ${owner}/${repo}#${number}`, "gone");
	return { you: viewer.login as string, repository, pull: repository.pullRequest };
}

const SHOW = `id url title state isDraft body createdAt author { login }
	baseRefName baseRefOid headRefName headRefOid additions deletions changedFiles
	isCrossRepository headRepositoryOwner { login }
	reviewDecision mergeable mergeStateStatus viewerCanClose viewerCanReopen
	commits { totalCount } labels(first: 20) { nodes { name color } }
	closingIssuesReferences(first: 10) { nodes { number title repository { nameWithOwner } } }
	reviewRequests(first: 20) { nodes { requestedReviewer { ... on User { login } ... on Bot { login } ... on Team { slug } } } }
	latestReviews(first: 20) { nodes { state author { login } } }
	latestOpinionatedReviews(first: 20) { nodes { state author { login } } }
	${ROLLUP}`;
const RULES = `mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerDefaultMergeMethod viewerPermission`;

const SAYS: Record<string, "approved" | "changes" | "commented" | "dismissed"> = {
	APPROVED: "approved",
	CHANGES_REQUESTED: "changes",
	COMMENTED: "commented",
	DISMISSED: "dismissed",
};

/** Those who are asked again count as waiting, as at GitHub. An approval stays when a comment comes after it. */
function reviewersOf(pull: any): Reviewer[] {
	const all = new Map<string, Reviewer["says"]>();
	for (const { state, author } of [...nodes(pull.latestReviews), ...nodes(pull.latestOpinionatedReviews)]) {
		const says = SAYS[state];
		if (says === undefined || nameOf(author) === nameOf(pull.author)) continue;
		all.set(nameOf(author), says === "dismissed" ? "commented" : says);
	}
	for (const { requestedReviewer } of nodes(pull.reviewRequests)) all.set(nameOf(requestedReviewer), "waits");
	return [...all].map(([who, says]) => ({ who, says }));
}

function methodsOf(repository: any): Method[] {
	if (!["ADMIN", "MAINTAIN", "WRITE"].includes(repository.viewerPermission)) return [];
	const first = repository.viewerDefaultMergeMethod.toLowerCase();
	const { mergeCommitAllowed: merge, squashMergeAllowed: squash, rebaseMergeAllowed: rebase } = repository;
	const allowed = Object.entries({ merge, squash, rebase }).filter(([, is]) => is);
	return allowed.map(([name]) => name as Method).sort((a, b) => Number(b === first) - Number(a === first));
}

/** UNSTABLE: only a check failed that is not required. HAS_HOOKS: as CLEAN. */
function mergeOf({ mergeable, mergeStateStatus: is }: any): Pull["merge"] {
	if (mergeable === "CONFLICTING" || is === "DIRTY") return "conflicts";
	if (is === "CLEAN" || is === "UNSTABLE" || is === "HAS_HOOKS") return "ready";
	return is === "BLOCKED" ? "blocked" : is === "BEHIND" ? "behind" : "unknown";
}

/** What is another one when something changed that the page shows. A check that ends changes no time at GitHub. */
export type Glance = { you: string; commit: string; base: string; updated: string; checks: string; resolved: string; merge: string };
const GLANCE = `updatedAt state isDraft headRefOid baseRefName reviewDecision mergeable mergeStateStatus ${ROLLUP}
	resolved: reviewThreads(last: 100) { nodes { isResolved } }`;

const glanceOf = (you: string, pull: any): Glance => ({
	you,
	commit: pull.headRefOid,
	base: pull.baseRefName,
	updated: pull.updatedAt,
	checks: JSON.stringify(pull.statusCheckRollup),
	resolved: nodes(pull.resolved).map(({ isResolved }) => Number(isResolved)).join(""),
	merge: [pull.state, pull.isDraft, pull.reviewDecision, pull.mergeable, pull.mergeStateStatus].join(),
});

/** One small question: what `show` would say, only to compare it. */
export async function glance(kea: Kea, name: string): Promise<Glance> {
	const { you, pull } = await ask(kea, place(name), GLANCE);
	return glanceOf(you, pull);
}

export const show = async (kea: Kea, name: string): Promise<Pull> => (await showWithGlance(kea, name)).about;

export async function showWithGlance(kea: Kea, name: string): Promise<{ about: Pull; glance: Glance }> {
	const at = place(name);
	const { you, repository, pull } = await ask(kea, at, `${SHOW} ${GLANCE}`, RULES);
	const about: Pull = {
		pull: `${at.owner}/${at.repo}#${at.number}`,
		id: pull.id,
		url: pull.url,
		title: pull.title,
		state: isState(pull),
		by: nameOf(pull.author),
		opened: pull.createdAt,
		text: pull.body,
		base: pull.baseRefName,
		branch: pull.isCrossRepository ? `${nameOf(pull.headRepositoryOwner)}:${pull.headRefName}` : pull.headRefName,
		commit: pull.headRefOid,
		base_commit: pull.baseRefOid,
		added: pull.additions,
		removed: pull.deletions,
		files: pull.changedFiles,
		commits: pull.commits.totalCount,
		labels: labelsOf(pull.labels),
		closes: nodes(pull.closingIssuesReferences).map((issue) => ({
			pull: `${issue.repository.nameWithOwner}#${issue.number}`,
			title: issue.title,
		})),
		reviewers: reviewersOf(pull),
		review: reviewOf(pull.reviewDecision),
		checks: counted(pull.statusCheckRollup),
		merge: mergeOf(pull),
		methods: methodsOf(repository),
		you,
		can_close: pull.viewerCanClose,
		can_reopen: pull.viewerCanReopen,
	};
	return { about, glance: glanceOf(you, pull) };
}

/** What a change needs to know: its ID, and the newest commit. */
export async function head(kea: Kea, name: string): Promise<{ id: string; commit: string; methods: Method[] }> {
	const { repository, pull } = await ask(kea, place(name), "id headRefOid", RULES);
	return { id: pull.id, commit: pull.headRefOid, methods: methodsOf(repository) };
}

// ---- The conversation ----

const TIMELINE = `timelineItems(last: 50, before: $before, itemTypes: [PULL_REQUEST_REVIEW, ISSUE_COMMENT]) {
	pageInfo { hasPreviousPage }
	edges { cursor node { __typename
		... on PullRequestReview { id state body submittedAt author { login } }
		... on IssueComment { body createdAt author { login } }
	} }
}`;
const THREADS = `reviewThreads(last: 100) { nodes {
	id isResolved isOutdated path line startLine originalLine originalStartLine diffSide
	comments(first: 50) { nodes { body createdAt author { login } pullRequestReview { id } } }
	first: comments(first: 1) { nodes { diffHunk } }
} }`;

const commitOf = ({ commit }: any): Commit => ({
	id: commit.abbreviatedOid,
	title: commit.messageHeadline,
	by: commit.author?.user?.login ?? commit.author?.name ?? "ghost",
	at: commit.committedDate,
});

function entryOf(node: any): Entry | undefined {
	const by = nameOf(node.author);
	if (node.__typename === "IssueComment") return { is: "comment", by, at: node.createdAt, text: node.body };
	// One that the person began at GitHub and did not submit has no time.
	if (SAYS[node.state] === undefined) return undefined;
	return { is: "review", id: node.id, by, at: node.submittedAt, says: SAYS[node.state], text: node.body };
}

/** GitHub gives the change up to the last line of the comment. Of many lines, the last ones say enough. */
function codeOf({ first, originalLine, originalStartLine }: any): string {
	const lines: string[] = (nodes(first)[0]?.diffHunk ?? "").split("\n").slice(1);
	const count = Math.min(6, (originalLine ?? 0) - (originalStartLine ?? originalLine ?? 0) + 1);
	return lines.slice(-Math.max(1, count)).map((line) => line.slice(1)).join("\n");
}

const threadOf = (thread: any): Thread => ({
	id: thread.id,
	file: thread.path,
	side: thread.diffSide === "LEFT" ? "old" : "new",
	...(thread.line && { line: thread.line }),
	...(thread.startLine && thread.startLine !== thread.line && { from: thread.startLine }),
	code: codeOf(thread),
	resolved: thread.isResolved,
	outdated: thread.isOutdated,
	...(thread.comments.nodes[0]?.pullRequestReview && { review: thread.comments.nodes[0].pullRequestReview.id }),
	comments: nodes(thread.comments).map(({ body, createdAt, author }) => ({ by: nameOf(author), at: createdAt, text: body })),
});

/** `cursor`: what is `before` this entry comes with it. */
export type Timeline = { entries: (Entry & { cursor: string })[]; threads: Thread[]; has_older: boolean };

/** The newest 50, or the 50 before a cursor. The threads are all of them. */
export async function timeline(kea: Kea, name: string, before?: string): Promise<Timeline> {
	const { pull } = await ask(kea, place(name), `${TIMELINE} ${THREADS}`, "", { before: before as string });
	const { pageInfo, edges } = pull.timelineItems;
	const entries = edges.flatMap(({ cursor, node }: any) => {
		const entry = node && entryOf(node);
		return entry ? [{ ...entry, cursor }] : [];
	});
	return { entries, threads: nodes(pull.reviewThreads).map(threadOf), has_older: pageInfo.hasPreviousPage };
}

// ---- Commits, checks, and files ----

/** The newest one is the last. */
export async function commits(kea: Kea, name: string): Promise<Commit[]> {
	const fields = "abbreviatedOid messageHeadline committedDate author { name user { login } }";
	const { pull } = await ask(kea, place(name), `commits(last: 100) { nodes { commit { ${fields} } } }`);
	return nodes(pull.commits).map(commitOf);
}

const CHECKS = `commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes { __typename
	... on CheckRun { databaseId name status conclusion title startedAt completedAt detailsUrl annotations(first: 1) { nodes { message } } checkSuite { app { slug } workflowRun { workflow { name } } } }
	... on StatusContext { id context state description targetUrl createdAt }
} } } } } }`;

export async function checks(kea: Kea, name: string): Promise<Check[]> {
	const { pull } = await ask(kea, place(name), CHECKS);
	const all = nodes(nodes(pull.commits)[0]?.commit.statusCheckRollup?.contexts);
	// One that ran again, or for a second event, counts once: the newest.
	const newest = new Map<string, any>();
	for (const check of all) {
		const name = `${check.checkSuite?.workflowRun?.workflow.name}/${check.name ?? check.context}`;
		if (!(newest.get(name)?.databaseId > check.databaseId)) newest.set(name, check);
	}
	return [...newest.values()].map((check) => {
		if (check.__typename === "StatusContext") {
			const state = stateOf(check.state);
			return { id: check.id, name: check.context, workflow: "", state, says: check.description ?? "", seconds: 0, url: check.targetUrl ?? "", has_log: false };
		}
		const { databaseId, status, conclusion, title, startedAt, completedAt, detailsUrl, annotations, checkSuite } = check;
		const seconds = startedAt && completedAt ? Math.max(0, Math.round((Date.parse(completedAt) - Date.parse(startedAt)) / 1000)) : 0;
		const state = status === "COMPLETED" ? stateOf(conclusion) : "running";
		return {
			id: String(databaseId),
			name: check.name,
			workflow: checkSuite?.workflowRun?.workflow.name ?? "",
			state,
			says: title ?? (state === "failed" ? nodes(annotations)[0]?.message : undefined) ?? "",
			seconds,
			...(state === "running" && startedAt && { started: startedAt }),
			url: detailsUrl ?? "",
			has_log: checkSuite?.app?.slug === "github-actions" && status === "COMPLETED",
		};
	});
}

const FAILED_LOG = `sh -c 'gh run view --repo "$0" --job "$1" --log-failed | cut -f 3- | tail -c 200000' {repo} {check}`;
const WHOLE_LOG = `sh -c 'gh run view --repo "$0" --job "$1" --log | cut -f 3- | tail -c 200000' {repo} {check}`;

/** The steps that failed, or all of them when none did. Without the time before each line and without colours. */
export async function log(kea: Kea, name: string, check: string): Promise<string> {
	const { owner, repo } = place(name);
	for (const line of [FAILED_LOG, WHOLE_LOG]) {
		const ran = await kea.run(line, { repo: `${owner}/${repo}`, check });
		if (ran.output.trim() !== "") return plain(ran.output);
		// One that never began, such as without money for it: `checks` says why.
		if (/log not found/.test(ran.errors)) return "";
		if (ran.errors.trim() !== "") throw why(ran);
	}
	return "";
}

const plain = (text: string) =>
	text
		.replace(/\x1b\[[0-9;]*[A-Za-z]/g, "")
		.replace(/^\ufeff?\d{4}-\d\d-\d\dT[\d:.]+Z ?/gm, "")
		.trimEnd();

const CHANGES: Record<string, File["change"]> = { ADDED: "added", DELETED: "removed", RENAMED: "renamed" };
const VIEWED: Record<string, File["viewed"]> = { VIEWED: "yes", DISMISSED: "changed" };

export async function files(kea: Kea, name: string): Promise<File[]> {
	const all: File[] = [];
	let after: string | undefined;
	do {
		const fields = "pageInfo { endCursor hasNextPage } nodes { path additions deletions changeType viewerViewedState }";
		const { pull } = await ask(kea, place(name), `files(first: 100, after: $after) { ${fields} }`, "", { after: after as string });
		for (const { path, additions, deletions, changeType, viewerViewedState } of nodes(pull.files)) {
			const [change, viewed] = [CHANGES[changeType] ?? "changed", VIEWED[viewerViewedState] ?? "no"];
			all.push({ path, added: additions, removed: deletions, change, viewed });
		}
		after = pull.files.pageInfo.hasNextPage ? pull.files.pageInfo.endCursor : undefined;
	} while (after !== undefined);
	return all;
}
