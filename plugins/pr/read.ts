// What GitHub says of pull requests, in short and named as this plugin needs it. Nothing here changes anything.

import { graphql, type Kea, type Place, place, Told, why } from "./github.ts";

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
	/** The words that GitHub got: without a place or a person, it would search everywhere. */
	searched: string;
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
	resolved: boolean;
	outdated: boolean;
	/** The review that it came with. */
	review?: string;
	comments: Said[];
};
export type Entry =
	| ({ is: "comment" } & Said)
	| ({ is: "review"; id: string; says: "approved" | "changes" | "commented" | "dismissed" } & Said)
	| { is: "commit"; id: string; by: string; at: string; title: string; checks?: Check["state"] }
	/** `what`: such as `added`, and `names` what was added, or whom. */
	| { is: "event"; by: string; at: string; what: string; names: string[]; labels?: Label[] };
export type Commit = { id: string; title: string; by: string; at: string; checks?: Check["state"] };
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
	comments: number;
	labels: Label[];
	assignees: string[];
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

const ROWS = `query ($words: String!, $count: Int!) {
	viewer { login }
	found: search(type: ISSUE, query: $words, first: $count) { issueCount nodes { ... on PullRequest {
		number title state isDraft createdAt reviewDecision totalCommentsCount
		author { login } repository { nameWithOwner }
		labels(first: 5) { nodes { name color } }
		reviewRequests(first: 20) { nodes { requestedReviewer { ... on User { login } } } }
		${ROLLUP}
	} } }
}`;
const FACETS = `query ($asks: String!, $yours: String!, $open: String!) {
	asks: search(type: ISSUE, query: $asks) { issueCount }
	yours: search(type: ISSUE, query: $yours) { issueCount }
	open: search(type: ISSUE, query: $open, first: 100) { issueCount nodes { ... on PullRequest {
		author { login } repository { nameWithOwner } labels(first: 5) { nodes { name color } }
	} } }
}`;

/** The person and their organisations, as words of a search. They stay the same while the plugin runs. */
let scope: Promise<string> | undefined;
const scopeOf = (kea: Kea) => {
	scope ??= graphql(kea, `query { viewer { login organizations(first: 50) { nodes { login } } } }`, {}).then(({ viewer }) =>
		[`user:${viewer.login}`, ...nodes(viewer.organizations).map(({ login }) => `org:${login}`)].join(" "),
	);
	scope.catch(() => (scope = undefined));
	return scope;
};

