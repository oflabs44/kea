// The page: a list, and one pull request with four tabs, in the order and the words of GitHub. The state of the plugin
// has what stands here (`page.ts`), and each press runs a command that an agent can run too.

import { Button, call, Card, close, Diff, Field, field, Head, Item, Key, Markdown, Menu, Section, setField, Space, Text, TextArea, Under } from "@kea/view";

type When = { day: string; time: string };
type Label = { name: string; color: string };
type Count = { name: string; count: number; color?: string };
type Checks = { passed: number; failed: number; running: number };
type Row = {
	pull: string; title: string; state: string; by: string; opened: string; labels: Label[]; checks: Checks;
	review: string; asks_you: boolean; comments: number;
};
type Load = { is: "loading" | "ready" | "failed"; why?: string };
type Said = When & { by: string; text: string; cut?: true };
type Thread = {
	id: string; file: string; side: "old" | "new"; line?: number; from?: number; resolved: boolean; outdated: boolean;
	review?: string; comments: Said[];
};
type Entry = When & {
	is: "comment" | "review" | "commit" | "event"; by: string; id?: string; text?: string; cut?: true; says?: string;
	title?: string; checks?: string; what?: string; names?: string[]; labels?: Label[];
};
type Check = { id: string; name: string; workflow: string; state: string; says: string; seconds: number; url: string; has_log: boolean };
type File = { path: string; added: number; removed: number; change: string; viewed: string };
type Agent = { pane: number; name: string; project: string; state: string; has_branch: boolean };
type Draft = { id: number; file: string; side: "old" | "new"; line?: number; from?: number; text: string };
type About = When & {
	pull: string; url: string; title: string; state: string; by: string; text: string; cut?: true; base: string; branch: string;
	added: number; removed: number; files: number; commits: number; comments: number; labels: Label[]; assignees: string[];
	closes: { pull: string; title: string }[]; reviewers: { who: string; says: string }[]; review: string; merge: string;
	methods: string[]; you: string; can_close: boolean; can_reopen: boolean;
};
type Open = {
	pull: string; load: Load; seen?: string; newer?: { commits?: number }; about?: About; before?: string; entries: Entry[];
	has_older: boolean; threads: Thread[]; commits: (When & { id: string; title: string; by: string; checks?: string })[];
	checks: Check[]; files: File[]; agents: Agent[]; log?: { check: string; load: Load; text: string };
};
type Facets = { asks_you: number; yours: number; open: number; repositories: Count[]; authors: Count[]; labels: Count[] };
type State = {
	page: "list" | "pull";
	list: { words: string; count: number; load: Load; found?: { total: number; pulls: Row[] }; facets?: Facets };
	open?: Open;
	drafts: Record<string, { commit: string; all: Draft[] }>;
};

// ---- What the view remembers by itself ----

type Tab = "conversation" | "commits" | "checks" | "files";
type Side = "old" | "new";
/** `fromSide` is there when the first line is on the other side. */
type Lines = { file: string; side: Side; from: number; to: number; fromSide?: Side };

let tab: Tab = "conversation";
let method = "";
/** The pull request and the commit that somebody pressed to merge. The next press does it. */
let merging = "";
let goes: { file: string; side?: string; line?: number; n: number } | undefined;
let inView = "";
let isSplit = false;
let hasTree = true;
/** Only what this commit changed. */
let only = "";
/** Resolved conversations that the person opened. */
let unfolded: string[] = [];

export const save = () => ({ tab, isSplit, hasTree });
export const restore = (old: { tab: Tab; isSplit: boolean; hasTree: boolean }) => {
	({ tab, isSplit, hasTree } = old);
};

// What belongs to one pull request is in a field with its name, also what nobody types there. Kea gives the text of a
// field back when the command that a press called did not work.
type Writes = Lines & { commit: string };
const writesOf = (pull: string): Writes | undefined => {
	const lines = field(`lines ${pull}`);
	return lines === "" ? undefined : JSON.parse(lines);
};
/** No comment on lines any more. */
const stop = (pull: string) => {
	setField(`lines ${pull}`, "");
	setField(`say ${pull}`, "");
};

// ---- Signs ----

const dot = (x: number, y: number) => `M${x + 1.75} ${y}a1.75 1.75 0 1 1-3.5 0a1.75 1.75 0 1 1 3.5 0`;
const signs = {
	pull: `${dot(4, 3.5)}${dot(4, 12.5)}${dot(12, 12.5)}M4 5.25v5.5M12 10.75V6a2 2 0 0 0-2-2H7.5M9.5 1.75 7.25 4 9.5 6.25`,
	draft: `${dot(4, 3.5)}${dot(4, 12.5)}${dot(12, 12.5)}M4 5.25v5.5M12 9V7.5M12 5V3.5`,
	merged: `${dot(4, 3.5)}${dot(4, 12.5)}${dot(12, 8)}M4 5.25v5.5M4 5.25c0 2 2 2.75 6.25 2.75`,
	commit: "M5.25 8a2.75 2.75 0 1 0 5.5 0a2.75 2.75 0 1 0-5.5 0M1 8h4.25M10.75 8H15",
	list: "M2 3.5h12v9H2zM5 8l2 2 4-4",
	file: "M3.5 1.75h6l3 3v9.5h-9zM8 5.5v4M6 7.5h4M6 11.5h4",
	eye: "M1.5 8S4 3.75 8 3.75 14.5 8 14.5 8 12 12.25 8 12.25 1.5 8 1.5 8M6.25 8a1.75 1.75 0 1 0 3.5 0a1.75 1.75 0 1 0-3.5 0",
	tag: "M2 2.5h5.5l6 6-5 5-6.5-6zM5 5.5h.01",
	tree: "M1.75 2.75h12.5v10.5H1.75zM6.5 2.75v10.5M3.5 5.75H5M3.5 8.25H5",
	sort: "M2 4h7M2 8h5M2 12h3M12 3v10M9.5 10.5 12 13l2.5-2.5",
	search: "M11.5 7a4.5 4.5 0 1 1-9 0 4.5 4.5 0 0 1 9 0M10.3 10.3 14 14",
	back: "M10 3.5 5.5 8l4.5 4.5",
	down: "m12 6-4 4-4-4",
	cross: "m4 4 8 8M12 4l-8 8",
	check: "m3 8 3.5 3.5L13 5",
	talk: "M2 2.75h12v8.5H8l-3 2.5v-2.5H2z",
	agent: "m8 2 6 6-6 6-6-6zM6 8h4",
	folder: "M1.75 3.25h4.5l1.5 2h6.5v7.5H1.75z",
	again: "M13 8a5 5 0 1 1-1.6-3.7M13 2v3h-3",
};
type SignName = keyof typeof signs;
const Sign = ({ is, size = 16, color = "quiet" }: { is: SignName; size?: number; color?: string }) => (
	<shape label={is} w={size} h={size} viewBox="0 0 16 16" d={signs[is]} stroke={color} strokeWidth={is === "check" ? 1.75 : 1.5} shrink={false} />
);
const Runs = ({ size = 14 }: { size?: number }) => (
	<shape label="running" w={size} h={size} viewBox="0 0 16 16" d="M8 2a6 6 0 1 1-6 6" stroke="active" strokeWidth={1.5} loop="spin:2" shrink={false} />
);
/** What passed is quiet, because it is the normal case. */
const Done = ({ is, size = 14 }: { is: string; size?: number }) => {
	if (is === "running") return <Runs size={size} />;
	return is === "failed" ? <Sign is="cross" size={size} color="failed" /> : <Sign is="check" size={size} />;
};

