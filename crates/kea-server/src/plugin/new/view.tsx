// What 'kea split --view NAME' shows. Kea draws it, and gives it its look and its keys: kea guide plugin
import { call } from "@kea/view";

// What the view remembers by itself. 'save' gives it to the next version, and 'restore' takes it there.
let onlyLast = false;
export const save = () => ({ onlyLast });
export const restore = (old: { onlyLast: boolean }) => {
	onlyLast = old.onlyLast;
};

// Runs again after each press, and when background.ts changes the state. Before the first change it is null.
export function render(names: string[] | null) {
	const all = names ?? [];
	const shown = onlyLast ? all.slice(-1) : all;
	return (
		<>
			<row>
				<text strong>{all.length} greeted</text>
				<space />
				<button onPress={() => { onlyLast = !onlyLast; }}>{onlyLast ? "Show all" : "Only the last"}</button>
				<button main onPress={() => call("greet", { who: "World" })}>Greet the world</button>
			</row>
			<section title="Names">
				<list>
					{shown.map((name, at) => (
						<item key={at} onPress={() => call("greet", { who: name })}>
							<text>{name}</text>
							<space />
							<text color="quiet">Enter greets again</text>
						</item>
					))}
				</list>
			</section>
		</>
	);
}