/** The most frequent ones first. */
function counts(names: string[]): Count[] {
	const all = new Map<string, number>();
	for (const name of names) all.set(name, (all.get(name) ?? 0) + 1);
	return [...all].map(([name, count]) => ({ name, count })).sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

export async function list(kea: Kea, words: string, count: number): Promise<Rows> {
	const place = HAS_PLACE.test(words) ? "" : ` archived:false ${await scopeOf(kea)}`;
	const searched = `is:pr ${words.trim()}${place}`;
	// GitHub gives 100 at once.
	const { viewer, found } = await graphql(kea, ROWS, { words: searched, count: Math.min(Math.max(count, 1), 100) });
	const pulls = nodes(found).filter(({ number }) => number !== undefined);
	return {
		searched,
		total: found.issueCount,
		pulls: pulls.map((pull) => ({
			pull: `${pull.repository.nameWithOwner}#${pull.number}`,
			title: pull.title,
			state: isState(pull),
			by: nameOf(pull.author),
			opened: pull.createdAt,
			labels: labelsOf(pull.labels),
			checks: counted(pull.statusCheckRollup),
			review: reviewOf(pull.reviewDecision),
			asks_you: nodes(pull.reviewRequests).some(({ requestedReviewer }) => requestedReviewer?.login === viewer.login),
			comments: pull.totalCommentsCount ?? 0,
		})),
	};
}

export async function facets(kea: Kea): Promise<Facets> {
	const every = "is:pr is:open archived:false";
	const { asks, yours, open } = await graphql(kea, FACETS, {
		asks: `${every} review-requested:@me`,
		yours: `${every} author:@me`,
		open: `${every} ${await scopeOf(kea)}`,
	});
	const all = nodes(open).filter(({ repository }) => repository !== undefined);
	const labels = all.flatMap((pull) => labelsOf(pull.labels));
	return {
		asks_you: asks.issueCount,
		yours: yours.issueCount,
		open: open.issueCount,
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
	if (!repository.pullRequest) throw new Told(`There is no pull request ${owner}/${repo}#${number}`);
	return { you: viewer.login as string, repository, pull: repository.pullRequest };
}

const SHOW = `id url title state isDraft body createdAt author { login }
	baseRefName baseRefOid headRefName headRefOid additions deletions changedFiles totalCommentsCount
	isCrossRepository headRepositoryOwner { login }
	reviewDecision mergeable mergeStateStatus viewerCanClose viewerCanReopen
	commits { totalCount } labels(first: 20) { nodes { name color } } assignees(first: 10) { nodes { login } }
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

export async function show(kea: Kea, name: string): Promise<Pull> {
	const at = place(name);
	const { you, repository, pull } = await ask(kea, at, SHOW, RULES);
	return {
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
		comments: pull.totalCommentsCount ?? 0,
		labels: labelsOf(pull.labels),
		assignees: nodes(pull.assignees).map(nameOf),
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
}

/** What a change needs to know: its ID, and the newest commit. */
export async function head(kea: Kea, name: string): Promise<{ id: string; commit: string; methods: Method[] }> {
	const { repository, pull } = await ask(kea, place(name), "id headRefOid", RULES);
	return { id: pull.id, commit: pull.headRefOid, methods: methodsOf(repository) };
}

// ---- The conversation ----

const PEOPLE = `... on User { login } ... on Bot { login } ... on Mannequin { login }`;
const EVENTS: Record<string, { fields: string; says: (event: any) => { what: string; names?: string[]; labels?: Label[] } }> = {
	LabeledEvent: { fields: "label { name color }", says: ({ label }) => ({ what: "added", labels: labelsOf({ nodes: [label] }) }) },
	UnlabeledEvent: { fields: "label { name color }", says: ({ label }) => ({ what: "removed", labels: labelsOf({ nodes: [label] }) }) },
	AssignedEvent: { fields: `assignee { ${PEOPLE} }`, says: ({ assignee }) => ({ what: "assigned", names: [nameOf(assignee)] }) },
	ReviewRequestedEvent: {
		fields: `requestedReviewer { ${PEOPLE} ... on Team { slug } }`,
		says: ({ requestedReviewer }) => ({ what: "asked for a review", names: [nameOf(requestedReviewer)] }),
	},
	HeadRefForcePushedEvent: {
		fields: "afterCommit { abbreviatedOid }",
		says: ({ afterCommit }) => ({ what: "force-pushed", names: afterCommit ? [afterCommit.abbreviatedOid] : [] }),
	},
	RenamedTitleEvent: { fields: "currentTitle", says: ({ currentTitle }) => ({ what: "changed the title to", names: [currentTitle] }) },
	ReadyForReviewEvent: { fields: "", says: () => ({ what: "marked this as ready for review" }) },
	ConvertToDraftEvent: { fields: "", says: () => ({ what: "made this a draft" }) },
	MergedEvent: { fields: "mergeRefName", says: ({ mergeRefName }) => ({ what: "merged this into", names: [mergeRefName] }) },
	ClosedEvent: { fields: "", says: () => ({ what: "closed this" }) },
	ReopenedEvent: { fields: "", says: () => ({ what: "opened this again" }) },
	AutoMergeEnabledEvent: { fields: "", says: () => ({ what: "switched auto-merge on" }) },
	HeadRefDeletedEvent: { fields: "headRefName", says: ({ headRefName }) => ({ what: "deleted the branch", names: [headRefName] }) },
};
const KINDS = ["PullRequestCommit", "PullRequestReview", "IssueComment", ...Object.keys(EVENTS)];
/** `LabeledEvent` is `LABELED_EVENT` as an argument. */
const itemTypes = KINDS.map((kind) => kind.replace(/(?<=[a-z])(?=[A-Z])/g, "_").toUpperCase()).join(", ");

const TIMELINE = `timelineItems(last: 50, before: $before, itemTypes: [${itemTypes}]) {
	pageInfo { hasPreviousPage }
	edges { cursor node { __typename
		... on PullRequestCommit { commit { abbreviatedOid messageHeadline committedDate author { name user { login } } statusCheckRollup { state } } }
		... on PullRequestReview { id state body submittedAt author { login } }
		... on IssueComment { body createdAt author { login } }
		${Object.entries(EVENTS)
			.map(([kind, { fields }]) => `... on ${kind} { createdAt actor { login } ${fields} }`)
			.join("\n\t\t")}
	} }
}`;
const THREADS = `reviewThreads(last: 100) { nodes {
	id isResolved isOutdated path line startLine diffSide
	comments(first: 50) { nodes { body createdAt author { login } pullRequestReview { id } } }
} }`;

const commitOf = ({ commit }: any): Commit => ({
	id: commit.abbreviatedOid,
	title: commit.messageHeadline,
	by: commit.author?.user?.login ?? commit.author?.name ?? "ghost",
	at: commit.committedDate,
	...(commit.statusCheckRollup && { checks: stateOf(commit.statusCheckRollup.state) }),
});

function entryOf(node: any): Entry | undefined {
	const by = nameOf(node.author ?? node.actor);
	switch (node.__typename) {
		case "PullRequestCommit":
			return { is: "commit", ...commitOf(node) };
		case "IssueComment":
			return { is: "comment", by, at: node.createdAt, text: node.body };
		case "PullRequestReview":
			// One that the person began at GitHub and did not submit has no time.
			if (SAYS[node.state] === undefined) return undefined;
			return { is: "review", id: node.id, by, at: node.submittedAt, says: SAYS[node.state], text: node.body };
		default:
			return { is: "event", by, at: node.createdAt, names: [], ...EVENTS[node.__typename].says(node) };
	}
}

/** `mira added checkout` and `mira added tax` are one entry. */
function joined(entries: Timeline["entries"]): Timeline["entries"] {
	const all: Timeline["entries"] = [];
	for (const entry of entries) {
		const last = all.at(-1);
		if (entry.is === "event" && last?.is === "event" && last.by === entry.by && last.what === entry.what) {
			last.names.push(...entry.names);
			last.labels?.push(...(entry.labels ?? []));
		} else all.push(entry);
	}
	return all;
}

const threadOf = (thread: any): Thread => ({
	id: thread.id,
	file: thread.path,
	side: thread.diffSide === "LEFT" ? "old" : "new",
	...(thread.line && { line: thread.line }),
	...(thread.startLine && thread.startLine !== thread.line && { from: thread.startLine }),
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
	// A merge closes it too, in the same moment.
	const isMerged = entries.some((entry: Entry) => entry.is === "event" && entry.what === "merged this into");
	const all = entries.filter((entry: Entry) => !(isMerged && entry.is === "event" && entry.what === "closed this"));
	return { entries: joined(all), threads: nodes(pull.reviewThreads).map(threadOf), has_older: pageInfo.hasPreviousPage };
}

// ---- Commits, checks, and files ----

/** The newest one is the last. */
export async function commits(kea: Kea, name: string): Promise<Commit[]> {
	const fields = "abbreviatedOid messageHeadline committedDate author { name user { login } } statusCheckRollup { state }";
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
