// One exported function for each command in plugin.json. What it returns is the answer.
// The view draws again when the state changes: kea guide plugin
type State = { change: (how: (old: string[] | null) => string[]) => Promise<string[]> };

export async function greet({ who }: { who: string }, { state }: { state: State }): Promise<string> {
	await state.change((old) => [...(old ?? []), who].slice(-100));
	return `Hello ${who}`;
}
