// A design of its own: two cards, a big number, and a line. In a narrow pane one is below the other.
import { call } from "@kea/view";

type Look = { used: number; free: number };
const Card = ({ children, ...props }) => (
	<col gap={8} pad={16} fill="floats" border="line" radius="group" {...props}>{children}</col>
);

export function render(looks: Look[] | null) {
	const all = looks ?? [];
	const now = all.at(-1);
	if (!now) return <box pad="edge"><text color="quiet">No look at the disk yet</text></box>;
	const color = now.used >= 90 ? "failed" : "active";
	// From left to right, and 100 % at the top.
	const line = "M" + all.map((look, at) => `${at} ${100 - look.used}`).join(" L");
	return (
		<box minCol={240} gap={12} pad="edge">
			<Card hover="selected" onPress={() => call("look")}>
				<text color="quiet">Disk used</text>
				<text size={44} lineHeight={48} weight="bold" color={color} tabular>{now.used} %</text>
				<text color="quiet">{now.free} GB free. Press to look again</text>
			</Card>
			<Card>
				<text color="quiet">The last hour</text>
				{all.length > 1
					? <shape label="How full the disk was" w="full" h={76} viewBox={`0 0 ${all.length - 1} 100`} d={line} stroke={color} strokeWidth={2} />
					: <text color="quiet">A line comes after a minute</text>}
			</Card>
		</box>
	);
}
