// The page: a list, and one pull request, which says first what it is, if it can be merged, and what the person must do.
// The rest is one press away, or at GitHub. The memory of the plugin has what stands here (`page.ts`), its state has the
// comments that wait, and each press runs a command that an agent can run too.

import { Button, call, Card, close, copy, Diff, Field, field, Item, Key, List as Rows, Markdown, Menu, Section, setField, Space, Text, TextArea, Under } from "@kea/view";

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
	id: string; file: string; side: "old" | "new"; line?: number; from?: number; code: string; resolved: boolean; outdated: boolean;
	review?: string; comments: Said[];
};
type Entry = Said & { is: "comment" | "review"; id?: string; says?: string };
type Check = { id: string; name: string; workflow: string; state: string; says: string; seconds: number; url: string; has_log: boolean };
type File = { path: string; added: number; removed: number; change: string; viewed: string };
type Agent = { pane: number; name: string; has_branch: boolean; computer: string; machine?: string };
type Draft = { id: number; file: string; side: "old" | "new"; line?: number; from?: number; text: string };
type About = {
	url: string; title: string; state: string; by: string; age: string; text: string; cut?: true; base: string; branch: string;
	added: number; removed: number; files: number; labels: Label[]; closes: { pull: string; title: string }[];
	reviewers: { who: string; says: string }[]; review: string; merge: string; methods: string[]; you: string; can_close: boolean; can_reopen: boolean;
};
/** `seen`: the commit that the page shows, and `seen_base` where its change begins. */
type Open = {
	pull: string; load: Load; seen?: string; seen_base?: string; newer?: { commits?: number }; about?: About; has_newer_entries: boolean;
	entries: Entry[]; has_older: boolean; threads: Thread[]; commits: { id: string; title: string }[]; checks: Check[]; files: File[];
	agents: Agent[]; log?: { check: string; load: Load; text: string };
};
type Facets = { asks_you: number; yours: number; open: number; repositories: Count[]; authors: Count[]; labels: Count[] };
type Memory = {
	computer: string;
	list: { words: string; count: number; load: Load; found?: { total: number; pulls: Row[] }; facets?: Facets };
	open?: Open;
};
type State = { drafts: Record<string, { commit: string; all: Draft[] }> };

// ---- What the view remembers by itself ----

type Tab = "summary" | "code" | "conversation";
type Side = "old" | "new";
/** `fromSide` is there when the first line is on the other side. */
type Lines = { file: string; side: Side; from: number; to: number; fromSide?: Side };

let tab: Tab = "summary";
let method = "";
/** The person wants to merge one that the page does not offer to merge first. */
let merges = "";
/** The check whose log is open. */
let opened = "";
let goes: { file: string; side?: string; line?: number; n: number } | undefined;
let inView = "";
let isSplit = false;
/** Only what this commit changed. */
let only = "";
/** Resolved conversations that the person opened. */
let unfolded: string[] = [];

