// Kea in the person's own Cloudflare account. `kea cloud login` puts it there.
// One Durable Object has the computers that joined and the list of the projects. The files of each project are a
// repository on Artifacts, and this only makes it and gives a token for it. A task is one row, and a change of it counts
// only when it was made on the newest one. What agents write in the thread of a task is one row each, which never
// changes. A message stays until the other computer has it. A project that somebody removed goes with its tasks and its
// repository, and only its ID stays, for the computers that were off.
import { DurableObject } from "cloudflare:workers";

// Kea compares it with its own. Raise it with each change of this file.
const VERSION = 5;
const TOKEN_LIVES = 30 * 24 * 60 * 60;

async function hash(text) {
  const sum = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(sum)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

const row = ({ id, project, seq, body }) => JSON.stringify({ t: "task", id, project, seq, body: body && JSON.parse(body) });
const entry = ({ id, task, seq, body }) => JSON.stringify({ t: "entry", id, task, seq, body: JSON.parse(body) });
const letter = ({ seq, body }) => JSON.stringify({ t: "mail", seq, body: JSON.parse(body) });

export default {
  async fetch(request, env) {
    const secret = request.headers.get("Authorization")?.match(/^Bearer ([0-9a-f]{64})$/)?.[1];
    if (!secret || request.headers.get("Upgrade") !== "websocket") return new Response(null, { status: 404 });
    // Only `fetch` can hand over a WebSocket. This replaces a header of that name from outside.
    const headers = new Headers(request.headers);
    headers.set("Kea-Computer", await hash(secret));
    return env.KEA.get(env.KEA.idFromName("kea")).fetch(new Request(request, { headers }));
  },
};

export class Kea extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`
      CREATE TABLE IF NOT EXISTS computers (hash TEXT PRIMARY KEY NOT NULL);
      CREATE TABLE IF NOT EXISTS machines (machine TEXT PRIMARY KEY NOT NULL, host TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY NOT NULL, project TEXT NOT NULL, seq INTEGER NOT NULL, body TEXT);
      CREATE INDEX IF NOT EXISTS tasks_by_seq ON tasks (seq);
      CREATE TABLE IF NOT EXISTS entries (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, task TEXT NOT NULL, body TEXT NOT NULL);
      CREATE INDEX IF NOT EXISTS entries_by_task ON entries (task);
      CREATE TABLE IF NOT EXISTS last (seq INTEGER NOT NULL, account TEXT NOT NULL, sidebar TEXT);
      CREATE TABLE IF NOT EXISTS mail (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, machine TEXT NOT NULL, body TEXT);
      CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, head TEXT, origin TEXT);
      CREATE TABLE IF NOT EXISTS removed (id TEXT PRIMARY KEY NOT NULL, repository TEXT);
    `);
    // Those from before this column are active.
    const columns = this.sql.exec("SELECT name FROM pragma_table_info('projects')").toArray();
    if (!columns.some(({ name }) => name === "archived")) this.sql.exec("ALTER TABLE projects ADD COLUMN archived INTEGER NOT NULL DEFAULT 0");
    this.sql.exec("INSERT OR IGNORE INTO computers VALUES (?)", env.FIRST);
    this.sql.exec("INSERT INTO last SELECT 0, ?, NULL WHERE NOT EXISTS (SELECT 1 FROM last)", crypto.randomUUID());
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(request) {
    const computer = request.headers.get("Kea-Computer");
    const knows = this.sql.exec("SELECT 1 FROM computers WHERE hash = ?", computer).toArray().length > 0;
    if (!knows) return new Response(null, { status: 404 });
    const { 0: client, 1: server } = new WebSocketPair();
    this.ctx.acceptWebSocket(server);
    server.send(this.projects());
    return new Response(null, { status: 101, webSocket: client });
  }

  /** The whole list, each time: a computer that missed something needs nothing else. */
  projects() {
    const rows = this.sql.exec("SELECT id, name, head, origin, archived FROM projects ORDER BY rowid").toArray();
    const all = rows.map((one) => ({ ...one, archived: one.archived === 1 }));
    // The place of a computer in this list never changes, so none is ever taken out.
    const computers = this.sql.exec("SELECT machine, host FROM machines ORDER BY rowid").toArray();
    const { account, sidebar } = this.sql.exec("SELECT account, sidebar FROM last").one();
    // `repository`: why it is still there, empty while it is being deleted. Without it, nothing of the project is.
    const removed = this.sql.exec("SELECT id, repository FROM removed ORDER BY rowid").toArray();
    return JSON.stringify({ t: "projects", version: VERSION, account, all, computers, removed, order: sidebar && JSON.parse(sidebar) });
  }

  sendAll() {
    for (const each of this.ctx.getWebSockets()) if (each.readyState === WebSocket.OPEN) each.send(this.projects());
  }

  isRemoved(id) {
    return this.sql.exec("SELECT 1 FROM removed WHERE id = ?", id).toArray().length > 0;
  }

  /** Takes a project out of the list, with its tasks and what was written in them. */
  forget(id) {
    this.sql.exec("DELETE FROM projects WHERE id = ?", id);
    this.sql.exec("DELETE FROM entries WHERE task IN (SELECT id FROM tasks WHERE project = ?)", id);
    this.sql.exec("DELETE FROM tasks WHERE project = ?", id);
  }

  /** The repository of a removed project. When Artifacts says no, the computer sends `remove` again later. */
  async deleteRepository(id) {
    let why = null;
    try {
      // `false`: there was none.
      await this.env.PROJECTS.delete(id);
    } catch (error) {
      why = `${error.code ?? "error"}: ${error.message}`;
    }
    this.sql.exec("UPDATE removed SET repository = ? WHERE id = ?", why, id);
  }

  async access(id) {
    if (this.isRemoved(id)) throw new Error("the project was removed");
    try {
      await this.env.PROJECTS.create(id, { setDefaultBranch: "main" });
    } catch (error) {
      if (!/exist/i.test(`${error.code} ${error}`)) throw error;
    }
    using repo = await this.env.PROJECTS.get(id);
    const [{ remote }, token] = [await repo.info(), await repo.createToken("write", TOKEN_LIVES)];
    // Somebody removed it meanwhile, and `create` can have been later than that.
    if (this.isRemoved(id)) {
      await this.deleteRepository(id);
      throw new Error("the project was removed");
    }
    return { remote, token: token.plaintext, lives: TOKEN_LIVES };
  }

  /** Those that said hello, so each has all rows before a new one. `machine`: only that one. */
  tell(text, machine) {
    for (const ws of this.ctx.getWebSockets()) {
      const own = ws.deserializeAttachment()?.machine;
      if (own && (!machine || own === machine) && ws.readyState === WebSocket.OPEN) ws.send(text);
    }
  }

  async webSocketMessage(ws, data) {
    const message = JSON.parse(data);
    switch (message.t) {
      case "join":
        this.sql.exec("INSERT OR IGNORE INTO computers VALUES (?)", message.hash);
        ws.send(JSON.stringify({ t: "joined", hash: message.hash }));
        return;
      case "git": {
        try {
          ws.send(JSON.stringify({ t: "git", id: message.id, ...(await this.access(message.id)) }));
        } catch (error) {
          // The computer says it to the person, and asks again soon.
          ws.send(JSON.stringify({ t: "failed", id: message.id, why: `${error.code ?? "error"}: ${error.message}` }));
        }
        return;
      }
      case "hello": {
        this.sql.exec("INSERT INTO machines VALUES (?, ?) ON CONFLICT DO UPDATE SET host = excluded.host", message.machine, message.host);
        ws.serializeAttachment({ machine: message.machine });
        for (const one of this.sql.exec("SELECT * FROM tasks WHERE seq > ? ORDER BY seq", message.after)) ws.send(row(one));
        // After the tasks, which they belong to. An older Kea does not ask for them.
        // A computer keeps the newest 100 of a task. Of the older ones only notes stay away: without its answer, a question would be open for ever.
        const entries = this.sql.exec(
          `SELECT * FROM (SELECT *, ROW_NUMBER() OVER (PARTITION BY task ORDER BY seq DESC) AS place FROM entries WHERE seq > ?)
           WHERE place <= 100 OR json_extract(body, '$.is') <> 'note' ORDER BY seq`,
          message.entries ?? Number.MAX_SAFE_INTEGER,
        );
        for (const one of entries) ws.send(entry(one));
        const mail = this.sql.exec("SELECT * FROM mail WHERE machine = ? AND seq > ? AND body IS NOT NULL ORDER BY seq", message.machine, message.mail);
        for (const one of mail) ws.send(letter(one));
        ws.send(JSON.stringify({ t: "synced" }));
        break;
      }
      case "task": {
        const { id, project, base, body } = message;
        const [old] = this.sql.exec("SELECT * FROM tasks WHERE id = ?", id).toArray();
        if ((old?.seq ?? 0) !== base) {
          if (old) ws.send(row(old));
          return;
        }
        if (this.sql.exec("SELECT 1 FROM projects WHERE id = ?", project).toArray().length === 0) return;
        const { seq } = this.sql.exec("UPDATE last SET seq = seq + 1 RETURNING seq").one();
        const text = body && JSON.stringify(body);
        this.sql.exec("INSERT INTO tasks VALUES (?, ?, ?, ?) ON CONFLICT DO UPDATE SET seq = excluded.seq, body = excluded.body", id, project, seq, text);
        this.tell(row({ id, project, seq, body: text }));
        // Somebody cancelled the task.
        if (!text) this.sql.exec("DELETE FROM entries WHERE task = ?", id);
        return;
      }
      case "entry": {
        const { id, task, body } = message;
        if (this.sql.exec("SELECT 1 FROM tasks WHERE id = ? AND body IS NOT NULL", task).toArray().length === 0) return;
        const [one] = this.sql.exec("INSERT OR IGNORE INTO entries (id, task, body) VALUES (?, ?, ?) RETURNING *", id, task, JSON.stringify(body)).toArray();
        if (one) this.tell(entry(one));
        // The computer did not hear that it is here.
        else ws.send(entry(this.sql.exec("SELECT * FROM entries WHERE id = ?", id).one()));
        return;
      }
      case "mail": {
        // It keeps the ID of each one, so that none comes twice when a computer did not hear that it is here.
        const [one] = this.sql.exec("INSERT OR IGNORE INTO mail (id, machine, body) VALUES (?, ?, ?) RETURNING *", message.id, message.to, JSON.stringify(message.body)).toArray();
        ws.send(JSON.stringify({ t: "mailed", id: message.id }));
        if (one) this.tell(letter(one), message.to);
        return;
      }
      // Of the projects in the sidebar, also local ones. It is a list of words that only Kea reads.
      case "order":
        this.sql.exec("UPDATE last SET sidebar = ?", JSON.stringify(message.all));
        break;
      case "got":
        this.sql.exec("UPDATE mail SET body = NULL WHERE seq = ? AND machine = ?", message.seq, ws.deserializeAttachment()?.machine);
        return;
      case "add":
        // A computer that was off can still have it.
        if (this.isRemoved(message.id)) break;
        // `origin`: which project of which computer it was before.
        this.sql.exec("INSERT OR IGNORE INTO projects (id, name, origin) VALUES (?, ?, ?)", message.id, message.name, message.origin ?? null);
        break;
      case "rename":
        this.sql.exec("UPDATE projects SET name = ? WHERE id = ?", message.name, message.id);
        break;
      // Nothing of it goes: its rows, its repository, and what the computers send of it stay as they are.
      case "archive":
        this.sql.exec("UPDATE projects SET archived = ? WHERE id = ?", message.archived ? 1 : 0, message.id);
        break;
      case "pushed":
        this.sql.exec("UPDATE projects SET head = ? WHERE id = ?", message.head, message.id);
        break;
      // It is local now, on the computer that says so. Its repository stays.
      case "take":
        this.forget(message.id);
        break;
      // All of it goes, for good.
      case "remove":
        this.sql.exec("INSERT INTO removed VALUES (?, '') ON CONFLICT (id) DO UPDATE SET repository = ''", message.id);
        this.forget(message.id);
        // The other computers need not wait for Artifacts.
        this.sendAll();
        await this.deleteRepository(message.id);
        break;
      default:
        return;
    }
    this.sendAll();
  }
}