// ---- Small parts ----

const Quiet = ({ children }) => <text color="quiet" lineHeight={20} wrap>{children}</text>;
const Strong = ({ children }) => <text weight="semibold" lineHeight={20}>{children}</text>;
const Line = () => <box h={1} w="full" fill="line" shrink={false} />;
const Tagged = ({ name, color }: Label) => (
	<row align="center" gap={6} h={22} px={9} border="line" radius="group" shrink={false}>
		<box w={8} h={8} radius="group" fill={color} />
		<text size={14} lineHeight={18} noWrap>{name}</text>
	</row>
);
const Letter = ({ who, small = false }: { who: string; small?: boolean }) => (
	<box w={small ? 24 : 36} h={small ? 24 : 36} center fill="floats" radius={small ? "part" : "control"} shrink={false}>
		<text size={small ? 14 : 16} weight="semibold">{(who[0] ?? "?").toUpperCase()}</text>
	</box>
);
/** One line above the content. What was there stays. */
const Trouble = ({ load }: { load: Load }) =>
	load.is === "failed" ? (
		<row align="center" gap={12} px="edge" py={8} fill="failed/10" shrink={false}>
			<text grow={1} lineHeight={20} wrap>{load.why}</text>
			<Button onPress={() => call("fresh")}>Try again</Button>
		</row>
	) : null;
const nameOf = (pull: string) => pull.split("/").at(-1)!.replace("#", " #");
const plural = (count: number, one: string) => `${count} ${one}${count === 1 ? "" : "s"}`;

// ---- The list ----

