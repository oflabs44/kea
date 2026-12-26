// What 'kea split --view NAME' shows. These are Kea's own parts, with its look and its keys: kea guide plugin
// For a design of your own: kea guide view
import { Button, call, Item, List, Row, Section, Space, Text } from "@kea/view";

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
			<Row>
				<Text strong>{all.length} greeted</Text>
				<Space />
				<Button onPress={() => { onlyLast = !onlyLast; }}>{onlyLast ? "Show all" : "Only the last"}</Button>
				<Button main onPress={() => call("greet", { who: "World" })}>Greet the world</Button>
			</Row>
			<Section title="Names">
				<List>
					{shown.map((name, at) => (
						<Item key={at} onPress={() => call("greet", { who: name })}>
							<Text>{name}</Text>
							<Space />
							<Text color="quiet">Enter greets again</Text>
						</Item>
					))}
				</List>
			</Section>
		</>
	);
}
