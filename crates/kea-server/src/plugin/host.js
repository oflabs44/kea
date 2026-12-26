// Runs in Node around one plugin, inside the sandbox. A line of JSON is a question, and one is its answer.
import { Console } from "node:console";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const MOST = 1 << 20;
const [folder, ...commands] = process.argv.slice(1);
const write = process.stdout.write.bind(process.stdout);
// Half an emoji is no text for the server.
const text = (what) => JSON.stringify(what, (_, value) => (typeof value === "string" ? value.toWellFormed() : value));
const say = (what) => write(`${text(what)}\n`);
// The server reads what a plugin prints only until it runs.
globalThis.console = new Console(process.stderr);
process.stderr.on("error", () => {});

// What Kea does for the plugin. A program belongs to the call `id`, and ends with it. 0 is no call.
const wants = new Map();
let last = 0;
const want = (id, what) => {
	// Made here, so that it has the place in the plugin.
	const error = new Error("?");
	return new Promise((done, failed) => {
		if (Buffer.byteLength(text(what)) > MOST - 100) throw new Error("this is longer than 1 MB");
		say({ want: { id, want: ++last, what } });
		wants.set(last, (did) => {
			if (did.why === undefined) return done(did.done);
			error.message = did.why;
			error.stack = error.stack.replace("?", () => did.why);
			failed(error);
		});
	});
};
const keaFor = (id) => ({
	run: (line, values = {}) => want(id, { run: { line: String(line), values } }),
	notify: async (args) => void (await want(id, { notify: args ?? null })),
	state: {
		get: async () => JSON.parse((await want(id, "get")) ?? "null"),
		set: async (value) => void (await want(id, { set: JSON.stringify(value) ?? "null" })),
	},
});
const isNetwork = (error) => error?.code === "ERR_ACCESS_DENIED" && /--allow-net|^getaddrinfo/.test(error.message);

if (parseInt(process.versions.node) < 26) throw new Error(`this is Node ${process.versions.node}, and plugins need 26`);
// From now on, the server can end the sandbox.
say("begun");
const plugin = await import(pathToFileURL(`${folder}/background.ts`).href);
for (const name of commands) {
	if (typeof plugin[name] !== "function") throw new Error(`background.ts exports no function '${name}'`);
}
const fail = (id, error) => {
	let why = "it threw something that is no text";
	try {
		why = String(error?.stack ?? error).slice(0, 5000);
		// `fetch` has the reason in `cause`.
		if (isNetwork(error) || isNetwork(error?.cause)) {
			why = why.replace(/\n    at |$/, (at) => `. This needs a line in plugin.json: "network": true${at}`);
		}
	} catch {}
	say({ failed: { id, error: why } });
};
// Such as in a timer. The server ends the plugin then.
process.on("uncaughtException", (error) => fail(0, error));
say("ready");
const lines = createInterface({ input: process.stdin });
lines.on("close", () => process.exit());
lines.on("line", async (line) => {
	const { id, command, args, did, ...rest } = JSON.parse(line);
	if (did) {
		wants.get(did)?.(rest);
		wants.delete(did);
		return;
	}
	try {
		// This version is the one that answers now.
		if (id === 0) return void (await (commands.includes("start") || plugin.start?.(keaFor(0))));
		const given = await plugin[command](args, keaFor(id));
		const answer = typeof given === "string" ? given : (JSON.stringify(given) ?? "");
		if (Buffer.byteLength(text(answer)) > MOST - 100) throw new Error("the answer is longer than 1 MB");
		say({ done: { id, text: answer } });
	} catch (error) {
		fail(id, error);
	}
});
