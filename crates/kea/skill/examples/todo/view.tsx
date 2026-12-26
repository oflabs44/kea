// Only Kea's parts: the look and the keys of Kea.
import { call, Field, field, Item, List, Section, setField, Space, Text } from "@kea/view";

export function render(state: string[] | null) {
	const all = state ?? [];
	return (
		<>
			<Field name="what" placeholder="What to do, then Enter" onEnter={() => {
				call("add", { what: field("what") });
				setField("what", "");
			}} />
			<Section title={`To do: ${all.length}`}>
				<List>
					{all.map((what, at) => (
						<Item key={at} onPress={() => call("done", { at })}>
							<Text>{what}</Text>
							<Space />
							<Text color="quiet">Enter: done</Text>
						</Item>
					))}
				</List>
			</Section>
		</>
	);
}
