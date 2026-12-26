// Runs in Node around one plugin, inside the sandbox. A line of JSON is a question, and one is its answer.
import { Console } from "node:console";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const MOST = 1 << 20;
const [folder, ...commands] = process.argv.slice(1);
const write = process.stdout.write.bind(process.stdout);
const say = (what) => write(`${JSON.stringify(what)}\n`);
// The server reads what a plugin prints only until it runs.
globalThis.console = new Console(process.stderr);
process.stderr.on("error", () => {});

// Kea runs the programs. Each belongs to the call `id`, and ends with it.
const runs = new Map();
let last = 0;
const runFor = (id) => (line, values = {}) => {
	// Made here, so that it has the place in the plugin.
	const error = new Error("?");
	return new Promise((done, failed) => {
		const run = ++last;
		say({ run: { id, run, line: String(line).toWellFormed(), values } });
		runs.set(run, (ran) => {
			if (ran.done) return done(ran.done);
			error.message = ran.why;
			error.stack = error.stack.replace("?", () => ran.why);
			failed(error);
		});
	});
};
const isNetwork = (error) => error?.code === "ERR_ACCESS_DENIED" && /--allow-net|^getaddrinfo/.test(error.message);

if (parseInt(process.versions.node) < 26) throw new Error(`this is Node ${process.versions.node}, and plugins need 26`);
// From now on, the server can end the sandbox.
say("begun");
const plugin = await import(pathToFileURL(`${folder}/background.ts`).href);
for (const name of commands) {
	if (typeof plugin[name] !== "function") throw new Error(`background.ts exports no function '${name}'`);
}
say("ready");
const lines = createInterface({ input: process.stdin });
lines.on("close", () => process.exit());
lines.on("line", async (line) => {
	const { id, command, args, ran, ...rest } = JSON.parse(line);
	if (ran) {
		runs.get(ran)?.(rest);
		runs.delete(ran);
		return;
	}
	try {
		const given = await plugin[command](args, { run: runFor(id) });
		// Half an emoji is no text for the server.
		const text = (typeof given === "string" ? given : (JSON.stringify(given) ?? "")).toWellFormed();
		if (Buffer.byteLength(JSON.stringify(text)) > MOST - 100) throw new Error("the answer is longer than 1 MB");
		say({ done: { id, text } });
	} catch (error) {
		let why = "it threw something that is no text";
		try {
			why = String(error?.stack ?? error).slice(0, 5000).toWellFormed();
			// `fetch` has the reason in `cause`.
			if (isNetwork(error) || isNetwork(error?.cause)) {
				why = why.replace(/\n    at |$/, (at) => `. This needs a line in plugin.json: "network": true${at}`);
			}
		} catch {}
		say({ failed: { id, error: why } });
	}
});
