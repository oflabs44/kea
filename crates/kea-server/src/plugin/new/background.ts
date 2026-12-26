// One exported function for each command in plugin.json. What it returns is the answer.
export function greet({ who }: { who: string }): string {
	return `Hello ${who}`;
}
