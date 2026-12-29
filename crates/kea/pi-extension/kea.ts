// Written by `kea guide pi`. It tells the model that it runs in Kea, shows the file that the person looks at in Kea above the input of Pi, tells the
// model of it with each prompt, and puts the messages of other agents in. It asks Kea with its commands.
import { execFile, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { truncateToWidth } from "@earendil-works/pi-tui";

type Place = { line: number; column: number };
/** What `kea editor show` says of an editor with a file. */
type View = {
	file: string;
	folder?: string;
	cursor: Place;
	selection?: { start: Place; end: Place; text: string; cut: boolean };
};

/** Off outside of a session, in `pi -p`, and when the person does not want it. */
type Link =
	| { kind: "off" }
	| {
			kind: "on";
			end: AbortController;
			/** What the label shows. Nothing: no file, or Kea does not answer. */
			view?: View;
			/** The selection whose text the model has. */
			told?: string;
	  };
type On = Extract<Link, { kind: "on" }>;

const LONGEST_ANSWER = 2_000;
/** Kea waits a minute for the next message. */
const LONGEST_NEXT = 90_000;
const FIRST_WAIT = 1_000;
const LONGEST_WAIT = 30_000;

export default function (pi: ExtensionAPI) {
	const { KEA_BIN: kea, KEA_PANE: pane } = process.env;
	if (!kea || !pane) return;

	let link: Link = { kind: "off" };
	/** What an agent hears of Kea at its start, from the Kea that is installed. */
	let hello = Promise.resolve("");
	/** The message of an agent that goes in now. */
	let entering: { text: string; is_in: () => void } | undefined;

	/** Killed hard, so that a Kea that hangs holds nobody up. */
	const ask = (...args: string[]) => run(args, LONGEST_ANSWER);
	const run = (args: string[], timeout: number, signal?: AbortSignal) =>
		new Promise<string>((done, failed) => {
			const most = { timeout, signal, killSignal: "SIGKILL", maxBuffer: 1 << 24 } as const;
			execFile(kea, args, most, (why, out) => (why ? failed(why) : done(out)));
		});

	/** The name that Pi has for it, without the maker's word that the logo says. */
	const say_model = (ctx: ExtensionContext) => {
		if (ctx.mode !== "tui" || !ctx.model) return;
		const name = ctx.model.name.replace(/^Claude /, "").replace(/ \(latest\)$/, "");
		// A Kea that does not know the command says no, and that is all.
		void ask("agent", "model", name).catch(() => {});
	};

	/** One after the other, so that an older number never comes last. */
	let told: Promise<unknown> = Promise.resolve();
	/** How full the conversation is. Pi does not know it after a compaction, and in a new one it is 0. */
	const say_context = (ctx: ExtensionContext) => {
		if (ctx.mode !== "tui") return;
		const { tokens, contextWindow } = ctx.getContextUsage() ?? {};
		const args = tokens && contextWindow ? ["--tokens", `${Math.round(tokens)}`, "--window", `${contextWindow}`] : [];
		told = told.then(() => ask("agent", "context", ...args)).catch(() => {});
	};

	const lines = ({ selection }: View) => {
		if (!selection) return "";
		const [first, last] = [selection.start.line, selection.end.line].sort((a, b) => a - b);
		return first === last ? `${first}` : `${first}-${last}`;
	};

	async function look(ctx: ExtensionContext, on: On) {
		const said = await ask("editor", "show", "--json").then(JSON.parse).catch(() => undefined);
		if (on.end.signal.aborted) return;
		const editor = said?.editor;
		// A name with characters that nobody sees is no file to show or to tell of.
		const is_file = editor?.kind === "file" && typeof editor.file === "string";
		on.view = is_file && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(editor.file) ? editor : undefined;
		if (!on.view?.selection) on.told = undefined;
		draw(ctx, on.view);
	}

	function draw(ctx: ExtensionContext, view?: View) {
		if (!view) return ctx.ui.setWidget("kea", undefined);
		const inside = view.file.startsWith(`${ctx.cwd}/`) ? view.file.slice(ctx.cwd.length + 1) : view.file;
		const all = [...(view.selection ? `${inside}:${lines(view)}` : inside)];
		ctx.ui.setWidget("kea", (_tui, theme) => ({
			invalidate() {},
			render(width) {
				// Short from the left, so that the name of the file stays.
				const most = Math.max(2, Math.min(60, width - 2));
				const text = all.length <= most ? all.join("") : `…${all.slice(1 - most).join("")}`;
				return [truncateToWidth(theme.fg("dim", `${text} `.padStart(width)), width)];
			},
		}));
	}

	/** For as long as this session lives. `kea events` ends by itself when Pi is gone, and it starts no server. */
	async function follow(ctx: ExtensionContext, on: On) {
		const { signal } = on.end;
		for (let wait = FIRST_WAIT; !signal.aborted; wait = Math.min(wait * 2, LONGEST_WAIT)) {
			const events = spawn(kea!, ["events", "--json"], { stdio: ["ignore", "pipe", "ignore"], signal });
			events.on("error", () => {});
			let seen: string | undefined;
			let run: unknown;
			for await (const line of createInterface({ input: events.stdout })) {
				wait = FIRST_WAIT;
				const now = JSON.parse(line);
				if (now.turn) continue;
				// A new server knows neither.
				if (now.run !== run && !signal.aborted) {
					run = now.run;
					say_model(ctx);
					say_context(ctx);
				}
				const is_same = JSON.stringify(now.seen) === seen && now.changed.length === 0;
				seen = JSON.stringify(now.seen);
				if (!is_same) await look(ctx, on);
			}
			if (signal.aborted) return;
			on.view = undefined;
			draw(ctx);
			await sleep(wait, undefined, { signal }).catch(() => {});
		}
	}

	/** Asks for the next message when Pi rests, puts it in, and says so. For as long as this session lives. */
	async function messages(ctx: ExtensionContext, { end: { signal } }: On) {
		const rests = async () => {
			while (!ctx.isIdle()) await sleep(FIRST_WAIT, undefined, { signal });
		};
		// Now, because it can begin with a long run, and until then nobody could write to it.
		await ask("message", "next", "--timeout", "0").catch(() => {});
		/** It is in the conversation, and Kea can have missed that. */
		let last: string | undefined;
		for (let wait = FIRST_WAIT; !signal.aborted; ) {
			try {
				await rests();
				const { message, text } = JSON.parse(await run(["message", "next", "--json"], LONGEST_NEXT, signal));
				wait = FIRST_WAIT;
				if (typeof message !== "number") continue;
				await rests();
				if (text !== last) {
					await new Promise<void>((is_in, stop) => {
						entering = { text, is_in };
						signal.addEventListener("abort", stop, { once: true });
						// It has a run of its own, and leaves what is typed alone.
						pi.sendUserMessage(text);
					});
					last = text;
				}
				await ask("message", "taken", `${message}`);
			} catch {
				await sleep(wait, undefined, { signal }).catch(() => {});
				wait = Math.min(wait * 2, LONGEST_WAIT);
			}
		}
	}

	/** One line for the model, and the text of a selection that it does not have yet. */
	function message(on: On) {
		if (!on.view) return;
		const { file, cursor, selection } = on.view;
		const some = lines(on.view);
		const where = selection ? `${some.includes("-") ? "lines" : "line"} ${some} selected` : `the cursor on line ${cursor.line}`;
		let content = `The editor in Kea shows ${JSON.stringify(file)}, with ${where}.`;
		const now = selection && JSON.stringify([file, selection]);
		if (selection && now !== on.told) {
			const cut = selection.cut ? "\n[Kea cut the text here. The selection goes on]" : "";
			content += ` The selected text:\n${selection.text}${cut}`;
		}
		on.told = now;
		return { customType: "kea", content, display: false };
	}

	// The skill that `kea guide pi` wrote beside this file.
	pi.on("resources_discover", () => ({ skillPaths: [join(dirname(fileURLToPath(import.meta.url)), "skills")] }));

	pi.on("model_select", (_event, ctx) => {
		say_model(ctx);
		say_context(ctx);
	});
	pi.on("turn_end", (_event, ctx) => say_context(ctx));
	// Another branch of the conversation.
	pi.on("session_tree", (_event, ctx) => say_context(ctx));
	// Each run says it again, because Kea forgets it with the status, and a new server does not know it.
	pi.on("agent_start", (_event, ctx) => say_model(ctx));

	pi.on("session_start", async (_event, ctx) => {
		say_model(ctx);
		say_context(ctx);
		// Not in `pi -p` and the like, which a program starts.
		if (ctx.mode !== "tui") return;
		hello = ask("guide", "hello").catch(() => "");
		const wanted = await ask("settings", "get", "pi.link").catch(() => "");
		if (wanted.trim() !== "true") return;
		link = { kind: "on", end: new AbortController() };
		void follow(ctx, link).catch(() => {});
		void messages(ctx, link);
	});

	// Its role can be another one now, and the message that said so is gone from the conversation.
	pi.on("session_compact", (_event, ctx) => {
		say_context(ctx);
		if (ctx.mode === "tui") hello = ask("guide", "hello").catch(() => hello);
	});

	pi.on("before_agent_start", async (event, ctx) => {
		const { appendSystemPrompt, sections } = event.systemPromptOptions;
		const says = (await hello).trim();
		// The list for a new pane had these words before, and a `keys.toml` can still have them.
		if (says && !appendSystemPrompt?.includes("You run in a pane of Kea")) sections.kea = says;
		if (link.kind === "off" || event.messageType !== "user") return;
		// What the person sees belongs to what the person says.
		if (event.prompt === entering?.text) return;
		const on = link;
		await look(ctx, on);
		return { message: message(on) };
	});

	pi.on("message_start", ({ message }) => {
		if (!entering || message.role !== "user" || !JSON.stringify(message.content).includes(JSON.stringify(entering.text))) return;
		entering.is_in();
		entering = undefined;
	});

	// What the language servers of the editors say of a file that Pi changed.
	pi.on("tool_result", async (event, ctx) => {
		const folder = link.kind === "on" ? link.view?.folder : undefined;
		if (!folder || event.isError || (event.toolName !== "edit" && event.toolName !== "write")) return;
		try {
			const file = realpathSync(resolve(ctx.cwd, String(event.input.path)));
			if (!file.startsWith(`${realpathSync(folder)}/`)) return;
			const said = JSON.parse(await ask("editor", "diagnostics", "--file", file, "--timeout", "1.5", "--json"));
			const errors = said.diagnosis.list.filter((one: { severity: string }) => one.severity === "error");
			if (said.diagnosis.word === "not_known" || errors.length === 0) return;
			const rows = errors.slice(0, 20).map((one: Place & { text: string }) => `${one.line}:${one.column} ${one.text}`);
			const text = `The language servers see ${errors.length} errors in this file now:\n${rows.join("\n")}`;
			return { content: [...event.content, { type: "text" as const, text }] };
		} catch {
			// The edit is good without it.
		}
	});

	pi.on("session_shutdown", () => {
		if (link.kind === "on") link.end.abort();
		link = { kind: "off" };
	});
}
