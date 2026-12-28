// Looks each minute, keeps the last hour, says it in the header of the pane with the keys, and warns once.
type Look = { used: number; free: number };
type Kea = {
	run: (line: string) => Promise<{ output: string; errors: string; code: number }>;
	state: { change: (how: (old: Look[] | null) => Look[]) => Promise<Look[]> };
	footer: (says: { text: string; level?: "warning" }) => Promise<void>;
	notify: (says: { title: string; level: "warning"; key: string }) => Promise<void>;
};

async function measure({ run, state, footer, notify }: Kea) {
	const { output, errors, code } = await run("df -kP /");
	if (code !== 0) throw new Error(errors);
	// The last line is: filesystem, blocks, used, available, capacity, folder.
	const row = output.trim().split("\n").at(-1)!.split(/\s+/);
	const now = { used: parseInt(row[4], 10), free: Math.round(Number(row[3]) / 1048576) };
	const before = await state.change((old) => [...(old ?? []), now].slice(-60));
	const isFull = now.used >= 90;
	await footer({ text: `Disk: ${now.free} GB free`, level: isFull ? "warning" : undefined });
	const wasFull = (before.at(-2)?.used ?? 0) >= 90;
	if (isFull && !wasFull) await notify({ title: "The disk is nearly full", level: "warning", key: "full" });
	return `${now.used} % used, ${now.free} GB free`;
}

export const look = (_: object, kea: Kea) => measure(kea);

export async function start(kea: Kea) {
	setInterval(() => measure(kea), 60_000);
	await measure(kea);
}
