// What Kea knows on this computer and on those that it is connected with: the projects, and the agents.

import { hostname } from "node:os";
import { type Kea, Told } from "./github.ts";

async function ask({ run }: Kea, line: string, values = {}): Promise<any> {
	const { output, errors, code } = await run(line, values);
	// With `--json`, Kea says also what went wrong as JSON. A notice can stand before it.
	if (code !== 0) throw new Told(JSON.parse(errors.slice(errors.indexOf("{"))).error.message);
	return JSON.parse(output);
}

/** As the person knows it. */
export const computer = hostname().replace(/\.local$/, "");

type Project = { folders: string[]; tabs: { id: number; name: string }[] };
const projectsOf = async (kea: Kea, machine?: string): Promise<Project[]> =>
	(machine === undefined ? await ask(kea, "kea project list --json") : await ask(kea, "kea project list --json --on {machine}", { machine })).projects;
const agentsOf = async (kea: Kea, machine?: string): Promise<any[]> =>
	(machine === undefined ? await ask(kea, "kea agent list --json") : await ask(kea, "kea agent list --json --on {machine}", { machine })).agents;

/** The address begins at the name of GitHub, so what somebody wrote before it, such as a token, stays there. */
const REMOTES = `sh -c 'git -C "$0" remote -v | grep -o "github[.]com.*"' {folder}`;

/** The repositories at GitHub of the folders of all projects on this computer. */
export async function repositories(kea: Kea): Promise<string[]> {
	const folders = [...new Set((await projectsOf(kea)).flatMap((project) => project.folders))];
	const remotes = await Promise.all(folders.map((folder) => kea.run(REMOTES, { folder })));
	const all = remotes.flatMap(({ output }) => [...output.matchAll(/^github\.com[^/:]*(?::\d+\/|[:/])\/*([\w.-]+\/[\w.-]+?)(?:\.git)?\/?\s/gm)]);
	return [...new Set(all.map(([, name]) => name))];
}

/** `machine` is there when it is on another computer: its name for `--on`. */
export type Agent = { pane: number; name: string; project: string; state: string; has_branch: boolean; computer: string; machine?: string };

/** Each pane of a project with its folder, also those in a split and the hidden ones. */
function panes(within: any): { id: number; folder: string }[] {
	if (typeof within !== "object" || within === null) return [];
	const own = within.content !== undefined && within.folder !== undefined ? [within] : [];
	return [...own, ...Object.values(within).flatMap(panes)];
}

async function agentsOn(kea: Kea, branch: string, machine?: string): Promise<Agent[]> {
	const [agents, projects] = await Promise.all([agentsOf(kea, machine), projectsOf(kea, machine)]);
	const folders = new Map(projects.flatMap((project) => panes(project).map((pane) => [pane.id, pane.folder])));
	const tabs = new Map(projects.flatMap(({ tabs }) => tabs.map(({ id, name }) => [id, name])));
	/** Git answers only here. Elsewhere the names have to do: a worktree mostly has that of its branch. */
	const has = async (folder: string | undefined, name: string | undefined) => {
		if (name === branch || folder?.split("/").includes(branch.replaceAll("/", "-"))) return true;
		if (folder === undefined || machine !== undefined) return false;
		return (await kea.run("git -C {folder} branch --show-current", { folder })).output.trim() === branch;
	};
	return Promise.all(
		agents.map(async ({ pane, pane_name, tab, name: project, state }: any) => ({
			pane,
			// As the sidebar has it.
			name: pane_name ?? tabs.get(tab) ?? project,
			project,
			state,
			has_branch: await has(folders.get(pane), pane_name ?? tabs.get(tab)),
			computer: machine ?? computer,
			...(machine !== undefined && { machine }),
		})),
	);
}

/** Of all computers that are connected now. First the one that has the branch, then those of this computer. */
export async function agents(kea: Kea, branch: string): Promise<Agent[]> {
	const { machines } = await ask(kea, "kea machine list --json");
	const connected = machines.filter(({ connection }: any) => connection.startsWith("connected"));
	// One that does not answer leaves the others.
	const far = connected.map(({ name }: any) => agentsOn(kea, branch, name).catch(() => []));
	const all = (await Promise.all([agentsOn(kea, branch), ...far])).flat();
	return all.sort((a, b) => Number(b.has_branch) - Number(a.has_branch));
}

export const tell = (kea: Kea, pane: number, message: string, machine?: string) =>
	machine === undefined
		? ask(kea, "kea message send {pane} {message} --json", { pane, message })
		: ask(kea, "kea message send {pane} {message} --json --on {machine}", { pane, message, machine });
