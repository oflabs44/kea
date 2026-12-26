// Between Kea and the code of a view. It makes the elements of the view plain data, so that drawing them, reading their
// words, and checking them are three uses of one thing. All that goes in and out is JSON.
const { WORDS, top, parts, key } = require("./parts.js");

const MOST = 5000;
const MOST_CALLS = 16;

let view;
/** Of what the pane shows. A draw that fails leaves them. */
let handlers = [];
/** What a press wants to run. `null`: nobody presses anything now. */
let calls = null;

const flat = (all, into = []) => {
	for (const one of all) {
		if (Array.isArray(one)) flat(one, into);
		else if (one !== null && one !== undefined && typeof one !== "boolean") into.push(one);
	}
	return into;
};

const list = (names) => names.map((name) => (name === WORDS ? "words" : `<${name}>`)).join(", ");
const nameOf = (child) => (typeof child === "object" ? child.tag : WORDS);

const check = (where, holds, children) => {
	for (const child of children) {
		const isWords = typeof child === "string" || typeof child === "number";
		if (!isWords && !(typeof child === "object" && Object.hasOwn(parts, child.tag))) {
			const what = typeof child === "function" ? "a function" : child instanceof Promise ? "a promise" : "an object";
			throw new TypeError(`${where} has ${what} in it, and Kea draws only elements, texts, and numbers`);
		}
		if (!holds.includes(nameOf(child))) {
			const can = holds.length === 0 ? "nothing" : `only ${list(holds)}`;
			throw new TypeError(`${where} cannot have ${list([nameOf(child)])} in it. It takes ${can}`);
		}
	}
};

const jsx = (tag, given, ...rest) => {
	const { children: own = [], ...props } = given ?? {};
	const children = flat(rest.length > 0 ? rest : [own]);
	if (typeof tag === "function") return tag({ ...props, children });
	// <>…</>
	if (tag === null) return children;
	if (!Object.hasOwn(parts, tag)) throw new TypeError(`Kea has no <${tag}>. It has ${list(Object.keys(parts))}`);
	const { has, needs, holds } = parts[tag];
	for (const [name, value] of Object.entries(props)) {
		if (value === undefined) delete props[name];
		else if (name === "key" ? !key.is(value) : !Object.hasOwn(has, name)) {
			const names = Object.keys(has);
			throw new TypeError(
				name === "key"
					? `the 'key' of <${tag}> is ${key.want}`
					: `<${tag}> has no '${name}'. It has ${[...names, "key"].join(", ")}. Kea gives it its look`,
			);
		} else if (name !== "key" && !has[name].is(value)) throw new TypeError(`'${name}' of <${tag}> is ${has[name].want}`);
	}
	for (const name of needs) {
		if (props[name] === undefined) throw new TypeError(`<${tag}> needs '${name}'`);
	}
	check(`<${tag}>`, holds, children);
	return { tag, props, children };
};

/** Words beside each other become one text, so only elements count. */
const plainAll = (nodes, into) => {
	const all = [];
	for (const node of nodes) {
		const last = all.at(-1);
		if (typeof node === "object") all.push(plain(node, into));
		else if (last?.tag === WORDS) last.words += node;
		else all.push({ tag: WORDS, words: String(node) });
	}
	return all;
};

const plain = (node, into) => {
	if (into.count++ >= MOST) throw new RangeError("a view has at most 5,000 elements. Show fewer rows");
	const { onPress, key, ...props } = node.props;
	return {
		tag: node.tag,
		...props,
		...(key === undefined ? {} : { key: String(key) }),
		...(onPress === undefined ? {} : { press: into.handlers.push(onPress) - 1 }),
		children: plainAll(node.children, into),
	};
};

require("@kea/view").call = (command, args = {}) => {
	if (calls === null) throw new Error("call() works only in an 'onPress', before any 'await'");
	if (typeof command !== "string") throw new TypeError("call() needs the name of a command of this plugin, as a text");
	if (calls.length >= MOST_CALLS) throw new RangeError("one press makes at most 16 calls");
	calls.push({ command, args });
};

module.exports = {
	jsx,
	styled: (tag, style, props, ...children) => jsx(tag, { ...style, ...props }, ...children),
	load() {
		view = require("./view.tsx");
		if (typeof view.render !== "function") throw new TypeError("view.tsx needs 'export function render(state)'");
	},
	draw(state) {
		const drawn = flat([view.render(JSON.parse(state))]);
		check("'render'", top, drawn);
		const into = { handlers: [], count: 0 };
		const all = plainAll(drawn, into);
		handlers = into.handlers;
		return JSON.stringify(all);
	},
	press(at) {
		calls = [];
		try {
			if (handlers[at]() instanceof Promise) throw new TypeError("'onPress' is not async: nobody waits for it");
			return JSON.stringify(calls);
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
