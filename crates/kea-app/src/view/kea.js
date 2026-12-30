// Between Kea and the code of a view. It makes the elements of the view plain data. Rust says what is right (`parts.rs`,
// `look.rs`), so that no code of a view gets around it. What is here is for good errors. All that goes in and out is JSON.
const runes = ["row", "col", "box", "spacer", "text", "rich", "shape", "picture"];
const keas = [
  "Section", "List", "Item", "Button", "Row", "Text", "Space", "Field", "TextArea", "Markdown", "Diff", "Under",
  "Head", "Key", "Menu", "Card", "Accounts",
];
const known = new Set([...runes, ...keas]);

const MOST = 5000;
const MOST_CALLS = 16;

let view;
/** Of what the pane shows. Those of a new draw wait until Kea takes it, because Rust can still refuse it. */
let handlers = [];
let waiting = [];
/** What a press wants to run. `null`: nobody presses anything now. */
let calls = null;
/** The text of each field, which the app has, and what a press changes in them. */
let fields = {};
let set = {};
/** A press wants the open menu or card to close. */
let closes = false;
/** What a press puts into the clipboard. Nothing here can read what is in it. */
let copies = null;
/** Elements are counted, so that Rust can say which one is wrong: `fault` is `{ nth, why }`. */
let count = 0;
let loaded = 0;
let fault = null;
// What the plugin keeps in memory only.
let memory = null;

const list = (names) => names.map((name) => `<${name}>`).join(", ");

const flat = (all, into = []) => {
	for (const one of all) {
		if (Array.isArray(one)) flat(one, into);
		else if (one !== null && one !== undefined && typeof one !== "boolean") into.push(one);
	}
	return into;
};

const check = (where, children) => {
	for (const child of children) {
		if (typeof child === "string" || typeof child === "number" || (typeof child === "object" && known.has(child.tag))) continue;
		const what = typeof child === "function" ? "a function" : child instanceof Promise ? "a promise" : "an object";
		throw new TypeError(`${where} has ${what} in it, and Kea draws only elements, texts, and numbers`);
	}
};

/** `<rich>` takes `{ text, color, … }` beside words. Rust reads them. */
const isRich = (child) => typeof child === "object" && typeof child.text === "string" && child.tag === undefined;

const jsx = (tag, given, ...rest) => {
	const { children: own = [], ...props } = given ?? {};
	const children = flat(rest.length > 0 ? rest : [own]);
	if (tag === "rich") flat([props.items], children);
	if (typeof tag === "function") return tag({ ...props, children });
	// <>…</>
	if (tag === null) return children;
	if (!known.has(tag)) {
		const kea = keas.find((name) => name.toLowerCase() === tag);
		const has = kea ? `<${kea}>, from "@kea/view"` : `${list(runes)}, and from "@kea/view" ${list(keas)}`;
		throw new TypeError(`Kea has no <${tag}>. It has ${has}`);
	}
	const nth = count++;
	if (fault?.nth === nth) throw new TypeError(fault.why);
	if (tag === "rich") {
		const inside = children.find((child) => typeof child === "object" && child.tag);
		if (inside) throw new TypeError(`<rich> takes only words, numbers, and { text }, and it has a <${inside.tag}> in it`);
		props.items = children.filter(isRich).length ? children.map((child) => (isRich(child) ? child : { text: String(child) })) : undefined;
		if (props.items) return { tag, nth, props, children: props.items.map(({ text }) => text) };
	}
	check(`<${tag}>`, children);
	return { tag, nth, props, children };
};

/** Words beside each other become one text, so only elements count. */
const plainAll = (nodes, into) => {
	const all = [];
	for (const node of nodes) {
		if (typeof node === "object") all.push(plain(node, into));
		else if (typeof all.at(-1) === "string") all.push(all.pop() + node);
		else all.push(String(node));
	}
	return all;
};

const plain = ({ tag, nth, props, children }, into) => {
	if (into.count++ >= MOST) throw new RangeError("a view has at most 5,000 elements. Show fewer rows");
	const own = {};
	for (const [name, value] of Object.entries(props)) {
		if (value === undefined || value === null) continue;
		own[name] = typeof value === "function" ? { handler: into.handlers.push(value) - 1 } : value;
	}
	return { tag, nth, props: own, children: plainAll(children, into) };
};

const module_ = require("@kea/view");
for (const name of keas) module_[name] = name;
module_.call = (command, args = {}) => {
	if (calls === null) throw new Error("call() works only in an 'onPress', before any 'await'");
	if (typeof command !== "string") throw new TypeError("call() needs the name of a command of this plugin, as a text");
	if (calls.length >= MOST_CALLS) throw new RangeError("one press makes at most 16 calls");
	calls.push({ command, args });
};

module_.field = (name) => (Object.hasOwn(fields, name) ? fields[name] : "");
module_.setField = (name, text) => {
	if (typeof name !== "string" || typeof text !== "string") throw new TypeError("setField() needs the name of a <Field>, and a text");
	fields[name] = set[name] = text;
};

module_.close = () => {
	if (calls === null) throw new Error("close() works only in an 'onPress', before any 'await'");
	closes = true;
};
module_.copy = (text) => {
	if (calls === null) throw new Error("copy() works only in an 'onPress', before any 'await'");
	if (typeof text !== "string" || text === "") throw new TypeError("copy() needs a text");
	copies = text;
};

module.exports = {
	jsx,
	styled: (tag, style, props, ...children) => jsx(tag, { ...style, ...props }, ...children),
	load() {
		view = require("./view.tsx");
		if (typeof view.render !== "function") throw new TypeError("view.tsx needs 'export function render(state)'");
		loaded = count;
	},
	/** What the plugin keeps in memory only, for each draw from now on. */
	remember(given) {
		memory = JSON.parse(given);
	},
	draw(asks) {
		const { state, wrong, texts } = JSON.parse(asks);
		fields = texts;
		count = loaded;
		fault = wrong;
		const drawn = flat([view.render(JSON.parse(state), memory)]);
		check("'render'", drawn);
		const into = { handlers: [], count: 0 };
		const all = plainAll(drawn, into);
		waiting = into.handlers;
		return JSON.stringify(all);
	},
	shown() {
		handlers = waiting;
	},
	/** `may`: a person pressed something, so it can run commands. */
	event(asks) {
		const { at, arg, may, texts } = JSON.parse(asks);
		calls = may ? [] : null;
		fields = texts;
		set = {};
		closes = false;
		copies = null;
		try {
			if (handlers[at](arg) instanceof Promise) throw new TypeError("a function for an event is not async: nobody waits for it");
			return JSON.stringify({ calls: calls ?? [], set, closes, copies });
		} finally {
			calls = null;
		}
	},
	save: () => JSON.stringify(view.save?.() ?? null),
	restore(kept) {
		const old = JSON.parse(kept);
		if (old !== null) view.restore?.(old);
	},
};
