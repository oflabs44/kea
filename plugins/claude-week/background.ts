// The weekly limit of Claude, as a ring in the foot of the sidebar.
//
// The mod in `claude-mod` runs in each Claude Code, and calls `heard` when Claude Code learned a new number. All
// Claudes of a machine share one limit, so the newest number counts for all.

/** What Kea gives to each function: `kea guide plugin`. Only the parts that are used here. */
type Kea = {
	state: { get: () => Promise<any>; change: (how: (old: any) => unknown) => Promise<any> };
	notify: (what: { key: string; title: string; text: string; level: Level }) => Promise<void>;
	footer: (word?: { text: string; level: Level; share: number; about: string }) => Promise<void>;
};
type Level = "info" | "warning" | "error";

/** What the person was told in this week. It only goes down the list. */
type Told = "nothing" | "below 20" | "below 10";
/** Times are in seconds since 1970. */
type Week = { used: number; resets: number; heard: number; told: Told };

/** Two answers can give the end of the same week a little differently. */
const SAME_WEEK = 3600;
const now = () => Math.floor(Date.now() / 1000);
const percent = (week: Week) => Math.max(0, 100 - week.used);
const day = (time: number) => new Date(time * 1000).toISOString();

/** For a person, such as `Monday 14:00`. A plugin has their time zone. */
const begins = (week: Week) => {
	const time = new Date(week.resets * 1000);
	return time.toLocaleString("en-GB", { weekday: "long", hour: "2-digit", minute: "2-digit" });
};

/** Of the week that goes on. After its end nobody knows the number until Claude answers again. */
const current = (week: Week | null): Week | null => (week !== null && week.resets > now() ? week : null);

const level = (week: Week): Level => (percent(week) < 10 ? "error" : percent(week) < 20 ? "warning" : "info");
const due = (week: Week): Told => (percent(week) < 10 ? "below 10" : percent(week) < 20 ? "below 20" : "nothing");
const ORDER: Told[] = ["nothing", "below 20", "below 10"];

/** In steps, so that the windows do not hear of each minute. */
const age = (week: Week) => {
	const minutes = Math.floor((now() - week.heard) / 60);
	if (minutes < 10) return "less than 10 min old";
	if (minutes < 60) return `${Math.floor(minutes / 10) * 10} min old`;
	return minutes < 48 * 60 ? `${Math.floor(minutes / 60)} h old` : `${Math.floor(minutes / 1440)} days old`;
};

async function show({ state, footer }: Kea) {
	const week = current(await state.get());
	if (week === null) return footer();
	const left = percent(week);
	await footer({
		text: `Week: ${left}% left`,
		level: level(week),
		share: (100 - left) / 100,
		about: `Claude week: ${100 - left}% used, ${left}% left\nNew week: ${begins(week)}\nThis number: ${age(week)}`,
	});
}

export async function heard({ used, resets }: { used: number; resets: number }, kea: Kea) {
	let tells = false;
	const week: Week = await kea.state.change((old: Week | null) => {
		tells = false;
		// A Claude that waited since last week can still have the old number.
		if (resets <= now() || (old && resets < old.resets - SAME_WEEK)) return old;
		const isSame = old !== null && resets < old.resets + SAME_WEEK;
		const week: Week = { used, resets, heard: now(), told: isSame ? old.told : "nothing" };
		tells = ORDER.indexOf(due(week)) > ORDER.indexOf(week.told);
		return tells ? { ...week, told: due(week) } : week;
	});
	await show(kea);
	if (tells) {
		await kea.notify({
			key: "week",
			title: `${percent(week)}% of the Claude week is left`,
			text: `The new week begins ${begins(week)}. Start fewer agents until then.`,
			level: level(week),
		});
	}
}

export async function left(_: unknown, { state }: Kea) {
	const week = current(await state.get());
	if (week === null) return "Nobody knows: no Claude in a pane answered in this week yet";
	return { left: percent(week), resets: day(week.resets), heard: day(week.heard) };
}

export function start(kea: Kea) {
	show(kea);
	// The end of the week takes the number away, also after the machine slept.
	setInterval(() => show(kea).catch(() => {}), 60_000);
}
