// What a view can be made of. `parts.rs` draws the same ones. Each has its own properties, and what can be in it.
const words = { is: (value) => typeof value === "string", want: "a text" };
const flag = { is: (value) => typeof value === "boolean", want: "true or false" };
const press = { is: (value) => typeof value === "function", want: "a function" };
const key = { is: (value) => typeof value === "string" || typeof value === "number", want: "a text or a number" };
const colors = ["quiet", "active", "done", "warning", "failed"];
const color = { is: (value) => colors.includes(value), want: `one of ${colors.join(", ")}` };

const WORDS = "words";
const inLine = [WORDS, "text", "space"];

module.exports = {
	WORDS,
	/** What can stand by itself. */
	top: ["text", "row", "section", "list", "button"],
	parts: {
		text: { has: { color, strong: flag }, needs: [], holds: [WORDS] },
		row: { has: {}, needs: [], holds: [...inLine, "button"] },
		space: { has: {}, needs: [], holds: [] },
		section: { has: { title: words }, needs: ["title"], holds: ["text", "row", "list", "button"] },
		list: { has: {}, needs: [], holds: ["item"] },
		item: { has: { onPress: press }, needs: [], holds: inLine },
		button: { has: { onPress: press, main: flag }, needs: ["onPress"], holds: [WORDS] },
	},
	/** Each can have it, as in every JSX. */
	key,
};