const QUICK: { says: string; words: string; count: "asks_you" | "yours" | "open" }[] = [
	{ says: "Needs your review", words: "is:open review-requested:@me", count: "asks_you" },
	{ says: "Yours", words: "is:open author:@me", count: "yours" },
	{ says: "All open", words: "is:open", count: "open" },
];
const quoted = (word: string) => (/\s/.test(word) ? `"${word}"` : word);
const listed = (all: string): string[] => all.match(/(?:[^\s"]|"[^"]*")+/g) ?? [];
/** Puts a word in, or takes it away. `alone`: in the place of others that begin so. */
const flipped = (all: string, begins: string, value: string, alone: boolean) => {
	const word = `${begins}:${quoted(value)}`;
	const now = listed(all);
	const rest = now.filter((one) => one !== word && !(alone && one.startsWith(`${begins}:`)));
	return [...rest, ...(now.includes(word) || value === "" ? [] : [word])].join(" ");
};
const find = (next: string) => {
	setField("words", next);
	call("search", { words: next });
};

type Filter = { name: string; begins: string; alone: boolean; of: { says: string; value: string; quiet?: string; color?: string }[] };
const filters = (facets?: Facets): Filter[] => {
	const counted = (all: Count[] = []) => all.map(({ name, count, color }) => ({ says: name, value: name, quiet: String(count), color }));
	const plain = (all: Record<string, string>) => Object.entries(all).map(([says, value]) => ({ says, value }));
	return [
		{ name: "Repository", begins: "repo", alone: false, of: counted(facets?.repositories) },
		{ name: "Author", begins: "author", alone: true, of: counted(facets?.authors) },
		{ name: "Label", begins: "label", alone: false, of: counted(facets?.labels) },
		{ name: "Checks", begins: "status", alone: true, of: plain({ Passed: "success", Failed: "failure", Running: "pending" }) },
		{ name: "Review", begins: "review", alone: true, of: plain({ Required: "required", Approved: "approved", "Changes requested": "changes_requested", None: "none" }) },
		{ name: "Sort", begins: "sort", alone: true, of: plain({ Newest: "", Oldest: "created-asc", "Recently updated": "updated-desc", "Most comments": "comments-desc" }) },
	];
};
const chosen = ({ begins, of }: Filter, all: string) => of.filter(({ value }) => value !== "" && listed(all).includes(`${begins}:${quoted(value)}`));
const says = (filter: Filter, all: string) => {
	const is = chosen(filter, all);
	if (filter.name === "Sort") return is[0]?.says ?? "Newest";
	return is.length === 0 ? filter.name : is.length === 1 ? is[0].says.split("/").at(-1)! : `${is.length} × ${filter.name}`;
};

const REVIEW: Record<string, string> = { approved: "Approved", changes: "Changes requested", required: "Review required" };
const stateSign = (state: string, size = 16) => {
	const color = { open: "done", draft: "quiet", merged: "active", closed: "failed" }[state] ?? "quiet";
	return <Sign is={state === "draft" ? "draft" : state === "merged" ? "merged" : "pull"} size={size} color={color} />;
};

const Listed = (row: Row) => {
	const { passed, failed, running } = row.checks;
	const total = passed + failed + running;
	const review = row.asks_you ? "Your review" : row.state === "open" ? REVIEW[row.review] : { draft: "Draft", merged: "Merged", closed: "Closed" }[row.state];
	return (
		<row key={row.pull} gap={8} px="edge" py={10} align="start" hover="hover" onPress={() => {
			tab = "conversation";
			call("open", { pull: row.pull });
		}}>
			<box pt={2} shrink={false}>{stateSign(row.state)}</box>
			<col grow={1} minW={0} gap={2}>
				<row gap={8} align="start">
					<col shrink minW={0}><text size={16} lineHeight={22} weight="medium" wrap>{row.title}</text></col>
					{row.labels.map((label) => <Tagged key={label.name} {...label} />)}
				</row>
				<row gap={6} align="center" wrap>
					<Quiet>{`${nameOf(row.pull)}  ·  opened ${row.opened} by ${row.by}`}</Quiet>
					{review && <Quiet>·</Quiet>}
					{review && <text color={row.asks_you ? "ink" : "quiet"} weight={row.asks_you ? "medium" : "regular"} lineHeight={20}>{review}</text>}
					{total > 0 && <Quiet>·</Quiet>}
					{total > 0 && <Done is={failed ? "failed" : running ? "running" : "passed"} />}
					{total > 0 && <Quiet>{passed}/{total}</Quiet>}
				</row>
			</col>
			{row.comments > 0 && <row gap={6} align="center" h={42} shrink={false}><Sign is="talk" /><Quiet>{row.comments}</Quiet></row>}
		</row>
	);
};

const Choices = ({ filter, words }: { filter: Filter; words: string }) => {
	const now = chosen(filter, words);
	const { name, begins, alone, of } = filter;
	const item = ({ says, value, quiet }: Filter["of"][number], short = says) => (
		<Item key={says} ticked={value === "" ? now.length === 0 : now.some((one) => one.value === value)} onPress={() => find(flipped(words, begins, value, alone))}>
			<Text>{short}</Text>
			{quiet && <Space />}
			{quiet && <Text color="quiet">{quiet}</Text>}
		</Item>
	);
	const ownerOf = (repo: string) => repo.split("/")[0];
	const owners = begins === "repo" ? [...new Set(of.map(({ says }) => ownerOf(says)))] : [];
	return (
		<Menu name={name} many={!alone} {...(of.length > 6 && { filter: `Find a ${name.toLowerCase()}` })}>
			{owners.map((owner) => <Section key={owner} title={owner}>{of.filter(({ says }) => ownerOf(says) === owner).map((one) => item(one, one.says.slice(owner.length + 1)))}</Section>)}
			{owners.length === 0 && of.map((one) => item(one))}
			{of.length === 0 && <Item><Text color="quiet">None in the open ones</Text></Item>}
		</Menu>
	);
};

const List = ({ list }: { list: State["list"] }) => {
	const { found, facets, load } = list;
	const all = filters(facets);
	return (
		<col w="full">
			<col px="edge" pt={8} pb={12} gap={10} shrink={false}>
				<row align="center" gap={8} h={36} px={10} fill="floats" radius="control">
					<Sign is="search" />
					<box grow={1}><Field plain name="words" shortcut="/" placeholder={list.words || "Search, such as is:open label:bug"} onEnter={() => find(field("words"))} /></box>
					{load.is === "loading" && <Runs />}
					{list.words !== "is:open" && <box pad={4} radius="part" hover="hover" onPress={() => find("is:open")}><Sign is="cross" size={14} /></box>}
				</row>
				<row align="center" gap={8} wrap>
					<row fill="floats" radius="control" pad={2}>
						{QUICK.map((quick) => {
							const is = list.words.trim() === quick.words;
							return (
								<row key={quick.says} align="center" gap={6} h={26} px={10} radius="part" fill={is ? "chosen" : undefined} hover="hover" onPress={() => find(quick.words)}>
									<text weight="medium" color={is ? "ink" : "quiet"} noWrap>{quick.says}</text>
									{facets && <text color="quiet" noWrap>{facets[quick.count]}</text>}
								</row>
							);
						})}
					</row>
					<spacer />
					{all.map((filter) => (
						<row key={filter.name} align="center" gap={4} h={28} px={6} radius="part" hover="hover" opens={filter.name}>
							{filter.name === "Sort" && <Sign is="sort" />}
							<text color={chosen(filter, list.words).length > 0 ? "ink" : "quiet"} noWrap>{says(filter, list.words)}</text>
							<Sign is="down" size={14} />
						</row>
					))}
				</row>
			</col>
			<Line />
			<Trouble load={load} />
			<col>
				{found?.pulls.map((row) => <col key={row.pull}><Listed {...row} /><Line /></col>)}
				{found && found.pulls.length < found.total && found.pulls.length < 100 && (
					<row align="center" gap={12} px="edge" py={12}>
						<Button onPress={() => call("search", { words: list.words, count: Math.min(100, list.count + 25) })}>Show more</Button>
						<Quiet>{found.pulls.length} of {found.total}</Quiet>
					</row>
				)}
				{found?.pulls.length === 0 && load.is === "ready" && (
					<col px="edge" py={16} gap={12} align="start">
						<Strong>No pull request matches</Strong>
						<Button onPress={() => find("is:open")}>Clear the search</Button>
					</col>
				)}
				{!found && load.is === "loading" && <box px="edge" py={16}><Quiet>Asks GitHub</Quiet></box>}
			</col>
			{all.map((filter) => <Choices key={filter.name} filter={filter} words={list.words} />)}
		</col>
	);
};

// ---- One pull request: its head ----

const PILL: Record<string, { says: string; color: string }> = {
	open: { says: "Open", color: "done" },
	draft: { says: "Draft", color: "quiet" },
	merged: { says: "Merged", color: "active" },
	closed: { says: "Closed", color: "failed" },
};
const Pill = ({ state }: { state: string }) => (
	<row align="center" gap={6} h={26} px={10} radius="group" fill={`${PILL[state].color}/20`} shrink={false}>
		{stateSign(state, 14)}
		<text weight="semibold" color={PILL[state].color}>{PILL[state].says}</text>
	</row>
);
const Branch = ({ children }) => (
	<box px={6} h={22} center fill="floats" radius="part" shrink={false}><text mono size={14} color="info" noWrap>{children}</text></box>
);
const isOpen = ({ state }: About) => state === "open" || state === "draft";
const leave = () => call("back");
const REVIEWS: { is: string; says: string }[] = [
	{ is: "comment", says: "Comment" },
	{ is: "approve", says: "Approve" },
	{ is: "changes", says: "Request changes" },
];

/** Its corners below lie under the content, as those of a tab of paper. */
const TabOf = ({ is, says, sign, count, name }: { is: boolean; says: string; sign: SignName; count: number; name: Tab }) => (
	<box key={name} h={40} mb={-1} clip shrink={false} onPress={() => { tab = name; }}>
		<row align="center" gap={7} h={48} pb={9} px={12} radius="control" {...(is ? { border: "line", fill: "surface" } : { hover: "hover" })}>
			<Sign is={sign} color={is ? "ink" : "quiet"} />
			<text size={15} weight={is ? "semibold" : "regular"} color={is ? "ink" : "quiet"} noWrap>{says}</text>
			<box px={7} h={20} center fill="floats" radius="group"><text size={14} color="quiet" tabular>{count}</text></box>
		</row>
	</box>
);

const Top = ({ open, about, waiting }: { open: Open; about: About; waiting: number }) => {
	const isFiles = tab === "files";
	const tabs: { name: Tab; says: string; sign: SignName; count: number }[] = [
		{ name: "conversation", says: "Conversation", sign: "talk", count: about.comments },
		{ name: "commits", says: "Commits", sign: "commit", count: about.commits },
		{ name: "checks", says: "Checks", sign: "list", count: open.checks.length },
		{ name: "files", says: "Files changed", sign: "file", count: about.files },
	];
	const does = isOpen(about) && <Button shortcut="r" opens="review">{waiting > 0 ? `Review changes ${waiting}` : "Review changes"}</Button>;
	const short = (
		<>
			<Pill state={about.state} />
			<text size={16} weight="semibold" truncate noWrap shrink minW={0}>{about.title}</text>
			<text size={16} color="quiet" noWrap shrink={false}>{nameOf(about.pull)}</text>
			<Space />
			{open.load.is === "loading" && <Runs />}
			{does}
		</>
	);
	return (
		<>
			{isFiles ? <Head onBack={leave}>{short}</Head> : (
				<Head onBack={leave}><Text>Pull requests</Text><Space />{open.load.is === "loading" && <Runs />}</Head>
			)}
			{!isFiles && <Head scrolled onBack={leave}>{short}</Head>}
			{!isFiles && (
				<col px="edge" pt={6} gap={8} shrink={false}>
					<row align="start" gap={16}>
						<col grow={1} shrink minW={0} w={0}><rich size={22} lineHeight={30} wrap items={[{ text: about.title, weight: "semibold" }, { text: ` #${about.pull.split("#")[1]}`, color: "quiet", href: about.url }]} /></col>
						{does}
					</row>
					<row align="center" gap={8} wrap>
						<Pill state={about.state} />
						<rich lineHeight={20} items={[{ text: about.by, weight: "semibold" }, { text: about.state === "merged" ? ` merged ${plural(about.commits, "commit")} into` : ` wants to merge ${plural(about.commits, "commit")} into`, color: "quiet" }]} />
						<Branch>{about.pull.split("#")[0]}:{about.base}</Branch>
						<Quiet>from</Quiet>
						<Branch>{about.branch}</Branch>
					</row>
				</col>
			)}
			<col fill="surface" shrink={false} sticky>
				<row align="end" px="edge" pt={isFiles ? 0 : 14} wrap>
					{tabs.map((one) => <TabOf {...one} is={tab === one.name} />)}
					<row grow={1} w={0} minW={0} h={38} align="center" justify="end" clip><rich noWrap items={[{ text: `+${about.added}`, color: "done" }, { text: ` −${about.removed}`, color: "failed" }]} /></row>
				</row>
				<Line />
			</col>
			{tabs.map(({ name }, at) => <Key key={name} name={String(at + 1)} onPress={() => { tab = name; }} />)}
			<Key name="u" onPress={() => call("fresh")} />
		</>
	);
};

const Review = ({ open, waiting }: { open: Open; waiting: number }) => {
	const [name, choice] = [`review ${open.pull}`, `verdict ${open.pull}`];
	const verdict = field(choice) || "comment";
	const send = () => {
		call("review", { pull: open.pull, commit: open.seen, verdict, ...(field(name).trim() && { text: field(name) }) });
		setField(name, "");
		setField(choice, "");
		close();
	};
	const isOwn = open.about?.by === open.about?.you;
	return (
		<Card name="review">
			<col w="full" pad={8} gap={12}>
				<TextArea name={name} placeholder="Your review" onSubmit={send} />
				<col>
					{REVIEWS.filter(({ is }) => is === "comment" || !isOwn).map(({ is, says }) => (
						<row key={is} align="center" gap={10} h={30} px={4} radius="part" hover="hover" onPress={() => setField(choice, is)}>
							<box w={16} h={16} radius="group" center border={verdict === is ? "active" : "quiet"} fill={verdict === is ? "active" : undefined} shrink={false}>{verdict === is && <box w={6} h={6} radius="group" fill="surface" />}</box>
							<text weight={verdict === is ? "medium" : "regular"}>{says}</text>
						</row>
					))}
				</col>
				<row align="center" gap={12}><Button main onPress={send}>Submit review</Button>{waiting > 0 && <Quiet>{plural(waiting, "comment")}</Quiet>}</row>
			</col>
		</Card>
	);
};

/** `name` is that of its menu, and no other one on the page has it. */
const ToAgent = ({ name, open, words, about }: { name: string; open: Open; words: () => string; about: Record<string, unknown> }) => {
	const send = (pane: number) => {
		call("send", { pull: open.pull, pane, text: words(), commit: open.seen, ...about });
		if (name === "write") stop(open.pull);
	};
	return (
		<>
			<Button opens={`agents-${name}`}>Send to an agent</Button>
			<Menu name={`agents-${name}`}>
				{open.agents.map((agent) => (
					<Item key={agent.pane} sign="agent" onPress={() => send(agent.pane)}>
						<Text>{agent.name}</Text>
						<Space />
						<Text color="quiet">{agent.has_branch ? "Has this branch" : agent.state === "working" ? "Works" : agent.project}</Text>
					</Item>
				))}
				{open.agents.length === 0 && <Item><Text color="quiet">No agent runs on this computer</Text></Item>}
			</Menu>
		</>
	);
};
const MEND = "This check failed. Find out why, and mend it on the branch of the pull request.";

// ---- Conversation ----

const Frame = ({ children }) => <col grow={1} minW={0} border="line" radius="group" clip>{children}</col>;
const Words = ({ said, url }: { said: { text: string; cut?: true }; url: string }) => (
	<col w="full" gap={8}>
		{said.text.trim() === "" ? <Quiet>No text</Quiet> : <Markdown>{said.text}</Markdown>}
		{said.cut && <rich items={[{ text: "Read the rest at GitHub", color: "quiet", href: url }]} />}
	</col>
);
const Post = ({ by, does, when, said, url, more }: { by: string; does: string; when: When; said: { text: string; cut?: true }; url: string; more?: string }) => (
	<row gap={12} align="start">
		<Letter who={by} />
		<Frame>
			<row align="center" gap={8} h={40} px={16} fill="floats">
				<Strong>{by}</Strong>
				<Quiet>{does} {when.time}</Quiet>
				{more && <box px={6} h={20} center fill="hover" radius="part"><text size={14} weight="medium">{more}</text></box>}
			</row>
			<Line />
			<box px={16} pt={12} pb={14}><Words said={said} url={url} /></box>
		</Frame>
	</row>
);
const Event = ({ sign, color, children }: { sign: SignName; color?: string; children?: unknown }) => (
	<row gap={12} align="center" minH={32}>
		<box w={36} center shrink={false}><box w={24} h={24} radius="group" center fill="floats"><Sign is={sign} size={14} color={color} /></box></box>
		<row grow={1} minW={0} gap={7} align="center" wrap>{children}</row>
	</row>
);
const Day = ({ says }: { says: string }) => (
	<row align="center" h={36} fill="surface">
		<box grow={1} h={1} fill="line" /><box h={26} px={14} center border="line" radius="group"><text weight="semibold">{says}</text></box><box grow={1} h={1} fill="line" />
	</row>
);

const Small = ({ who, name = who, when, tag, children }: { who: string; name?: string; when?: When; tag?: string; children?: unknown }) => (
	<row key={`${who}${when?.day}${when?.time}`} gap={10} align="start">
		<Letter small who={who} />
		<col grow={1} minW={0} gap={2}>
			<row gap={8} align="center" h={24}>
				<Strong>{name}</Strong>
				{tag && <box px={6} h={20} center fill="hover" radius="part"><text size={14} weight="medium">{tag}</text></box>}
				{when && <Quiet>{when.day === "Today" ? "" : `${when.day} `}{when.time}</Quiet>}
			</row>
			{children}
		</col>
	</row>
);
const placeOf = ({ from, line }: { from?: number; line?: number }) => (line === undefined ? "" : from !== undefined && from !== line ? `lines ${from} to ${line}` : `line ${line}`);

/** A conversation on lines, below its lines or in the timeline. */
const Talk = ({ thread, open, inFiles = false }: { thread: Thread; open: Open; inFiles?: boolean }) => {
	const name = `reply-${thread.id}`;
	const send = () => {
		if (field(name).trim() === "") return;
		call("reply", { pull: open.pull, thread: thread.id, text: field(name) });
		setField(name, "");
	};
	const isFolded = thread.resolved && !unfolded.includes(thread.id);
	const flip = () => {
		unfolded = isFolded ? [...unfolded, thread.id] : unfolded.filter((id) => id !== thread.id);
	};
	const slash = thread.file.lastIndexOf("/") + 1;
	return (
		<col>
			{(!inFiles || thread.resolved) && (
				<row align="center" gap={8} h={38} px={16} {...(inFiles ? { radius: "group" } : { fill: "floats" })} hover="hover" onPress={thread.resolved ? flip : () => {
					tab = "files";
					goes = { file: thread.file, side: thread.side, line: thread.line, n: (goes?.n ?? 0) + 1 };
				}}>
					<rich truncate noWrap shrink items={[{ text: thread.file.slice(0, slash), color: "quiet" }, { text: thread.file.slice(slash), weight: "semibold" }]} />
					<text color="quiet" noWrap>{thread.outdated ? "outdated" : placeOf(thread)}</text>
					<spacer />
					{thread.resolved && <text color="quiet" noWrap>{isFolded ? "Resolved. Show" : "Hide"}</text>}
				</row>
			)}
			{!isFolded && (
				<col px={16} pt={14} pb={16} gap={12}>
					{thread.comments.map((said, at) => <Small key={at} who={said.by} when={said}><Words said={said} url={open.about!.url} /></Small>)}
					<Field name={name} placeholder="Reply" onEnter={send} />
					<row gap={8} wrap>
						<Button onPress={() => call("resolve", { pull: open.pull, thread: thread.id, ...(thread.resolved && { not: true }) })}>{thread.resolved ? "Open again" : "Resolve"}</Button>
						<ToAgent name={thread.id} open={open} words={() => field(name).trim() || "Look into this conversation. Say if its point about the code is right, and propose a change."} about={{ thread: thread.id }} />
					</row>
				</col>
			)}
		</col>
	);
};

const SAYS: Record<string, { does: string; sign: SignName; color?: string }> = {
	approved: { does: "approved these changes", sign: "check", color: "done" },
	changes: { does: "requested changes", sign: "cross", color: "failed" },
	commented: { does: "reviewed", sign: "eye" },
	dismissed: { does: "reviewed, and it does not count any more", sign: "eye" },
};
const eventSign = (what = ""): SignName =>
	what === "added" || what === "removed" ? "tag" : what === "asked for a review" ? "eye" : what.startsWith("merged") ? "merged" : what === "force-pushed" ? "commit" : what === "closed this" ? "cross" : "pull";

const Happened = ({ entry, open }: { entry: Entry; open: Open }) => {
	const url = open.about!.url;
	const { by, time } = entry;
	if (entry.is === "comment") return <Post by={by} does="commented" when={entry} said={entry as Said} url={url} />;
	if (entry.is === "commit") {
		return (
			<Event sign="commit">
				<text grow={1} minW={0} truncate noWrap size={15}>{entry.title}</text>
				{entry.checks && <Done is={entry.checks} />}
				<text mono size={14} color="quiet">{entry.id}</text>
			</Event>
		);
	}
	if (entry.is === "review") {
		const { does, sign, color } = SAYS[entry.says!];
		const threads = open.threads.filter(({ review }) => review === entry.id);
		return (
			<col gap={8}>
				<Event sign={sign} color={color}><Strong>{by}</Strong><Quiet>{does} {time}</Quiet></Event>
				{!!entry.text?.trim() && <row pl={48}><Frame><box px={16} py={12}><Words said={entry as Said} url={url} /></box></Frame></row>}
				{threads.map((thread) => <row key={thread.id} pl={48}><Frame><Talk thread={thread} open={open} /></Frame></row>)}
			</col>
		);
	}
	const names = entry.names ?? [];
	const isAsk = entry.what === "asked for a review";
	return (
		<Event sign={eventSign(entry.what)}>
			<Strong>{by}</Strong>
			<Quiet>{isAsk ? "asked" : entry.what}</Quiet>
			{names.length > 0 && <Strong>{names.join(isAsk ? " and " : ", ")}</Strong>}
			{isAsk && <Quiet>for a review</Quiet>}
			{entry.labels?.map((label) => <Tagged key={label.name} {...label} />)}
		</Event>
	);
};

const seconds = (all: number) => (all < 60 ? `${all} s` : `${Math.round(all / 60)} min`);
const Fact = ({ is, strong, quiet, right, children }: { is: string; strong: string; quiet?: string; right?: unknown; children?: unknown }) => (
	<col>
		<row gap={12} px={16} py={12} align="start">
			<box w={16} h={20} center shrink={false}>{is === "waits" ? <box w={8} h={8} radius="group" fill="needs_you" /> : <Done is={is} size={16} />}</box>
			<col grow={1} minW={0} gap={2}><Strong>{strong}</Strong>{quiet && <Quiet>{quiet}</Quiet>}{children}</col>
			{right}
		</row>
		<Line />
	</col>
);
const METHODS: Record<string, string> = { merge: "Merge pull request", squash: "Squash and merge", rebase: "Rebase and merge" };
const andOf = (all: string[]) => (all.length < 2 ? all.join("") : `${all.slice(0, -1).join(", ")} and ${all.at(-1)}`);

const MergeBox = ({ open, about }: { open: Open; about: About }) => {
	const who = (says: string) => {
		const all = about.reviewers.filter((one) => one.says === says).map((one) => (one.who === about.you ? "you" : one.who));
		return all.sort((a, b) => Number(b === "you") - Number(a === "you"));
	};
	const [approved, changes, waits] = [who("approved"), who("changes"), who("waits")];
	const waiting = waits.length > 0 ? `Waits for ${andOf(waits.map((name) => (name === "you" ? "your review" : name)))}` : undefined;
	const failed = open.checks.filter(({ state }) => state === "failed");
	const running = open.checks.filter(({ state }) => state === "running").length;
	const total = open.checks.length;
	const merges: Record<string, { is: string; says: string }> = {
		ready: { is: "passed", says: `No conflicts with ${about.base}` },
		conflicts: { is: "failed", says: `Conflicts with ${about.base}` },
		behind: { is: "failed", says: `${about.branch} is behind ${about.base}` },
		blocked: { is: "waits", says: "A rule of the repository is not fulfilled yet" },
		unknown: { is: "running", says: "GitHub looks for conflicts" },
	};
	const way = about.methods.includes(method) ? method : about.methods[0];
	const can = about.merge === "ready" && about.state === "open" && open.newer === undefined;
	const what = `${open.pull} ${open.seen}`;
	const isSure = can && merging === what;
	const first = (all: string[]) => andOf(all).replace(/^you\b/, "You");
	return (
		<row gap={12} align="start">
			<box w={36} h={36} center fill="floats" radius="control" shrink={false}><Sign is="pull" color="ink" /></box>
			<Frame>
				{changes.length > 0 ? <Fact is="failed" strong={`${first(changes)} requested changes`} quiet={waiting} />
					: approved.length > 0 ? <Fact is="passed" strong={`${first(approved)} approved`} quiet={waiting} />
					: (waiting || about.review === "required") && <Fact is="waits" strong={waiting ?? "Review required"} />}
				{total > 0 && (
					<Fact is={failed.length ? "failed" : running ? "running" : "passed"}
						strong={failed.length ? `${failed.length} of ${plural(total, "check")} failed` : running ? `${running} of ${plural(total, "check")} still ${running === 1 ? "runs" : "run"}` : total === 1 ? "The check passed" : `All ${total} checks passed`}
						right={failed.length > 0 && <ToAgent name="failed" open={open} words={() => MEND} about={{ check: failed[0].id }} />}>
						{(failed.length > 0 || running > 0) && (
							<col pt={4}>
								{open.checks.map((check) => (
									<row key={check.id} align="center" gap={8} minH={28} radius="part" hover="hover" onPress={() => { tab = "checks"; call("read_log", { check: check.id }); }}>
										<Done is={check.state} />
										<text shrink={false} noWrap weight={check.state === "failed" ? "medium" : "regular"}>{check.name}</text>
										<text color="quiet" truncate noWrap shrink>{check.state === "failed" && check.says ? check.says : check.seconds > 0 ? seconds(check.seconds) : ""}</text>
									</row>
								))}
							</col>
						)}
					</Fact>
				)}
				<Fact is={merges[about.merge].is} strong={about.state === "draft" ? "It is a draft" : merges[about.merge].says} />
				<row align="center" gap={8} px={16} py={12} fill="floats" wrap>
					{/* While it asks, nothing is at the place of the first press, and "Cancel" is the next for the keys. So a double one never merges. */}
					{way === undefined ? <Quiet>You may not merge here</Quiet> : can && !isSure
						? <Button main onPress={() => { merging = what; }}>{METHODS[way]}</Button>
						: <box h={32} px={14} center radius="control" fill="hover" opacity={0.5}><text weight="medium">{METHODS[way]}</text></box>}
					{isSure && <Button onPress={() => { merging = ""; }}>Cancel</Button>}
					{isSure && <Button main onPress={() => { merging = ""; call("merge", { pull: open.pull, commit: open.seen, method: way }); }}>Confirm {METHODS[way].toLowerCase()}</Button>}
					{!isSure && about.methods.length > 1 && about.methods.map((one) => one !== way && (
						<box key={one} px={8} h={28} center radius="part" hover="hover" onPress={() => { method = one; }}><Quiet>{METHODS[one]}</Quiet></box>
					))}
				</row>
			</Frame>
		</row>
	);
};

const Part = ({ says, children }: { says: string; children?: unknown }) => (
	<col key={says}><col gap={8} py={14}><text color="quiet" weight="medium">{says}</text>{children}</col><Line /></col>
);
const Aside = ({ about }: { about: About }) => (
	<col w={248} shrink={false} mt={-14}>
		{about.reviewers.length > 0 && (
			<Part says="Reviewers">
				{about.reviewers.map(({ who, says }) => (
					<row key={who} align="center" gap={8} h={24}>
						<Letter small who={who} />
						<text grow={1} size={15} truncate noWrap>{who === about.you ? "you" : who}</text>
						{says === "waits" ? <box w={16} center><box w={8} h={8} radius="group" fill="needs_you" /></box> : <Sign is={says === "approved" ? "check" : says === "changes" ? "cross" : "talk"} color={says === "changes" ? "failed" : "quiet"} />}
					</row>
				))}
			</Part>
		)}
		{about.assignees.length > 0 && <Part says="Assignees">{about.assignees.map((who) => <row key={who} align="center" gap={8} h={24}><Letter small who={who} /><text size={15}>{who}</text></row>)}</Part>}
		{about.labels.length > 0 && <Part says="Labels"><row gap={6} wrap>{about.labels.map((label) => <Tagged key={label.name} {...label} />)}</row></Part>}
		{about.closes.length > 0 && <Part says="Closes">{about.closes.map(({ pull, title }) => <rich key={pull} size={15} lineHeight={20} items={[{ text: title }, { text: ` #${pull.split("#")[1]}`, color: "quiet" }]} />)}</Part>}
	</col>
);

const Conversation = ({ open, about }: { open: Open; about: About }) => {
	const name = `comment ${open.pull}`;
	const say = () => {
		if (field(name).trim() === "") return;
		call("comment", { pull: open.pull, text: field(name) });
		setField(name, "");
	};
	let day = about.day;
	return (
			<row px="edge" pt={20} pb={24} gap={32} align="start" wrap>
				<col grow={1} shrink minW={420} w={420} gap={14}>
					<box pin={{ left: 17, top: 20, bottom: 40 }} w={1} fill="line" />
					<Post by={about.by} does={about.day === "Today" ? "opened" : `opened ${about.day === "Yesterday" ? "yesterday" : about.day}`} when={about} said={about} url={about.url} more="Author" />
					{open.has_older && <row pl={48}><Button onPress={() => call("older")}>Show older</Button></row>}
					{open.entries.map((entry, at) => {
						const isNew = entry.day !== day;
						day = entry.day;
						return <col key={at} gap={14}>{isNew && <Day says={entry.day} />}<Happened entry={entry} open={open} /></col>;
					})}
					{open.before && <row pl={48}><Button onPress={() => call("older", { not: true })}>Show the newest</Button></row>}
					{isOpen(about) && <MergeBox open={open} about={about} />}
					<row gap={12} align="start">
						<Letter who={about.you} />
						<col grow={1} minW={0} gap={10}>
							<TextArea name={name} placeholder="Comment" onSubmit={say} />
							<row gap={8} wrap>
								<Button onPress={say}>Comment</Button>
								{isOpen(about) && about.can_close && <Button onPress={() => call("close", { pull: open.pull })}>Close pull request</Button>}
								{about.state === "closed" && about.can_reopen && <Button onPress={() => call("reopen", { pull: open.pull })}>Open again</Button>}
							</row>
						</col>
					</row>
				</col>
				<Aside about={about} />
			</row>
	);
};

// ---- Commits and checks ----

const CommitList = ({ open }: { open: Open }) => {
	let day = "";
	return (
		<col pt={8}>
			{[...open.commits].reverse().map((commit) => {
				const isNew = commit.day !== day;
				day = commit.day;
				return (
					<col key={commit.id}>
						{isNew && <Day says={commit.day} />}
						<row gap={12} px="edge" py={10} align="center" hover="hover" onPress={() => { only = commit.id; tab = "files"; }}>
							<col grow={1} minW={0} gap={2}>
								<text size={16} lineHeight={22} weight="medium" truncate noWrap>{commit.title}</text>
								<row gap={6} align="center"><Quiet>{commit.by} {commit.time}</Quiet>{commit.checks && <Done is={commit.checks} />}</row>
							</col>
							<text mono size={14} color="quiet">{commit.id}</text>
						</row>
						<Line />
					</col>
				);
			})}
		</col>
	);
};

/** The last lines, because the reason of a failure mostly stands there. */
const Printed = ({ text }: { text: string }) => {
	const all = text.split("\n");
	const from = Math.max(0, all.length - 400);
	return (
		<col>
			{all.slice(from).map((line, at) => (
				<row key={at} gap={16} align="start">
					<text w={36} shrink={false} mono size={14} lineHeight={20} color="quiet" textAlign="end">{from + at + 1}</text>
					<text grow={1} minW={0} mono size={14} lineHeight={20} wrap color={/^\s*(✗|✘|×|error\b|##\[error\]|FAIL)/i.test(line) ? "failed" : "ink"}>{line || " "}</text>
				</row>
			))}
		</col>
	);
};

const CheckList = ({ open }: { open: Open }) => {
	const { checks, log } = open;
	const is = checks.find(({ id }) => id === log?.check);
	const flows = [...new Set(checks.map(({ workflow }) => workflow))];
	const does = { passed: "Passed", failed: "Failed", running: "Runs", skipped: "Skipped" };
	return (
		<row align="stretch">
			<col w={280} shrink={false} pad={8} gap={2}>
				{flows.map((flow) => (
					<col key={flow} gap={2}>
						<row h={32} px={8} align="center"><text size={15} weight="semibold" truncate noWrap>{flow || "Others"}</text></row>
						{checks.filter(({ workflow }) => workflow === flow).map((check) => (
							<row key={check.id} align="center" gap={8} h={32} px={8} radius="control" fill={check === is ? "chosen" : undefined} hover="hover" onPress={() => call("read_log", { check: check.id })}>
								<Done is={check.state} />
								<text grow={1} size={15} truncate noWrap>{check.name}</text>
								{check.seconds > 0 && <text color="quiet" noWrap>{seconds(check.seconds)}</text>}
							</row>
						))}
					</col>
				))}
				{checks.length === 0 && <box pad={8}><Quiet>No checks</Quiet></box>}
			</col>
			<box w={1} fill="line" shrink={false} />
			{is ? (
				<col grow={1} minW={0}>
					<row align="start" gap={8} px="edge" py={12} wrap>
						<col grow={1} minW={160} gap={2}>
							<text size={15} weight="semibold" truncate noWrap>{is.name}</text>
							<Quiet>{does[is.state]}{is.seconds > 0 ? ` after ${seconds(is.seconds)}` : ""}</Quiet>
						</col>
						{is.state === "failed" && <ToAgent name="check" open={open} words={() => MEND} about={{ check: is.id }} />}
						{is.has_log && <Button onPress={() => call("rerun", { pull: open.pull, check: is.id })}>Run again</Button>}
					</row>
					<Line />
					<col px="edge" py={10} gap={8}>
						{is.says !== "" && <text lineHeight={20} wrap>{is.says}</text>}
						{log?.load.is === "loading" && <Quiet>Reads what it printed</Quiet>}
						{log?.load.is === "failed" && <text color="failed">{log.load.why}</text>}
						{log !== undefined && log.text !== "" && <Printed text={log.text} />}
						{is.url && <rich items={[{ text: "See it at GitHub", color: "quiet", href: is.url }]} />}
					</col>
				</col>
			) : <box pad="edge"><Quiet>{checks.length > 0 ? "Choose a check to read what it printed" : ""}</Quiet></box>}
		</row>
	);
};

// ---- Files changed ----

const Tree = ({ open, notes }: { open: Open; notes: (file: string) => number }) => {
	const wanted = field("files").trim().toLowerCase();
	const files = open.files.filter(({ path }) => path.toLowerCase().includes(wanted));
	const folderOf = (path: string) => path.split("/").slice(0, -1).join("/");
	const folders = [...new Set(files.map(({ path }) => folderOf(path)))];
	return (
		<col w={280} shrink minW={0} clip>
			<box pad={8} shrink={false}><Field name="files" placeholder="Filter files" /></box>
			<col grow={1} minH={0} scrollY px={8} pb={8} gap={1}>
				{folders.map((folder) => (
					<col key={folder} gap={1}>
						{folder !== "" && <row align="center" gap={8} h={30} px={8}><Sign is="folder" /><text size={15} color="quiet" truncate noWrap>{folder}</text></row>}
						{files.filter(({ path }) => folderOf(path) === folder).map((file) => (
							<row key={file.path} align="center" gap={8} h={30} pl={folder ? 24 : 8} pr={8} radius="control" fill={inView === file.path ? "chosen" : undefined} hover="hover"
								onPress={() => { goes = { file: file.path, n: (goes?.n ?? 0) + 1 }; }}>
								<text grow={1} size={15} truncate noWrap color={file.viewed === "yes" ? "quiet" : "ink"}>{file.path.split("/").at(-1)}</text>
								{notes(file.path) > 0 && <row gap={4} align="center"><Sign is="talk" size={14} /><Quiet>{notes(file.path)}</Quiet></row>}
								{file.change === "added" && <text color="done" weight="semibold">+</text>}
								{file.change === "removed" && <text color="failed" weight="semibold">−</text>}
							</row>
						))}
					</col>
				))}
				{open.about!.files > open.files.length && <box pad={8}><Quiet>{open.files.length} of {open.about!.files} files</Quiet></box>}
			</col>
		</col>
	);
};

/** As the commands take them. */
const linesOf = ({ file, side, from, to, fromSide }: Lines) => ({
	file, line: to, from, ...(side === "old" && { old: true }), ...(fromSide && { from_side: fromSide }),
});

const Files = ({ open, about, drafts }: { open: Open; about: About; drafts: Draft[] }) => {
	const viewed = open.files.filter((file) => file.viewed === "yes").map(({ path }) => path);
	const lines = open.threads.filter(({ line, outdated }) => line !== undefined && !outdated);
	const notes = (file: string) => lines.filter((one) => one.file === file && !one.resolved).length + drafts.filter((one) => one.file === file).length;
	const lost = drafts.filter(({ line }) => line === undefined);
	const isPart = open.commits.some(({ id }) => id === only);
	const writes = writesOf(open.pull);
	const say = `say ${open.pull}`;
	const write = (now: boolean) => {
		if (writes === undefined || field(say).trim() === "") return;
		call("draft", { pull: open.pull, text: field(say), commit: writes.commit, to: open.seen, ...linesOf(writes), ...(now && { now }) });
		stop(open.pull);
	};
	return (
		<row grow={1} minH={0} align="stretch">
			{hasTree && <Tree open={open} notes={notes} />}
			{hasTree && <box w={1} fill="line" shrink={false} />}
			<col grow={1} w={420} minW={420}>
				<row align="center" gap={12} minH={44} py={6} px="edge" shrink={false} wrap>
					<box pad={4} radius="part" hover="hover" onPress={() => { hasTree = !hasTree; }}><Sign is="tree" /></box>
					<row align="center" gap={4} h={28} px={6} radius="part" hover="hover" opens="commits">
						<text color="quiet" noWrap mono={isPart}>{isPart ? only : "All commits"}</text>
						<Sign is="down" size={14} />
					</row>
					<Menu name="commits">
						<Item ticked={!isPart} onPress={() => { only = ""; }}><Text>All commits</Text></Item>
						{[...open.commits].reverse().map(({ id, title }) => (
							<Item key={id} ticked={only === id} onPress={() => { only = id; stop(open.pull); }}><Text>{title}</Text><Space /><Text color="quiet">{id}</Text></Item>
						))}
					</Menu>
					<spacer />
					<text color="quiet" noWrap>{viewed.length} of {about.files} viewed</text>
					<box w={72} h={4} radius="group" fill="floats" clip shrink={false}><box w={Math.round((72 * viewed.length) / Math.max(1, about.files))} h={4} fill="active" /></box>
					<row fill="floats" radius="control" pad={2} shrink={false}>
						{[false, true].map((is) => (
							<box key={String(is)} h={24} px={10} center radius="part" fill={isSplit === is ? "chosen" : undefined} hover="hover" onPress={() => { isSplit = is; }}>
								<text weight="medium" color={isSplit === is ? "ink" : "quiet"}>{is ? "Split" : "Unified"}</text>
							</box>
						))}
					</row>
				</row>
				<Line />
				{lost.length > 0 && (
					<col px="edge" py={10} gap={8} shrink={false}>
						<Quiet>The lines of {plural(lost.length, "comment")} are gone</Quiet>
						{lost.map((draft) => <row key={draft.id} gap={8} align="center"><text grow={1} truncate noWrap>{draft.file}: {draft.text}</text><Button onPress={() => call("undraft", { pull: open.pull, id: draft.id })}>Take away</Button></row>)}
					</col>
				)}
				<Diff from="patch" args={{ pull: open.pull, commit: isPart ? only : open.seen, ...(isPart && { only: true }) }} at={goes} viewed={viewed}
					unified={!isSplit} split={isSplit}
					onFile={(file: string) => { inView = file; }}
					onViewed={({ file, viewed }: { file: string; viewed: boolean }) => call("viewed", { pull: open.pull, file, ...(!viewed && { not: true }) })}
					onLines={isPart ? undefined : (all: Lines) => setField(`lines ${open.pull}`, JSON.stringify({ ...all, commit: open.seen }))}>
					{!isPart && lines.map((thread) => <Under key={thread.id} file={thread.file} side={thread.side} line={thread.line}><Talk thread={thread} open={open} inFiles /></Under>)}
					{!isPart && drafts.filter(({ line }) => line !== undefined).map((draft) => (
						<Under key={`draft-${draft.id}`} file={draft.file} side={draft.side} line={draft.line}>
							<col px={14} py={12} gap={8}>
								<Small who={about.you} name="you" tag="Pending"><Markdown>{draft.text}</Markdown></Small>
								<row pl={34}><Button onPress={() => call("undraft", { pull: open.pull, id: draft.id })}>Take away</Button></row>
							</col>
						</Under>
					))}
					{writes && (
						<Under key="new" file={writes.file} side={writes.side} line={writes.to}>
							<col pad={10} gap={10}>
								<TextArea name={say} autoFocus placeholder={`Comment on ${placeOf({ from: writes.from, line: writes.to })}`} onSubmit={() => write(false)} />
								<row gap={8} wrap align="start">
									<Button main onPress={() => write(false)}>{drafts.length > 0 ? "Add to review" : "Start a review"}</Button>
									<Button onPress={() => write(true)}>Add single comment</Button>
									<ToAgent name="write" open={open} words={() => field(say).trim() || "Look at these lines."}
										about={{ ...linesOf(writes), commit: writes.commit }} />
									<Button onPress={() => stop(open.pull)}>Cancel</Button>
								</row>
							</col>
						</Under>
					)}
				</Diff>
			</col>
		</row>
	);
};

// ---- All of it ----

const Pull = ({ open, drafts }: { open: Open; drafts: Draft[] }) => {
	const { about, newer } = open;
	if (!about) {
		return (
			<>
				<Head onBack={leave}><Text>Pull requests</Text></Head>
				<Trouble load={open.load} />
				{open.load.is === "loading" && <row px="edge" gap={8} align="center"><Runs /><Quiet>{nameOf(open.pull)}</Quiet></row>}
			</>
		);
	}
	return (
		<>
			<Top open={open} about={about} waiting={drafts.length} />
			{/* Always there, so that what is below keeps its place. */}
			<col shrink={false}>
				<Trouble load={open.load} />
				{newer && (
					<row align="center" gap={12} px="edge" h={48} fill="floats" shrink={false}>
						<Strong>{newer.commits ? plural(newer.commits, "new commit") : "New commits"}</Strong>
						<Button main onPress={() => call("newest")}>{newer.commits === 1 ? "Load new commit" : "Load new commits"}</Button>
					</row>
				)}
			</col>
			{tab === "conversation" && <Conversation open={open} about={about} />}
			{tab === "commits" && <CommitList open={open} />}
			{tab === "checks" && <CheckList open={open} />}
			{tab === "files" && <Files open={open} about={about} drafts={drafts} />}
			{isOpen(about) && <Review open={open} waiting={drafts.filter(({ line }) => line !== undefined).length} />}
		</>
	);
};

export function render(state: State | null) {
	const list = state?.list ?? { words: "is:open", count: 25, load: { is: "loading" as const } };
	if (state?.page === "pull" && state.open) return <Pull open={state.open} drafts={state.drafts[state.open.pull]?.all ?? []} />;
	return <List list={list} />;
}
