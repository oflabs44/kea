type State = { change: (how: (old: string[] | null) => string[]) => Promise<string[]> };

export async function add({ what }: { what: string }, { state }: { state: State }) {
	if (what.trim() === "") throw new Error("say what to do");
	await state.change((old) => [...(old ?? []), what.trim()].slice(-200));
	return `Added: ${what.trim()}`;
}

export async function done({ at }: { at: number }, { state }: { state: State }) {
	await state.change((old) => (old ?? []).filter((_, place) => place !== at));
	return "Done";
}