export const save = () => ({ tab, isSplit });
export const restore = (old: { tab: string; isSplit: boolean }) => {
	isSplit = old.isSplit;
	if (old.tab === "code" || old.tab === "conversation") tab = old.tab;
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
	file: "M3.5 1.75h6l3 3v9.5h-9zM8 5.5v4M6 7.5h4M6 11.5h4",
	person: "M8 2.75a2.75 2.75 0 1 0 0 5.5 2.75 2.75 0 1 0 0-5.5M2.75 14c.5-2.75 2.6-4.25 5.25-4.25s4.75 1.5 5.25 4.25",
	clock: "M8 2a6 6 0 1 0 0 12A6 6 0 1 0 8 2M8 4.75V8l2.25 1.5",
	branch: `${dot(4.5, 3.5)}${dot(4.5, 12.5)}${dot(11.5, 5)}M4.5 5.25v5.5M11.5 6.75c0 2.5-4 1.75-6.25 3.75`,
	sort: "M2 4h7M2 8h5M2 12h3M12 3v10M9.5 10.5 12 13l2.5-2.5",
	search: "M11.5 7a4.5 4.5 0 1 1-9 0 4.5 4.5 0 0 1 9 0M10.3 10.3 14 14",
	down: "m12 6-4 4-4-4",
	right: "m6 4 4 4-4 4",
	back: "m10 4-4 4 4 4",
	more: [3.25, 8, 12.75].map((x) => `M${x + 0.5} 8a.5.5 0 1 1-1 0a.5.5 0 1 1 1 0`).join(""),
	screen: "M1.75 2.25h12.5v6.5l-2 2H1.75zM5 13.75h6",
	copy: "M5.5 5.5h8v8h-8zM3 10.5h-.5v-8h8V3",
	cross: "m4 4 8 8M12 4l-8 8",
	check: "m3 8 3.5 3.5L13 5",
	talk: "M2 2.75h12v8.5H8l-3 2.5v-2.5H2z",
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
/** Of a person. */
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
			<Button onPress={() => call("fresh", { all: true })}>Try again</Button>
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
			tab = "summary";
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

const List = ({ list }: { list: Memory["list"] }) => {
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

// ---- One pull request: what it is ----

const isOpen = ({ state }: About) => state === "open" || state === "draft";
const leave = () => call("back");
const andOf = (all: string[]) => (all.length < 2 ? all.join("") : `${all.slice(0, -1).join(", ")} and ${all.at(-1)}`);
const seconds = (all: number) => (all < 60 ? `${all} s` : all < 3600 ? `${Math.round(all / 60)} min` : `${Math.round(all / 3600)} h`);
const failedOf = ({ checks }: Open) => checks.filter(({ state }) => state === "failed");
const runningOf = ({ checks }: Open) => checks.filter(({ state }) => state === "running");
/** Of the reviewers, with the person as "you", at the end. */
const who = ({ reviewers, you }: About, says: string) => {
	const all = reviewers.filter((one) => one.says === says).map((one) => (one.who === you ? "you" : one.who));
	return all.sort((a, b) => Number(a === "you") - Number(b === "you"));
};

/** What the person must do now. `none`: others are at work, or it is over. */
type Next = "merge" | "review" | "agent" | "none";
const canMerge = (open: Open, about: About) => about.state === "open" && about.merge === "ready" && about.methods.length > 0 && open.newer === undefined;
const nextOf = (open: Open, about: About, waiting: number): Next => {
	if (!isOpen(about)) return "none";
	if (merges === open.pull && canMerge(open, about)) return "merge";
	if (waiting > 0 || who(about, "waits").includes("you")) return "review";
	if (failedOf(open).length > 0 || about.merge === "conflicts") return "agent";
	const isWaiting = runningOf(open).length > 0 || who(about, "waits").length > 0 || who(about, "changes").length > 0;
	return canMerge(open, about) && !isWaiting ? "merge" : "none";
};

/** The room between two is a margin, because a gap would also be between the lines. */
const Prop = ({ sign, color, strong = false, children }: { sign: SignName | "runs" | "dot"; color?: string; strong?: boolean; children?: unknown }) => (
	<row align="center" gap={7} h={22} mr={14} minW={0}>
		{sign === "runs" ? <Runs size={16} /> : sign === "dot" ? <box w={16} center shrink={false}><box w={8} h={8} radius="group" fill="needs_you" /></box> : <Sign is={sign} color={color} />}
		<text size={15} weight="medium" color={strong ? "ink" : "ink/80"} truncate noWrap shrink minW={0}>{children}</text>
	</row>
);

const STATES: Record<string, { says: string; color: string }> = {
	open: { says: "Open", color: "done" },
	draft: { says: "Draft", color: "quiet" },
	merged: { says: "Merged", color: "active" },
	closed: { says: "Closed", color: "failed" },
};

const Props = ({ about }: { about: About }) => (
	<row gap={4} wrap>
		<Prop sign={about.state === "draft" || about.state === "merged" ? about.state : "pull"} color={STATES[about.state].color}>{STATES[about.state].says}</Prop>
		<Prop sign="person">{about.by === about.you ? "you" : about.by}</Prop>
		<Prop sign="clock">{about.age}</Prop>
		<Prop sign="branch">{about.base} ← {about.branch}</Prop>
		<row align="center" gap={7} h={22} mr={14}>
			<Sign is="file" />
			<rich size={15} noWrap items={[{ text: `${plural(about.files, "file")}  `, weight: "medium", color: "ink/80" }, { text: `+${about.added}`, color: "done" }, { text: ` −${about.removed}`, color: "failed" }]} />
		</row>
		{about.labels.map(({ name, color }) => (
			<row key={name} align="center" gap={7} h={22} mr={14}><box w={16} center shrink={false}><box w={8} h={8} radius="group" fill={color} /></box><text size={15} weight="medium" color="ink/80" noWrap>{name}</text></row>
		))}
	</row>
);

/** If it can be merged, and what it waits for. */
const Facts = ({ open, about }: { open: Open; about: About }) => {
	const [failed, running, total] = [failedOf(open).length, runningOf(open).length, open.checks.length];
	const [approved, changes, waits] = ["approved", "changes", "waits"].map((says) => who(about, says));
	const good = canMerge(open, about) && failed + running + waits.length + changes.length === 0 ? "done" : undefined;
	const others = waits.filter((name) => name !== "you");
	const is = isOpen(about);
	const isExplained = failed + running + waits.length + changes.length > 0 || about.state === "draft";
	return (
		<row gap={4} wrap>
			{failed > 0 ? <Prop strong sign="cross" color="failed">{failed} of {plural(total, "check")} {failed === 1 ? "fails" : "fail"}</Prop>
				: running > 0 ? <Prop strong sign="runs">{running} of {plural(total, "check")} {running === 1 ? "runs" : "run"}</Prop>
				: total > 0 && <Prop strong sign="check" color={good}>{plural(total, "check")} passed</Prop>}
			{changes.length > 0 && <Prop strong sign="cross" color="failed">{andOf(changes)} requested changes</Prop>}
			{approved.length > 0 && <Prop strong sign="check" color={good}>{andOf(approved)} approved</Prop>}
			{is && waits.includes("you") && <Prop strong sign="dot">Waits for your review</Prop>}
			{is && others.length > 0 && <Prop strong sign="clock">Waits for {andOf(others)}</Prop>}
			{is && waits.length === 0 && about.review === "required" && <Prop strong sign="clock">Waits for a review</Prop>}
			{is && about.merge === "conflicts" && <Prop strong sign="cross" color="failed">Conflicts with {about.base}</Prop>}
			{is && about.merge === "behind" && <Prop strong sign="clock">Behind {about.base}</Prop>}
			{is && about.merge === "unknown" && <Prop strong sign="runs">GitHub looks for conflicts</Prop>}
			{is && about.merge === "blocked" && !isExplained && about.review !== "required" && <Prop strong sign="clock">A rule of the repository is not fulfilled</Prop>}
		</row>
	);
};

// ---- What the person can do ----

/** A press in a card already closed it, and the next picture is not there yet. */
let isClosed = false;
/** Does it and closes the card. The second press of a double one does nothing. */
const once = (does: () => void) => () => {
	if (isClosed) return;
	isClosed = true;
	does();
	close();
};

/** What an agent hears without words of the person. */
const taskOf = (open: Open, about: About): { text: string; check?: string } => {
	const failed = failedOf(open)[0];
	if (failed) return { text: "This check failed. Find out why, and mend it on the branch of the pull request.", check: failed.id };
	if (about.merge === "conflicts") return { text: "The branch of this pull request has conflicts with its base. Mend them on the branch." };
	return { text: "Look at this pull request, and say what is still to do." };
};
const Agents = ({ open, onPick }: { open: Open; onPick: (agent: { pane: number; machine?: string }) => void }) => (
	<>
		{open.agents.map(({ pane, name, has_branch, computer, machine }) => (
			<Item key={`${computer} ${pane}`} sign="agent" onPress={once(() => onPick({ pane, ...(machine && { machine }) }))}>
				<Text>{name}</Text>
				{has_branch && <Text color="quiet">has the branch</Text>}
				<Space />
				<Sign is="screen" />
				<Text color="quiet">{computer}</Text>
			</Item>
		))}
		{open.agents.length === 0 && <Item><Text color="quiet">No agent runs</Text></Item>}
	</>
);
/** `name` is that of its card, and no other one on the page has it. A card has the room for the names, and a menu does not. */
const ToAgent = ({ name, open, words, about }: { name: string; open: Open; words: () => string; about: Record<string, unknown> }) => (
	<>
		<Button opens={`agents-${name}`}>Send to an agent</Button>
		<Card name={`agents-${name}`}>
			<Rows><Agents open={open} onPick={(agent) => {
				call("send", { pull: open.pull, ...agent, text: words(), commit: open.seen, ...about });
				if (name === "write") stop(open.pull);
			}} /></Rows>
		</Card>
	</>
);

/** A round sign for the one that is chosen. */
const Choice = ({ is, says, onPress }: { is: boolean; says: string; onPress: () => void }) => (
	<row key={says} align="center" gap={10} h={30} px={4} radius="part" hover="hover" onPress={onPress}>
		<box w={16} h={16} radius="group" center border={is ? "active" : "quiet"} fill={is ? "active" : undefined} shrink={false}>{is && <box w={6} h={6} radius="group" fill="surface" />}</box>
		<text weight={is ? "medium" : "regular"}>{says}</text>
	</row>
);

const METHODS: Record<string, { says: string; does: string }> = {
	squash: { says: "Squash into one commit", does: "Squash and merge" },
	merge: { says: "Merge commit", does: "Merge" },
	rebase: { says: "Rebase", does: "Rebase and merge" },
};
/** A card is for the commit that it opened on: with another one it has another name, and so it closes. */
const cardOf = (name: string, { seen }: Open) => `${name} ${seen}`;
/** The ways stand first, also when there is only one: so the second press of a double one never merges. */
const MergeCard = ({ open, about }: { open: Open; about: About }) => {
	const way = about.methods.includes(method) ? method : about.methods[0];
	return (
		<Card name={cardOf("merge", open)}>
			<col w="full" pad={8} gap={10}>
				<col>{about.methods.map((one) => <Choice key={one} is={one === way} says={METHODS[one].says} onPress={() => { method = one; }} />)}</col>
				<row align="center" gap={12}>
					<Button main onPress={once(() => { merges = ""; call("merge", { pull: open.pull, commit: open.seen, method: way }); })}>{METHODS[way].does}</Button>
					<Quiet>as {about.you}</Quiet>
				</row>
			</col>
		</Card>
	);
};

const VERDICTS: { is: string; says: string }[] = [
	{ is: "approve", says: "Approve" },
	{ is: "comment", says: "Comment" },
	{ is: "changes", says: "Request changes" },
];
const ReviewCard = ({ open, about, waiting }: { open: Open; about: About; waiting: number }) => {
	const [name, choice] = [`review ${open.pull}`, `verdict ${open.pull}`];
	const verdict = field(choice) || "comment";
	const send = once(() => {
		call("review", { pull: open.pull, commit: open.seen, verdict, ...(field(name).trim() && { text: field(name) }) });
		setField(name, "");
		setField(choice, "");
	});
	return (
		<Card name={cardOf("review", open)}>
			<col w="full" pad={8} gap={10}>
				<TextArea name={name} placeholder="Your review" onSubmit={send} />
				{/* Of their own one, GitHub takes only a comment. */}
				{about.by !== about.you && <col>{VERDICTS.map(({ is, says }) => <Choice key={is} is={verdict === is} says={says} onPress={() => setField(choice, is)} />)}</col>}
				<row align="center" gap={12}><Button main onPress={send}>Submit review</Button><Quiet>{waiting > 0 ? `${plural(waiting, "comment")}, ` : ""}as {about.you}</Quiet></row>
			</col>
		</Card>
	);
};

const Between = () => <col w="full" py={6}><Line /></col>;
/** All that the main button does not do. */
const More = ({ open, about, next, computer }: { open: Open; about: About; next: Next; computer: string }) => {
	const act = (says: string, sign: SignName, does: () => void) => <Item key={says} onPress={once(does)}><Sign is={sign} color="ink" /><Text>{says}</Text></Item>;
	const [place, number] = open.pull.split("#");
	return (
		<Card name="more">
			<row px={16} h={30} align="center"><Quiet>Send to an agent</Quiet></row>
			<Rows><Agents open={open} onPick={(agent) => call("send", { pull: open.pull, ...agent, commit: open.seen, ...taskOf(open, about) })} /></Rows>
			<Between />
			<Rows>
				{isOpen(about) && next !== "review" && tab !== "code" && act("Review", "check", () => { tab = "code"; })}
				{canMerge(open, about) && next !== "merge" && act("Merge", "merged", () => { merges = open.pull; if (tab === "code") tab = "summary"; })}
				{act("Copy checkout command", "copy", () => copy(`gh pr checkout ${number} --repo ${place}`))}
				{isOpen(about) && about.can_close && act("Close pull request", "cross", () => call("close", { pull: open.pull }))}
				{about.state === "closed" && about.can_reopen && act("Open again", "pull", () => call("reopen", { pull: open.pull }))}
			</Rows>
			<Between />
			<row px={16} h={30} align="center"><Quiet>{computer}, as {about.you}</Quiet></row>
		</Card>
	);
};

// ---- Its head ----

const Tools = ({ open, about }: { open: Open; about: About }) => {
	const isPart = open.commits.some(({ id }) => id === only);
	return (
		<row align="center" gap={14} h={40}>
			<row align="center" gap={4} h={28} px={6} radius="part" hover="hover" opens="commits">
				<text size={15} color="quiet" noWrap mono={isPart}>{isPart ? only : "All commits"}</text>
				<Sign is="down" size={14} />
			</row>
			<Menu name="commits">
				<Item ticked={!isPart} onPress={() => { only = ""; }}><Text>All commits</Text></Item>
				{[...open.commits].reverse().map(({ id, title }) => (
					<Item key={id} ticked={only === id} onPress={() => { only = id; stop(open.pull); }}><Text>{title}</Text><Space /><Text color="quiet">{id}</Text></Item>
				))}
			</Menu>
			<text size={15} color="quiet" noWrap>{open.files.filter((file) => file.viewed === "yes").length} of {about.files} viewed</text>
			<row fill="floats" radius="control" pad={2} shrink={false}>
				{[false, true].map((is) => (
					<box key={String(is)} h={24} px={10} center radius="part" fill={isSplit === is ? "chosen" : undefined} hover="hover" onPress={() => { isSplit = is; }}>
						<text weight="medium" color={isSplit === is ? "ink" : "quiet"}>{is ? "Split" : "Unified"}</text>
					</box>
				))}
			</row>
		</row>
	);
};

const TabOf = ({ name, says, count }: { name: Tab; says: string; count?: string }) => {
	const is = tab === name;
	return (
		<row key={name} align="center" gap={7} h={40} mr={22} shrink={false} onPress={() => { tab = name; }}>
			<text size={15} weight="medium" color={is ? "ink" : "quiet"} noWrap>{says}</text>
			{count && <text size={15} color="quiet" tabular noWrap>{count}</text>}
			{is && <box pin={{ left: 0, right: 0, bottom: 0 }} h={2} fill="ink" />}
		</row>
	);
};

/** The way back, and where it is. */
const Place = ({ open }: { open: Open }) => {
	const [place, number] = open.pull.split("#");
	const href = open.about?.url;
	return (
		<row align="center" gap={6} px={SIDE} pt={8} h={36} w="full" shrink={false}>
			<box w={24} h={24} ml={-8} center radius="part" hover="hover" shrink={false} onPress={leave}><Sign is="back" /></box>
			<rich noWrap items={[{ text: `${place} #${number}${href ? " ↗" : ""}`, color: "quiet", ...(href && { href }) }]} />
			{open.load.is === "loading" && <Runs />}
			<Key name="Escape" onPress={leave} />
		</row>
	);
};

/** The same in all tabs, so that the button keeps its place. The title and the tabs stay while one scrolls. */
const Top = ({ open, about, waiting, computer }: { open: Open; about: About; waiting: number; computer: string }) => {
	const next = nextOf(open, about, waiting);
	const isCode = tab === "code";
	const main = isCode && isOpen(about) ? <Button main shortcut="r" opens={cardOf("review", open)}>Finish review</Button>
		: next === "review" ? <Button main shortcut="r" onPress={() => { tab = "code"; }}>Review</Button>
		: next === "merge" ? <Button main opens={cardOf("merge", open)}>Merge</Button>
		: next === "agent" && <Button main opens="agents-main">Send to an agent</Button>;
	const count = open.entries.length;
	return (
		<>
			<Place open={open} />
			<col fill="surface" shrink={false} sticky>
				<row align="start" gap={12} mx={SIDE} pt={4} maxW={WIDE}>
					<text grow={1} w={0} minW={0} size={22} lineHeight={30} weight="semibold" wrap maxLines={3}>{about.title}</text>
					<row align="center" gap={8} h={30} shrink={false}>
						{main}
						<box w={24} h={24} center radius="part" hover="hover" shrink={false} opens="more"><Sign is="more" color="ink" /></box>
					</row>
				</row>
				<row align="center" px={SIDE} pt={2} wrap>
					<TabOf name="summary" says="Summary" />
					<TabOf name="code" says="Code" count={String(about.files)} />
					<TabOf name="conversation" says="Conversation" count={open.has_older ? `${count}+` : count > 0 ? String(count) : undefined} />
					{isCode && <spacer />}
					{isCode && <Tools open={open} about={about} />}
				</row>
				<Line />
			</col>
			{TABS.map((name, at) => <Key key={name} name={String(at + 1)} onPress={() => { tab = name; }} />)}
			<Key name="u" onPress={() => call("fresh", { all: true })} />
			<More open={open} about={about} next={next} computer={computer} />
			{isOpen(about) && <ReviewCard open={open} about={about} waiting={waiting} />}
			{next === "merge" && <MergeCard open={open} about={about} />}
			{next === "agent" && <Card name="agents-main"><Rows><Agents open={open} onPick={(agent) => call("send", { pull: open.pull, ...agent, commit: open.seen, ...taskOf(open, about) })} /></Rows></Card>}
		</>
	);
};
const TABS: Tab[] = ["summary", "code", "conversation"];
/** Of what one reads. */
const WIDE = 712;
const SIDE = "edge";

// ---- Summary ----

const Words = ({ said, url }: { said: { text: string; cut?: true }; url: string }) => (
	<col w="full" gap={8}>
		<Markdown>{said.text}</Markdown>
		{said.cut && <rich items={[{ text: "Read the rest at GitHub", color: "quiet", href: url }]} />}
	</col>
);

/** The last lines, because the reason of a failure mostly stands there. */
const Printed = ({ text }: { text: string }) => {
	const all = text.split("\n");
	const from = Math.max(0, all.length - 200);
	return (
		<box w="full" fill="floats" radius="group" clip>
			<col w="full" maxH={320} scrollY stickBottom py={10} pr={14}>
				{all.slice(from).map((line, at) => (
					<row key={at} gap={14} align="start" shrink={false}>
						<text w={44} shrink={false} mono size={14} lineHeight={22} color="quiet" textAlign="end">{from + at + 1}</text>
						<text grow={1} minW={0} w={0} mono size={14} lineHeight={22} wrap color={/^\s*(✗|✘|×|error\b|##\[error\]|FAIL|[1-9]\d* fail)/i.test(line) ? "failed" : /^\s*(✓|✔|at )/.test(line) ? "quiet" : "ink"}>{line || " "}</text>
					</row>
				))}
			</col>
		</box>
	);
};

const CheckRow = ({ check, open }: { check: Check; open: Open }) => {
	const is = opened === check.id;
	const log = open.log?.check === check.id ? open.log : undefined;
	return (
		<col key={check.id}>
			<row align="center" gap={10} h={34} radius="part" hover="hover" onPress={() => {
				opened = is ? "" : check.id;
				if (!is && check.has_log) call("read_log", { check: check.id });
			}}>
				<Done is={check.state} size={16} />
				<text size={15} weight="medium" noWrap shrink={false}>{check.name}</text>
				<text size={15} color="quiet" truncate noWrap shrink minW={0}>{check.says}</text>
				<spacer />
				{check.seconds > 0 && <text size={15} color="quiet" noWrap shrink={false}>{seconds(check.seconds)}</text>}
				<Sign is={is ? "down" : "right"} size={14} />
			</row>
			{is && (
				<col pl={26} pt={2} pb={8} gap={8} align="start">
					{log?.load.is === "loading" && <Quiet>Reads what it printed</Quiet>}
					{log?.load.is === "failed" && <text color="failed" wrap>{log.load.why}</text>}
					{log !== undefined && log.text !== "" && <Printed text={log.text} />}
					<row gap={12} align="center">
						{check.has_log && <Button onPress={() => call("rerun", { pull: open.pull, check: check.id })}>Run again</Button>}
						{check.url && <rich items={[{ text: check.has_log ? "Whole log ↗" : "At GitHub ↗", color: "quiet", href: check.url }]} />}
					</row>
				</col>
			)}
		</col>
	);
};

const Summary = ({ open, about }: { open: Open; about: About }) => {
	const rows = [...failedOf(open), ...runningOf(open)];
	const passed = open.checks.length - rows.length;
	return (
		<col px={SIDE} pt={rows.length > 0 ? 10 : 18} pb={24}>
			<col w="full" maxW={WIDE}>
				{rows.map((check) => <CheckRow key={check.id} check={check} open={open} />)}
				{rows.length > 0 && passed > 0 && <row align="center" gap={10} h={34}><Sign is="check" /><text size={15} color="quiet">{passed} passed</text></row>}
				{rows.length > 0 && <box h={1} w="full" fill="line" mt={10} mb={18} />}
				{about.text.trim() === "" ? <Quiet>No text</Quiet> : <Words said={about} url={about.url} />}
				{about.closes.length > 0 && (
					<col pt={18} gap={4}>
						{about.closes.map(({ pull, title }) => <rich key={pull} size={15} lineHeight={22} items={[{ text: "Closes  ", color: "quiet" }, { text: title }, { text: `  #${pull.split("#")[1]}`, color: "quiet", href: `https://github.com/${pull.replace("#", "/issues/")}` }]} />)}
					</col>
				)}
			</col>
		</col>
	);
};

// ---- Conversation ----

const Day = ({ says }: { says: string }) => (
	<row align="center" pt={14}>
		<box grow={1} h={1} fill="line" /><box h={28} px={14} center border="line" radius="group"><text weight="semibold">{says}</text></box><box grow={1} h={1} fill="line" />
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
/** As a block of Markdown, with the colours of its language, and with more backticks than the code has. */
const blockOf = ({ file, code }: Thread) => {
	const fence = "`".repeat(Math.max(3, ...(code.match(/`+/g) ?? []).map((ticks) => ticks.length + 1)));
	return `${fence}${/\.(\w+)$/.exec(file)?.[1] ?? ""}\n${code}\n${fence}`;
};

const flip = (id: string) => {
	unfolded = unfolded.includes(id) ? unfolded.filter((one) => one !== id) : [...unfolded, id];
};
/** What was said on lines, and the field to answer. */
const Talk = ({ thread, open }: { thread: Thread; open: Open }) => {
	const name = `reply-${thread.id}`;
	return (
		<>
			{thread.comments.map((said, at) => <Small key={at} who={said.by} when={said}><Words said={said} url={open.about!.url} /></Small>)}
			<Field name={name} placeholder="Reply" onEnter={() => {
				if (field(name).trim() === "") return;
				call("reply", { pull: open.pull, thread: thread.id, text: field(name) });
				setField(name, "");
			}} />
		</>
	);
};
const Folded = ({ thread, says }: { thread: Thread; says: string }) => (
	<row align="center" gap={8} h={28} radius="part" hover="hover" onPress={() => flip(thread.id)}>
		<text size={15} color="quiet" truncate noWrap shrink minW={0}>{says}</text>
		<Sign is={unfolded.includes(thread.id) ? "down" : "right"} size={14} />
	</row>
);

/** A conversation on lines, below the review that began it. */
const OnLines = ({ thread, open }: { thread: Thread; open: Open }) => {
	const place = thread.outdated ? "outdated" : placeOf(thread);
	const fold = thread.resolved && <Folded thread={thread} says={`${thread.file}${place ? ` ${place}` : ""}  ·  resolved, ${plural(thread.comments.length, "comment")}`} />;
	if (fold && !unfolded.includes(thread.id)) return fold;
	const slash = thread.file.lastIndexOf("/") + 1;
	return (
		<col gap={10} pt={12}>
			{fold || (
				<row align="center" gap={8} radius="part" hover="hover" onPress={() => {
					tab = "code";
					goes = { file: thread.file, side: thread.side, line: thread.line, n: (goes?.n ?? 0) + 1 };
				}}>
					<rich size={15} truncate noWrap shrink items={[{ text: thread.file.slice(0, slash), color: "quiet" }, { text: thread.file.slice(slash), weight: "medium" }]} />
					<text size={15} color="quiet" noWrap shrink={false}>{place}</text>
				</row>
			)}
			{thread.code.trim() !== "" && <Markdown>{blockOf(thread)}</Markdown>}
			<Talk thread={thread} open={open} />
			<row gap={8} wrap>
				<Button onPress={() => call("resolve", { pull: open.pull, thread: thread.id, ...(thread.resolved && { not: true }) })}>{thread.resolved ? "Open again" : "Resolve"}</Button>
				<ToAgent name={thread.id} open={open} words={() => field(`reply-${thread.id}`).trim() || "Look into this conversation. Say if its point about the code is right, and propose a change."} about={{ thread: thread.id }} />
			</row>
		</col>
	);
};

const SAYS: Record<string, { does: string; sign?: SignName; color?: string }> = {
	approved: { does: "approved", sign: "check", color: "done" },
	changes: { does: "requested changes", sign: "cross", color: "failed" },
	commented: { does: "reviewed" },
	dismissed: { does: "reviewed, and it does not count any more" },
};
const Happened = ({ entry, open }: { entry: Entry; open: Open }) => {
	const { does, sign, color } = (entry.is === "review" && SAYS[entry.says!]) || { does: "", sign: undefined, color: undefined };
	const threads = entry.is === "review" ? open.threads.filter(({ review }) => review === entry.id) : [];
	return (
		<row gap={12} px={SIDE} py={18} align="start">
			<Letter who={entry.by} />
			<col grow={1} shrink minW={0} maxW={WIDE} gap={4}>
				<row gap={8} align="center" h={22}>
					<text size={15} weight="semibold" noWrap>{entry.by}</text>
					{sign && <Sign is={sign} size={14} color={color} />}
					<text size={15} color="quiet" noWrap>{does ? `${does} ${entry.time}` : entry.time}</text>
				</row>
				{entry.text.trim() !== "" && <Words said={entry} url={open.about!.url} />}
				{threads.map((thread) => <OnLines key={thread.id} thread={thread} open={open} />)}
			</col>
		</row>
	);
};

const Conversation = ({ open, about }: { open: Open; about: About }) => {
	const name = `comment ${open.pull}`;
	const say = () => {
		if (field(name).trim() === "") return;
		call("comment", { pull: open.pull, text: field(name) });
		setField(name, "");
	};
	let day = "";
	return (
		<col pb={12}>
			{open.has_older && <row px={SIDE} pt={14}><Button onPress={() => call("older")}>Show older</Button></row>}
			{open.entries.map((entry, at) => {
				const isNew = entry.day !== day;
				day = entry.day;
				return <col key={at}>{isNew ? <Day says={entry.day} /> : <Line />}<Happened entry={entry} open={open} /></col>;
			})}
			{open.has_newer_entries && <row px={SIDE} pb={14}><Button onPress={() => call("older", { not: true })}>Show the newest</Button></row>}
			{open.entries.length > 0 && <Line />}
			<row gap={12} px={SIDE} py={18} align="start">
				<Letter who={about.you} />
				<col grow={1} shrink minW={0} maxW={WIDE} gap={10} align="start">
					<TextArea name={name} placeholder="Comment" onSubmit={say} />
					{field(name).trim() !== "" && <Button onPress={say}>Comment</Button>}
				</col>
			</row>
		</col>
	);
};

// ---- Code ----

const Tree = ({ open, notes }: { open: Open; notes: (file: string) => number }) => {
	const folderOf = (path: string) => path.split("/").slice(0, -1).join("/");
	const folders = [...new Set(open.files.map(({ path }) => folderOf(path)))];
	return (
		<col w={264} shrink minW={0} clip>
			<col grow={1} minH={0} scrollY pad={8} gap={1}>
				{folders.map((folder) => (
					<col key={folder} gap={1}>
						{folder !== "" && <row align="center" h={30} px={8}><text size={15} color="quiet" truncate noWrap>{folder}</text></row>}
						{open.files.filter(({ path }) => folderOf(path) === folder).map((file) => (
							<row key={file.path} align="center" gap={8} h={30} pl={folder === "" ? 8 : 20} pr={8} radius="control" fill={inView === file.path ? "chosen" : undefined} hover="hover"
								onPress={() => { goes = { file: file.path, n: (goes?.n ?? 0) + 1 }; }}>
								<text grow={1} size={15} truncate noWrap weight={file.viewed === "yes" ? "regular" : "medium"} color={file.viewed === "yes" ? "quiet" : "ink"}>{file.path.split("/").at(-1)}</text>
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

const Code = ({ open, about, drafts }: { open: Open; about: About; drafts: Draft[] }) => {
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
			<Tree open={open} notes={notes} />
			<box w={1} fill="line" shrink={false} />
			<col grow={1} w={420} minW={420}>
				{lost.length > 0 && (
					<col px="edge" py={10} gap={8} shrink={false}>
						<Quiet>The lines of {plural(lost.length, "comment")} are gone</Quiet>
						{lost.map((draft) => <row key={draft.id} gap={8} align="center"><text grow={1} truncate noWrap>{draft.file}: {draft.text}</text><Button onPress={() => call("undraft", { pull: open.pull, id: draft.id })}>Take away</Button></row>)}
					</col>
				)}
				<Diff from="patch" args={{ pull: open.pull, commit: isPart ? only : open.seen, ...(isPart ? { only: true } : { base: open.seen_base }) }} at={goes} viewed={viewed}
					unified={!isSplit} split={isSplit}
					onFile={(file: string) => { inView = file; }}
					onViewed={({ file, viewed }: { file: string; viewed: boolean }) => call("viewed", { pull: open.pull, file, ...(!viewed && { not: true }) })}
					onLines={isPart ? undefined : (all: Lines) => setField(`lines ${open.pull}`, JSON.stringify({ ...all, commit: open.seen }))}>
					{!isPart && lines.map((thread) => (
						<Under key={thread.id} file={thread.file} side={thread.side} line={thread.line}>
							<col px={14} py={thread.resolved ? 4 : 12} gap={12}>
								{thread.resolved && <Folded thread={thread} says={`Resolved, ${plural(thread.comments.length, "comment")}`} />}
								{(!thread.resolved || unfolded.includes(thread.id)) && <Talk thread={thread} open={open} />}
							</col>
						</Under>
					))}
					{!isPart && drafts.filter(({ line }) => line !== undefined).map((draft) => (
						<Under key={`draft-${draft.id}`} file={draft.file} side={draft.side} line={draft.line}>
							<col px={14} py={12} gap={8}>
								<Small who={about.you} name="you" tag="In your review"><Markdown>{draft.text}</Markdown></Small>
								<row pl={34}><Button onPress={() => call("undraft", { pull: open.pull, id: draft.id })}>Take away</Button></row>
							</col>
						</Under>
					))}
					{writes && (
						<Under key="new" file={writes.file} side={writes.side} line={writes.to}>
							<col pad={10} gap={10}>
								<TextArea name={say} autoFocus placeholder={`Comment on ${placeOf({ from: writes.from, line: writes.to })}`} onSubmit={() => write(false)} />
								<row gap={8} wrap align="start">
									<Button main onPress={() => write(false)}>Add to review</Button>
									<Button onPress={() => write(true)}>Comment now</Button>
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

const Pull = ({ open, drafts, computer }: { open: Open; drafts: Draft[]; computer: string }) => {
	const { about, newer } = open;
	if (!about) {
		return (
			<>
				<Place open={open} />
				<Trouble load={open.load} />
			</>
		);
	}
	return (
		<>
			<Top open={open} about={about} waiting={drafts.length} computer={computer} />
			{/* Always there, so that what is below keeps its place. */}
			<col shrink={false}>
				<Trouble load={open.load} />
				{newer && (
					<row align="center" gap={12} px={SIDE} h={48} fill="floats" shrink={false}>
						<Strong>{newer.commits ? plural(newer.commits, "new commit") : "New commits"}</Strong>
						<Button onPress={() => call("newest")}>{newer.commits === 1 ? "Load new commit" : "Load new commits"}</Button>
					</row>
				)}
			</col>
			{tab !== "code" && <col px={SIDE} pt={16} gap={8} shrink={false}><Props about={about} /><Facts open={open} about={about} /></col>}
			{tab === "summary" && <Summary open={open} about={about} />}
			{tab === "code" && <Code open={open} about={about} drafts={drafts} />}
			{tab === "conversation" && <Conversation open={open} about={about} />}
		</>
	);
};

export function render(state: State | null, memory: Memory | null) {
	isClosed = false;
	// It never goes to another computer.
	if (memory === null) return <row px={SIDE} py={18}><Quiet>This page shows only on its own computer</Quiet></row>;
	const { open, list, computer } = memory;
	return open ? <Pull open={open} drafts={state?.drafts?.[open.pull]?.all ?? []} computer={computer} /> : <List list={list} />;
}
