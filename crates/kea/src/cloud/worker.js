// Kea in the person's own Cloudflare account. `kea cloud login` puts it there.
// One Durable Object has the computers that joined and the list of the projects. The files of each project are a
// repository on Artifacts, and this only makes it and gives a token for it.
import { DurableObject } from "cloudflare:workers";

// Kea compares it with its own. Raise it with each change of this file.
const VERSION = 1;
const TOKEN_LIVES = 30 * 24 * 60 * 60;

async function hash(text) {
  const sum = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(sum)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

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
      CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, head TEXT);
    `);
    this.sql.exec("INSERT OR IGNORE INTO computers VALUES (?)", env.FIRST);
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
    return JSON.stringify({ t: "projects", version: VERSION, all: this.sql.exec("SELECT id, name, head FROM projects ORDER BY rowid").toArray() });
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
          await this.env.PROJECTS.create(message.id, { setDefaultBranch: "main" });
        } catch (error) {
          if (!/exist/i.test(`${error.code} ${error}`)) throw error;
        }
        using repo = await this.env.PROJECTS.get(message.id);
        const [{ remote }, token] = [await repo.info(), await repo.createToken("write", TOKEN_LIVES)];
        ws.send(JSON.stringify({ t: "git", id: message.id, remote, token: token.plaintext, lives: TOKEN_LIVES }));
        return;
      }
      case "add":
        this.sql.exec("INSERT OR IGNORE INTO projects VALUES (?, ?, NULL)", message.id, message.name);
        break;
      case "rename":
        this.sql.exec("UPDATE projects SET name = ? WHERE id = ?", message.name, message.id);
        break;
      case "pushed":
        this.sql.exec("UPDATE projects SET head = ? WHERE id = ?", message.head, message.id);
        break;
      case "take":
        this.sql.exec("DELETE FROM projects WHERE id = ?", message.id);
        break;
      default:
        return;
    }
    for (const each of this.ctx.getWebSockets()) if (each.readyState === WebSocket.OPEN) each.send(this.projects());
  }
}
