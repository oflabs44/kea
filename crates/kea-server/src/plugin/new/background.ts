// One exported function for each command in plugin.json. What it returns is the answer.
// The second argument has what Kea does for you, such as `state`: kea guide plugin
export function greet({ who }: { who: string }): string {
	return `Hello ${who}`;
}
