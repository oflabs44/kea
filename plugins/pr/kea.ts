// What Kea knows on this computer: the projects, and the agents. No other computer: private code stays where its login is.

import { type Host, type Kea, Told } from "./github.ts";

async function ask({ run }: Pick<Host, "run">, line: string, values = {}): Promise<any> {
	const { output, errors, code } = await run(line, values);
	// With `--json`, Kea says also what went wrong as JSON. A notice can stand before it.
	if (code !== 0) throw new Told(JSON.parse(errors.slice(errors.indexOf("{"))).error.message);
	return JSON.parse(output);
}

type Project = { folders: string[]; tabs: { id: number; name: string }[] };
const projectsOf = async (kea: Kea): Promise<Project[]> => (await ask(kea, "kea project list --json")).projects;

/** The address begins at the name of GitHub, so what somebody wrote before it, such as a token, stays there. */
const REMOTES = `sh -c 'git -C "$0" remote -v | grep -o "github[.]com.*"' {folder}`;

/** The repositories at GitHub of the folders of all projects on this computer. */
export async function repositories(kea: Kea): Promise<string[]> {
	const folders = [...new Set((await projectsOf(kea)).flatMap((project) => project.folders))];
	const remotes = await Promise.all(folders.map((folder) => kea.run(REMOTES, { folder })));
	const all = remotes.flatMap(({ output }) => [...output.matchAll(/^github\.com[^/:]*(?::\d+\/|[:/])\/*([\w.-]+\/[\w.-]+?)(?:\.git)?\/?\s/gm)]);
	return [...new Set(all.map(([, name]) => name))];
}

export type Agent = { pane: number; name: string; project: string; state: string; has_branch: boolean };

/** Each pane of a project with its folder, also those in a split and the hidden ones. */
function panes(within: any): { id: number; folder: string }[] {
	if (typeof within !== "object" || within === null) return [];
	const own = within.content !== undefined && within.folder !== undefined ? [within] : [];
	return [...own, ...Object.values(within).flatMap(panes)];
}

/** First the one that has the branch. */
export async function agents(kea: Kea, branch: string): Promise<Agent[]> {
	const [{ agents }, projects] = await Promise.all([ask(kea, "kea agent list --json"), projectsOf(kea)]);
	const folders = new Map(projects.flatMap((project) => panes(project).map((pane) => [pane.id, pane.folder])));
	const tabs = new Map(projects.flatMap(({ tabs }) => tabs.map(({ id, name }) => [id, name])));
	const has = async (folder: string | undefined, name: string | undefined) => {
		// A worktree mostly has the name of its branch.
		if (name === branch || folder?.split("/").includes(branch.replaceAll("/", "-"))) return true;
		return folder !== undefined && (await kea.run("git -C {folder} branch --show-current", { folder })).output.trim() === branch;
	};
	const all: Agent[] = await Promise.all(
		agents.map(async ({ pane, pane_name, tab, name: project, state }: any) => ({
			pane,
			// As the sidebar has it.
			name: pane_name ?? tabs.get(tab) ?? project,
			project,
			state,
			has_branch: await has(folders.get(pane), pane_name ?? tabs.get(tab)),
		})),
	);
	return all.sort((a, b) => Number(b.has_branch) - Number(a.has_branch));
}

export const tell = (kea: Kea, pane: number, message: string) => ask(kea, "kea message send {pane} {message} --json", { pane, message });

/** What `accounts` says on each other computer that is connected. `on`: its name for `--on`. */
export async function elsewhere(kea: Host): Promise<{ on: string; said: string }[]> {
	const { machines } = await ask(kea, "kea machine list --json");
	const connected = machines.filter(({ connection }: any) => connection.startsWith("connected"));
	const here = async ({ name: on }: any) => ({ on, said: (await ask(kea, "kea pr accounts --here --json --on {on}", { on })).text });
	// One that does not answer, or has no such plugin, leaves the others.
	const all = await Promise.all(connected.map((one: any) => here(one).catch(() => undefined)));
	return all.filter((one) => one !== undefined);
}
